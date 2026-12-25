// SPDX-License-Identifier: GPL-3.0-only
//! The app's settings (AppSettings.kt, NotifySettings.kt, LockPrefs.kt): a JSON file in
//! ~/.config/wrtctrl. Nothing secret: logins live in routers.rs, the lock's keys in lock.rs.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};

/// Notification events (NotifyEvent names).
pub const EVENTS: [&str; 5] = ["UNREACHABLE", "WAN_DOWN", "WAN_UP", "NEW_DEVICE", "UPDATES"];
pub const INTERVALS: [u32; 4] = [15, 30, 60, 120];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// "system", "light", "dark" or "black".
    pub theme: String,
    /// "Colour from wallpaper" (on by default since Ctrl Island): the tones come from the phone's
    /// accent colour instead of WrtCtrl's violet. A new key, so the old switch (off by default before)
    /// doesn't carry over.
    pub wallpaper_colour: bool,
    /// Solid panels instead of glass.
    pub reduce_transparency: bool,
    /// Overlay (storage for settings and installed packages) use, in percent, from which it's flagged.
    pub overlay_warn_percent: u32,
    /// Router memory use (percent) from which it's flagged.
    pub mem_warn_percent: u32,
    /// "Hide in screenshots" (Android FLAG_SECURE). Kept for the settings file; Phosh can't hide windows.
    pub hide_screenshots: bool,
    /// "Hide in recent apps". Kept for the settings file; Phosh can't hide windows.
    pub hide_recents: bool,
    /// The router that's open.
    pub active_router: String,
    /// App lock: ask for the fingerprint or PIN before anything that changes something on a router.
    pub lock_changes: bool,
    /// App lock: "IMMEDIATELY", "MINUTE_1", "MINUTES_5", "MINUTES_15", "HOUR_1" or "RESTART".
    pub lock_timeout: String,
    /// App lock: notifications keep checking while locked (logins only keyring-encrypted).
    pub background_checks: bool,
    /// Background checks are on.
    pub notify_polling: bool,
    /// "Run in the background": WrtCtrl keeps checking after its window closes and starts at login
    /// (NtfyCtrl may wake it). Off: notifications only while it's open.
    pub run_in_background: bool,
    /// Minutes between background checks: 15, 30, 60 or 120.
    pub notify_interval: u32,
    /// Check right away when ntfy pushes.
    pub notify_push: bool,
    /// NotifyEvent names that are switched off.
    pub notify_disabled: BTreeSet<String>,
    /// Your ntfy server, e.g. https://ntfy.example.com.
    pub push_server: String,
    /// The topic WrtCtrl listens on ("up" + random letters, as ntfy's UnifiedPush topics).
    pub push_topic: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            wallpaper_colour: true,
            reduce_transparency: false,
            overlay_warn_percent: 85,
            mem_warn_percent: 85,
            hide_screenshots: false,
            hide_recents: false,
            active_router: String::new(),
            lock_changes: false,
            lock_timeout: "IMMEDIATELY".into(),
            background_checks: false,
            notify_polling: false,
            run_in_background: true,
            notify_interval: 15,
            notify_push: false,
            notify_disabled: BTreeSet::new(),
            push_server: String::new(),
            push_topic: String::new(),
        }
    }
}

impl Prefs {
    /// Seconds away before the app lock asks again; None = only after a restart.
    pub fn lock_timeout_secs(&self) -> Option<i64> {
        match self.lock_timeout.as_str() {
            "MINUTE_1" => Some(60),
            "MINUTES_5" => Some(300),
            "MINUTES_15" => Some(900),
            "HOUR_1" => Some(3600),
            "RESTART" => None,
            _ => Some(0),
        }
    }
    /// The push address the router posts to: <server>/<topic>?up=1 (as ntfy hands out for UnifiedPush).
    pub fn push_endpoint(&self) -> Option<String> {
        if self.push_server.is_empty() || self.push_topic.is_empty() {
            return None;
        }
        Some(format!("{}/{}?up=1", self.push_server.trim_end_matches('/'), self.push_topic))
    }
    pub fn event_on(&self, e: &str) -> bool {
        !self.notify_disabled.contains(e)
    }
    /// Notifications of any kind are on (WrtCtrl keeps running in the background).
    pub fn notifications_in_use(&self) -> bool {
        self.notify_polling
    }
    fn clamp(mut self) -> Self {
        self.overlay_warn_percent = self.overlay_warn_percent.clamp(50, 99);
        self.mem_warn_percent = self.mem_warn_percent.clamp(50, 99);
        if !INTERVALS.contains(&self.notify_interval) {
            self.notify_interval = 15;
        }
        self
    }
}

pub fn dir() -> PathBuf {
    gtk::glib::user_config_dir().join("wrtctrl")
}

/// Offline copies and the background checks' notes (Android's noBackupFilesDir).
pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("wrtctrl")
}

fn path() -> PathBuf {
    dir().join("settings.json")
}

thread_local! {
    static CACHE: RefCell<Option<Prefs>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn(&Prefs)>)>> = const { RefCell::new(Vec::new()) };
}

/// The settings (cached per thread; any thread may call it).
pub fn load() -> Prefs {
    if let Some(p) = CACHE.try_with(|c| c.borrow().clone()).ok().flatten() {
        return p;
    }
    let p = read();
    let _ = CACHE.try_with(|c| c.replace(Some(p.clone())));
    p
}

/// Reads the file again (the background process and the window share it).
pub fn reload() -> Prefs {
    let _ = CACHE.try_with(|c| c.replace(None));
    load()
}

/// Reads the file directly, without any cache (Tokio threads).
pub fn read() -> Prefs {
    let (p, state) = intact::load_checked::<Prefs>(&path());
    let p = p.clamp();
    if !state.suspect() {
        return p;
    }
    // What may have been stricter than it is at the start is so now.
    let p = Prefs { lock_changes: true, background_checks: false, ..p };
    if state == State::Damaged {
        // (A copy of the file as it was is kept, intact.rs.)
        if let Ok(j) = serde_json::to_vec_pretty(&p) {
            let _ = intact::write(&path(), &j);
        }
    }
    p
}

pub fn save(p: &Prefs) {
    if let Ok(j) = serde_json::to_vec_pretty(p) {
        let _ = intact::write(&path(), &j);
    }
    let _ = CACHE.try_with(|c| c.replace(Some(p.clone())));
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f(p);
    }
}

/// Changes the settings with `f` and saves them.
pub fn update(f: impl FnOnce(&mut Prefs)) -> Prefs {
    let mut p = load();
    f(&mut p);
    save(&p);
    p
}

