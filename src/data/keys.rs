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
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use rand::RngCore;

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

fn attrs(kind: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", crate::app_id()), ("kind", kind)])
}

fn label(kind: &str) -> String {
    format!("WrtCtrl {kind}")
}

/// Runs `fut` on a private current-thread runtime. Never on the shared runtime: its workers may all
/// be waiting for the keyring (background checks), which would deadlock.
fn block<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let run = move || tokio::runtime::Builder::new_current_thread().enable_all().build().expect("keyring runtime").block_on(fut);
    if tokio::runtime::Handle::try_current().is_ok() {
        // Inside a runtime a thread can't block on another one: use a thread of its own.
        std::thread::spawn(run).join().expect("keyring thread")
    } else {
        run()
    }
}

enum Found {
    Key([u8; 32]),
    None,
    Error,
}

/// The keyring, unlocked; None when it can't be opened within 15 s (no Secret Service, an unlock
/// prompt nobody answers), so nothing waits on it for ever.
async fn open_keyring() -> Option<oo7::Keyring> {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let kr = oo7::Keyring::new().await.ok()?;
        // A keyring that stays locked can't tell whether it holds the key: that's an error, not "none".
        kr.unlock().await.ok()?;
        Some(kr)
    })
    .await
    .ok()
    .flatten()
}

async fn fetch(kind: &'static str) -> Found {
    let Some(kr) = open_keyring().await else { return Found::Error };
    let Ok(items) = kr.search_items(&attrs(kind)).await else { return Found::Error };
    let Some(item) = items.first() else { return Found::None };
    let Ok(secret) = item.secret().await else { return Found::Error };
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
    let Some(kr) = open_keyring().await else { return false };
    let v = base64::engine::general_purpose::STANDARD.encode(key);
    // Never replacing: should an item exist after all, the check that follows sees the old one and
    // the new key isn't used.
    kr.create_item(&label(kind), &attrs(kind), v.into_bytes(), false).await.is_ok()
}

/// The key `kind`; with `create`, one is made (and stored) when the keyring answered and has none.
/// Blocking (D-Bus): call it on a worker thread where you can.
pub fn get(kind: &'static str, create: bool) -> Result<[u8; 32], KeyErr> {
    if crate::test_env_os("WRTCTRL_NO_KEYRING").is_some() {
        return Err(KeyErr::Keyring);
    }
    let _one_at_a_time = GETTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(kind).copied())) {
        return Ok(k);
    }
    crate::debug(&format!("keys: asking the keyring for {kind}"));
    let key = match block(fetch(kind)) {
        Found::Key(k) => k,
        Found::Error => return Err(KeyErr::Keyring),
        Found::None if !create => return Err(KeyErr::None),
        Found::None => {
            let mut k = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut k);
            // Only used once it's safely in the keyring and reads back the same.
            if !block(store(kind, k)) {
                return Err(KeyErr::Keyring);
            }
            match block(fetch(kind)) {
                Found::Key(x) if x == k => k,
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

/// Deletes the key `kind` (turning the app lock or fingerprint unlock off).
pub fn delete(kind: &'static str) {
    if crate::test_env_os("WRTCTRL_NO_KEYRING").is_some() {
        return;
    }
    let _one_at_a_time = GETTING.lock().unwrap_or_else(|e| e.into_inner());
    forget_cached(kind);
    block(async move {
        if let Some(kr) = open_keyring().await {
            let _ = kr.delete(&attrs(kind)).await;
        }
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
    if plain.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, true).map_err(|_| anyhow::anyhow!("{}", crate::i18n::t("Couldn't open the keyring to keep your router logins safe.")))?;
    Ok(b64(&seal(&key, plain.as_bytes())))
}

/// The saved secret. An error when it can't be decrypted now (keyring unavailable, or the key is gone
/// or not the one it was encrypted with), so callers never mistake it for an empty secret.
pub fn decrypt_secret(enc: &str) -> Result<String, KeyErr> {
    if enc.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, false)?;
    unb64(enc).and_then(|d| open(&key, &d)).and_then(|p| String::from_utf8(p).ok()).ok_or(KeyErr::Keyring)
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
}
