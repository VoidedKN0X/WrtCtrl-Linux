// SPDX-License-Identifier: GPL-3.0-only
//! WrtCtrl's settings as a JSON file the user keeps (SettingsBackup.kt): the app settings and the saved
//! routers (name, address, username, read-only), and nothing secret. Passwords, sessions, the app
//! lock, pinned certificates, device nicknames and notes and the push address are never written, and
//! none are read from a file. The app lock's own settings are left out too, so a file can't weaken or
//! switch off the lock.

use serde::{Deserialize, Serialize};

use crate::data::prefs::{self, Prefs};
use crate::data::routers::{self, address, Router};

pub const FORMAT: &str = "wrtctrl-settings";
pub const VERSION: i64 = 1;
/// A settings file is a few kilobytes; anything far bigger isn't one.
pub const MAX_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SettingsBackup {
    pub format: String,
    pub version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    pub settings: BackupSettings,
    pub routers: Vec<BackupRouter>,
}

/// App settings; every field is optional so a file from an older or newer version imports what it has.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_color: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_screenshots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_recents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_warn_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_warn_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notify_events: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notify_interval_minutes: Option<u32>,
}

/// A saved router without anything secret.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupRouter {
    pub name: String,
    pub url: String,
    pub username: String,
    pub read_only: bool,
}

/// What an import would do, worked out before anything changes, to show and confirm.
#[derive(Clone, Debug, Default)]
pub struct ImportPlan {
    /// Routers in the file that aren't set up here yet (by address and username): added without a password.
    pub to_add: Vec<BackupRouter>,
    /// Routers in the file that are already here: left exactly as they are.
    pub already_here: Vec<BackupRouter>,
    /// The ones of `to_add` with a plain http:// address.
    pub plain_http: Vec<BackupRouter>,
}

/// Why a file can't be imported.
#[derive(Debug, PartialEq, Eq)]
pub enum BackupError {
    NotValid,
    Newer,
}

/// Android's theme names ↔ ours.
fn theme_to_file(t: &str) -> &'static str {
    match t {
        "light" => "LIGHT",
        "dark" => "DARK",
        "black" => "BLACK",
        _ => "SYSTEM",
    }
}

fn theme_from_file(t: &str) -> Option<&'static str> {
    match t {
        "LIGHT" => Some("light"),
        "DARK" => Some("dark"),
        "BLACK" => Some("black"),
        "SYSTEM" => Some("system"),
        _ => None,
    }
}

/// Everything that goes into a settings file.
pub fn current(created_at: String) -> SettingsBackup {
    let p = prefs::load();
    let mut events: Vec<String> = prefs::EVENTS.iter().filter(|e| p.event_on(e)).map(|e| e.to_string()).collect();
    events.sort();
    SettingsBackup {
        format: FORMAT.into(),
        version: VERSION,
        app_version: Some(env!("CARGO_PKG_VERSION").into()),
        created_at: Some(created_at),
        settings: BackupSettings {
            theme: Some(theme_to_file(&p.theme).into()),
            dynamic_color: Some(p.wallpaper_colour),
            hide_screenshots: Some(p.hide_screenshots),
            hide_recents: Some(p.hide_recents),
            overlay_warn_percent: Some(p.overlay_warn_percent),
            mem_warn_percent: Some(p.mem_warn_percent),
            notify_events: Some(events),
            notify_interval_minutes: Some(p.notify_interval),
        },
        routers: routers::all().into_iter().map(|r| BackupRouter { name: r.name, url: r.url, username: r.username, read_only: r.read_only }).collect(),
    }
}

pub fn encode(b: &SettingsBackup) -> String {
    serde_json::to_string_pretty(b).unwrap_or_default()
}

fn is_address(url: &str) -> bool {
    url.len() <= 300 && (url.starts_with("http://") || url.starts_with("https://")) && !url.chars().any(char::is_whitespace)
}

/// Reads and checks a settings file.
pub fn parse(text: &str) -> Result<SettingsBackup, BackupError> {
    let b: SettingsBackup = serde_json::from_str(text).map_err(|_| BackupError::NotValid)?;
    if b.format != FORMAT {
        return Err(BackupError::NotValid);
    }
    if b.version > VERSION {
        return Err(BackupError::Newer);
    }
    if b.routers.len() > 50 || b.routers.iter().any(|r| !is_address(&r.url) || r.name.len() > 200 || r.username.len() > 200) {
        return Err(BackupError::NotValid);
    }
    Ok(b)
}

fn key(url: &str, username: &str) -> String {
    format!("{}\n{}", url.trim_end_matches('/').to_lowercase(), username)
}

/// Sorts the file's routers into new ones and ones already set up here (by address and username).
pub fn plan(b: &SettingsBackup, existing: &[(String, String)]) -> ImportPlan {
    let have: Vec<String> = existing.iter().map(|(u, n)| key(u, n)).collect();
    let mut seen = vec![];
    let mut plan = ImportPlan::default();
    for r in &b.routers {
        let k = key(&r.url, &r.username);
        if seen.contains(&k) {
            continue;
        }
        seen.push(k.clone());
        if have.contains(&k) {
            plan.already_here.push(r.clone());
        } else {
            if r.url.starts_with("http://") {
                plan.plain_http.push(r.clone());
            }
            plan.to_add.push(r.clone());
        }
    }
    plan
}

/// "Hide in screenshots" and "Hide in recent apps" can be switched on by a file, never off.
pub fn keep_hidden(current: bool, from_file: Option<bool>) -> bool {
    current || from_file == Some(true)
}

/// Applies a settings file: the app settings it holds replace the ones here, and `add` (routers that
/// aren't here yet) are saved without a password and without a trusted certificate. Returns how many
/// routers were added.
pub fn apply(b: &SettingsBackup, add: &[BackupRouter]) -> anyhow::Result<usize> {
    let s = &b.settings;
    prefs::update(|p: &mut Prefs| {
        if let Some(t) = s.theme.as_deref().and_then(theme_from_file) {
            p.theme = t.into();
        }
        if let Some(d) = s.dynamic_color {
            p.wallpaper_colour = d;
        }
        p.hide_screenshots = keep_hidden(p.hide_screenshots, s.hide_screenshots);
        p.hide_recents = keep_hidden(p.hide_recents, s.hide_recents);
        if let Some(v) = s.overlay_warn_percent.filter(|v| (50..=99).contains(v)) {
            p.overlay_warn_percent = v;
        }
        if let Some(v) = s.mem_warn_percent.filter(|v| (50..=99).contains(v)) {
            p.mem_warn_percent = v;
        }
        if let Some(ev) = &s.notify_events {
            p.notify_disabled = prefs::EVENTS.iter().filter(|e| !ev.iter().any(|x| x == *e)).map(|e| e.to_string()).collect();
        }
        if let Some(m) = s.notify_interval_minutes.filter(|m| prefs::INTERVALS.contains(m)) {
            p.notify_interval = m;
        }
    });
    let list: Vec<Router> = add
        .iter()
        .filter_map(|r| {
            let url = address::normalize(&r.url)?;
            let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
            Some(Router { name: if r.name.trim().is_empty() { host } else { r.name.clone() }, url, username: r.username.clone(), read_only: r.read_only, ..Default::default() })
        })
        .collect();
    let n = routers::add_without_secrets(list)?;
    if prefs::load().active_router.is_empty() {
        if let Some(first) = routers::all().first() {
            prefs::update(|p| p.active_router = first.id.clone());
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_plan() {
        let text = r#"{"format":"wrtctrl-settings","version":1,"settings":{"theme":"DARK","hideScreenshots":false},"routers":[{"name":"Main","url":"http://192.168.1.1","username":"wrtctrl"},{"name":"AP","url":"https://ap.lan","username":"root","readOnly":true},{"name":"Main again","url":"http://192.168.1.1/","username":"wrtctrl"}]}"#;
        let b = parse(text).unwrap();
        let p = plan(&b, &[("https://ap.lan".into(), "root".into())]);
        assert_eq!(p.to_add.len(), 1);
        assert_eq!(p.already_here.len(), 1);
        assert_eq!(p.plain_http.len(), 1);
        assert_eq!(parse(r#"{"format":"wrtctrl-settings","version":9}"#).unwrap_err(), BackupError::Newer);
        assert_eq!(parse(r#"{"format":"other","version":1}"#).unwrap_err(), BackupError::NotValid);
        assert_eq!(parse(r#"{"format":"wrtctrl-settings","version":1,"routers":[{"url":"ftp://x"}]}"#).unwrap_err(), BackupError::NotValid);
        assert!(keep_hidden(true, Some(false)));
        assert!(keep_hidden(false, Some(true)));
        assert!(!keep_hidden(false, None));
    }
}
