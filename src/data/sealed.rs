// SPDX-License-Identifier: GPL-3.0-only
//! Files encrypted at rest (SealedFile.kt, SealedCache.kt): the background checks' notes (every device
//! they have seen) and the device nicknames and notes, sealed with AES-256-GCM under the data key from
//! the keyring:
//!
//!     "WRTCTRL-REST1" | IV (12) | ciphertext + tag (16), the marker as associated data
//!
//! A file without the marker is an ordinary file and is read as it is. A file is only ever replaced,
//! in one step, by a copy that was written out in full, synced, read back and checked.
//!
//! This module also holds the background checks' saved state ([read_check] / [write_check]), which
//! can be worked out again: a sealed state the data key can't open is dropped, but only when the
//! keyring answered (never while it can't be reached).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use rand::RngCore;

use crate::data::keys::{self, KeyErr};
use crate::data::prefs;

const MAGIC: &[u8] = b"WRTCTRL-REST1";

pub fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let c = aes_gcm::Aes256Gcm::new_from_slice(key).expect("key length");
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&iv);
    out.extend(c.encrypt(aes_gcm::Nonce::from_slice(&iv), Payload { msg: plain, aad: MAGIC }).expect("encrypt"));
    out
}

/// Decrypts what [seal] made; None for a wrong key or a damaged file.
pub fn open(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    let body = sealed.strip_prefix(MAGIC)?;
    if body.len() < 12 + 16 {
        return None;
    }
    let c = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    c.decrypt(aes_gcm::Nonce::from_slice(&body[..12]), Payload { msg: &body[12..], aad: MAGIC }).ok()
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Writes `bytes` to `tmp`, syncs it and renames it over `target` in one step.
pub fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::intact::write(target, bytes)
}

fn tmp_of(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Writes `plain` sealed to `target`: the sealed copy goes to a temporary file, is synced, read back,
/// decrypted and compared, and only then renamed over `target`. False (and `target` untouched) on any
/// failure.
pub fn write_sealed_checked(key: &[u8; 32], target: &Path, plain: &[u8]) -> bool {
    let tmp = tmp_of(target);
    let ok = (|| -> Option<()> {
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).ok()?;
        }
        write_synced(&tmp, &seal(key, plain)).ok()?;
        let back = std::fs::read(&tmp).ok()?;
        if open(key, &back)? != plain {
            return None;
        }
        std::fs::rename(&tmp, target).ok()
    })()
    .is_some();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
    }
    ok
}

/// Turns the ordinary file `path` into a sealed one, never without a readable copy.
pub fn seal_in_place(key: &[u8; 32], path: &Path) -> bool {
    let Ok(plain) = std::fs::read(path) else { return false };
    if is_sealed(&plain) {
        return true;
    }
    write_sealed_checked(key, path, &plain)
}

// ---------------------------------------------------------------- the background checks' state

fn check_dir() -> PathBuf {
    prefs::data_dir().join("notify")
}

fn check_file(router_id: &str) -> PathBuf {
    check_dir().join(format!("{}.json", sanitize(router_id)))
}

pub fn sanitize(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

/// What each router's check already told: the last state, and whether it's on the disk. Without it the same
/// notification would come again at every check while the keyring is silent.
#[derive(Default)]
pub struct Checks(Mutex<BTreeMap<String, (String, bool)>>);

static CHECKS: Checks = Checks(Mutex::new(BTreeMap::new()));

/// The keyring can't be asked now, so it isn't known what was told already. (That isn't "nothing".)
#[derive(Debug, PartialEq)]
pub struct Unknown;

impl Checks {
    pub fn get(&self, dir: &Path, id: &str, key: impl FnOnce() -> Result<[u8; 32], KeyErr>) -> Result<Option<String>, Unknown> {
        if let Some((text, _)) = self.0.lock().unwrap().get(id) {
            return Ok(Some(text.clone()));
        }
        let p = dir.join(format!("{}.json", sanitize(id)));
        let bytes = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Unknown),
        };
        if !is_sealed(&bytes) {
            // (From an earlier version: sealed with the next save.)
            return Ok(String::from_utf8(bytes).ok());
        }
        let plain = match key() {
            Ok(k) => open(&k, &bytes),
            Err(KeyErr::None) => None,
            Err(KeyErr::Keyring) => return Err(Unknown),
        };
        if plain.is_none() {
            // Damaged, or sealed with a key that's gone: it can be worked out again.
            let _ = std::fs::remove_file(&p);
        }
        Ok(plain.and_then(|b| String::from_utf8(b).ok()))
    }

    pub fn set(&self, id: &str, text: String) {
        self.0.lock().unwrap().insert(id.to_string(), (text, false));
    }

    /// Writes what isn't on the disk yet; never as an ordinary file. False: something still isn't.
    pub fn save(&self, dir: &Path, key: Option<[u8; 32]>) -> bool {
        // (Held while writing: forget() can't come in between and have its file written again.)
        let mut all = self.0.lock().unwrap();
        for (id, (text, saved)) in all.iter_mut().filter(|(_, (_, saved))| !saved) {
            let Some(k) = key else { return false };
            *saved = write_sealed_checked(&k, &dir.join(format!("{}.json", sanitize(id))), text.as_bytes());
        }
        all.values().all(|(_, saved)| *saved)
    }

    pub fn forget(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }
}

/// The saved state of a router's background check, None when there is none yet.
/// Blocking (keyring): call it off the main thread.
pub fn read_check(router_id: &str) -> Result<Option<String>, Unknown> {
    CHECKS.get(&check_dir(), router_id, || keys::get(keys::DATA, false))
}

/// Keeps a router's background check state, on the disk as soon as the keyring answers.
pub fn write_check(router_id: &str, text: &str) {
    CHECKS.set(router_id, text.to_string());
    if !save_checks() {
        super::later::later(seal_existing);
    }
}

fn save_checks() -> bool {
    CHECKS.save(&check_dir(), keys::get(keys::DATA, true).ok())
}

/// Seals the ordinary files (written while the keyring was unavailable), and saves what still waits. False: the
/// keyring didn't answer. Off the main thread.
pub fn seal_existing() -> bool {
    // Asked once, before the locks: nobody waits for the keyring because of this.
    let key = keys::get(keys::DATA, true).ok();
    let checks = CHECKS.save(&check_dir(), key) && {
        // (Held: an ordinary file from before never goes over one that was just saved.)
        let _g = CHECKS.0.lock().unwrap();
        seal_dir(&check_dir(), key)
    };
    crate::data::notes::sealing(|dir| seal_dir(dir, key)) && checks
}

/// Without a key it only looks whether something ordinary is left.
fn seal_dir(dir: &Path, key: Option<[u8; 32]>) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return true };
    let files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    for f in files.iter().filter(|f| f.to_string_lossy().ends_with(".tmp")) {
        let _ = std::fs::remove_file(f);
    }
    let ordinary: Vec<&PathBuf> = files.iter().filter(|f| f.extension().is_some_and(|e| e == "json") && std::fs::read(f).map(|b| !is_sealed(&b)).unwrap_or(false)).collect();
    if ordinary.is_empty() {
        return true;
    }
    let Some(k) = key else { return false };
    ordinary.into_iter().filter(|f| !seal_in_place(&k, f)).count() == 0
}

pub fn forget_router(router_id: &str) {
    CHECKS.forget(router_id);
    let _ = std::fs::remove_file(check_file(router_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_keyring_forgets_nothing() {
        let d = std::env::temp_dir().join(format!("wrtctrl-checks-{}", std::process::id()));
        let file = d.join("one.json");
        let silent = || Err(KeyErr::Keyring);
        let c = Checks::default();
        assert_eq!(c.get(&d, "one", silent), Ok(None), "never checked");
        // Silent: what was told stays known, and nothing is written in the open.
        c.set("one", "told".into());
        assert!(!c.save(&d, None));
        assert!(!file.exists());
        assert_eq!(c.get(&d, "one", silent), Ok(Some("told".into())));
        // It answers.
        assert!(c.save(&d, Some([7; 32])));
        assert!(is_sealed(&std::fs::read(&file).unwrap()));
        // A new start while it's silent again: not "nothing told yet".
        let new = Checks::default();
        assert_eq!(new.get(&d, "one", silent), Err(Unknown));
        assert_eq!(new.get(&d, "one", || Ok([7; 32])), Ok(Some("told".into())));
        // Removed: also from memory.
        c.forget("one");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(c.get(&d, "one", silent), Ok(None));
        // An ordinary file waits for the key, and is left as it was until then.
        std::fs::write(d.join("old.json"), "old").unwrap();
        assert!(!seal_dir(&d, None));
        assert_eq!(std::fs::read(d.join("old.json")).unwrap(), b"old");
        assert!(seal_dir(&d, Some([7; 32])));
        assert_eq!(open(&[7; 32], &std::fs::read(d.join("old.json")).unwrap()).unwrap(), b"old");
        assert!(seal_dir(&d, None), "nothing ordinary left");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn seal_open_checked() {
        let k = [3u8; 32];
        let s = seal(&k, b"{\"a\":1}");
        assert!(is_sealed(&s));
        assert_eq!(open(&k, &s).unwrap(), b"{\"a\":1}");
        assert!(open(&[4u8; 32], &s).is_none());
        let mut bad = s.clone();
        let n = bad.len() - 1;
        bad[n] ^= 1;
        assert!(open(&k, &bad).is_none());
        assert!(!is_sealed(b"{}"));
        let dir = std::env::temp_dir().join(format!("wrtctrl-sealed-{}", std::process::id()));
        let f = dir.join("x.json");
        assert!(write_sealed_checked(&k, &f, b"hello"));
        assert_eq!(open(&k, &std::fs::read(&f).unwrap()).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
