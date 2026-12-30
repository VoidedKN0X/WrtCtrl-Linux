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

use std::collections::BTreeMap;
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

/// Why notes don't open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shut {
    /// The keyring didn't answer: they may open in a moment.
    Silent,
    /// The keyring has no key for them, or one that doesn't fit, or the file can't be read.
    Unreadable,
}

static UNREADABLE: Mutex<BTreeMap<String, Shut>> = Mutex::new(BTreeMap::new());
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

fn mark(router_id: &str, shut: Option<Shut>) {
    if let Ok(mut u) = UNREADABLE.lock() {
        match shut {
            Some(why) => _ = u.insert(router_id.to_string(), why),
            None => _ = u.remove(router_id),
        }
    }
}

/// Why the notes of `router_id` couldn't be opened at the last read (the Clients screens say so); None when they could.
pub fn shut(router_id: &str) -> Option<Shut> {
    UNREADABLE.lock().ok().and_then(|u| u.get(router_id).copied())
}

/// The notes of `router_id` as JSON text ("{}" when there are none), or why they can't be opened.
fn read(router_id: &str, key: Key) -> Result<String, Shut> {
    read_file(&file(router_id), || key.unwrap_or_else(|| keys::get(keys::DATA, false)))
}

/// What the keyring says about the key; None: not asked, as the notes aren't encrypted (yet).
type Key = Option<Result<[u8; 32], keys::KeyErr>>;

/// The key to the notes of `router_id`, asked for before [STORE] is held: the window may need that while the keyring's
/// question is up.
fn key_of(router_id: &str) -> Key {
    std::fs::read(file(router_id)).is_ok_and(|b| sealed::is_sealed(&b)).then(|| keys::get(keys::DATA, false))
}

fn read_file(p: &Path, key: impl FnOnce() -> Result<[u8; 32], keys::KeyErr>) -> Result<String, Shut> {
    let Ok(bytes) = std::fs::read(p) else {
        return if p.exists() { Err(Shut::Unreadable) } else { Ok("{}".into()) };
    };
    if !sealed::is_sealed(&bytes) {
        return String::from_utf8(bytes).map_err(|_| Shut::Unreadable);
    }
    let key = key().map_err(|e| if matches!(e, keys::KeyErr::Keyring) { Shut::Silent } else { Shut::Unreadable })?;
    sealed::open(&key, &bytes).and_then(|b| String::from_utf8(b).ok()).ok_or(Shut::Unreadable)
}

/// Runs [seal] on the notes' folder while no note is being saved. [seal] must not ask the keyring.
pub fn sealing(seal: impl FnOnce(&std::path::Path) -> bool) -> bool {
    let _g = STORE.lock();
    seal(&dir())
}

enum Saved {
    Sealed,
    /// No keyring right now: an ordinary file, sealed as soon as there is one.
    Plain,
    Not,
}

fn write(p: &Path, json: &str, key: Result<[u8; 32], keys::KeyErr>) -> Saved {
    let existing = std::fs::read(p).ok();
    if existing.is_some() && read_file(p, || key).is_err() {
        // Only a file that can be opened may be replaced.
        return Saved::Not;
    }
    let (ok, how) = match key {
        Ok(k) => (sealed::write_sealed_checked(&k, p, json.as_bytes()), Saved::Sealed),
        // Never an ordinary file over a sealed one.
        Err(_) if existing.as_deref().is_some_and(sealed::is_sealed) => return Saved::Not,
        Err(_) => (sealed::write_atomic(p, json.as_bytes()).is_ok(), Saved::Plain),
    };
    if ok { how } else { Saved::Not }
}

/// What can't be read costs only itself, and a copy of the file is kept (intact.rs). None: that copy couldn't
/// be made, so nothing may be written over the file.
fn parse(p: &Path, text: &str) -> Option<BTreeMap<String, ClientNote>> {
    let (map, state) = intact::parse(p, text.as_bytes());
    (state != intact::State::Untouchable).then_some(map)
}

/// One note into the file [p]. Err: the notes there can't be opened.
fn put(p: &Path, mac: &str, note: ClientNote, key: Result<[u8; 32], keys::KeyErr>) -> Result<Saved, Shut> {
    let text = read_file(p, || key)?;
    let Some(mut map) = parse(p, &text) else { return Ok(Saved::Not) };
    if note.nickname.trim().is_empty() && note.note.trim().is_empty() {
        map.remove(mac);
    } else {
        map.insert(mac.to_string(), note);
    }
    Ok(serde_json::to_string(&map).map_or(Saved::Not, |j| write(p, &j, key)))
}

/// Every nickname and note of `router_id`'s devices, by MAC address. Empty when they can't be opened
/// (see [shut]).
pub fn all(router_id: &str) -> BTreeMap<String, ClientNote> {
    let key = key_of(router_id);
    let _g = STORE.lock();
    let text = read(router_id, key);
    mark(router_id, text.as_ref().err().copied());
    text.ok().and_then(|t| parse(&file(router_id), &t)).unwrap_or_default()
}

/// Saves the nickname and note of `mac`. False when nothing was saved: the saved notes can't be
/// opened (they are never overwritten), or writing failed.
pub fn set(router_id: &str, mac: &str, note: ClientNote) -> bool {
    // (Made when there is none yet, but never for notes that another key opens.)
    let key = key_of(router_id).unwrap_or_else(|| keys::get(keys::DATA, true));
    let _g = STORE.lock();
    // Removed while the keyring was asked: nothing is left behind for it. (remove() takes it off the list first.)
    if !super::routers::current().iter().any(|r| r.id == router_id) {
        return false;
    }
    let saved = put(&file(router_id), mac, note, key);
    mark(router_id, saved.as_ref().err().copied());
    if let Ok(Saved::Plain) = saved {
        super::later::later(sealed::seal_existing);
    }
    matches!(saved, Ok(Saved::Sealed | Saved::Plain))
}

/// "Try again": asks the keyring for the key again (it may show its password question once more) and looks whether
/// the notes open now.
pub fn retry(router_id: &str) {
    super::guard::ask_again();
    keys::forget_cached(keys::DATA);
    let key = key_of(router_id);
    let _g = STORE.lock();
    mark(router_id, read(router_id, key).err());
}

/// "Start empty": sets notes that can't be opened aside (renamed, not deleted), so new ones can be
/// saved. Does nothing when they can be opened after all. False: they couldn't be set aside.
pub fn start_empty(router_id: &str) -> bool {
    let key = key_of(router_id);
    let _g = STORE.lock();
    let why = match read(router_id, key) {
        Ok(_) => {
            mark(router_id, None);
            return true;
        }
        Err(why) => why,
    };
    // (Without an answer from the keyring nothing is known about them.)
    let ok = why != Shut::Silent && set_aside(&file(router_id));
    mark(router_id, (!ok).then_some(why));
    ok
}

/// A router was removed: everything kept about its devices goes.
pub fn forget(router_id: &str) {
    let _g = STORE.lock();
    remove_all(&file(router_id));
    mark(router_id, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_keyring_says_nothing_about_the_notes() {
        let d = std::env::temp_dir().join(format!("wrtctrl-notes-shut-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("one.json");
        let k = [7u8; 32];
        assert_eq!(read_file(&p, || Err(keys::KeyErr::Keyring)).unwrap(), "{}", "no file is no file");
        assert!(sealed::write_sealed_checked(&k, &p, b"{\"a\":{}}"));
        let file = std::fs::read(&p).unwrap();
        assert_eq!(read_file(&p, || Err(keys::KeyErr::Keyring)), Err(Shut::Silent));
        // It answers: there is no key, or one that doesn't fit, or the right one.
        assert_eq!(read_file(&p, || Err(keys::KeyErr::None)), Err(Shut::Unreadable));
        assert_eq!(read_file(&p, || Ok([8; 32])), Err(Shut::Unreadable));
        assert_eq!(read_file(&p, || Ok(k)).unwrap(), "{\"a\":{}}");
        assert_eq!(std::fs::read(&p).unwrap(), file, "untouched");
        let _ = std::fs::remove_dir_all(&d);
    }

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

    #[test]
    fn notes_that_cannot_be_opened_stay_as_they_are() {
        let d = std::env::temp_dir().join(format!("wrtctrl-notes-put-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (p, k) = (d.join("r.json"), [7u8; 32]);
        let note = || ClientNote { nickname: "Attic".into(), ..Default::default() };
        // No keyring: an ordinary file, and another note goes in as well.
        assert!(matches!(put(&p, "aa", note(), Err(keys::KeyErr::Keyring)), Ok(Saved::Plain)));
        assert!(matches!(put(&p, "bb", note(), Err(keys::KeyErr::Keyring)), Ok(Saved::Plain)));
        assert!(!sealed::is_sealed(&std::fs::read(&p).unwrap()));
        // With the key it's sealed, and holds all three.
        assert!(matches!(put(&p, "cc", note(), Ok(k)), Ok(Saved::Sealed)));
        let before = std::fs::read(&p).unwrap();
        assert!(sealed::is_sealed(&before));
        assert_eq!(parse(&p, &read_file(&p, || Ok(k)).unwrap()).unwrap().len(), 3);
        // The key is missing, the keyring is silent, the key is another one: nothing is saved over it.
        for (key, why) in [(Err(keys::KeyErr::None), Shut::Unreadable), (Err(keys::KeyErr::Keyring), Shut::Silent), (Ok([8; 32]), Shut::Unreadable)] {
            assert_eq!(put(&p, "dd", note(), key).err(), Some(why));
            assert!(std::fs::read(&p).unwrap() == before);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
