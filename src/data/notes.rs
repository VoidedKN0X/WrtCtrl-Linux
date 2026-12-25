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
use std::path::PathBuf;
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

fn aside(router_id: &str) -> PathBuf {
    dir().join(format!("{}.json.unreadable", sanitize(router_id)))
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

/// Runs [seal] on the notes' folder while no note is being saved.
pub fn sealing(seal: fn(&std::path::Path) -> bool) -> bool {
    // (Asked before: whoever saves a note doesn't wait for the keyring because of this.)
    let _ = keys::get(keys::DATA, false);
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
/// saved. Does nothing when they can be opened after all.
pub fn start_empty(router_id: &str) {
    let _g = STORE.lock();
    if read(router_id).is_some() {
        mark(router_id, false);
        return;
    }
    let _ = std::fs::remove_file(aside(router_id));
    let ok = std::fs::rename(file(router_id), aside(router_id)).is_ok();
    mark(router_id, !ok);
}

/// A router was removed: everything kept about its devices goes.
pub fn forget(router_id: &str) {
    let _g = STORE.lock();
    let _ = std::fs::remove_file(file(router_id));
    let _ = std::fs::remove_file(aside(router_id));
    mark(router_id, false);
}
