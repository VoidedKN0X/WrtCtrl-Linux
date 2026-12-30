// SPDX-License-Identifier: GPL-3.0-only
//! Keys kept in the keyring (gnome-keyring through org.freedesktop.secrets), the Linux stand-in for the
//! Android Keystore: the credentials key that encrypts saved router passwords and sessions
//! (RouterStore.kt), the data key for the device nicknames and notes and the background checks' notes
//! (DataKeyStore.kt), and the app lock's pepper and fingerprint keys (LockVault.kt). Each is 32 random
//! bytes, made the first time and never replaced.
//!
//! "The keyring has no such key" and "the keyring couldn't be asked" are kept apart: a new key is only
//! ever made when the keyring answered and holds none. When it can't be reached, is locked or gives an
//! odd answer, the caller gets [KeyErr::Keyring] and must neither make a key nor delete anything.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use rand::RngCore;

use super::guard::{keyring, Secret};

pub const CREDENTIALS: &str = "credentials-key";
pub const DATA: &str = "data-key";
pub const LOCK_PEPPER: &str = "lock-pepper";
pub const LOCK_BIOMETRIC: &str = "lock-biometric";

/// Why there is no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyErr {
    /// The keyring answered: it holds no such key (and none was to be made).
    None,
    /// The keyring couldn't be reached, stayed locked or answered something unusable.
    Keyring,
}

impl std::fmt::Display for KeyErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            KeyErr::None => "no key",
            KeyErr::Keyring => "keyring unavailable",
        })
    }
}
impl std::error::Error for KeyErr {}

static CACHE: Mutex<Option<HashMap<&'static str, [u8; 32]>>> = Mutex::new(None);
/// One look-up (and at most one new key) at a time, held across the cache check, the keyring read
/// and the creation: two stores loading at once must not each make (and store) a key.
static GETTING: Mutex<()> = Mutex::new(());

fn label(kind: &str) -> String {
    format!("WrtCtrl {kind}")
}

/// When a request has to give up. Every step of one has its own limit in guard.rs (15 s for an answer, two minutes
/// for the question about the keyring's password, so there is time to type it), and other threads need no more than
/// that (None). The window's own thread stands still meanwhile: never longer than 15 s.
fn limit() -> Option<Instant> {
    (std::thread::current().name() == Some("main")).then(|| Instant::now() + Duration::from_secs(15))
}

/// Runs `fut` on a private current-thread runtime. Never on the shared runtime: its workers may all
/// be waiting for the keyring (background checks), which would deadlock. None: not in time.
fn block<T: Send + 'static>(until: Option<Instant>, fut: impl std::future::Future<Output = T> + Send + 'static) -> Option<T> {
    let fut = async move {
        match until {
            Some(t) => tokio::time::timeout(t.saturating_duration_since(Instant::now()), fut).await.ok(),
            None => Some(fut.await),
        }
    };
    let run = move || tokio::runtime::Builder::new_current_thread().enable_all().build().expect("keyring runtime").block_on(fut);
    if tokio::runtime::Handle::try_current().is_ok() {
        // Inside a runtime a thread can't block on another one: use a thread of its own.
        std::thread::spawn(run).join().expect("keyring thread")
    } else {
        run()
    }
}

/// The turn for a lookup. Another one may have it as long as the keyring's question is up. None: not in time.
fn turn(until: Option<Instant>) -> Option<MutexGuard<'static, ()>> {
    let Some(t) = until else { return Some(GETTING.lock().unwrap_or_else(|e| e.into_inner())) };
    loop {
        match GETTING.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= t => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn cached(kind: &str) -> Option<[u8; 32]> {
    CACHE.lock().ok()?.as_ref()?.get(kind).copied()
}

enum Found {
    Key([u8; 32]),
    None,
    Error,
}

/// One request to the keyring, through the one keyring function the app has (guard.rs). None: the
/// keyring didn't answer or refused.
async fn ask(kind: &str, what: Secret) -> Option<Option<Vec<u8>>> {
    keyring(crate::app_id(), kind, what).await.ok()
}

async fn fetch(kind: &'static str) -> Found {
    // A keyring that doesn't answer, or holds an item it can't open (still locked), can't tell
    // whether the key is there: that's an error, not "none".
    let Some(found) = ask(kind, Secret::GetKey).await else { return Found::Error };
    let Some(secret) = found else { return Found::None };
    match base64::engine::general_purpose::STANDARD.decode(&secret[..]) {
        Ok(b) if b.len() == 32 => {
            let mut k = [0u8; 32];
            k.copy_from_slice(&b);
            Found::Key(k)
        }
        // Something is stored under our name, but not a key we made: never replace it.
        _ => Found::Error,
    }
}

async fn store(kind: &'static str, key: [u8; 32]) -> bool {
    let v = base64::engine::general_purpose::STANDARD.encode(key);
    // Never replacing: should an item exist after all, the check that follows sees the old one and
    // the new key isn't used.
    ask(kind, Secret::PutNew { label: label(kind), value: v.into_bytes() }).await.is_some()
}

/// The key `kind`; with `create`, one is made (and stored) when the keyring answered and has none.
/// Blocking (D-Bus): call it on a worker thread where you can.
pub fn get(kind: &'static str, create: bool) -> Result<[u8; 32], KeyErr> {
    if crate::test_env_os("WRTCTRL_NO_KEYRING").is_some() {
        return Err(KeyErr::Keyring);
    }
    if let Some(k) = cached(kind) {
        return Ok(k);
    }
    let until = limit();
    let _one_at_a_time = turn(until).ok_or(KeyErr::Keyring)?;
    // (Found by the one before, perhaps.)
    if let Some(k) = cached(kind) {
        return Ok(k);
    }
    crate::debug(&format!("keys: asking the keyring for {kind}"));
    let key = match block(until, fetch(kind)).unwrap_or(Found::Error) {
        Found::Key(k) => k,
        Found::Error => return Err(KeyErr::Keyring),
        Found::None if !create => return Err(KeyErr::None),
        Found::None => {
            let mut k = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut k);
            // Only used once it's safely in the keyring and reads back the same.
            if block(until, store(kind, k)) != Some(true) {
                return Err(KeyErr::Keyring);
            }
            match block(until, fetch(kind)) {
                Some(Found::Key(x)) if x == k => k,
                _ => return Err(KeyErr::Keyring),
            }
        }
    };
    if let Ok(mut c) = CACHE.lock() {
        c.get_or_insert_with(HashMap::new).insert(kind, key);
    }
    Ok(key)
}

/// Forgets what was read, so the next [get] asks the keyring again ("Try again").
pub fn forget_cached(kind: &'static str) {
    if let Ok(mut c) = CACHE.lock() {
        if let Some(m) = c.as_mut() {
            m.remove(kind);
        }
    }
}

/// For tests: the key `kind` without a keyring.
#[cfg(test)]
pub fn remember(kind: &'static str, key: [u8; 32]) {
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(kind, key);
}

/// Deletes the key `kind` (turning the app lock or fingerprint unlock off).
pub fn delete(kind: &'static str) {
    if crate::test_env_os("WRTCTRL_NO_KEYRING").is_some() {
        return;
    }
    let until = limit();
    let one_at_a_time = turn(until);
    forget_cached(kind);
    if one_at_a_time.is_none() {
        return;
    }
    block(until, async move {
        ask(kind, Secret::Delete).await;
    });
}

/// AES-256-GCM with a random 12-byte nonce in front.
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).expect("key length");
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let mut out = iv.to_vec();
    out.extend(cipher.encrypt(aes_gcm::Nonce::from_slice(&iv), plain).expect("encrypt"));
    out
}

pub fn open(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 + 16 {
        return None;
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(aes_gcm::Nonce::from_slice(&data[..12]), &data[12..]).ok()
}

pub fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// A saved secret, encrypted with the credentials key ("" stays "").
pub fn encrypt_secret(plain: &str) -> anyhow::Result<String> {
    super::guard::ask_again();
    if plain.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, true).map_err(|_| anyhow::anyhow!("{}", crate::i18n::t("Couldn't open the keyring to keep your router logins safe.")))?;
    Ok(b64(&seal(&key, plain.as_bytes())))
}

/// The saved secret. An error when it can't be decrypted ([KeyErr::Keyring]: the keyring doesn't answer now;
/// [KeyErr::None]: the key is gone, or not the one it was encrypted with), so callers never mistake it for an empty secret.
pub fn decrypt_secret(enc: &str) -> Result<String, KeyErr> {
    if enc.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, false)?;
    unb64(enc).and_then(|d| open(&key, &d)).and_then(|p| String::from_utf8(p).ok()).ok_or(KeyErr::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open() {
        let k = [7u8; 32];
        let s = seal(&k, b"hello");
        assert_eq!(open(&k, &s).unwrap(), b"hello");
        assert!(open(&[8u8; 32], &s).is_none());
        let mut bad = s.clone();
        let n = bad.len() - 1;
        bad[n] ^= 1;
        assert!(open(&k, &bad).is_none());
    }

    #[test]
    fn no_keyring_is_an_error_not_none() {
        // SAFETY: no other test in this binary reads this variable.
        unsafe { std::env::set_var("WRTCTRL_NO_KEYRING", "1") };
        assert_eq!(get(DATA, true), Err(KeyErr::Keyring));
        assert_eq!(decrypt_secret("AAAA"), Err(KeyErr::Keyring));
        assert_eq!(decrypt_secret(""), Ok(String::new()));
        unsafe { std::env::remove_var("WRTCTRL_NO_KEYRING") };
    }

    #[test]
    fn the_window_waits_for_its_turn_only_so_long() {
        let held = GETTING.lock().unwrap_or_else(|e| e.into_inner());
        let t = Instant::now();
        assert!(turn(Some(t + Duration::from_millis(200))).is_none());
        assert!(t.elapsed() < Duration::from_secs(2));
        drop(held);
        assert!(turn(Some(Instant::now() + Duration::from_secs(5))).is_some());
        assert!(turn(None).is_some());
    }

    #[test]
    fn no_answer_in_time_is_none() {
        let t = Instant::now();
        let r: Option<u8> = block(Some(t + Duration::from_millis(200)), async {
            std::future::pending::<()>().await;
            1
        });
        assert_eq!(r, None);
        assert!(t.elapsed() < Duration::from_secs(2));
        // Without a limit it's waited for.
        assert_eq!(block(None, async { tokio::time::sleep(Duration::from_millis(300)).await; 1u8 }), Some(1));
    }
}
