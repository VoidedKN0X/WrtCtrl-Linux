// SPDX-License-Identifier: GPL-3.0-only
//! Saved OpenWrt routers (Router.kt, RouterStore.kt, CleartextPolicy.kt). The list is a JSON file in
//! ~/.config/wrtctrl. Router settings are plain; every secret (the password and the ubus session) is
//! AES-GCM encrypted with the credentials key from the keyring, and with the app lock on (and
//! "Background checks while locked" off) also sealed with the lock's vault key first. While locked,
//! sealed secrets read as empty.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};
use crate::data::keys::{self, KeyErr};
use crate::data::{lock, prefs};
use crate::i18n::t;

/// A saved OpenWrt router (the main router, or a dumb access point). Secrets are never part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Router {
    pub id: String,
    /// What the user calls it; defaults to the router's hostname.
    pub name: String,
    /// Base address without a path, e.g. http://192.168.1.1. The ubus API is at <url>/ubus.
    pub url: String,
    /// The rpcd login (a dedicated least-privilege user, or root).
    pub username: String,
    /// SHA-256 (hex, lower case) of the pinned self-signed certificate; "" when trusted normally.
    pub cert_pin: String,
    /// Hide and refuse every action that changes something on this router.
    pub read_only: bool,
    /// The router's hostname (system.board), typed to confirm a reboot.
    pub hostname: String,
    /// Last seen board model, e.g. "GL.iNet GL-MT6000".
    pub model: String,
    /// Last seen OpenWrt release, e.g. "24.10.2".
    pub open_wrt_version: String,
}

impl Router {
    pub fn host(&self) -> String {
        url::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_else(|| self.url.clone())
    }
    /// Plain HTTP: the login and everything else travel unencrypted.
    pub fn is_plain_http(&self) -> bool {
        self.url.to_lowercase().starts_with("http://")
    }
    /// First letter shown in the profile picture.
    pub fn initial(&self) -> String {
        self.display_name().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() { self.host() } else { self.name.clone() }
    }
}

/// Secrets for one router, held in memory only while needed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    pub password: String,
    /// The ubus_rpc_session ID from session.login.
    pub session: String,
    /// When the session was issued (Unix ms).
    pub session_issued_at: i64,
    /// The session timeout rpcd reported, in seconds.
    pub session_timeout: i64,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(redacted)")
    }
}

pub mod address {
    /// What the user typed → a base URL (RouterAddress.normalize). No scheme means http:// on port 80,
    /// because OpenWrt's web server serves LuCI and /ubus over plain HTTP unless HTTPS was set up (the
    /// app still asks before the first unencrypted connection). An explicit https:// address without a
    /// port uses 443. Paths are dropped. None for anything that isn't a usable address.
    pub fn normalize(input: &str) -> Option<String> {
        let text = input.trim().trim_end_matches('/');
        if text.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        let https = lower.starts_with("https://");
        let has_scheme = https || lower.starts_with("http://");
        if !has_scheme && text.contains("://") {
            return None;
        }
        let with_scheme = if has_scheme { text.to_string() } else { format!("http://{text}") };
        let parsed = url::Url::parse(&with_scheme).ok()?;
        let host = parsed.host_str()?.to_string();
        if host.is_empty() || host.contains(' ') {
            return None;
        }
        let scheme = if https { "https" } else { "http" };
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        Some(format!("{scheme}://{host}{port}"))
    }

    pub fn is_https(base: &str) -> bool {
        base.to_lowercase().starts_with("https://")
    }

    /// "host:port" of a base URL, for the plain-HTTP allow list.
    pub fn origin(base: &str) -> Option<String> {
        let u = url::Url::parse(base).ok()?;
        Some(format!("{}:{}", u.host_str()?.to_lowercase(), u.port_or_known_default()?))
    }
}

// ---------------------------------------------------------------- plain HTTP (CleartextPolicy.kt)

/// Origins accepted in the setup screen after the "unencrypted connection" warning, not saved (yet).
static PENDING_HTTP: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// The user accepted plain HTTP for `base` in the setup screen. No-op for https addresses.
pub fn allow_http(base: &str) {
    if address::is_https(base) {
        return;
    }
    if let (Some(o), Ok(mut p)) = (address::origin(base), PENDING_HTTP.lock()) {
        p.get_or_insert_with(HashSet::new).insert(o);
    }
}

/// Forgets what was accepted in the setup screen (saved routers stay allowed).
pub fn clear_pending_http() {
    if let Ok(mut p) = PENDING_HTTP.lock() {
        *p = None;
    }
}

/// Whether a request to `base` may go out: HTTPS always, plain HTTP only to a saved http:// router or
/// one accepted in the setup screen. Checked before every request, from any thread.
pub fn http_allowed(base: &str) -> bool {
    if address::is_https(base) {
        return true;
    }
    let Some(o) = address::origin(base) else { return false };
    if PENDING_HTTP.lock().ok().and_then(|p| p.as_ref().map(|s| s.contains(&o))).unwrap_or(false) {
        return true;
    }
    current().iter().any(|r| r.is_plain_http() && address::origin(&r.url).as_deref() == Some(o.as_str()))
}

// ---------------------------------------------------------------- storage

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "camelCase")]
struct StoredSecrets {
    password: String,
    session: String,
    session_at: i64,
    session_timeout: i64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct File {
    routers: Vec<Router>,
    secrets: BTreeMap<String, StoredSecrets>,
}

static FILE_LOCK: Mutex<()> = Mutex::new(());
/// Routers in read-only mode right now, for the API client on any thread.
static READ_ONLY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    prefs::dir().join("routers.json")
}

fn read_file() -> File {
    let (mut f, state) = intact::load_checked::<File>(&path());
    if state.suspect() {
        // What can't be read may have said "read-only": so that is what they are now. One without its address is
        // of no use.
        f.routers.retain(|x| !x.id.is_empty() && !x.url.is_empty());
        for x in &mut f.routers {
            x.read_only = true;
        }
    }
    if state == State::Damaged {
        // (A copy of the file as it was is kept, intact.rs.)
        let _ = write_file(&f);
    }
    f
}

fn write_file(f: &File) -> anyhow::Result<()> {
    intact::write(&path(), &serde_json::to_vec_pretty(f)?)?;
    sync_read_only(&f.routers);
    Ok(())
}

fn sync_read_only(list: &[Router]) {
    if let Ok(mut r) = READ_ONLY.lock() {
        *r = Some(list.iter().filter(|s| s.read_only).map(|s| s.id.clone()).collect());
    }
}

/// Whether `id` is in read-only mode now (any thread). Read on every request, so switching read-only
/// on also stops clients a screen is still holding.
pub fn is_read_only(id: &str) -> bool {
    {
        if let Ok(r) = READ_ONLY.lock() {
            if let Some(set) = r.as_ref() {
                return set.contains(id);
            }
        }
    }
    let f = read_file();
    sync_read_only(&f.routers);
    f.routers.iter().any(|s| s.id == id && s.read_only)
}

/// Whether secrets are sealed with the app lock when saved: lock on, background checks off. (Whoever writes them goes
/// by [seal_now].)
pub fn seal_policy() -> bool {
    lock::enabled() && !prefs::read().background_checks
}

/// The app lock is being turned off: nothing may be sealed with it any more, as its key goes in a moment.
static LEAVING: AtomicBool = AtomicBool::new(false);

/// [LEAVING] for as long as this lives.
struct Leaving;

impl Leaving {
    fn new() -> Leaving {
        LEAVING.store(true, SeqCst);
        Leaving
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        LEAVING.store(false, SeqCst);
    }
}

/// Whether secrets written now are sealed. Asked under [FILE_LOCK], or it can be out of date when they are written.
fn seal_now() -> bool {
    !LEAVING.load(SeqCst) && seal_policy()
}

fn enc(plain: &str, seal: bool) -> anyhow::Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let inner = if seal { lock::seal(plain).ok_or_else(|| anyhow::Error::new(Locked))? } else { plain.to_string() };
    keys::encrypt_secret(&inner)
}

/// The secret, or an error when the keyring can't open it now. Sealed and locked reads as "".
fn dec(stored: &str) -> Result<String, KeyErr> {
    let inner = keys::decrypt_secret(stored)?;
    Ok(if lock::is_sealed(&inner) { lock::open(&inner).unwrap_or_default() } else { inner })
}

fn fields(s: &StoredSecrets) -> [&String; 2] {
    [&s.password, &s.session]
}

/// Whether every stored secret is already sealed (or not) as `seal` says. Unknown (keyring
/// unavailable) counts as not, so [reseal] tries and fails without writing anything.
fn sealed_as(s: &StoredSecrets, seal: bool) -> bool {
    fields(s).iter().filter(|e| !e.is_empty()).all(|e| keys::decrypt_secret(e).map(|i| lock::is_sealed(&i) == seal).unwrap_or(false))
}

fn has_sealed(f: &File) -> bool {
    f.secrets.values().any(|s| fields(s).iter().any(|e| !e.is_empty() && keys::decrypt_secret(e).map(|i| lock::is_sealed(&i)).unwrap_or(false)))
}

fn encode_secrets(s: &Secrets, seal: bool) -> anyhow::Result<StoredSecrets> {
    Ok(StoredSecrets { password: enc(&s.password, seal)?, session: enc(&s.session, seal)?, session_at: s.session_issued_at, session_timeout: s.session_timeout })
}

/// Saving was refused because the logins are sealed and WrtCtrl is locked.
#[derive(Debug)]
pub struct Locked;
impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t("WrtCtrl is locked. Unlock it and try again."))
    }
}
impl std::error::Error for Locked {}

thread_local! {
    static LIST: RefCell<Option<Vec<Router>>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// Reads the stored list directly (any thread).
pub fn current() -> Vec<Router> {
    let f = read_file();
    sync_read_only(&f.routers);
    f.routers
}

/// Every saved router, in the order they were added (main thread, cached).
pub fn all() -> Vec<Router> {
    if let Some(l) = LIST.try_with(|l| l.borrow().clone()).ok().flatten() {
        return l;
    }
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l.clone())));
    l
}

pub fn by_id(id: &str) -> Option<Router> {
    all().into_iter().find(|s| s.id == id)
}

/// The decrypted secrets of `id` (any thread). Empty fields while sealed and locked; an error when
/// the keyring can't open them right now.
pub fn secrets(id: &str) -> Result<Secrets, KeyErr> {
    let f = read_file();
    let Some(s) = f.secrets.get(id) else { return Ok(Secrets::default()) };
    Ok(Secrets { password: dec(&s.password)?, session: dec(&s.session)?, session_issued_at: s.session_at, session_timeout: s.session_timeout })
}

/// Whether any saved login is sealed with the app lock (so it can't be read while locked).
pub fn any_sealed() -> bool {
    has_sealed(&read_file())
}

/// Reads the routers again and tells every screen.
pub fn reload() {
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l)));
    notify();
}

fn notify() {
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f();
    }
}

/// Calls `f` whenever the router list changes, while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f) as std::rc::Rc<dyn Fn()>))));
}

fn after_change() {
    crate::api::forget_clients();
    if gtk::glib::MainContext::default().is_owner() {
        reload();
    }
}

/// Adds `router` (a new id when empty) or replaces the one with the same id, with its secrets. Returns it.
pub fn add(mut router: Router, secrets: &Secrets) -> anyhow::Result<Router> {
    if router.id.is_empty() {
        router.id = uuid::Uuid::new_v4().to_string();
    }
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let seal = seal_now();
        if seal && !lock::is_open() {
            return Err(Locked.into());
        }
        f.secrets.insert(router.id.clone(), encode_secrets(secrets, seal)?);
        match f.routers.iter().position(|s| s.id == router.id) {
            Some(i) => f.routers[i] = router.clone(),
            None => f.routers.push(router.clone()),
        }
        write_file(&f)?;
    }
    crate::refused::forget(&router.id);
    after_change();
    Ok(router)
}

/// Adds routers from a settings file, without a password or a trusted certificate.
pub fn add_without_secrets(list: Vec<Router>) -> anyhow::Result<usize> {
    let n = list.len();
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        for mut r in list {
            if r.id.is_empty() {
                r.id = uuid::Uuid::new_v4().to_string();
            }
            f.routers.push(r);
        }
        write_file(&f)?;
    }
    after_change();
    Ok(n)
}

/// Changes one router's settings (not its secrets).
pub fn update(id: &str, change: impl FnOnce(&mut Router)) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let Some(s) = f.routers.iter_mut().find(|s| s.id == id) else { return Ok(()) };
        let before = s.clone();
        change(s);
        if *s == before {
            return Ok(());
        }
        write_file(&f)?;
    }
    after_change();
    Ok(())
}

/// The saved login of `id` as refused.rs knows it: where it goes, and the password as it stands encrypted in the file.
pub fn login_mark(id: &str) -> Option<String> {
    let f = read_file();
    let r = f.routers.iter().find(|r| r.id == id)?;
    Some(format!("{}\n{}\n{}", r.url, r.username, f.secrets.get(id).filter(|s| !s.password.is_empty())?.password))
}

/// Whether [router], signed in to with [used], is still in [list] like that. The answer to a sign-in may come after
/// the router was removed, or got another address, name or password ([saved]): then it isn't this router's any more.
fn still_the_login(list: &[Router], saved: Option<&str>, router: &Router, used: &str) -> bool {
    saved == Some(used) && list.iter().any(|x| x.id == router.id && x.url == router.url && x.username == router.username)
}

/// Saves the session of a new sign-in to `router`. Any thread. While locked with sealing on, nothing is
/// written (what's stored stays).
pub fn save_session(router: &Router, s: &Secrets) {
    let _g = FILE_LOCK.lock();
    let mut f = read_file();
    let id = router.id.as_str();
    let password = f.secrets.get(id).and_then(|x| dec(&x.password).ok());
    if !still_the_login(&f.routers, password.as_deref(), router, &s.password) {
        return;
    }
    let seal = seal_now();
    if seal && !lock::is_open() {
        return;
    }
    if let Ok(st) = encode_secrets(s, seal) {
        f.secrets.insert(id.to_string(), st);
        let _ = write_file(&f);
    }
}

/// Removes a router and everything WrtCtrl keeps about it on the phone (AppContainer.removeRouter).
pub fn remove(id: &str) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        f.routers.retain(|s| s.id != id);
        f.secrets.remove(id);
        write_file(&f)?;
    }
    crate::refused::forget(id);
    crate::data::sealed::forget_router(id);
    crate::data::notes::forget(id);
    crate::notify::cancel_router(id);
    prefs::update(|p| {
        if p.active_router == id {
            p.active_router.clear();
        }
    });
    after_change();
    Ok(())
}

/// Stores every router's secrets again, sealed with the app lock or not, as [seal_policy] says. Only
/// while unlocked (or nothing is sealed), so every secret can be read first.
pub fn reseal_all() -> anyhow::Result<()> {
    reseal(seal_now)
}

/// Turns the app lock off with `off` (true: it is off), after storing every secret without it. Whoever writes a secret
/// meanwhile, on any thread, does it without the lock too. Still on: they are sealed again, as before.
pub fn without_lock(off: impl FnOnce() -> bool) -> anyhow::Result<bool> {
    let leaving = Leaving::new();
    reseal(|| false)?;
    let off = off();
    drop(leaving);
    if !off {
        let _ = reseal_all();
    }
    Ok(off)
}

/// `seal`: asked once it is this one's turn, so the last change of the settings counts.
fn reseal(seal: fn() -> bool) -> anyhow::Result<()> {
    // Asked before the file's turn is taken: nobody else waits for the keyring's question then.
    if !read_file().secrets.is_empty() && keys::get(keys::CREDENTIALS, false) == Err(KeyErr::Keyring) {
        return Err(crate::ui::util::Message(t("Couldn't open the keyring to keep your router logins safe.").into()).into());
    }
    let _g = FILE_LOCK.lock();
    let seal = seal();
    let mut f = read_file();
    if lock::enabled() && !lock::is_open() && has_sealed(&f) {
        return Err(Locked.into());
    }
    if again(&mut f.secrets, |st| sealed_as(st, seal), dec, |s| encode_secrets(s, seal))? {
        write_file(&f)?;
    }
    crate::api::forget_clients();
    Ok(())
}

/// Every login of `all` that isn't `right` yet, read with `open` and made anew with `store`. True: something changed
/// and is to be written. A login the keyring can't open now is never rewritten (it would be lost): an error, and
/// nothing is to be written. One whose key is gone stays as it is and doesn't keep the others from being stored again.
fn again(
    all: &mut BTreeMap<String, StoredSecrets>,
    right: impl Fn(&StoredSecrets) -> bool,
    open: impl Fn(&str) -> Result<String, KeyErr>,
    store: impl Fn(&Secrets) -> anyhow::Result<StoredSecrets>,
) -> anyhow::Result<bool> {
    let mut changed = false;
    for st in all.values_mut().filter(|st| !right(st)) {
        let (password, session) = match (open(&st.password), open(&st.session)) {
            (Ok(p), Ok(s)) => (p, s),
            (Err(KeyErr::Keyring), _) | (_, Err(KeyErr::Keyring)) => return Err(crate::ui::util::Message(t("Couldn't open the keyring to keep your router logins safe.").into()).into()),
            _ => continue,
        };
        *st = store(&Secrets { password, session, session_issued_at: st.session_at, session_timeout: st.session_timeout })?;
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::address::{normalize, origin};
    use super::{KeyErr, Router, StoredSecrets, again, still_the_login};

    #[test]
    fn a_lost_login_is_skipped_and_a_silent_keyring_stops() {
        let login = |p: &str| StoredSecrets { password: p.into(), session: String::new(), session_at: 1, session_timeout: 2 };
        let logins = || [("a", login("lost")), ("b", login("good")), ("c", login("new good"))].map(|(k, v)| (k.to_string(), v)).into();
        let right = |st: &StoredSecrets| st.password.starts_with("new");
        let store = |s: &super::Secrets| Ok(login(&format!("new {}", s.password)));
        let mut all = logins();
        assert!(again(&mut all, right, |e| if e == "lost" { Err(KeyErr::None) } else { Ok(e.into()) }, store).unwrap());
        assert_eq!(all.values().map(|s| s.password.as_str()).collect::<Vec<_>>(), ["lost", "new good", "new good"]);
        assert!(!again(&mut all, right, |_| Err(KeyErr::None), store).unwrap(), "nothing to write");
        // Not even when another login could be read.
        assert!(again(&mut logins(), right, |e| if e == "good" { Err(KeyErr::Keyring) } else { Ok(e.into()) }, store).is_err());
    }

    /// A session renewed while the lock is being turned off isn't sealed with the key that goes in the next moment.
    #[test]
    fn a_session_renewed_while_the_lock_goes_off_stays_readable() {
        use super::*;
        keys::remember(keys::CREDENTIALS, [3; 32]);
        let me = Router { id: "1".into(), url: "https://router.example".into(), username: "root".into(), ..Default::default() };
        let login = |session: &str| Secrets { password: "made-up".into(), session: session.into(), ..Default::default() };
        let sealed = || read_file().secrets.values().map(|s| fields(s).iter().filter(|e| lock::is_sealed(&keys::decrypt_secret(e).unwrap())).count()).sum::<usize>();
        let stored = || read_file().secrets.get("1").map(|s| (dec(&s.password).unwrap(), dec(&s.session).unwrap())).unwrap();
        lock::on_with([5; 32]);
        add(me.clone(), &login("first")).unwrap();
        assert_eq!(sealed(), 2);

        // It stays on: sealed again, with what came meanwhile.
        let r = without_lock(|| {
            assert_eq!(sealed(), 0);
            save_session(&me, &login("second"));
            reseal_all().unwrap();
            // Only what is written goes by it: a locked app doesn't use the logins meanwhile.
            assert!(sealed() == 0 && seal_policy());
            false
        });
        assert!(!r.unwrap() && sealed() == 2 && stored() == ("made-up".into(), "second".into()));

        // It breaks off: the next change of the settings (or unlock) seals them.
        let _ = std::panic::catch_unwind(|| without_lock(|| panic!("a test's own")));
        assert!(sealed() == 0 && seal_now());
        reseal_all().unwrap();
        assert_eq!(sealed(), 2);

        // It goes off, while another thread saves one session after the other.
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    save_session(&me, &login("third"));
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            let r = without_lock(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                lock::off_now()
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            stop.store(true, SeqCst);
            assert!(r.unwrap());
        });
        assert!(sealed() == 0 && stored() == ("made-up".into(), "third".into()));
        remove("1").unwrap();
    }

    #[test]
    fn a_late_sign_in_doesnt_replace_a_changed_router() {
        let r = Router { id: "a".into(), url: "https://router.example".into(), username: "root".into(), ..Default::default() };
        let with = |f: fn(&mut Router)| {
            let mut x = r.clone();
            f(&mut x);
            vec![x]
        };
        assert!(still_the_login(&with(|x| x.name = "New name".into()), Some("one"), &r, "one"));
        assert!(!still_the_login(&with(|_| ()), Some("two"), &r, "one"), "a new password");
        assert!(!still_the_login(&with(|_| ()), None, &r, "one"), "one that can't be read");
        assert!(!still_the_login(&with(|x| x.url = "https://other.example".into()), Some("one"), &r, "one"));
        assert!(!still_the_login(&with(|x| x.username = "guest".into()), Some("one"), &r, "one"));
        assert!(!still_the_login(&[], Some("one"), &r, "one"), "removed");
    }

    #[test]
    fn addresses() {
        assert_eq!(normalize("192.168.1.1").as_deref(), Some("http://192.168.1.1"));
        assert_eq!(normalize("router.lan:8080").as_deref(), Some("http://router.lan:8080"));
        assert_eq!(normalize("https://router.lan/").as_deref(), Some("https://router.lan"));
        assert_eq!(normalize("https://router.lan:8443/cgi-bin/luci").as_deref(), Some("https://router.lan:8443"));
        assert_eq!(normalize("HTTP://Router.lan").as_deref(), Some("http://router.lan"));
        assert_eq!(normalize("http://router.lan:80").as_deref(), Some("http://router.lan"));
        assert_eq!(normalize("[fd00::1]").as_deref(), Some("http://[fd00::1]"));
        assert_eq!(normalize("ftp://x"), None);
        assert_eq!(normalize(""), None);
        assert_eq!(origin("http://router.lan").as_deref(), Some("router.lan:80"));
        assert_eq!(origin("https://router.lan").as_deref(), Some("router.lan:443"));
    }
}
