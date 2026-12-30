// SPDX-License-Identifier: GPL-3.0-only
//! The Overview tab (OverviewScreen.kt, OverviewData.kt): the router's name, version and uptime, the live
//! WAN throughput as a ring and a graph, CPU, memory and storage, what needs a look, the WAN, the Wi-Fi
//! radios, the router's details, and the way to Clients and Network. Refreshed every 2 seconds while on
//! screen; storage, radios and unsaved changes are read every 15 seconds.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use crate::api::calls::{storage, wan, wan6, CpuTimes, Mount, NetInterface, SystemInfo, WifiRadio};
use crate::api::{RouterError, Ubus};
use crate::data::{prefs, session};
use crate::fmt;
use crate::i18n::{f, t};
use crate::ui::parts::{self, Feed, Series};
use crate::ui::widgets::{self, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

const POLL_S: u32 = 2;
const MAX_POINTS: usize = 90;
const SLOW_MS: i64 = 15_000;

/// Everything the Overview shows, from one refresh. Parts the login may not read are None or empty.
struct Snapshot {
    info: Option<SystemInfo>,
    storage: Option<Mount>,
    cpu: Option<f64>,
    temperature: Option<f64>,
    interfaces: Vec<NetInterface>,
    radios: Vec<WifiRadio>,
    pending_changes: usize,
    rates: Vec<RatePoint>,
}

/// One throughput sample: down and up in bits per second.
#[derive(Clone, Copy)]
struct RatePoint {
    time: i64,
    down: f64,
    up: f64,
}

/// The live WAN graph and CPU counters per router, kept while the app runs (LiveStats).
#[derive(Default)]
struct Live {
    last_rx: i64,
    last_tx: i64,
    last_at: i64,
    last_device: String,
    cpu: Option<CpuTimes>,
    points: VecDeque<RatePoint>,
}

/// The slowly changing parts (OverviewSlow), with when they were read.
#[derive(Default, Clone)]
struct Slow {
    mounts: Option<(Vec<Mount>, i64)>,
    radios: Option<(Vec<WifiRadio>, i64)>,
    changes: Option<(usize, i64)>,
}

static LIVE: Mutex<Option<HashMap<String, Live>>> = Mutex::new(None);

fn with_live<R>(id: &str, f: impl FnOnce(&mut Live) -> R) -> R {
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new).entry(id.to_string()).or_default())
}

fn fresh<T: Clone>(e: &Option<(T, i64)>) -> Option<T> {
    e.as_ref().filter(|(_, at)| fmt::now_ms() - at < SLOW_MS).map(|(v, _)| v.clone())
}

async fn load(client: Ubus, slow: Arc<Mutex<Slow>>) -> Result<Snapshot, RouterError> {
    let id = client.router().id.clone();
    let can = |o: &str, m: &str| client.may(o, m);
    let cached = slow.lock().map(|s| s.clone()).unwrap_or_default();
    let info_f = async { if can("system", "info") { Some(client.system_info().await) } else { None } };
    let mounts_f = async {
        if !can("luci", "getMountPoints") {
            return vec![];
        }
        if let Some(m) = fresh(&cached.mounts) {
            return m;
        }
        match client.mount_points().await {
            Ok(m) => {
                if let Ok(mut s) = slow.lock() {
                    s.mounts = Some((m.clone(), fmt::now_ms()));
                }
                m
            }
            Err(_) => vec![],
        }
    };
    let cpu_f = client.cpu_times();
    let temp_f = client.temperature();
    let ifaces_f = async { if can("network.interface", "dump") { Some(client.interfaces().await) } else { None } };
    let radios_f = async {
        if !can("luci-rpc", "getWirelessDevices") {
            return vec![];
        }
        if let Some(r) = fresh(&cached.radios) {
            return r;
        }
        match client.wireless().await {
            Ok(r) => {
                if let Ok(mut s) = slow.lock() {
                    s.radios = Some((r.clone(), fmt::now_ms()));
                }
                r
            }
            Err(_) => vec![],
        }
    };
    let changes_f = async {
        if !can("uci", "changes") {
            return 0;
        }
        if let Some(c) = fresh(&cached.changes) {
            return c;
        }
        match client.uci_changes().await {
            Ok(c) => {
                let n = c.iter().map(|(_, n)| n).sum();
                if let Ok(mut s) = slow.lock() {
                    s.changes = Some((n, fmt::now_ms()));
                }
                n
            }
            Err(_) => 0,
        }
    };
    let (info, mounts, cpu_now, temperature, ifaces, radios, pending_changes) = futures_util::join!(info_f, mounts_f, cpu_f, temp_f, ifaces_f, radios_f, changes_f);
    let info = info.transpose()?;
    let interfaces = ifaces.transpose()?.unwrap_or_default();
    let cpu = with_live(&id, |l| {
        let f = crate::api::calls::cpu_fraction(l.cpu, cpu_now);
        if cpu_now.is_some() {
            l.cpu = cpu_now;
        }
        f
    });
    let mut rates: Vec<RatePoint> = with_live(&id, |l| l.points.iter().copied().collect());
    if let Some(w) = wan(&interfaces) {
        if can("network.device", "status") {
            let device = w.stats_device();
            if !device.is_empty() {
                if let Ok(st) = client.device_stats(&device).await {
                    let now = fmt::now_ms();
                    rates = with_live(&id, |l| {
                        if l.last_device != device {
                            l.points.clear();
                            l.last_rx = -1;
                        }
                        if l.last_rx >= 0 && now > l.last_at && st.rx_bytes >= l.last_rx && st.tx_bytes >= l.last_tx {
                            let secs = (now - l.last_at) as f64 / 1000.0;
                            l.points.push_back(RatePoint { time: now / 1000, down: (st.rx_bytes - l.last_rx) as f64 * 8.0 / secs, up: (st.tx_bytes - l.last_tx) as f64 * 8.0 / secs });
                            while l.points.len() > MAX_POINTS {
                                l.points.pop_front();
                            }
                        }
                        l.last_rx = st.rx_bytes;
                        l.last_tx = st.tx_bytes;
                        l.last_at = now;
                        l.last_device = device.clone();
                        l.points.iter().copied().collect()
                    });
                }
            }
        }
    }
    Ok(Snapshot { info, storage: storage(&mounts), cpu, temperature, interfaces, radios, pending_changes, rates })
}

/// Something on the Overview that needs a look.
enum Attention {
    WanDown,
    RadioOff(String, String),
    LowMemory(f64),
    StorageFull(f64),
    Updates(usize),
    PendingChanges(usize),
}

fn attention(s: &Snapshot, mem_warn: u32, storage_warn: u32, updates: Option<usize>) -> Vec<Attention> {
    let mut out = vec![];
    if wan(&s.interfaces).is_some_and(|w| !w.up) {
        out.push(Attention::WanDown);
    }
    for r in s.radios.iter().filter(|r| r.disabled || !r.up) {
        out.push(Attention::RadioOff(r.name.clone(), fmt::band(&r.band)));
    }
    if let Some(i) = &s.info {
        if i.mem_fraction() * 100.0 >= mem_warn as f64 {
            out.push(Attention::LowMemory(i.mem_fraction()));
        }
    }
    if let Some(m) = &s.storage {
        if m.fraction() * 100.0 >= storage_warn as f64 {
            out.push(Attention::StorageFull(m.fraction()));
        }
    }
    if let Some(n) = updates.filter(|n| *n > 0) {
        out.push(Attention::Updates(n));
    }
    if s.pending_changes > 0 {
        out.push(Attention::PendingChanges(s.pending_changes));
    }
    out
}

pub fn tab(win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    let head = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&head);
    body.append(&parts::connection_banner(win));
    let slow = Arc::new(Mutex::new(Slow::default()));
    let feed = {
        let (win, slow2) = (win.clone(), slow.clone());
        Feed::new(
            POLL_S,
            move |client| load(client, slow2.clone()),
            move |b, snap| {
                UPTIME.with(|u| u.set(snap.info.as_ref().map(|i| i.uptime)));
                show(&win, b, &snap);
            },
        )
        .below_banner()
        .keeps_content()
    };
    {
        let head = head.clone();
        feed.on_result(move |ok| {
            ONLINE.with(|o| o.set(Some(ok)));
            fill_header(&head);
        });
    }
    fill_header(&head);
    {
        let head = head.clone();
        session::watch_access(&head.clone(), move || fill_header(&head));
    }
    body.append(feed.widget());
    // The way to Clients and Network, with the device count every 15 seconds.
    let clients = Feed::new(
        15,
        |client| async move {
            let id = client.router().id.clone();
            let list = client.load_clients(&id, &HashMap::new()).await;
            Ok((list.iter().filter(|c| c.online()).count(), list.len()))
        },
        {
            let win = win.clone();
            move |b, (online, known)| summary_rows(&win, b, Some((online, known)))
        },
    )
    .below_banner();
    body.append(clients.widget());
    {
        let slow = slow.clone();
        let f2 = feed.clone();
        session::watch_active(&body, move || {
            if let Ok(mut s) = slow.lock() {
                *s = Slow::default();
            }
            f2.refresh();
        });
    }
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), {
        let (feed, clients, slow) = (feed.clone(), clients.clone(), slow.clone());
        move |_| {
            if let Ok(mut s) = slow.lock() {
                *s = Slow::default();
            }
            session::refresh_access(true);
            feed.refresh();
            clients.refresh();
        }
    });
    _header.pack_end(&refresh);
    outer.append(&widgets::scroll(&body));
    outer.upcast()
}

fn clear(b: &gtk::Box) {
    super::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

thread_local! {
    static UPTIME: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
    /// None: no answer and no error yet (as long as the keyring's question is up).
    static ONLINE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// "ROUTER · ONLINE", the hostname, and "openwrt 24.10.2 · up 3d 4h".
fn fill_header(head: &gtk::Box) {
    let uptime = UPTIME.with(|u| u.get());
    clear(head);
    let router = session::active();
    let access = session::access();
    let known = ONLINE.with(|o| o.get());
    let online = known == Some(true) && access.error.is_none();
    let asked = known.is_none() && access.error.is_none();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.set_margin_start(20);
    b.set_margin_end(20);
    b.set_margin_top(8);
    b.set_margin_bottom(8);
    let state = if online { t("Online") } else if asked { t("Connecting…") } else { t("Offline") };
    let label = widgets::label(&f("Router · {a0}", &[("a0", &state)]));
    if !online && !asked {
        label.add_css_class("error-text");
    }
    b.append(&label);
    let name = access.board.as_ref().map(|b| b.hostname.clone()).filter(|h| !h.is_empty()).or_else(|| router.as_ref().map(|r| r.display_name())).unwrap_or_default();
    b.append(&gtk::Label::builder().label(&name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(if widgets::large_text() { vec!["ov-display", "small"] } else { vec!["ov-display"] }).build());
    let version = access.board.as_ref().map(|b| b.version.clone()).filter(|v| !v.is_empty()).or_else(|| router.as_ref().map(|r| r.open_wrt_version.clone())).unwrap_or_default();
    let mut parts: Vec<String> = vec![];
    if !version.is_empty() {
        parts.push(f("OpenWrt {a0}", &[("a0", &version)]));
    }
    if let Some(u) = uptime {
        parts.push(f("up {a0}", &[("a0", &fmt::uptime(u))]));
    }
    let line = parts.join(" · ");
    let line = if crate::i18n::language() == "de" { line } else { line.to_lowercase() };
    b.append(&gtk::Label::builder().label(&line).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).css_classes(["mono", "muted"]).build());
    head.append(&b);
}

fn show(win: &Window, body: &gtk::Box, s: &Snapshot) {
    let p = prefs::load();
    let w = wan(&s.interfaces);
    let id = session::active().map(|r| r.id).unwrap_or_default();
    // The page is read again every 2 seconds. Building it all again each time (new widgets, new
    // pictures of the ring and its glow, a new graph) is what made watching it cost a fifth of a
    // processor with traffic flowing; the request and its parsing are a twentieth of that. So: the
    // throughput at the top is one widget that takes the new reading, and a card further down that
    // would show the same as it does now stays as it is.
    let hero = HERO.with(|h| h.borrow().clone()).filter(|(root, _)| body.first_child().is_some_and(|c| c == *root.upcast_ref::<gtk::Widget>()));
    let hero = match hero {
        Some(h) => h,
        None => {
            let h = throughput();
            body.prepend(&h.0);
            HERO.with(|x| x.replace(Some(h.clone())));
            h
        }
    };
    (hero.1)(&s.rates, w);
    let mut cards: Vec<gtk::Widget> = vec![
        stat_cards(s, p.mem_warn_percent, p.overlay_warn_percent).upcast(),
        attention_card(win, &attention(s, p.mem_warn_percent, p.overlay_warn_percent, crate::notify::update_count(&id))).upcast(),
        wan_card(win, w, wan6(&s.interfaces)),
    ];
    if !s.radios.is_empty() {
        cards.push(radios_card(win, &s.radios).upcast());
    }
    cards.push(router_card(s).upcast());
    let mut after: gtk::Widget = hero.0.clone().upcast();
    let mut old = after.next_sibling();
    for new in cards {
        let next = old.as_ref().and_then(|o| o.next_sibling());
        match old.take() {
            Some(o) if parts::fingerprint(&o) == parts::fingerprint(&new) => after = o,
            o => {
                if let Some(o) = o {
                    body.remove(&o);
                }
                body.insert_child_after(&new, Some(&after));
                after = new;
            }
        }
        old = next;
    }
    while let Some(o) = old {
        old = o.next_sibling();
        body.remove(&o);
    }
}

/// Takes a new reading into the throughput section.
type SetRates = std::rc::Rc<dyn Fn(&[RatePoint], Option<&NetInterface>)>;

thread_local! {
    /// The throughput section on the page, and how to give it a new reading.
    static HERO: std::cell::RefCell<Option<(gtk::Box, SetRates)>> = const { std::cell::RefCell::new(None) };
}

/// The WAN download speed in a ring, lit for its share of the fastest moment shown, and the graph.
/// Built once; the function that comes with it shows a new reading in the same widgets.
fn throughput() -> (gtk::Box, SetRates) {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 10);
    col.set_margin_start(20);
    col.set_margin_end(20);
    col.set_margin_top(6);
    col.set_margin_bottom(6);
    // PulseRingHero: the download speed big inside one glowing ring, "Up …" and the interface under it.
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 0);
    hero.add_css_class("ring-hero");
    let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inside.set_halign(gtk::Align::Center);
    inside.set_valign(gtk::Align::Center);
    let vrow = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    vrow.set_halign(gtk::Align::Center);
    let big = gtk::Label::builder().css_classes(["ring-number"]).build();
    vrow.append(&big);
    let unit_label = gtk::Label::builder().valign(gtk::Align::End).css_classes(["ring-unit"]).build();
    vrow.append(&unit_label);
    inside.append(&vrow);
    inside.append(&gtk::Label::builder().label(t("rate|Down")).justify(gtk::Justification::Center).wrap(true).max_width_chars(14).css_classes(["ring-label"]).build());
    let o = gtk::Overlay::new();
    let (ring, set_fraction) = ring();
    frame_stats(&ring);
    o.set_child(Some(&ring));
    o.add_overlay(&inside);
    o.set_halign(gtk::Align::Center);
    hero.append(&o);
    let up_label = gtk::Label::builder().justify(gtk::Justification::Center).wrap(true).css_classes(["ring-line"]).build();
    hero.append(&up_label);
    let sub_label = gtk::Label::builder().justify(gtk::Justification::Center).wrap(true).css_classes(["muted"]).build();
    hero.append(&sub_label);
    col.append(&hero);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("ctrl-card");
    card.set_visible(false);
    col.append(&card);
    let set = move |points: &[RatePoint], w: Option<&NetInterface>| {
        let last = points.last().copied();
        let peak = points.iter().map(|p| p.down).fold(0.0, f64::max);
        set_fraction(match last {
            Some(l) if peak > 0.0 => l.down / peak,
            _ => 0.0,
        });
        let down = last.map(|l| fmt::rate(l.down)).unwrap_or_else(|| "—".into());
        let (value, unit) = down.rsplit_once(' ').map(|(v, u)| (v.to_string(), u.to_string())).unwrap_or((down.clone(), String::new()));
        // The number shrinks to fit inside the ring when it is long (TextAutoSize, 26 to 56 in steps of 2):
        // about 164 wide inside the stroke, less what the unit takes.
        // With a large text size the unit goes under the number when both don't fit next to each other.
        let unit_w = if unit.is_empty() { 0.0 } else { unit.chars().count() as f64 * 14.5 * widgets::text_scale() + 6.0 };
        let each = value.chars().count().max(1) as f64 * 0.55;
        let beside = (164.0 - unit_w) / each >= 26.0;
        vrow.set_orientation(if beside { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical });
        let fit = if beside { (164.0 - unit_w) / each } else { 100.0 / each };
        let size = ((fit / 2.0).floor() * 2.0).clamp(26.0, 56.0);
        let attrs = gtk::pango::AttrList::new();
        attrs.insert(gtk::pango::AttrSize::new_size_absolute((size * gtk::pango::SCALE as f64) as i32));
        big.set_attributes(Some(&attrs));
        set_text(&big, &value);
        set_text(&unit_label, &if beside { format!(" {unit}") } else { unit.clone() });
        unit_label.set_visible(!unit.is_empty());
        let up = last.map(|l| fmt::rate(l.up)).unwrap_or_else(|| "—".into());
        set_text(&up_label, &format!("{} {}", t("rate|Up"), up));
        let sub = [Some(t("WAN throughput").to_string()), w.map(|w| w.stats_device()).filter(|d| !d.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(", ");
        set_text(&sub_label, &sub);
        while let Some(c) = card.first_child() {
            card.remove(&c);
            crate::ui::release::removed(&c);
        }
        card.set_visible(points.len() >= 2);
        if points.len() >= 2 && !test_off("chart") {
            card.append(&parts::line_chart(
                points.iter().map(|p| p.time).collect(),
                vec![Series { label: t("rate|Down").into(), values: points.iter().map(|p| Some(p.down)).collect() }, Series { label: t("rate|Up").into(), values: points.iter().map(|p| Some(p.up)).collect() }],
                fmt::rate,
                None,
            ));
        }
    };
    (col, std::rc::Rc::new(set))
}

/// Test builds: WRTCTRL_OFF=chart,sweep,... leaves a part of the Overview out, to see what it costs.
fn test_off(what: &str) -> bool {
    crate::test_env("WRTCTRL_OFF").is_ok_and(|v| v.split(',').any(|x| x == what))
}

/// Test builds with WRTCTRL_FRAMESTAT: every 4 s, how many frames the window painted and how long
/// the window's thread worked on them (from the start of a frame to the end of its painting).
fn frame_stats(w: &impl IsA<gtk::Widget>) {
    if crate::test_env("WRTCTRL_FRAMESTAT").is_err() {
        return;
    }
    w.connect_map(|w| {
        let Some(clock) = w.frame_clock() else { return };
        let begun = std::rc::Rc::new(std::cell::Cell::new(None::<std::time::Instant>));
        let sum = std::rc::Rc::new(std::cell::Cell::new((0u32, 0.0f64, 0.0f64)));
        let b = begun.clone();
        clock.connect_before_paint(move |_| b.set(Some(std::time::Instant::now())));
        let (b, s2) = (begun.clone(), sum.clone());
        clock.connect_after_paint(move |_| {
            if let Some(t) = b.take() {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let (n, total, worst) = s2.get();
                s2.set((n + 1, total + ms, worst.max(ms)));
            }
        });
        gtk::glib::timeout_add_local(std::time::Duration::from_secs(4), move || {
            let (n, total, worst) = sum.replace((0, 0.0, 0.0));
            eprintln!("TEST framestat: {n} frames in 4 s, {:.0} ms in all, {:.1} ms each, worst {:.1} ms", total, if n > 0 { total / n as f64 } else { 0.0 }, worst);
            gtk::glib::ControlFlow::Continue
        });
    });
}

/// A label is only touched when it says something else (setting the same text still asks for a new
/// layout).
fn set_text(l: &gtk::Label, text: &str) {
    if l.label() != text {
        l.set_label(text);
    }
}

thread_local! {
    /// When the ring last moved a step (monotonic µs), and the count of those steps.
    static RING_TICK: std::cell::Cell<(i64, u64)> = const { std::cell::Cell::new((0, 0)) };
    /// The least time between two pictures of a moving ring (WRTCTRL_RING_FPS in test builds).
    static RING_GAP: f64 = crate::test_env("WRTCTRL_RING_FPS").ok().and_then(|v| v.parse::<f64>().ok()).filter(|f| *f > 0.0).map_or(RING_PICTURE_GAP, |f| 1.0 / f).max(0.005);
    /// The smallest change that sweeps (WRTCTRL_RING_SWEEP in test builds).
    static RING_SWEEP_FROM: f64 = crate::test_env("WRTCTRL_RING_SWEEP").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.2);
    static RING: std::cell::RefCell<gtk::glib::WeakRef<crate::ui::ring::Ring>> = std::cell::RefCell::new(gtk::glib::WeakRef::new());
}

/// When the ring last moved a step and which step that was: the floating tab bar uses it to tell
/// the ring's pictures from a real change of the page (blurbar's set_elsewhere).
pub fn last_ring_step() -> (i64, u64) {
    RING_TICK.with(|t| t.get())
}

/// Whether the ring is under `bar` or within its blur's reach (the page is scrolled that far).
pub fn ring_under(bar: &impl IsA<gtk::Widget>) -> bool {
    let bar = bar.as_ref();
    let (bw, bh) = (bar.width() as f32, bar.height() as f32);
    RING.with(|r| r.borrow().upgrade()).filter(|a| a.is_mapped()).is_some_and(|a| a.compute_bounds(bar).is_some_and(|r| r.x() < bw + 120.0 && r.x() + r.width() > -120.0 && r.y() < bh + 120.0 && r.y() + r.height() > -120.0))
}

/// How long a sweep takes. Half a second (the Android ring takes 0.9 s): every picture of it is a
/// frame of the whole window, about 14 ms of processor time on this phone at its idle clock
/// whatever the ring itself costs, so a sweep is ten pictures, not eighteen.
const RING_SWEEP_SECONDS: f64 = 0.5;

/// Seconds between two pictures of a moving ring: 20 a second. A picture of the ring itself costs
/// next to nothing now (ring.rs), but every picture is a frame of the window, and a frame of
/// the window costs this phone's processor far more than the ring in it.
const RING_PICTURE_GAP: f64 = 1.0 / 20.0;

/// CtrlHeroRing: one ring showing a fraction in the accent, a sweep from the accent to a lighter tint
/// and back, over a soft glow. 236 by 236 with an 18 wide stroke, moving to a new value in half a second.
/// Built once; the function that comes with it moves the ring to a new fraction. The ring is drawn
/// by the graphics processor alone (ring.rs).
fn ring() -> (gtk::Widget, impl Fn(f64)) {
    let area = crate::ui::ring::Ring::new();
    RING.with(|r| r.replace(area.downgrade()));
    let run = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let set = {
        let area = area.clone();
        move |fraction: f64| {
            let (from, target) = (area.fraction(), fraction.clamp(0.0, 1.0));
            if (target - from).abs() <= f64::EPSILON {
                return;
            }
            run.set(run.get().wrapping_add(1));
            let (mine, run) = (run.get(), run.clone());
            // Only a big change (a download starting or ending: a fifth of the ring or more) sweeps
            // there; the small ups and downs of every reading are shown at once. A picture of the
            // ring is cheap now (ring.rs), but every picture is still a frame of the whole window.
            if !area.is_mapped() || !area.settings().is_gtk_enable_animations() || (target - from).abs() < RING_SWEEP_FROM.with(|f| *f) || test_off("sweep") {
                area.set_fraction(target);
                return;
            }
            let begin = std::time::Instant::now();
            let first = std::cell::Cell::new(true);
            let weak = area.downgrade();
            // A timer, not a tick callback: with a tick callback the window's frame clock runs at the
            // screen's full rate (120 times a second) for as long as the sweep lasts, and each of those
            // rounds costs the window's thread time even when nothing is drawn (measured: 74 to 135
            // rounds in 4 s for 54 pictures).
            gtk::glib::timeout_add_local(std::time::Duration::from_secs_f64(RING_GAP.with(|g| *g)), move || {
                let Some(a) = weak.upgrade() else { return gtk::glib::ControlFlow::Break };
                // A newer reading took over.
                if run.get() != mine {
                    return gtk::glib::ControlFlow::Break;
                }
                // From its second picture on, a move of the ring is a change "elsewhere" for the floating
                // tab bar (the first one comes with the new reading, which changes more than the ring).
                if !first.replace(false) {
                    RING_TICK.with(|t| t.set((gtk::glib::monotonic_time(), t.get().1 + 1)));
                }
                let p = if a.is_mapped() { (begin.elapsed().as_secs_f64() / RING_SWEEP_SECONDS).min(1.0) } else { 1.0 };
                let eased = 1.0 - (1.0 - p).powi(3);
                a.set_fraction(from + (target - from) * eased);
                if p >= 1.0 { gtk::glib::ControlFlow::Break } else { gtk::glib::ControlFlow::Continue }
            });
        }
    };
    (area.upcast(), set)
}

fn stat_card(label: &str, value: &str, detail: Option<String>, fraction: Option<f64>, warn: Option<u32>) -> gtk::Box {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 8);
    c.add_css_class("ctrl-card");
    c.set_hexpand(true);
    c.append(&widgets::label(label));
    // (Smaller when a large text size leaves too little room for three cards.)
    let v = gtk::Label::builder().label(value).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["stat-value"]).build();
    let size = (26.0 * widgets::text_scale()).min(64.0 / (value.chars().count().max(1) as f64 * 0.6));
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrSize::new_size_absolute((size * gtk::pango::SCALE as f64) as i32));
    v.set_attributes(Some(&attrs));
    if let Some(wp) = warn {
        match parts::usage_class(fraction, wp) {
            "error" => v.add_css_class("error-text"),
            "warning" => v.add_css_class("warning-text"),
            _ => {}
        }
    }
    c.append(&v);
    c.append(&parts::usage_bar(fraction, warn.unwrap_or(101)));
    if let Some(d) = detail {
        c.append(&gtk::Label::builder().label(&d).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).css_classes(["mono", "muted", "caption"]).build());
    }
    c
}

fn stat_cards(s: &Snapshot, mem_warn: u32, storage_warn: u32) -> gtk::Box {
    // (Under each other when the text is so large that three don't fit beside each other.)
    let large = widgets::large_text();
    let row = gtk::Box::new(if large { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 10);
    row.set_homogeneous(!large);
    row.set_margin_start(20);
    row.set_margin_end(20);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    let pct = |f: f64| format!("{}%", fmt::percent(f));
    row.append(&stat_card(t("CPU"), &s.cpu.map(pct).unwrap_or_else(|| "—".into()), s.info.as_ref().filter(|i| !i.load.is_empty()).map(|i| i.load.iter().map(|l| fmt::two(*l)).collect::<Vec<_>>().join(" ")), s.cpu, None));
    row.append(&stat_card(
        t("tile|Memory"),
        &s.info.as_ref().map(|i| pct(i.mem_fraction())).unwrap_or_else(|| "—".into()),
        s.info.as_ref().map(|i| format!("{} / {}", fmt::bytes(i.mem_used()), fmt::bytes(i.mem_total))),
        s.info.as_ref().map(|i| i.mem_fraction()),
        Some(mem_warn),
    ));
    row.append(&stat_card(
        t("tile|Storage"),
        &s.storage.as_ref().map(|m| pct(m.fraction())).unwrap_or_else(|| "—".into()),
        s.storage.as_ref().map(|m| format!("{} / {}", fmt::bytes(m.used()), fmt::bytes(m.size))),
        s.storage.as_ref().map(|m| m.fraction()),
        Some(storage_warn),
    ));
    row
}

fn attention_card(win: &Window, items: &[Attention]) -> gtk::Box {
    let c = parts::card();
    c.append(&widgets::label(t("Needs a look")));
    if items.is_empty() {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let i = gtk::Image::from_icon_name("object-select-symbolic");
        i.add_css_class("ok-text");
        r.append(&i);
        r.append(&gtk::Label::builder().label(t("Nothing needs a look.")).xalign(0.0).wrap(true).build());
        c.append(&r);
    }
    for a in items {
        let (icon, text, critical, target) = match a {
            Attention::WanDown => ("network-offline-symbolic", t("The WAN is down: no internet connection.").to_string(), true, Some("interfaces")),
            Attention::RadioOff(name, band) => ("network-wireless-offline-symbolic", f("Wi-Fi radio {a0} ({a1}) is off.", &[("a0", name), ("a1", band)]), false, Some("wifi")),
            Attention::LowMemory(fr) => ("dialog-warning-symbolic", f("Memory is {a0}% used.", &[("a0", &fmt::percent(*fr))]), *fr > 0.95, None),
            Attention::StorageFull(fr) => ("drive-harddisk-symbolic", f("Storage (overlay) is {a0}% used.", &[("a0", &fmt::percent(*fr))]), *fr > 0.95, None),
            Attention::Updates(n) => ("software-update-available-symbolic", f("{a0} package updates are available.", &[("a0", n)]), false, Some("packages")),
            Attention::PendingChanges(n) => ("document-edit-symbolic", f("{a0} unapplied changes from an earlier change that didn’t finish.", &[("a0", n)]), false, None),
        };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let i = gtk::Image::from_icon_name(icon);
        i.add_css_class(if critical { "error-text" } else { "warning-text" });
        row.append(&i);
        row.append(&gtk::Label::builder().label(&text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).hexpand(true).build());
        match target {
            Some(tg) => {
                let b = gtk::Button::builder().child(&row).css_classes(["flat"]).build();
                let w = win.clone();
                b.connect_clicked(move |_| crate::ui::open_target(&w, tg));
                c.append(&b);
            }
            None => c.append(&row),
        }
    }
    c
}

fn clickable(win: &Window, child: &gtk::Box, target: &'static str) -> gtk::Button {
    let b = gtk::Button::builder().child(child).css_classes(["flat", "ctrl-card", "card-margin"]).build();
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::open_target(&w, target));
    b
}

fn ipv6_summary(w: &NetInterface, w6: Option<&NetInterface>) -> String {
    let mut addr: Vec<String> = w6.map(|x| x.ipv6.iter().map(|a| a.to_string()).collect()).unwrap_or_default();
    addr.extend(w.ipv6.iter().map(|a| a.to_string()));
    let prefix: Vec<String> = w6.map(|x| x.ipv6_prefixes.iter().map(|a| a.to_string()).collect()).unwrap_or_default();
    match w6 {
        Some(x) if x.up && !addr.is_empty() => addr[0].clone(),
        Some(x) if x.up => t("up, no address yet").into(),
        Some(_) => t("down").into(),
        None if !addr.is_empty() => addr[0].clone(),
        None if !prefix.is_empty() => prefix[0].clone(),
        None => t("none").into(),
    }
}

fn wan_card(win: &Window, w: Option<&NetInterface>, w6: Option<&NetInterface>) -> gtk::Widget {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let l = widgets::label(t("WAN"));
    l.set_hexpand(true);
    head.append(&l);
    if let Some(w) = w {
        head.append(&gtk::Label::builder().label((if w.up { t("Up") } else { t("Down") }).to_uppercase()).css_classes(["status-text", if w.up { "accent-text" } else { "error-text" }]).build());
    }
    c.append(&head);
    let Some(w) = w else {
        c.append(&gtk::Label::builder().label(t("No WAN interface found.")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["muted"]).build());
        c.add_css_class("ctrl-card");
        c.add_css_class("card-margin");
        return c.upcast();
    };
    c.append(&gtk::Label::builder().label(w.ipv4.first().map(|a| a.address.clone()).unwrap_or_else(|| "—".into())).xalign(0.0).css_classes(["ov-readout"]).selectable(true).build());
    let dash = |s: String| if s.is_empty() { "—".to_string() } else { s };
    let mut lines = vec![f("{a0} on {a1}", &[("a0", &dash(w.proto.clone())), ("a1", &dash(w.stats_device()))])];
    if w.up {
        lines.push(f("up {a0}", &[("a0", &fmt::uptime(w.uptime))]));
    }
    if let Some(g) = w.gateway() {
        lines.push(f("gateway {a0}", &[("a0", &g)]));
    }
    if !w.dns.is_empty() {
        lines.push(f("dns {a0}", &[("a0", &w.dns.join(", "))]));
    }
    lines.push(f("ipv6 {a0}", &[("a0", &ipv6_summary(w, w6))]));
    c.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "muted"]).build());
    if !w.errors.is_empty() {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let i = gtk::Image::from_icon_name("dialog-error-symbolic");
        i.add_css_class("error-text");
        r.append(&i);
        r.append(&gtk::Label::builder().label(w.errors.join(", ")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["error-text", "caption"]).build());
        c.append(&r);
    }
    clickable(win, &c, "interfaces").upcast()
}

fn radios_card(win: &Window, radios: &[WifiRadio]) -> gtk::Button {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 10);
    c.append(&widgets::label(t("Wi-Fi radios")));
    for r in radios {
        let on = r.up && !r.disabled;
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let band = fmt::band(&r.band);
        col.append(&gtk::Label::builder().label(if band.is_empty() { r.name.clone() } else { band }).xalign(0.0).css_classes(["heading"]).build());
        let mut d = vec![];
        if !r.channel.is_empty() {
            d.push(f("ch {a0}", &[("a0", &r.channel)]));
        }
        if !r.htmode.is_empty() {
            d.push(r.htmode.clone());
        }
        if !r.txpower.is_empty() {
            d.push(f("{a0} dBm", &[("a0", &r.txpower)]));
        }
        d.push(f("{a0} networks", &[("a0", &r.ifaces.iter().filter(|i| !i.disabled).count())]));
        col.append(&gtk::Label::builder().label(d.join(" · ")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "muted", "caption"]).build());
        row.append(&col);
        row.append(&gtk::Label::builder().label((if on { t("On") } else { t("Off") }).to_uppercase()).valign(gtk::Align::Center).css_classes(["status-text", if on { "accent-text" } else { "muted" }]).build());
        c.append(&row);
    }
    clickable(win, &c, "wifi")
}

fn router_card(s: &Snapshot) -> gtk::Box {
    let access = session::access();
    let router = session::active();
    let c = parts::card();
    c.append(&widgets::label(t("Router")));
    let board = access.board.clone().unwrap_or_default();
    let model = if board.model.is_empty() { router.map(|r| r.model).unwrap_or_default() } else { board.model.clone() };
    let mut lines = vec![];
    if !model.is_empty() {
        lines.push(model);
    }
    if !board.target.is_empty() {
        lines.push(f("target {a0}", &[("a0", &board.target)]));
    }
    if !board.kernel.is_empty() {
        lines.push(f("kernel {a0}", &[("a0", &board.kernel)]));
    }
    if let Some(i) = s.info.as_ref().filter(|i| i.load.len() >= 3) {
        lines.push(f("load {a0}", &[("a0", &i.load.iter().map(|l| fmt::two(*l)).collect::<Vec<_>>().join("  "))]));
    }
    if let Some(tc) = s.temperature {
        lines.push(f("temperature {a0} °C", &[("a0", &format!("{tc:.0}"))]));
    }
    if let Some(i) = s.info.as_ref().filter(|i| i.swap_total > 0) {
        lines.push(f("swap {a0} / {a1}", &[("a0", &fmt::bytes(i.swap_total - i.swap_free)), ("a1", &fmt::bytes(i.swap_total))]));
    }
    c.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "muted"]).selectable(true).build());
    c
}

fn summary_rows(win: &Window, b: &gtk::Box, clients: Option<(usize, usize)>) {
    let row = |title: &str, value: String, target: &'static str| {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        r.append(&gtk::Label::builder().label(title).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
        r.append(&gtk::Label::builder().label(value.to_uppercase()).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["status-text", "muted"]).build());
        r.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        let btn = gtk::Button::builder().child(&r).css_classes(["flat", "ov-guests-button"]).build();
        let w = win.clone();
        btn.connect_clicked(move |_| w.select_tab(target));
        btn
    };
    let value = match clients {
        Some((online, known)) => f("{a0} online · {a1} known", &[("a0", &online), ("a1", &known)]),
        None => "…".into(),
    };
    b.append(&row(t("Clients"), value, "clients"));
    b.append(&row(t("Network"), t("Wi-Fi, DHCP, forwards").into(), "network"));
}
