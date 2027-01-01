// SPDX-License-Identifier: GPL-3.0-only
//! Notifications (Checker.kt, Notifier.kt, NotifyWorker.kt, Push.kt). WrtCtrl checks every saved router
//! itself every 15, 30, 60 or 120 minutes while it runs (with background checks on it keeps running
//! with the window closed and starts at login with --background), and notifies when a router can't be
//! reached, the WAN goes down or comes back, a new device joins, and once a day when package updates
//! are available. The checks only read from the routers (and refresh the package lists once a day when
//! the login may).
//!
//! Push: the router's hotplug scripts post to the user's own ntfy server; WrtCtrl subscribes to its
//! topic over HTTP streaming. A push is only a wake-up call: what it says is ignored, and it starts a
//! check at most once a minute.
//!
//! What the checks remember (every device seen, the WAN state) is sealed per router (data/sealed.rs).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use adw::prelude::*;
use futures_util::StreamExt;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::calls::{wan, PackageManager};
use crate::api::{Ubus, J, PACKAGE_MANAGER};
use crate::data::routers::{self, Router};
use crate::data::{prefs, sealed, session};
use crate::i18n::{f, p, t};
use crate::rt;

pub const EV_UNREACHABLE: &str = "UNREACHABLE";
pub const EV_WAN_DOWN: &str = "WAN_DOWN";
pub const EV_WAN_UP: &str = "WAN_UP";
pub const EV_NEW_DEVICE: &str = "NEW_DEVICE";
pub const EV_UPDATES: &str = "UPDATES";

const MAX_NEW_DEVICES: usize = 5;
const MAX_KNOWN: usize = 2000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// A push starts a check at most this often, however often something posts to the address.
const MIN_PUSH_GAP_MS: i64 = 60_000;

/// Label and summary of a NotifyEvent, for the settings screen.
pub fn event_label(e: &str) -> (&'static str, &'static str) {
    match e {
        EV_UNREACHABLE => (t("Router unreachable"), t("Two checks in a row couldn’t reach it, or its sign-in stopped working")),
        EV_WAN_DOWN => (t("WAN down"), t("The internet connection went down")),
        EV_WAN_UP => (t("WAN back up"), t("The internet connection is back, with its address")),
        EV_NEW_DEVICE => (t("New device"), t("A device the router hasn’t seen before joined")),
        _ => (t("Package updates"), t("At most once a day, a list of what can be upgraded")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

/// One notification. `key` ("<router id>:<what>") identifies it, so it can be replaced or withdrawn.
#[derive(Clone, Debug)]
struct Alert {
    key: String,
    severity: Severity,
    title: String,
    text: String,
    /// Where a tap goes: "overview", "clients", "packages".
    open: &'static str,
}

/// What the last background check of a router saw, to notify only about changes.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct CheckState {
    /// When the last check ran (Unix ms) and how it went ("ok" or "fail").
    pub last_check_at: i64,
    pub last_result: String,
    /// Checks in a row that couldn't reach the router.
    pub failures: u32,
    pub unreachable_notified: bool,
    /// Told that the router refused the login: not again before one is taken.
    pub refused_notified: bool,
    /// The WAN was up at the last check; None before the first.
    pub wan_up: Option<bool>,
    /// Every device seen so far, so only new ones are announced.
    pub known_macs: Vec<String>,
    pub seeded: bool,
    /// The upgradable packages last notified about, and when the lists were last checked (ms).
    pub updates_key: String,
    pub updates_checked_at: i64,
    /// Notifications posted and not withdrawn yet (to withdraw them when the router is removed).
    pub posted: BTreeSet<String>,
}

struct CheckResult {
    post: Vec<Alert>,
    cancel: Vec<String>,
    state: CheckState,
}

fn now_ms() -> i64 {
    crate::fmt::now_ms()
}

// ---------------------------------------------------------------- upgradable counts (UpdateCounts)

static UPDATE_COUNTS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

/// How many upgradable packages the last package check of a router found (System tab or background check).
pub fn update_count(router_id: &str) -> Option<usize> {
    UPDATE_COUNTS.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(router_id).copied()))
}

pub fn set_update_count(router_id: &str, n: usize) {
    if let Ok(mut m) = UPDATE_COUNTS.lock() {
        m.get_or_insert_with(HashMap::new).insert(router_id.to_string(), n);
    }
}

// ---------------------------------------------------------------- the check (Checker.kt)

/// A check that got no answer it could use. A refused login is told at once, and once until one is taken again, also
/// when the router couldn't be reached just before.
fn missed(router: &Router, on: bool, prev: CheckState, e: &crate::api::RouterError, now: i64) -> CheckResult {
    // The keyring didn't answer: that says nothing about the router.
    if matches!(e, crate::api::RouterError::Keyring) {
        return CheckResult { post: vec![], cancel: vec![], state: CheckState { last_check_at: now, last_result: "fail".into(), ..prev } };
    }
    let failures = prev.failures + 1;
    let gone = matches!(e, crate::api::RouterError::LoginGone);
    let refused = gone || matches!(e, crate::api::RouterError::Unauthorized);
    // Two misses in a row, so a single dropped request doesn't wake anyone.
    let notify = on && !prev.refused_notified && (refused || (failures >= 2 && !prev.unreachable_notified));
    let mut post = vec![];
    if notify {
        let (key, name, host) = (format!("{}:unreachable", router.id), router.display_name(), router.host());
        post.push(if refused {
            Alert { key, severity: Severity::Critical, title: if gone { name } else { f("{a0} refused the sign-in", &[("a0", &name)]) }, text: crate::ui::util::error_message(e, &host), open: "overview" }
        } else {
            Alert { key, severity: Severity::Critical, title: f("{a0} is unreachable", &[("a0", &name)]), text: f("WrtCtrl couldn’t reach {a0} twice in a row.", &[("a0", &host)]), open: "overview" }
        });
    }
    let state = CheckState { last_check_at: now, last_result: "fail".into(), failures, unreachable_notified: prev.unreachable_notified || (notify && !refused), refused_notified: prev.refused_notified || (notify && refused), ..prev };
    CheckResult { post, cancel: vec![], state }
}

/// One background check of one router. Only reads. Runs on Tokio.
async fn check_router(router: &Router, client: &Ubus, p: &prefs::Prefs, prev: CheckState) -> CheckResult {
    let now = now_ms();
    let mut post = vec![];
    let mut cancel = vec![];
    let name = router.display_name();
    let key = |what: &str| format!("{}:{what}", router.id);

    // 1. Reachable, and still able to sign in?
    if let Err(e) = client.call("system", "board", serde_json::json!({}), false).await {
        return missed(router, p.event_on(EV_UNREACHABLE), prev, &e, now);
    }
    let mut state = CheckState { last_check_at: now, last_result: "ok".into(), failures: 0, unreachable_notified: false, refused_notified: false, ..prev.clone() };
    if prev.unreachable_notified || prev.refused_notified {
        cancel.push(key("unreachable"));
    }

    // 2. WAN down or back up.
    if let Ok(list) = client.interfaces().await {
        if let Some(w) = wan(&list) {
            if prev.wan_up == Some(true) && !w.up && p.event_on(EV_WAN_DOWN) {
                post.push(Alert { key: key("wan"), severity: Severity::Critical, title: f("{a0}: WAN is down", &[("a0", &name)]), text: t("The internet connection is down.").into(), open: "overview" });
            }
            if prev.wan_up == Some(false) && w.up {
                cancel.push(key("wan"));
                if p.event_on(EV_WAN_UP) {
                    let text = w.ipv4.first().map(|a| f("Public address {a0}", &[("a0", &a.address)])).unwrap_or_default();
                    post.push(Alert { key: key("wan-up"), severity: Severity::Info, title: f("{a0}: WAN is back up", &[("a0", &name)]), text, open: "overview" });
                }
            }
            state.wan_up = Some(w.up);
        }
    }

    // 3. New devices: the first check only learns what's there.
    let clients = client.load_clients(&router.id, &HashMap::new()).await;
    if !clients.is_empty() || state.seeded {
        if state.seeded && p.event_on(EV_NEW_DEVICE) {
            for cl in clients.iter().filter(|c| !state.known_macs.contains(&c.mac)).take(MAX_NEW_DEVICES) {
                let label = cl.label();
                let detail = [Some(cl.ip()).filter(|i| !i.is_empty()), Some(cl.mac.clone()), cl.vendor.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                post.push(Alert { key: key(&format!("new:{}", cl.mac)), severity: Severity::Warning, title: f("New device on {router}: {device}", &[("router", &name), ("device", &label)]), text: detail, open: "clients" });
            }
        }
        for c in &clients {
            if !state.known_macs.contains(&c.mac) {
                state.known_macs.push(c.mac.clone());
            }
        }
        let n = state.known_macs.len();
        if n > MAX_KNOWN {
            state.known_macs.drain(..n - MAX_KNOWN);
        }
        state.seeded = true;
    }

    // 4. Package updates, at most once a day: refresh the lists (when allowed), then one digest.
    if p.event_on(EV_UPDATES) && now - prev.updates_checked_at > DAY_MS {
        if client.acl().is_some_and(|a| a.can_exec(&format!("{PACKAGE_MANAGER} update"))) {
            let _ = client.exec(PACKAGE_MANAGER, &["update"], false).await;
        }
        let pm: PackageManager = client.package_manager().await;
        if let Ok(list) = client.upgradable(pm).await {
            set_update_count(&router.id, list.len());
            let k = list.iter().map(|x| format!("{}={}", x.name, x.available)).collect::<Vec<_>>().join(",");
            if !list.is_empty() && k != prev.updates_key {
                let n = list.len() as i64;
                let mut text = list.iter().take(12).map(|x| x.name.clone()).collect::<Vec<_>>().join(", ");
                if list.len() > 12 {
                    text.push_str(" …");
                }
                post.push(Alert { key: key("updates"), severity: Severity::Info, title: p_updates(n, &name), text, open: "packages" });
            }
            if list.is_empty() {
                cancel.push(key("updates"));
            }
            state.updates_key = k;
            state.updates_checked_at = now;
        }
    }
    CheckResult { post, cancel, state }
}

fn p_updates(n: i64, name: &str) -> String {
    p("{router}: {n} package update", "{router}: {n} package updates", n, &[("router", &name)])
}

// ---------------------------------------------------------------- notes per router

/// The last check of a router (for the settings screen). Blocking (keyring): off the main thread.
pub fn last_check(router_id: &str) -> CheckState {
    told(router_id).unwrap_or_default()
}

/// Like [last_check]; Err when that can't be read now because the keyring is silent.
fn told(router_id: &str) -> Result<CheckState, sealed::Unknown> {
    Ok(sealed::read_check(router_id)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

fn save_check(router_id: &str, st: &CheckState) {
    if let Ok(s) = serde_json::to_string(st) {
        sealed::write_check(router_id, &s);
    }
}

/// Withdraws every notification about a router (when it's removed).
pub fn cancel_router(id: &str) {
    let Some(app) = APP.try_with(|a| a.borrow().clone()).ok().flatten() else { return };
    let posted = POSTED.with(|p| p.borrow_mut().remove(id)).unwrap_or_default();
    for k in posted {
        crate::ntfyctrl::withdraw(&app, &k);
    }
    for w in ["unreachable", "wan", "wan-up", "updates"] {
        crate::ntfyctrl::withdraw(&app, &format!("{id}:{w}"));
    }
}

/// Withdraws every WrtCtrl notification ("Forgot PIN?").
pub fn cancel_all() {
    let ids: Vec<String> = routers::current().into_iter().map(|r| r.id).collect();
    for id in ids {
        cancel_router(&id);
    }
}

/// One check of every saved router (NotifyWorker.doWork). Runs on Tokio.
async fn run_checks() -> Vec<(String, Vec<Alert>, Vec<String>, CheckState)> {
    // App lock on with background checks off: the logins stay sealed until WrtCtrl is unlocked.
    if session::blocked() {
        return vec![];
    }
    let p = prefs::read();
    let mut out = vec![];
    for r in routers::current() {
        let client = crate::api::client(&r);
        let id = r.id.clone();
        // What was told already isn't known while the keyring is silent: the next check, then.
        let Ok(Ok(prev)) = tokio::task::spawn_blocking(move || told(&id)).await else { continue };
        let mut res = check_router(&r, &client, &p, prev).await;
        // Removed while it was being checked: nothing is told or kept about it.
        if !routers::current().iter().any(|x| x.id == r.id) {
            continue;
        }
        for k in &res.cancel {
            res.state.posted.remove(k);
        }
        for a in &res.post {
            res.state.posted.insert(a.key.clone());
        }
        let (id, st) = (r.id.clone(), res.state.clone());
        let _ = tokio::task::spawn_blocking(move || save_check(&id, &st)).await;
        out.push((r.id.clone(), res.post, res.cancel, res.state));
    }
    out
}

fn post(app: &adw::Application, a: &Alert) {
    crate::debug(&format!("notify: posting {}", a.key.split(':').nth(1).unwrap_or("")));
    let mut n = crate::ntfyctrl::Note::new(&a.title);
    if !a.text.is_empty() {
        n.set_body(Some(&a.text));
    }
    n.set_priority(match a.severity {
        Severity::Critical => gio::NotificationPriority::High,
        Severity::Warning => gio::NotificationPriority::Normal,
        Severity::Info => gio::NotificationPriority::Low,
    });
    n.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
    n.set_default_action_and_target_value("app.open", Some(&a.open.to_variant()));
    crate::ntfyctrl::send(app, Some(&a.key), &n);
}

// ---------------------------------------------------------------- scheduling

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushState {
    Off,
    Connecting,
    Connected,
    Unavailable,
}

thread_local! {
    static APP: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<(u32, glib::SourceId)>> = const { RefCell::new(None) };
    static PUSH: RefCell<Option<(String, rt::TaskGuard)>> = const { RefCell::new(None) };
    static PUSH_STATE: Cell<PushState> = const { Cell::new(PushState::Off) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    static HELD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static POSTED: RefCell<HashMap<String, BTreeSet<String>>> = RefCell::new(HashMap::new());
    static LAST: RefCell<HashMap<String, CheckState>> = RefCell::new(HashMap::new());
    static LAST_WAKE: Cell<i64> = const { Cell::new(0) };
}

/// The last check of each router seen in this process (for the settings screen).
pub fn last_check_cached(router_id: &str) -> Option<CheckState> {
    LAST.with(|l| l.borrow().get(router_id).cloned())
}

/// Loads the last checks of every router (off the main thread), then calls `done`.
pub fn load_last_checks(done: impl FnOnce() + 'static) {
    rt::spawn_local(async move {
        let ids: Vec<String> = routers::all().into_iter().map(|r| r.id).collect();
        let states = rt::run(async move { tokio::task::spawn_blocking(move || ids.into_iter().map(|id| (id.clone(), last_check(&id))).collect::<Vec<_>>()).await.unwrap_or_default() }).await;
        for (id, st) in states {
            POSTED.with(|p| p.borrow_mut().insert(id.clone(), st.posted.clone()));
            LAST.with(|l| l.borrow_mut().insert(id, st));
        }
        done();
    });
}

pub fn push_state() -> PushState {
    if crate::ntfyctrl::in_use() {
        // NtfyCtrl holds the stream: its state, in the same words.
        let p = prefs::load();
        if !(p.notify_polling && p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty()) {
            return PushState::Off;
        }
        return match crate::ntfyctrl::stream_state(&p.push_server, &p.push_topic).as_deref() {
            Some("connected") => PushState::Connected,
            Some("waiting") | Some("failed") => PushState::Unavailable,
            _ => PushState::Connecting,
        };
    }
    PUSH_STATE.with(|p| p.get())
}

/// Calls `f` when the push state or a check's result changes, while `owner` is alive.
pub fn watch(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f) as std::rc::Rc<dyn Fn()>))));
}

fn changed() {
    let list: Vec<_> = WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in list {
        f();
    }
}

/// Whether WrtCtrl keeps running with the window closed (notifications on).
pub fn keeps_running() -> bool {
    let p = prefs::load();
    p.notifications_in_use() && p.run_in_background && !crate::ntfyctrl::in_use()
}

/// Whether a check is running now.
pub fn checking_now() -> bool {
    CHECKING.with(|c| c.get())
}

/// A new random ntfy topic ("up" + 12 letters and digits, as ntfy's own UnifiedPush topics).
pub fn new_topic() -> String {
    use rand::Rng;
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
    let mut r = rand::thread_rng();
    format!("up{}", (0..22).map(|_| chars[r.gen_range(0..chars.len())]).collect::<String>())
}

/// One check now (Check now, a push, or the timer), even when polling is off. Checks never overlap.
pub fn check_now() {
    check_now_then(|| {});
}

/// `check_now`, then `done` (also when a check was already running).
fn check_now_then(done: impl FnOnce() + 'static) {
    crate::debug("notify: checking");
    // Away for longer than the "Lock again" time: lock now, so logins sealed by the app lock aren't used.
    crate::ui::lock::lock_if_expired();
    if CHECKING.with(|c| c.replace(true)) {
        done();
        return;
    }
    changed();
    rt::spawn_local(async move {
        let results = rt::run(run_checks()).await;
        CHECKING.with(|c| c.set(false));
        if let Some(app) = APP.with(|a| a.borrow().clone()) {
            for (id, posts, cancel, state) in &results {
                for k in cancel {
                    crate::ntfyctrl::withdraw(&app, k);
                }
                for a in posts {
                    post(&app, a);
                }
                POSTED.with(|p| p.borrow_mut().insert(id.clone(), state.posted.clone()));
                LAST.with(|l| l.borrow_mut().insert(id.clone(), state.clone()));
            }
        }
        changed();
        done();
    });
}

/// NtfyCtrl woke WrtCtrl: a push on its topic (handled as its own stream did: only with background
/// checks on; NtfyCtrl keeps to the once-a-minute limit) or a due background check.
pub fn on_wake(trigger: crate::ntfyctrl::Trigger, work: crate::ntfyctrl::Work) {
    let p = prefs::reload();
    let go = match trigger {
        crate::ntfyctrl::Trigger::Push { .. } => p.notify_polling && p.notify_push && take_wake(),
        crate::ntfyctrl::Trigger::Check | crate::ntfyctrl::Trigger::CheckKind(_) => true,
    };
    if go {
        check_now_then(move || work.finish());
    }
}

/// What NtfyCtrl does for WrtCtrl: the push topic and the check interval (as `apply`).
fn registration(p: &prefs::Prefs) -> crate::ntfyctrl::Registration {
    let push = p.notify_polling && p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty();
    crate::ntfyctrl::Registration {
        name: "WrtCtrl",
        enabled: p.notifications_in_use(),
        topics: if push { vec![(p.push_server.clone(), p.push_topic.clone())] } else { vec![] },
        check_every_min: if p.notify_polling { p.notify_interval.max(15) } else { 0 },
        // At login WrtCtrl checked 20 seconds after it had started.
        first_check_after_s: 20,
        extra_checks: vec![],
        push_min_gap_s: (MIN_PUSH_GAP_MS / 1000) as u32,
        resident: false,
        background_args: vec![],
        categories: prefs::EVENTS.iter().map(|e| (e.to_string(), event_label(e).0.to_string(), p.event_on(e))).collect(),
        settings_action: String::new(),
    }
}

// ---------------------------------------------------------------- push (Push.kt)

enum PushEvent {
    Open,
    Message,
    Down,
}

/// Whether this push may start a check: at most one a minute, so a publisher that posts too often (or
/// someone who learned the address) can't keep the phone busy. The clock going backwards counts as a gap.
fn take_wake() -> bool {
    let now = now_ms();
    let last = LAST_WAKE.with(|l| l.get());
    if last > 0 && last <= now && now - last < MIN_PUSH_GAP_MS {
        return false;
    }
    LAST_WAKE.with(|l| l.set(now));
    true
}

/// Listens on the ntfy topic over HTTP streaming (ntfy's /json endpoint).
fn start_push(server: String, topic: String) {
    let key = format!("{server}/{topic}");
    if PUSH.with(|p| p.borrow().as_ref().map(|(k, _)| k == &key)).unwrap_or(false) {
        return;
    }
    PUSH_STATE.with(|p| p.set(PushState::Connecting));
    let url = format!("{}/{}/json", server.trim_end_matches('/'), topic);
    if !crate::api::loopback_only_ok(&url) {
        return;
    }
    let guard = rt::forward(
        move || subscribe(url),
        |ev: PushEvent| {
            match ev {
                PushEvent::Open => PUSH_STATE.with(|p| p.set(PushState::Connected)),
                PushEvent::Down => PUSH_STATE.with(|p| p.set(PushState::Unavailable)),
                PushEvent::Message => {
                    PUSH_STATE.with(|p| p.set(PushState::Connected));
                    let p = prefs::reload();
                    // Push only wakes the background checks; with them off there's nothing to run.
                    if p.notify_polling && p.notify_push && take_wake() {
                        check_now();
                    }
                }
            }
            changed();
        },
    );
    PUSH.with(|p| p.replace(Some((key, guard))));
}

/// The ntfy subscription as a stream of events, reconnecting with a growing pause.
fn subscribe(url: String) -> async_channel::Receiver<PushEvent> {
    let (tx, rx) = async_channel::unbounded::<PushEvent>();
    tokio::spawn(async move {
        tokio::select! {
            _ = listen(&url, &tx) => {}
            // (Turned off or another address: the connection goes at once, not with the next message.)
            _ = tx.closed() => {}
        }
    });
    rx
}

async fn listen(url: &str, tx: &async_channel::Sender<PushEvent>) {
    let client = reqwest::Client::builder()
        .referer(false)
        .use_preconfigured_tls(crate::api::tls::client_config(None))
        .user_agent(crate::api::USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(15))
        // ntfy sends a keepalive every 45 s.
        .read_timeout(std::time::Duration::from_secs(120))
        .build();
    let Ok(client) = client else { return };
    let mut pause = 5u64;
    loop {
        if let Ok(r) = client.get(url).send().await {
            if r.status().is_success() {
                pause = 5;
                let mut body = r.bytes_stream();
                let mut buf = Vec::new();
                while let Some(Ok(chunk)) = body.next().await {
                    buf.extend_from_slice(&chunk);
                    if buf.len() > 1024 * 1024 {
                        buf.clear();
                    }
                    while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=i).collect();
                        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                        let out = match v.s("event").as_deref() {
                            Some("open") => Some(PushEvent::Open),
                            // What the message says is ignored: it's only a wake-up call.
                            Some("message") => Some(PushEvent::Message),
                            _ => None,
                        };
                        if let Some(o) = out {
                            if tx.send(o).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
        if tx.send(PushEvent::Down).await.is_err() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
        pause = (pause * 2).min(300);
    }
}

/// Applies the notification settings: periodic checks, the ntfy subscription, staying alive with the
/// window closed and starting at login.
pub fn apply() {
    let p = prefs::load();
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    if p.run_in_background && crate::ntfyctrl::in_use() {
        // NtfyCtrl listens and keeps the time; WrtCtrl only checks when it's woken.
        if let Some((_, id)) = TIMER.with(|t| t.borrow_mut().take()) {
            id.remove();
        }
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
        HELD.with(|h| h.borrow_mut().take());
        set_autostart(false);
        crate::ntfyctrl::register(&registration(&p));
        changed();
        return;
    }
    crate::ntfyctrl::unregister();
    let want = if p.notify_polling { Some(p.notify_interval.max(15)) } else { None };
    let same = TIMER.with(|t| match t.borrow().as_ref() {
        Some((m, _)) => Some(*m) == want,
        None => want.is_none(),
    });
    if !same {
        if let Some((_, id)) = TIMER.with(|t| t.borrow_mut().take()) {
            id.remove();
        }
        if let Some(m) = want {
            let id = glib::timeout_add_seconds_local(m * 60, || {
                check_now();
                glib::ControlFlow::Continue
            });
            TIMER.with(|t| t.replace(Some((m, id))));
        }
    }
    if p.notify_polling && p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty() {
        start_push(p.push_server.clone(), p.push_topic.clone());
    } else {
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
    }
    // "Run in the background" off: checks only while the window is open; nothing keeps WrtCtrl
    // running or starts it.
    let on = p.notifications_in_use() && p.run_in_background;
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        if on && h.is_none() {
            *h = Some(app.hold());
        } else if !on {
            *h = None;
        }
    });
    set_autostart(on);
    changed();
}

fn set_autostart(on: bool) {
    let dir = glib::user_config_dir().join("autostart");
    let file = dir.join("com.vknxworks.WrtCtrl.Background.desktop");
    if !on {
        let _ = std::fs::remove_file(file);
        return;
    }
    let exe = installed_exe("wrtctrl");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(file, format!("[Desktop Entry]\nType=Application\nName=WrtCtrl (notifications)\nComment=Checks your OpenWrt routers and tells you when something happens\nExec={exe} --background\nIcon=com.vknxworks.WrtCtrl\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"));
}

/// Called once at start-up.
pub fn start(app: &adw::Application) {
    APP.with(|a| a.replace(Some(app.clone())));
    apply();
    load_last_checks(|| {});
    // What older runs left as ordinary files (without the keyring) is sealed in the background.
    rt::rt().spawn_blocking(|| {
        if !sealed::seal_existing() {
            crate::data::later::later(sealed::seal_existing);
        }
    });
    if prefs::load().notify_polling && !crate::ntfyctrl::in_use() {
        // A first check soon after start (login), so nothing waits for the first interval.
        glib::timeout_add_seconds_local_once(20, check_now);
    }
}

/// The path to start this app by (autostart entry): the running binary's, without the " (deleted)"
/// Linux adds to /proc/self/exe while an update replaces the file; if that file is gone, the
/// installed one in ~/.local/bin, or just the program's name.
fn installed_exe(name: &str) -> String {
    let exe = std::env::current_exe().ok().map(|p| p.display().to_string()).unwrap_or_default();
    let exe = exe.trim_end_matches(" (deleted)").to_string();
    let local = gtk::glib::home_dir().join(".local/bin").join(name);
    if !exe.is_empty() && std::path::Path::new(&exe).is_file() {
        exe
    } else if local.is_file() {
        local.display().to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_login_is_told_once() {
        use crate::api::RouterError;
        let router = Router { id: "one".into(), name: "Attic".into(), ..Default::default() };
        let mut state = CheckState::default();
        let mut check = |e: RouterError| {
            let r = missed(&router, true, state.clone(), &e, 1);
            state = r.state;
            r.post.iter().map(|a| a.title.clone()).collect::<Vec<_>>()
        };
        let away = || RouterError::Unreachable("x".into());
        assert_eq!((check(away()), check(away()), check(away())), (vec![], vec!["Attic is unreachable".to_string()], vec![]));
        assert_eq!(check(RouterError::Unauthorized), ["Attic refused the sign-in"]);
        for e in [RouterError::Unauthorized, away(), RouterError::Unauthorized] {
            assert!(check(e).is_empty());
        }
        // A silent keyring says nothing about the router; a login that is gone isn't an unreachable router.
        let check = |e: RouterError, prev: CheckState| missed(&router, true, prev, &e, 1);
        for _ in 0..3 {
            let r = check(RouterError::Keyring, CheckState { failures: 1, ..Default::default() });
            assert!(r.post.is_empty() && r.state.failures == 1);
        }
        let r = check(RouterError::LoginGone, CheckState::default());
        assert_eq!(r.post.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Attic"]);
        assert!(check(RouterError::LoginGone, r.state).post.is_empty());
    }

    #[test]
    fn the_connection_goes_when_push_is_turned_off() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/topic", l.local_addr().unwrap());
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let rx = rt.block_on(async { subscribe(url) });
        let (mut c, _) = l.accept().unwrap();
        c.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
        let mut b = [0u8; 4096];
        assert!(c.read(&mut b).unwrap() > 0);
        c.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\r\n{\"event\":\"open\"}\n{\"event\":\"message\",\"message\":\"x\"}\n").unwrap();
        assert!(matches!(rx.recv_blocking(), Ok(PushEvent::Open)));
        assert!(matches!(rx.recv_blocking(), Ok(PushEvent::Message)));
        drop(rx);
        // (Closed, not still open after a minute.)
        assert!(matches!(c.read(&mut b), Ok(0) | Err(_)) && c.peek(&mut b).is_ok_and(|n| n == 0));
    }
}
