// SPDX-License-Identifier: GPL-3.0-only
//! Settings (SettingsScreen.kt): notifications, appearance, privacy and security (the app lock),
//! warning thresholds, and export and import (BackupSection.kt); and the router list
//! (RoutersScreen.kt).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::backup::{self, BackupError};
use crate::data::{fprint, lock, prefs, routers, session};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::lock as lock_ui;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

pub fn open(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill: Rc<dyn Fn()> = {
        let (holder, win) = (holder.clone(), win.clone());
        Rc::new(move || {
            super::widgets::let_go(&holder);
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
            }
            holder.append(&content(&win));
        })
    };
    fill();
    let (page, _) = widgets::page(t("Settings"), &widgets::scroll(&holder));
    // The lock may have been turned on or off on a PIN screen: show it as it is now.
    let f2 = fill.clone();
    page.connect_showing(move |_| f2());
    win.push(&page);
}

fn content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let s = prefs::load();

    let g = Group::new(Some(t("Notifications")));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Notifications"), Some(t("Router down, WAN, new devices, updates")), Some("preferences-system-notifications-symbolic"), move || crate::ui::notifications::open(&w)));
    body.append(&g.root);

    let g = Group::new(Some(t("Appearance")));
    g.add(&widgets::choice_row(
        win,
        t("Theme"),
        Some("weather-clear-night-symbolic"),
        vec![("system".to_string(), t("Follow system").to_string()), ("light".into(), t("Light").into()), ("dark".into(), t("Dark").into()), ("black".into(), t("Pure black").into())],
        s.theme.clone(),
        |v| {
            prefs::update(|p| p.theme = v.clone());
            crate::theme::apply(&v);
        },
    ));
    g.add(&widgets::switch_row(t("Colour from wallpaper"), Some(t("Use your wallpaper's colour as the accent instead of this app's own")), None, s.wallpaper_colour, |on| {
        let p = prefs::update(|p| p.wallpaper_colour = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    g.add(&widgets::switch_row(t("Reduce transparency"), Some(t("Solid panels instead of glass, nothing blurred")), None, s.reduce_transparency, |on| {
        let p = prefs::update(|p| p.reduce_transparency = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    body.append(&g.root);

    let lock_on = lock::enabled();
    let footer = format!(
        "{}\n\n{}",
        t("The app PIN is never stored. It is checked with a key in the phone's keyring, and after 5 wrong tries you have to wait (30 seconds, doubling up to 15 minutes). Forgot it? The lock screen can remove your routers so you can add them again."),
        t("Signing in to a router and the lock and PIN screens are always kept out of screenshots and recordings, even with Hide in screenshots off. With the app lock on, the recent apps view always shows a blank card.")
    );
    let g = Group::new(Some(t("Privacy and security"))).with_footer(&footer);
    let w = win.clone();
    let sw = widgets::switch_row(t("App lock"), Some(t("Ask for an app PIN (and optionally your fingerprint) when opening WrtCtrl. It's separate from your phone's PIN")), Some("system-lock-screen-symbolic"), lock_on, move |on| {
        if on == lock::enabled() {
            return;
        }
        lock_ui::pin_request(&w, if on { lock_ui::Request::Enable } else { lock_ui::Request::Disable }, || {});
    });
    g.add(&sw);
    // Back on Settings without finishing the PIN screen: the switch shows the real state.
    sw.connect_map(|r| r.set_active(lock::enabled()));
    if lock_on {
        let w = win.clone();
        g.add(&widgets::nav_row(t("Change app PIN"), Some(&f("At least {a0} digits, separate from your phone's PIN", &[("a0", &lock::PIN_MIN)])), Some("dialog-password-symbolic"), move || lock_ui::pin_request(&w, lock_ui::Request::Change, || {})));
        let w = win.clone();
        let me = std::rc::Rc::new(std::cell::OnceCell::new());
        let me2 = me.clone();
        let bio = widgets::switch_row(t("Unlock with fingerprint"), Some(t("Your fingerprint, checked by the phone itself. The PIN is still needed after a restart and every 72 hours")), Some("auth-fingerprint-symbolic"), lock::biometric_enabled(), move |on| {
            if on == lock::biometric_enabled() {
                return;
            }
            if !on {
                lock::disable_biometric();
                return;
            }
            let row: gtk::glib::WeakRef<adw::SwitchRow> = me2.get().cloned().unwrap_or_default();
            let w = w.clone();
            rt::spawn_local(async move {
                if !fprint::available().await {
                    w.toast(t("Set up a fingerprint on this phone first"));
                    if let Some(r) = row.upgrade() {
                        r.set_active(false);
                    }
                    return;
                }
                let w2 = w.clone();
                lock_ui::pin_request(&w, lock_ui::Request::Fingerprint, move || {
                    let (w, at) = (w2.clone(), lock::locks());
                    let front = w.widget().clone();
                    let stays = lock_ui::page_stays(&w);
                    w.toast(t("Touch the fingerprint sensor"));
                    rt::spawn_local(async move {
                        let matched = fprint::ask(None, || lock::locks() == at && front.is_active() && stays()).await == fprint::Answer::Match;
                        // (No answer about the fingers: nothing to compare with at the next lock.)
                        let fingers = if matched { fprint::fingers().await.filter(|f| !f.is_empty()) } else { None };
                        let ok = lock::locks() == at && fingers.is_some_and(|f| lock::enable_biometric(&f));
                        if !ok && lock::locks() == at {
                            w.toast(t("Couldn't set up fingerprint unlock"));
                        }
                        // (Settings was built again when the PIN page closed: this once more, with the switch as it is.)
                        if let Some(p) = w.nav().visible_page() {
                            p.emit_by_name::<()>("showing", &[]);
                        }
                    });
                });
            });
        });
        me.set(bio.downgrade()).ok();
        // Left without the PIN: the switch shows the real state again.
        bio.connect_map(|r| r.set_active(lock::biometric_enabled()));
        g.add(&bio);
        let b2 = bio.clone();
        rt::spawn_local(async move {
            if !fprint::available().await && !lock::biometric_enabled() {
                b2.set_subtitle(t("Set up a fingerprint on this phone first"));
            }
        });
        g.add(&widgets::choice_row(
            win,
            t("Lock again"),
            Some("alarm-symbolic"),
            vec![
                ("IMMEDIATELY".to_string(), t("As soon as you leave the app").to_string()),
                ("MINUTE_1".into(), t("After 1 minute away").into()),
                ("MINUTES_5".into(), t("After 5 minutes away").into()),
                ("MINUTES_15".into(), t("After 15 minutes away").into()),
                ("HOUR_1".into(), t("After 1 hour away").into()),
                ("RESTART".into(), t("Only when the app restarts").into()),
            ],
            s.lock_timeout.clone(),
            |v| {
                prefs::update(|p| p.lock_timeout = v);
            },
        ));
        g.add(&widgets::switch_row(t("Confirm changes"), Some(t("Ask for your fingerprint or app PIN before anything that changes a router: Wi-Fi, DHCP, port forwards, services, reboots, upgrades. Once confirmed, the next minute doesn't ask again")), Some("security-high-symbolic"), s.lock_changes, |on| {
            prefs::update(|p| p.lock_changes = on);
        }));
        let w = win.clone();
        g.add(&widgets::switch_row(t("Background checks while locked"), Some(t("Notifications keep working while WrtCtrl is locked; your router logins are then only encrypted with the keyring")), Some("preferences-system-notifications-symbolic"), s.background_checks, move |on| {
            prefs::update(|p| p.background_checks = on);
            // Only while unlocked, so every login can be encrypted again.
            // (Not here on the window's thread: with a shut keyring it would stand still for up to 15 s.)
            let w = w.clone();
            glib::spawn_future_local(async move {
                if let Ok(Err(e)) = gio::spawn_blocking(routers::reseal_all).await {
                    w.toast(&crate::ui::util::humanize(&e));
                }
            });
        }));
    }
    // Kept (and exported) as on Android; Phosh offers no way for an app to hide its window from
    // screenshots or the overview, so these change nothing on the phone (see the README).
    g.add(&widgets::switch_row(t("Hide in screenshots"), Some(t("Screenshots and screen recordings show a blank screen")), Some("view-conceal-symbolic"), s.hide_screenshots, |on| {
        prefs::update(|p| p.hide_screenshots = on);
    }));
    g.add(&widgets::switch_row(t("Hide in recent apps"), Some(t("The recent apps view shows a blank card instead of the app")), Some("view-dual-symbolic"), s.hide_recents, |on| {
        prefs::update(|p| p.hide_recents = on);
    }));
    body.append(&g.root);

    let g = Group::new(Some(t("Warnings")));
    g.add(&widgets::choice_row(win, t("Storage warning"), Some("drive-harddisk-symbolic"), [70u32, 75, 80, 85, 90, 95].iter().map(|v| (*v, f("Flag the router from {a0}% of its storage (overlay) used", &[("a0", v)]))).collect(), s.overlay_warn_percent, |v| {
        prefs::update(|p| p.overlay_warn_percent = v);
    }));
    g.add(&widgets::choice_row(win, t("Memory warning"), Some("power-profile-performance-symbolic"), [75u32, 80, 85, 90, 95].iter().map(|v| (*v, f("Flag the router from {a0}% memory used", &[("a0", v)]))).collect(), s.mem_warn_percent, |v| {
        prefs::update(|p| p.mem_warn_percent = v);
    }));
    body.append(&g.root);

    body.append(&backup_group(win));
    body
}

// ---------------------------------------------------------------- export and import

fn backup_group(win: &Window) -> gtk::Box {
    let g = Group::new(Some(t("Export and import"))).with_footer(t("The file holds WrtCtrl’s settings and your routers’ names, addresses and usernames. Passwords, the app lock, trusted certificates and device nicknames and notes are never in it."));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Export settings"), Some(t("Save them to a file")), Some("document-save-symbolic"), move || {
        let date = gtk::glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default();
        let d = gtk::FileDialog::builder().title(t("Export settings")).initial_name(format!("wrtctrl-settings-{date}.json")).build();
        lock_ui::expect_return();
        let w2 = w.clone();
        d.save(Some(w.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let created = gtk::glib::DateTime::now_local().ok().and_then(|d| d.format_iso8601().ok()).map(|s| s.to_string()).unwrap_or_default();
            let ok = file.path().is_some_and(|p| std::fs::write(p, backup::encode(&backup::current(created))).is_ok());
            w2.toast(if ok { t("Settings exported") } else { t("Couldn’t write the file") });
        });
    }));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Import settings"), Some(t("Read them from a file")), Some("document-open-symbolic"), move || import(&w)));
    g.root
}

/// Picks a settings file, shows what it would change and applies it after a confirmation (also from
/// the first-start setup).
pub fn import(win: &Window) {
    let d = gtk::FileDialog::builder().title(t("Import settings")).build();
    lock_ui::expect_return();
    let w = win.clone();
    d.open(Some(win.widget()), gtk::gio::Cancellable::NONE, move |r| {
        let Ok(file) = r else { return };
        // Far bigger files than a settings file aren't read at all.
        let text = file.path().and_then(|p| {
            let m = std::fs::metadata(&p).ok()?;
            if m.len() as usize > backup::MAX_BYTES {
                return None;
            }
            std::fs::read_to_string(p).ok()
        });
        let parsed = match text {
            Some(t) => backup::parse(&t),
            None => Err(BackupError::NotValid),
        };
        let b = match parsed {
            Ok(b) => b,
            Err(BackupError::Newer) => return w.toast(t("This file comes from a newer WrtCtrl. Update WrtCtrl first.")),
            Err(BackupError::NotValid) => return w.toast(t("This isn’t a WrtCtrl settings file")),
        };
        let existing: Vec<(String, String)> = routers::all().into_iter().map(|r| (r.url, r.username)).collect();
        let plan = backup::plan(&b, &existing);
        let mut lines = vec![f("The app settings from this file (written on {a0}) replace the ones on this phone: theme, warning levels, and which notifications you get and how often.", &[("a0", &b.created_at.as_deref().map(|c| c.chars().take(10).collect::<String>()).unwrap_or_else(|| "?".into()))])];
        if !plan.to_add.is_empty() {
            lines.push(f("Routers that will be added, without a password:\n{a0}", &[("a0", &plan.to_add.iter().map(|r| format!("• {} ({})", if r.name.is_empty() { &r.url } else { &r.name }, r.url)).collect::<Vec<_>>().join("\n"))]));
        }
        if !plan.already_here.is_empty() {
            lines.push(f("Already on this phone, left as they are: {a0}", &[("a0", &plan.already_here.iter().map(|r| if r.name.is_empty() { r.url.clone() } else { r.name.clone() }).collect::<Vec<_>>().join(", "))]));
        }
        lines.push(t("The app lock, saved passwords, trusted certificates and routers you already have don’t change. Background checks stay as they are.").into());
        let w2 = w.clone();
        widgets::confirm(&w, t("Import these settings?"), Some(&lines.join("\n\n")), t("Import settings"), false, move || {
            let (b, plan) = (b.clone(), plan.clone());
            if plan.plain_http.is_empty() {
                run_import(&w2, &b, &plan.to_add);
                return;
            }
            // A saved http:// router may be reached unencrypted, so those need the usual warning first.
            let d = adw::AlertDialog::new(Some(t("Use an unencrypted connection?")), Some(&f("These routers in the file have an http:// address:\n{a0}\n\nThen your router password, your session and everything WrtCtrl shows and changes are sent unencrypted. That’s fine on your home network or a VPN, but risky anywhere else. Cancel adds everything else and leaves these out.", &[("a0", &plan.plain_http.iter().map(|r| r.url.clone()).collect::<Vec<_>>().join("\n"))])));
            d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Use HTTP"))]);
            d.set_close_response("cancel");
            let w3 = w2.clone();
            d.connect_response(None, move |_, r| {
                if r == "ok" {
                    run_import(&w3, &b, &plan.to_add);
                } else {
                    // Declined: everything else is imported, the http:// routers are left out.
                    let add: Vec<_> = plan.to_add.iter().filter(|x| !plan.plain_http.contains(x)).cloned().collect();
                    run_import(&w3, &b, &add);
                }
            });
            d.present(Some(w2.widget()));
        });
    });
}

fn run_import(win: &Window, b: &backup::SettingsBackup, add: &[backup::BackupRouter]) {
    match backup::apply(b, add) {
        Ok(n) => {
            let p = prefs::load();
            crate::theme::apply(&p.theme);
            crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
            crate::notify::apply();
            session::changed();
            // The page behind still shows the choices from before.
            win.nav().visible_page().map(|p| p.emit_by_name::<()>("showing", &[]));
            win.toast(&if n > 0 { f("Settings imported. Routers added: {a0}. Enter each one’s password under Routers.", &[("a0", &n)]) } else { t("Settings imported").into() });
        }
        Err(_) => win.toast(t("Couldn’t import the settings")),
    }
}

// ---------------------------------------------------------------- routers

/// All saved routers: switch between them, change one, set read-only mode, or remove one.
pub fn open_routers(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill: Rc<dyn Fn()> = {
        let (holder, win) = (holder.clone(), win.clone());
        Rc::new(move || {
            super::widgets::let_go(&holder);
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
            }
            holder.append(&routers_content(&win));
        })
    };
    fill();
    let f2 = fill.clone();
    routers::watch(&holder, move || f2());
    let f3 = fill.clone();
    session::watch_active(&holder, move || f3());
    let (page, _) = widgets::page(t("Routers"), &widgets::scroll(&holder));
    win.push(&page);
}

fn routers_content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let active = session::active().map(|s| s.id).unwrap_or_default();
    for r in routers::all() {
        let is_active = r.id == active;
        let g = Group::new(Some(&r.display_name()));
        let row = widgets::row(r.url.trim_start_matches("https://").trim_start_matches("http://"), Some(&crate::ui::setup::router_summary(&r)), Some("network-wireless-symbolic"));
        if is_active {
            let i = gtk::Image::from_icon_name("object-select-symbolic");
            i.add_css_class("ok-text");
            i.set_tooltip_text(Some(t("In use")));
            row.add_suffix(&i);
        }
        g.add(&row);
        if !is_active {
            let id = r.id.clone();
            g.add(&widgets::button_row(t("Use this router"), None, Some("view-refresh-symbolic"), move || session::switch_to(&id)));
        }
        let id = r.id.clone();
        g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this router")), Some("view-reveal-symbolic"), r.read_only, move |on| session::set_read_only(&id, on)));
        let (id, w) = (r.id.clone(), win.clone());
        g.add(&widgets::nav_row(t("Address and sign-in"), None, Some("document-edit-symbolic"), move || crate::ui::setup::open_edit(&w, &id)));
        let (id, w, name) = (r.id.clone(), win.clone(), r.display_name());
        let rm = widgets::button_row(t("Remove router"), None, Some("user-trash-symbolic"), move || {
            let (id, w2) = (id.clone(), w.clone());
            widgets::confirm(&w, &f("Remove {a0}?", &[("a0", &name)]), Some(t("WrtCtrl forgets this router and deletes its saved password from the phone. Nothing changes on the router itself.")), t("Remove"), true, move || match routers::remove(&id) {
                Ok(()) => session::changed(),
                Err(e) => w2.toast(&crate::ui::util::humanize(&e)),
            });
        });
        rm.add_css_class("critical-title");
        g.add(&rm);
        body.append(&g.root);
    }
    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Add router"), None, Some("list-add-symbolic"), move || crate::ui::setup::open_add(&w)));
    body.append(&g.root);
    body
}
