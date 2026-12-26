// SPDX-License-Identifier: GPL-3.0-only
//! Nicknames and notes for devices, per router (ClientNotes.kt, NotesStore.kt). Kept on the phone only,
//! never sent to the router, and encrypted at rest: one sealed file per router in
//! ~/.local/share/wrtctrl/client_notes (see sealed.rs). The user typed these in and they exist nowhere
//! else, so nothing here may lose them:
//!
//! - a sealed file that can't be opened (the keyring is unavailable, the key is gone or the file is
//!   damaged) is never deleted or overwritten: [all] reports it as unreadable and [set] refuses, until
//!   "Start empty" ([start_empty]) renames it out of the way;
//! - without the keyring and without a sealed file, notes are saved as an ordinary file and sealed
//!   once the keyring answers again.
//!
//! Everything here can ask the keyring: call it off the main thread.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::data::keys;
use crate::data::sealed::{self, sanitize};
use crate::intact;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientNote {
    pub nickname: String,
    pub note: String,
}

static UNREADABLE: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static STORE: Mutex<()> = Mutex::new(());

pub fn dir() -> PathBuf {
    crate::data::prefs::data_dir().join("client_notes")
}

fn file(router_id: &str) -> PathBuf {
    dir().join(format!("{}.json", sanitize(router_id)))
}

/// Where notes that can't be opened are set aside: a name of its own each time, never over earlier ones.
fn aside(p: &Path) -> std::io::Result<PathBuf> {
    let name = |n: u32| {
        let mut s = p.as_os_str().to_owned();
        s.push(if n == 1 { ".unreadable".to_string() } else { format!(".unreadable.{n}") });
        PathBuf::from(s)
    };
    for n in 1.. {
        // (Not to be seen is not free.)
        match name(n).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(name(n)),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

fn set_aside(p: &Path) -> bool {
    aside(p).and_then(|to| std::fs::rename(p, to)).is_ok()
}

/// The file [p] and everything kept beside it ("<name>.unreadable", its copies).
fn remove_all(p: &Path) {
    let (Some(dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().strip_prefix(name).is_some_and(|r| r.is_empty() || r.starts_with('.')) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn mark(router_id: &str, cant_open: bool) {
    if let Ok(mut u) = UNREADABLE.lock() {
        let set = u.get_or_insert_with(HashSet::new);
        if cant_open {
            set.insert(router_id.to_string());
        } else {
            set.remove(router_id);
        }
    }
}

/// Whether the notes of `router_id` couldn't be opened at the last read (the Clients screens say so).
pub fn is_unreadable(router_id: &str) -> bool {
    UNREADABLE.lock().ok().and_then(|u| u.as_ref().map(|s| s.contains(router_id))).unwrap_or(false)
}

/// The notes of `router_id` as JSON text ("{}" when there are none), or None when they can't be opened.
fn read(router_id: &str) -> Option<String> {
    let p = file(router_id);
    let Ok(bytes) = std::fs::read(&p) else {
        return if p.exists() { None } else { Some("{}".into()) };
    };
    if !sealed::is_sealed(&bytes) {
        return String::from_utf8(bytes).ok();
    }
    let key = keys::get(keys::DATA, false).ok()?;
    sealed::open(&key, &bytes).and_then(|b| String::from_utf8(b).ok())
}

/// Runs [seal] on the notes' folder while no note is being saved. [seal] must not ask the keyring.
pub fn sealing(seal: impl FnOnce(&std::path::Path) -> bool) -> bool {
    let _g = STORE.lock();
    seal(&dir())
}

fn write(router_id: &str, json: &str) -> bool {
    let p = file(router_id);
    let existing = std::fs::read(&p).ok();
    if existing.is_some() && read(router_id).is_none() {
        // Only a file that can be opened may be replaced.
        return false;
    }
    match keys::get(keys::DATA, true) {
        Ok(k) => sealed::write_sealed_checked(&k, &p, json.as_bytes()),
        Err(_) => {
            // No keyring right now: an ordinary file, never over a sealed one.
            if existing.as_deref().is_some_and(sealed::is_sealed) {
                return false;
            }
            super::later::later(sealed::seal_existing);
            sealed::write_atomic(&p, json.as_bytes()).is_ok()
        }
    }
}

/// What can't be read costs only itself, and a copy of the file is kept (intact.rs). None: that copy couldn't
/// be made, so nothing may be written over the file.
fn parse(router_id: &str, text: &str) -> Option<BTreeMap<String, ClientNote>> {
    let (map, state) = intact::parse(&file(router_id), text.as_bytes());
    (state != intact::State::Untouchable).then_some(map)
}

/// Every nickname and note of `router_id`'s devices, by MAC address. Empty when they can't be opened
/// (see [is_unreadable]).
pub fn all(router_id: &str) -> BTreeMap<String, ClientNote> {
    let _g = STORE.lock();
    let text = read(router_id);
    mark(router_id, text.is_none());
    text.and_then(|t| parse(router_id, &t)).unwrap_or_default()
}

/// Saves the nickname and note of `mac`. False when nothing was saved: the saved notes can't be
/// opened (they are never overwritten), or writing failed.
pub fn set(router_id: &str, mac: &str, note: ClientNote) -> bool {
    let _g = STORE.lock();
    let Some(text) = read(router_id) else {
        mark(router_id, true);
        return false;
    };
    mark(router_id, false);
    let Some(mut map) = parse(router_id, &text) else { return false };
    if note.nickname.trim().is_empty() && note.note.trim().is_empty() {
        map.remove(mac);
    } else {
        map.insert(mac.to_string(), note);
    }
    match serde_json::to_string(&map) {
        Ok(j) => write(router_id, &j),
        Err(_) => false,
    }
}

/// "Try again": asks the keyring for the key again and looks whether the notes open now.
pub fn retry(router_id: &str) {
    keys::forget_cached(keys::DATA);
    let _g = STORE.lock();
    mark(router_id, read(router_id).is_none());
}

/// "Start empty": sets notes that can't be opened aside (renamed, not deleted), so new ones can be
/// saved. Does nothing when they can be opened after all. False: they couldn't be set aside.
pub fn start_empty(router_id: &str) -> bool {
    let _g = STORE.lock();
    if read(router_id).is_some() {
        mark(router_id, false);
        return true;
    }
    let ok = set_aside(&file(router_id));
    mark(router_id, !ok);
    ok
}

/// A router was removed: everything kept about its devices goes.
pub fn forget(router_id: &str) {
    let _g = STORE.lock();
    remove_all(&file(router_id));
    mark(router_id, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_aside_twice_keeps_both() {
        let d = std::env::temp_dir().join(format!("wrtctrl-notes-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("one.json");
        for text in ["first", "second", "third"] {
            std::fs::write(&p, text).unwrap();
            assert!(set_aside(&p) && !p.exists());
        }
        let read = |n: &str| std::fs::read_to_string(d.join(n)).unwrap_or_default();
        assert_eq!([read("one.json.unreadable"), read("one.json.unreadable.2"), read("one.json.unreadable.3")], ["first", "second", "third"]);
        assert!(!set_aside(&p), "nothing there");
        // The router goes: all of its own, nothing of another's.
        std::fs::write(&p, "new").unwrap();
        std::fs::write(d.join("one.jsonb"), "x").unwrap();
        std::fs::write(d.join("someone.json"), "x").unwrap();
        remove_all(&p);
        let mut left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["one.jsonb", "someone.json"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
