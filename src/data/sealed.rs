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

use std::path::{Path, PathBuf};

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
    if let Some(d) = target.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = tmp_of(target);
    write_synced(&tmp, bytes)?;
    std::fs::rename(&tmp, target)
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

/// The saved state of a router's background check, or None when there is none (readable) yet.
/// Blocking (keyring): call it off the main thread.
pub fn read_check(router_id: &str) -> Option<String> {
    let p = check_file(router_id);
    let bytes = std::fs::read(&p).ok()?;
    if !is_sealed(&bytes) {
        return String::from_utf8(bytes).ok();
    }
    match keys::get(keys::DATA, false) {
        Ok(k) => match open(&k, &bytes) {
            Some(plain) => String::from_utf8(plain).ok(),
            None => {
                // Damaged, or sealed with a key that's gone: it can be worked out again.
                let _ = std::fs::remove_file(&p);
                None
            }
        },
        Err(KeyErr::None) => {
            let _ = std::fs::remove_file(&p);
            None
        }
        // The keyring can't be asked now: keep the file for the next time.
        Err(KeyErr::Keyring) => None,
    }
}

/// Saves a router's background check state, sealed when there is a data key.
pub fn write_check(router_id: &str, text: &str) {
    let p = check_file(router_id);
    match keys::get(keys::DATA, true) {
        Ok(k) => {
            if !write_sealed_checked(&k, &p, text.as_bytes()) {
                crate::debug("sealed: couldn't write the check state");
            }
        }
        Err(_) => {
            // Without the keyring: an ordinary file, but never over a sealed one (it may open later).
            let sealed = std::fs::read(&p).map(|b| is_sealed(&b)).unwrap_or(false);
            if !sealed {
                let _ = write_atomic(&p, text.as_bytes());
            }
        }
    }
}

/// Seals the ordinary state files (written while the keyring was unavailable). Off the main thread.
pub fn seal_existing() {
    seal_dir(&check_dir());
    seal_dir(&crate::data::notes::dir());
}

fn seal_dir(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    for f in files.iter().filter(|f| f.to_string_lossy().ends_with(".tmp")) {
        let _ = std::fs::remove_file(f);
    }
    let ordinary: Vec<&PathBuf> = files.iter().filter(|f| f.extension().is_some_and(|e| e == "json") && std::fs::read(f).map(|b| !is_sealed(&b)).unwrap_or(false)).collect();
    if ordinary.is_empty() {
        return;
    }
    let Ok(k) = keys::get(keys::DATA, true) else { return };
    for f in ordinary {
        seal_in_place(&k, f);
    }
}

pub fn forget_router(router_id: &str) {
    let _ = std::fs::remove_file(check_file(router_id));
}

#[cfg(test)]
mod tests {
    use super::*;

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
