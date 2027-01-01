// SPDX-License-Identifier: GPL-3.0-only
//! OpenWrt's ubus JSON-RPC API at <router>/ubus (uhttpd-mod-ubus + rpcd), the API LuCI uses (Ubus.kt).
//!
//! Every call carries the ubus_rpc_session from `session.login`. rpcd ends a session after a few
//! minutes without use; when it does, the client signs in again with the saved password (once) and
//! repeats the call, so the user never sees it. Calls this login's ACL doesn't allow fail with
//! [RouterError::Forbidden] without being sent.
//!
//! Calls that change something (`write`) are refused in read-only mode and, with the app lock's
//! "Confirm changes" on, only sent after the fingerprint or PIN. Redirects are never followed, and
//! plain HTTP is only used for a router whose http:// address was accepted after a warning.

pub mod calls;
pub mod changes;
pub mod clients;
pub mod dial;
pub mod extras;
pub mod fresh;
pub mod history;
pub mod json;
pub mod rules;
pub mod tls;

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

pub use json::J;

use crate::data::routers::{self, Router, Secrets};

pub const USER_AGENT: &str = concat!("WrtCtrl/", env!("CARGO_PKG_VERSION"), " (Linux)");

/// The session ID rpcd expects for calls made before signing in (only session.login is allowed).
pub const NO_SESSION: &str = "00000000000000000000000000000000";

/// ubus status codes (ubus_msg_status).
pub mod status {
    pub const OK: i64 = 0;
    pub const NOT_FOUND: i64 = 4;
    pub const NO_DATA: i64 = 5;
    pub const PERMISSION_DENIED: i64 = 6;
}

/// Everything that can go wrong talking to a router, sorted into what the user can act on (RouterError.kt).
#[derive(Debug, Clone)]
pub enum RouterError {
    /// No route, DNS failure, refused or timed out.
    Unreachable(String),
    /// The certificate isn't trusted by the phone and hasn't been pinned.
    UntrustedCertificate,
    /// The router now presents a different certificate from the pinned one.
    PinMismatch,
    /// Refused to send a request over plain HTTP to this host: nothing was sent.
    CleartextBlocked(String),
    /// Wrong username or password, or the session ended and signing in again failed.
    Unauthorized,
    /// Signed in, but this login's rpcd ACL doesn't allow the object or method.
    Forbidden(Option<String>),
    /// The address answered, but not like OpenWrt's ubus JSON-RPC API.
    NotOpenWrt(Option<String>),
    /// Read-only mode: refused before anything was sent.
    ReadOnly,
    /// "Confirm changes" was cancelled: nothing was sent.
    Cancelled,
    /// What's on the router isn't what this change was made for, so nothing was changed.
    NotAsExpected(fresh::Why),
    /// WrtCtrl is locked and the logins are sealed.
    Locked,
    /// The keyring doesn't answer, so the saved login can't be read right now.
    Keyring,
    /// A login is saved, but the keyring has no key any more that opens it: only signing in again helps.
    LoginGone,
    /// Any other ubus error status (not found, invalid argument, …) with its code.
    Ubus(i64, Option<String>),
    /// rpcd answered "Access denied" (-32002): the session ended, or the ACL doesn't allow it.
    AccessDenied,
}

impl std::fmt::Display for RouterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouterError::Unreachable(d) => write!(f, "unreachable: {d}"),
            RouterError::UntrustedCertificate => f.write_str("untrusted certificate"),
            RouterError::PinMismatch => f.write_str("certificate changed"),
            RouterError::CleartextBlocked(h) => write!(f, "plain HTTP to {h} blocked"),
            RouterError::Unauthorized => f.write_str("unauthorized"),
            RouterError::Forbidden(d) => write!(f, "forbidden {}", d.clone().unwrap_or_default()),
            RouterError::NotOpenWrt(d) => write!(f, "not OpenWrt {}", d.clone().unwrap_or_default()),
            RouterError::ReadOnly => f.write_str("read-only"),
            RouterError::Cancelled => f.write_str("cancelled"),
            RouterError::NotAsExpected(w) => write!(f, "not as expected: {w:?}"),
            RouterError::Locked => f.write_str("locked"),
            RouterError::Keyring => f.write_str("keyring"),
            RouterError::LoginGone => f.write_str("login gone"),
            RouterError::Ubus(c, d) => write!(f, "ubus {c} {}", d.clone().unwrap_or_default()),
            RouterError::AccessDenied => f.write_str("access denied"),
        }
    }
}
impl std::error::Error for RouterError {}

impl RouterError {
    pub fn from_reqwest(e: &reqwest::Error) -> RouterError {
        if let Some(t) = tls_problem(e) {
            return t;
        }
        RouterError::Unreachable(if e.is_timeout() { "timeout".into() } else if e.is_connect() { "connect".into() } else { "io".into() })
    }
    pub fn is_code(&self, code: i64) -> bool {
        matches!(self, RouterError::Ubus(c, _) if *c == code)
    }
}

/// A certificate problem somewhere in `e`'s causes.
pub fn tls_problem(e: &(dyn std::error::Error + 'static)) -> Option<RouterError> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        let text = c.to_string();
        if text.contains(tls::PIN_MISMATCH) {
            return Some(RouterError::PinMismatch);
        }
        if let Some(r) = c.downcast_ref::<rustls::Error>() {
            return Some(match r {
                rustls::Error::General(g) if g.contains(tls::PIN_MISMATCH) => RouterError::PinMismatch,
                rustls::Error::InvalidCertificate(_) => RouterError::UntrustedCertificate,
                _ => RouterError::Unreachable("tls".into()),
            });
        }
        if text.contains("invalid peer certificate") || text.contains("UnknownIssuer") {
            return Some(RouterError::UntrustedCertificate);
        }
        cur = c.source();
    }
    None
}

// ---------------------------------------------------------------- what a login may do

/// fnmatch-style match: `*` is any run of characters, `?` one character, everything else literal.
pub fn glob(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    let (mut pi, mut vi) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = vi;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            vi = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// What a login may do, from the `acls` rpcd returns with `session.login` (RouterAcl): ubus objects
/// and their methods, uci configs and file paths, with `*` and `?` wildcards. Root has `*` everywhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Acl {
    pub ubus: Vec<(String, Vec<String>)>,
    pub uci: Vec<(String, Vec<String>)>,
    pub file: Vec<(String, Vec<String>)>,
    pub cgi_io: Vec<String>,
}

/// LuCI's wrapper around apk or opkg, so the same commands work with either package manager.
pub const PACKAGE_MANAGER: &str = "/usr/libexec/package-manager-call";

impl Acl {
    pub fn parse(acls: &Value) -> Acl {
        fn section(v: &Value) -> Vec<(String, Vec<String>)> {
            v.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), strings(v))).collect()).unwrap_or_default()
        }
        fn strings(v: &Value) -> Vec<String> {
            v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
        }
        let cgi = match acls.get("cgi-io") {
            Some(Value::Object(m)) => m.keys().cloned().collect(),
            Some(v) => strings(v),
            None => vec![],
        };
        Acl { ubus: section(acls.o("ubus")), uci: section(acls.o("uci")), file: section(acls.o("file")), cgi_io: cgi }
    }
    pub fn can_call(&self, obj: &str, method: &str) -> bool {
        self.ubus.iter().any(|(o, ms)| glob(o, obj) && ms.iter().any(|m| glob(m, method)))
    }
    pub fn can_read_uci(&self, config: &str) -> bool {
        self.uci.iter().any(|(c, p)| glob(c, config) && p.iter().any(|x| x == "read" || x == "write"))
    }
    pub fn can_write_uci(&self, config: &str) -> bool {
        self.uci.iter().any(|(c, p)| glob(c, config) && p.iter().any(|x| x == "write"))
    }
    /// Whether `command` (a program path plus arguments, as LuCI writes it) may run through `file exec`.
    pub fn can_exec(&self, command: &str) -> bool {
        self.can_call("file", "exec") && self.file.iter().any(|(path, p)| glob(path, command) && p.iter().any(|x| x == "exec"))
    }
    /// Saving and applying uci changes (with rollback): every config change goes through these.
    pub fn can_apply(&self) -> bool {
        self.can_call("uci", "set") && self.can_call("uci", "apply") && self.can_call("uci", "confirm")
    }
    pub fn can_upgrade_packages(&self) -> bool {
        self.can_exec(&format!("{PACKAGE_MANAGER} upgrade luci-base"))
    }
    pub fn can_backup(&self) -> bool {
        self.cgi_io.iter().any(|c| c == "backup" || c == "*")
    }
    /// Nothing this login may do changes the router.
    pub fn is_read_only(&self) -> bool {
        !self.can_apply() && !self.can_call("system", "reboot") && !self.can_call("rc", "init") && !self.can_call("network.interface.wan", "up") && !self.can_upgrade_packages()
    }
}

/// A successful `session.login`.
pub struct LoginResult {
    pub session: String,
    pub timeout: i64,
    pub acl: Acl,
}

// ---------------------------------------------------------------- clients

struct Inner {
    router: Router,
    endpoint: url::Url,
    http: reqwest::Client,
    secrets: Mutex<Option<Secrets>>,
    acl: Mutex<Option<Acl>>,
    login_lock: tokio::sync::Mutex<()>,
}

/// The ubus API of one saved (or about to be saved) router.
#[derive(Clone)]
pub struct Ubus(Arc<Inner>);

static CLIENTS: Mutex<Option<HashMap<String, Ubus>>> = Mutex::new(None);
/// Per router id: a hash of the session last signed in (or checked) in this process and its ACL.
static KNOWN_ACLS: Mutex<Option<HashMap<String, (String, Acl)>>> = Mutex::new(None);
static IDS: AtomicI64 = AtomicI64::new(0);

/// Forgets every client (the app locked, or routers or logins changed).
pub fn forget_clients() {
    if let Ok(mut c) = CLIENTS.lock() {
        *c = None;
    }
}

/// The client for a saved router, kept while the router is unchanged.
pub fn client(router: &Router) -> Ubus {
    let mut guard = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(c) = map.get(&router.id) {
        if c.0.router == *router {
            return c.clone();
        }
    }
    let c = Ubus::new(router.clone(), None);
    map.insert(router.id.clone(), c.clone());
    c
}

pub fn http_client(pin: &str) -> reqwest::Client {
    reqwest::Client::builder()
        // (No Referer: after a redirect it would give the full address here to the other server.)
        .referer(false)
        .use_preconfigured_tls(tls::client_config(if pin.is_empty() { None } else { Some(pin.to_string()) }))
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn hash_of(session: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(session.as_bytes()))
}

fn endpoint_for(base: &str) -> url::Url {
    url::Url::parse(&format!("{}/ubus", base.trim_end_matches('/'))).unwrap_or_else(|_| url::Url::parse("http://invalid./ubus").expect("url"))
}

/// `session.login` with `username` and `password`. Wrong credentials are [RouterError::Unauthorized].
pub async fn login(http: &reqwest::Client, base: &str, username: &str, password: &str) -> Result<LoginResult, RouterError> {
    let args = json!({ "username": username, "password": password });
    let data = match raw_call(http, base, NO_SESSION, "session", "login", &args).await {
        // rpcd answers a wrong username or password with "permission denied" or "access denied".
        Err(RouterError::Forbidden(_)) | Err(RouterError::AccessDenied) => return Err(RouterError::Unauthorized),
        r => r?,
    };
    let session = data.st("ubus_rpc_session");
    if session.is_empty() {
        return Err(RouterError::NotOpenWrt(None));
    }
    Ok(LoginResult { session, timeout: data.int("timeout", 0), acl: Acl::parse(data.o("acls")) })
}

/// Testing guard: with WRTCTRL_TEST_LOOPBACK set, nothing may go anywhere but 127.0.0.x, so a test
/// can never reach a real router or anything else on the network.
pub fn loopback_only_ok(url: &str) -> bool {
    if crate::test_env_os("WRTCTRL_TEST_LOOPBACK").is_none() {
        return true;
    }
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.starts_with("127.") || h == "localhost")).unwrap_or(false)
}

/// One JSON-RPC call. Nothing goes out over plain HTTP unless the address was accepted for it.
async fn raw_call(http: &reqwest::Client, base: &str, session: &str, obj: &str, method: &str, args: &Value) -> Result<Value, RouterError> {
    if !loopback_only_ok(base) {
        return Err(RouterError::Unreachable("test loopback only".into()));
    }
    if !routers::http_allowed(base) {
        return Err(RouterError::CleartextBlocked(url::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()));
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": IDS.fetch_add(1, Ordering::SeqCst) + 1,
        "method": "call",
        "params": [session, obj, method, args],
    });
    let r = http.post(endpoint_for(base)).header("Accept", "application/json").json(&body).send().await.map_err(|e| RouterError::from_reqwest(&e))?;
    let code = r.status().as_u16();
    let text = r.text().await.map_err(|e| RouterError::from_reqwest(&e))?;
    parse(code, &text)
}

/// Turns a JSON-RPC reply into the call's data or the matching error.
pub fn parse(http_code: u16, text: &str) -> Result<Value, RouterError> {
    let root: Option<Value> = serde_json::from_str(text).ok();
    let Some(root) = root.filter(|r| r.get("result").is_some() || r.get("error").is_some()) else {
        // Not the ubus API: a LuCI page, a reverse proxy, AdGuard Home on another port, …
        return Err(RouterError::NotOpenWrt(if http_code != 200 { Some(format!("HTTP {http_code}")) } else { None }));
    };
    if let Some(err) = root.get("error").filter(|e| e.is_object()) {
        let code = err.int("code", 0);
        if code == -32002 {
            return Err(RouterError::AccessDenied);
        }
        return Err(RouterError::Ubus(code, err.s("message")));
    }
    let result = root.get("result").and_then(|r| r.as_array()).ok_or(RouterError::NotOpenWrt(None))?;
    let st = result.first().and_then(|v| v.as_i64()).unwrap_or(status::OK);
    match st {
        status::OK => Ok(result.get(1).filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}))),
        status::PERMISSION_DENIED => Err(RouterError::Forbidden(None)),
        other => Err(RouterError::Ubus(other, None)),
    }
}

impl Ubus {
    /// A client for `router`. `secrets` given for a draft (setup, before saving); otherwise read from
    /// the store on first use.
    pub fn new(router: Router, secrets: Option<Secrets>) -> Ubus {
        Ubus(Arc::new(Inner {
            endpoint: endpoint_for(&router.url),
            http: http_client(&router.cert_pin),
            router,
            secrets: Mutex::new(secrets),
            acl: Mutex::new(None),
            login_lock: tokio::sync::Mutex::const_new(()),
        }))
    }

    pub fn router(&self) -> &Router {
        &self.0.router
    }
    pub fn http(&self) -> &reqwest::Client {
        &self.0.http
    }
    pub fn base(&self) -> &str {
        &self.0.router.url
    }
    #[allow(dead_code)]
    pub fn endpoint(&self) -> &url::Url {
        &self.0.endpoint
    }

    /// What this login may do; known after the first sign-in (None until then).
    pub fn acl(&self) -> Option<Acl> {
        self.0.acl.lock().ok().and_then(|a| a.clone())
    }
    /// Whether the call is allowed, or unknown yet (Kotlin's `acl?.canCall(…) != false`).
    pub fn may(&self, obj: &str, method: &str) -> bool {
        self.acl().is_none_or(|a| a.can_call(obj, method))
    }

    fn set_acl(&self, acl: Acl) {
        if let Ok(mut a) = self.0.acl.lock() {
            *a = Some(acl);
        }
    }

    pub fn secrets(&self) -> Result<Secrets, RouterError> {
        crate::rt::aside(|| self.read_secrets())
    }

    fn read_secrets(&self) -> Result<Secrets, RouterError> {
        let mut g = self.0.secrets.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(routers::secrets(&self.0.router.id).map_err(|e| if matches!(e, crate::data::keys::KeyErr::Keyring) { RouterError::Keyring } else { RouterError::LoginGone })?);
        }
        Ok(g.clone().unwrap_or_default())
    }

    fn set_secrets(&self, s: Secrets) {
        if let Ok(mut g) = self.0.secrets.lock() {
            *g = Some(s.clone());
        }
        if !self.0.router.id.is_empty() {
            routers::save_session(&self.0.router, &s);
        }
    }

    /// Read-only mode, and the PIN of "Confirm changes": before anything of a change is sent.
    pub async fn before_change(&self) -> Result<(), RouterError> {
        if !self.0.router.id.is_empty() && routers::is_read_only(&self.0.router.id) {
            return Err(RouterError::ReadOnly);
        }
        if crate::data::lock::confirm_change().await { Ok(()) } else { Err(RouterError::Cancelled) }
    }

    /// Calls `obj`.`method` with `args` and returns its reply (an empty object when it sends none).
    pub async fn call(&self, obj: &str, method: &str, args: Value, write: bool) -> Result<Value, RouterError> {
        if write {
            self.before_change().await?;
        }
        if self.acl().is_some_and(|a| !a.can_call(obj, method)) {
            return Err(RouterError::Forbidden(Some(format!("{obj}.{method}"))));
        }
        if self.secrets()?.session.is_empty() {
            self.sign_in("", false).await?;
        }
        let sid = self.secrets()?.session;
        match raw_call(&self.0.http, &self.0.router.url, &sid, obj, method, &args).await {
            Err(RouterError::AccessDenied) => {
                // Usually an expired session: sign in again and try once more.
                self.sign_in(&sid, false).await?;
                if self.acl().is_some_and(|a| !a.can_call(obj, method)) {
                    return Err(RouterError::Forbidden(Some(format!("{obj}.{method}"))));
                }
                let sid = self.secrets()?.session;
                match raw_call(&self.0.http, &self.0.router.url, &sid, obj, method, &args).await {
                    Err(RouterError::AccessDenied) => Err(RouterError::Forbidden(None)),
                    r => r,
                }
            }
            r => r,
        }
    }

    /// Makes sure this client knows what the login may do, signing in only when it has to: a saved
    /// session that rpcd still knows is kept (its ACL learned earlier in this process, or listed by
    /// `session access`). With `force` (the user asked to try again) it always signs in. True when it
    /// signed in.
    pub async fn refresh_login(&self, force: bool) -> Result<bool, RouterError> {
        if !force && self.keep_session().await? {
            return Ok(false);
        }
        let stale = self.secrets()?.session;
        self.sign_in(&stale, true).await?;
        Ok(true)
    }

    async fn keep_session(&self) -> Result<bool, RouterError> {
        let _g = self.0.login_lock.lock().await;
        let current = self.secrets()?;
        if current.session.is_empty() {
            return Ok(false);
        }
        if self.acl().is_some() {
            return Ok(true);
        }
        let known = KNOWN_ACLS.lock().ok().and_then(|k| k.as_ref().and_then(|m| m.get(&self.0.router.id).cloned()));
        if let Some((hash, acl)) = known {
            if hash == hash_of(&current.session) {
                self.set_acl(acl);
                return Ok(true);
            }
        }
        let age = now_ms() - current.session_issued_at;
        if current.session_issued_at <= 0 || current.session_timeout <= 0 || age < 0 || age >= current.session_timeout * 1000 {
            return Ok(false);
        }
        let Ok(reply) = raw_call(&self.0.http, &self.0.router.url, &current.session, "session", "access", &json!({})).await else { return Ok(false) };
        // Only a real ACL listing counts: at least one ubus object, not the yes / no answer to one check.
        if reply.get("access").is_some() || reply.o("ubus").as_object().is_none_or(|m| m.is_empty()) {
            return Ok(false);
        }
        let acl = Acl::parse(&reply);
        self.remember_acl(&current.session, &acl);
        self.set_acl(acl);
        Ok(true)
    }

    fn remember_acl(&self, session: &str, acl: &Acl) {
        if let Ok(mut k) = KNOWN_ACLS.lock() {
            k.get_or_insert_with(HashMap::new).insert(self.0.router.id.clone(), (hash_of(session), acl.clone()));
        }
    }

    async fn sign_in(&self, stale: &str, force: bool) -> Result<(), RouterError> {
        let _g = self.0.login_lock.lock().await;
        let s = self.secrets()?;
        // Another call already signed in again while this one waited.
        if !force && !s.session.is_empty() && s.session != stale {
            return Ok(());
        }
        if s.password.is_empty() {
            crate::debug("ubus: no saved password to sign in with");
            if crate::data::lock::enabled() && !crate::data::lock::is_open() && routers::any_sealed() {
                return Err(RouterError::Locked);
            }
            return Err(RouterError::Unauthorized);
        }
        // Refused before: not sent again by a timer, a tab or a check (see refused.rs).
        let id = self.0.router.id.as_str();
        let mark = if id.is_empty() { None } else { routers::login_mark(id) };
        if mark.as_ref().is_some_and(|m| crate::refused::is(id, m)) {
            return Err(RouterError::Unauthorized);
        }
        let r = login(&self.0.http, &self.0.router.url, &self.0.router.username, &s.password).await;
        match (&r, &mark) {
            (Err(RouterError::Unauthorized), Some(m)) => crate::refused::remember(id, m),
            (Ok(_), Some(_)) => crate::refused::forget(id),
            _ => {}
        }
        crate::debug(&format!("ubus: sign-in {}", if r.is_ok() { "ok" } else { "failed" }));
        let r = r?;
        self.remember_acl(&r.session, &r.acl);
        self.set_acl(r.acl);
        self.set_secrets(Secrets { session: r.session, session_issued_at: now_ms(), session_timeout: r.timeout, ..s });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*", "anything"));
        assert!(glob("network.interface.*", "network.interface.wan"));
        assert!(!glob("network.interface.*", "network.device"));
        assert!(glob("/bin/ping -4 -c 5 -W 1 *", "/bin/ping -4 -c 5 -W 1 openwrt.org"));
        assert!(glob("/sys/class/thermal/thermal_zone*/temp", "/sys/class/thermal/thermal_zone0/temp"));
        assert!(glob("a?c", "abc"));
        assert!(!glob("a?c", "abbc"));
    }

    #[test]
    fn acl() {
        let a = Acl::parse(&json!({
            "ubus": { "system": ["board", "info"], "uci": ["*"], "file": ["exec"] },
            "uci": { "dhcp": ["read", "write"], "wireless": ["read"] },
            "file": { "/usr/sbin/nlbw -c json -g mac -t *": ["exec"] },
            "cgi-io": ["backup"]
        }));
        assert!(a.can_call("system", "info"));
        assert!(!a.can_call("system", "reboot"));
        assert!(a.can_apply());
        assert!(a.can_write_uci("dhcp"));
        assert!(!a.can_write_uci("wireless"));
        assert!(a.can_read_uci("wireless"));
        assert!(a.can_exec("/usr/sbin/nlbw -c json -g mac -t 2026-01-01"));
        assert!(a.can_backup());
        assert!(!a.is_read_only());
        let ro = Acl::parse(&json!({ "ubus": { "system": ["info"] } }));
        assert!(ro.is_read_only());
    }

    #[test]
    fn replies() {
        assert_eq!(parse(200, r#"{"jsonrpc":"2.0","id":1,"result":[0,{"a":1}]}"#).unwrap()["a"], 1);
        assert_eq!(parse(200, r#"{"jsonrpc":"2.0","id":1,"result":[0]}"#).unwrap(), json!({}));
        assert!(matches!(parse(200, r#"{"jsonrpc":"2.0","id":1,"result":[6]}"#), Err(RouterError::Forbidden(_))));
        assert!(matches!(parse(200, r#"{"jsonrpc":"2.0","id":1,"result":[4]}"#), Err(RouterError::Ubus(4, _))));
        assert!(matches!(parse(200, r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"Access denied"}}"#), Err(RouterError::AccessDenied)));
        assert!(matches!(parse(200, "<html>LuCI</html>"), Err(RouterError::NotOpenWrt(None))));
    }
}
