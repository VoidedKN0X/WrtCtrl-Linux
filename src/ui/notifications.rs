// SPDX-License-Identifier: GPL-3.0-only
//! Settings › Notifications (NotificationsScreen.kt): background checks, push through your own ntfy
//! server that wakes those checks at once, and which events to notify about.

use std::rc::Rc;

use adw::prelude::*;

use crate::data::{prefs, routers};
use crate::i18n::{f, p, t};
use crate::notify::{self, PushState};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

fn update(change: impl FnOnce(&mut prefs::Prefs)) {
    prefs::update(change);
    notify::apply();
}

/// "ntfy.example.com" → "https://ntfy.example.com"; None when it isn't an http(s) address.
fn normalize_server(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = url::Url::parse(&s).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(|h| h.is_empty()) {
        return None;
    }
    Some(s.trim_end_matches('/').to_string())
}

fn fill(win: &Window, body: &gtk::Box, rebuild: &Rc<dyn Fn()>) {
    super::widgets::let_go(body);
    while let Some(c) = body.first_child() {
        body.remove(&c);
    }
    let s = prefs::load();
    let intro = widgets::text(t("WrtCtrl checks your routers in the background and tells you when something happens. The router can also push through ntfy, so you hear about it at once."), &["muted"]);
    intro.set_margin_start(20);
    intro.set_margin_end(20);
    intro.set_margin_top(8);
    body.append(&intro);

    // --- Background checks ---
    let g = Group::new(Some(t("Background checks"))).with_footer(t("WrtCtrl checks while it runs; with background checks on it keeps running with the window closed and starts when you log in. Push through ntfy (below) checks right away."));
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Check in the background"), Some(t("Reads your routers; never changes anything")), Some("alarm-symbolic"), s.notify_polling, move |on| {
            update(|p| p.notify_polling = on);
            r();
        }));
    }
    if s.notify_polling {
        let options = prefs::INTERVALS.iter().map(|m| (*m, p("Every {n} minute", "Every {n} minutes", *m as i64, &[]))).collect();
        g.add(&widgets::choice_row(win, t("How often"), Some("appointment-soon-symbolic"), options, s.notify_interval, |m| update(|p| p.notify_interval = m)));
    }
    for router in routers::all() {
        let st = notify::last_check_cached(&router.id).unwrap_or_default();
        let sub = if st.last_check_at == 0 {
            t("Not checked yet").to_string()
        } else if st.last_result == "ok" {
            f("Checked {a0}", &[("a0", &crate::fmt::relative(st.last_check_at / 1000))])
        } else {
            f("Couldn’t reach it {a0}", &[("a0", &crate::fmt::relative(st.last_check_at / 1000))])
        };
        g.add(&widgets::row(&router.display_name(), Some(&sub), Some("network-wireless-symbolic")));
    }
    {
        let w = win.clone();
        g.add(&widgets::button_row(t("Check now"), None, Some("view-refresh-symbolic"), move || {
            notify::check_now();
            w.toast(t("Checking your routers…"));
        }));
    }
    body.append(&g.root);

    // --- Run in the background (the window closed: checks, push, NtfyCtrl's wake-ups) ---
    let g = Group::new(None).with_footer(t("Off: WrtCtrl stops when you close it and doesn't start when you log in, so you're only notified while it's open."));
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Run in the background"), Some(t("Keeps WrtCtrl running after you close it, and starts it when you log in")), Some("alarm-symbolic"), s.run_in_background, move |on| {
            update(|p| p.run_in_background = on);
            r();
        }));
    }
    body.append(&g.root);

    // --- Push ---
    let push = Group::new(Some(t("Push through ntfy"))).with_footer(t("A push is only a wake-up call: WrtCtrl ignores what it says and checks your routers, at most once a minute. See the README for hotplug scripts that push on WAN changes and new DHCP leases."));
    {
        let r = rebuild.clone();
        push.add(&widgets::switch_row(t("Check when ntfy pushes"), Some(t("Anything posted to the push address starts a check at once")), Some("network-transmit-receive-symbolic"), s.notify_push, move |on| {
            update(|p| {
                p.notify_push = on;
                if on && p.push_topic.is_empty() {
                    p.push_topic = notify::new_topic();
                }
            });
            r();
        }));
    }
    let note_row = |text: &str| {
        let l = widgets::text(text, &["muted"]);
        l.set_margin_start(20);
        l.set_margin_end(20);
        l.set_margin_top(10);
        l.set_margin_bottom(10);
        gtk::ListBoxRow::builder().child(&l).activatable(false).build()
    };
    if s.notify_push {
        let entry = widgets::entry_row(t("ntfy server"), &s.push_server);
        entry.set_show_apply_button(true);
        entry.set_input_purpose(gtk::InputPurpose::Url);
        {
            let (r, w) = (rebuild.clone(), win.clone());
            entry.connect_apply(move |e| match normalize_server(&e.text()) {
                Some(srv) => {
                    update(|p| {
                        p.push_server = srv;
                        if p.push_topic.is_empty() {
                            p.push_topic = notify::new_topic();
                        }
                    });
                    r();
                }
                None if e.text().trim().is_empty() => {
                    update(|p| p.push_server.clear());
                    r();
                }
                None => w.toast(t("Enter the address of your ntfy server, like https://ntfy.example.com")),
            });
        }
        push.add(&entry);
        if !s.notify_polling {
            push.add(&note_row(t("Turn on Check in the background too: push starts those checks.")));
        }
        if s.push_server.is_empty() {
            push.add(&note_row(t("Push needs your ntfy server: enter its address above. WrtCtrl listens on its own topic there.")));
        } else {
            match notify::push_state() {
                PushState::Unavailable => push.add(&note_row(t("ntfy can’t reach its server right now; the address stays the same."))),
                PushState::Connecting => push.add(&note_row(t("Getting a push address from ntfy…"))),
                PushState::Off | PushState::Connected => {}
            }
            if let Some(endpoint) = s.push_endpoint() {
                let (w, e) = (win.clone(), endpoint.clone());
                push.add(&widgets::button_row(t("Push address"), Some(&endpoint), Some("edit-copy-symbolic"), move || widgets::copy(&w, &e)));
                push.add(&note_row(t("Tap to copy it, and use it in the router’s hotplug scripts. Treat it like a password.")));
            }
        }
    }
    body.append(&push.root);

    // --- Events ---
    let ev = Group::new(Some(t("What to notify about")));
    for e in prefs::EVENTS {
        let (label, summary) = notify::event_label(e);
        ev.add(&widgets::switch_row(label, Some(summary), None, s.event_on(e), move |on| {
            update(|p| {
                if on {
                    p.notify_disabled.remove(e);
                } else {
                    p.notify_disabled.insert(e.to_string());
                }
            })
        }));
    }
    body.append(&ev.root);
}

/// Opens Settings › Notifications.
pub fn open(win: &Window) {
    let body = widgets::column();
    let holder: Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(std::cell::RefCell::new(None));
    let rebuild: Rc<dyn Fn()> = {
        let (w, b, h) = (win.clone(), body.clone(), holder.clone());
        Rc::new(move || {
            let (w, b, h) = (w.clone(), b.clone(), h.clone());
            // After the switch that asked for it has finished its own signal.
            gtk::glib::idle_add_local_once(move || {
                if let Some(r) = { let v = h.borrow().clone(); v } {
                    fill(&w, &b, &r);
                }
            });
        })
    };
    holder.replace(Some(rebuild.clone()));
    // The rebuild holds itself: let go once the screen is closed (release.rs).
    {
        let h = holder.clone();
        crate::ui::release::on_close(&body, move || {
            h.take();
        });
    }
    fill(win, &body, &rebuild);
    // The last checks are read from their sealed files off the main thread.
    {
        let r = rebuild.clone();
        notify::load_last_checks(move || r());
    }
    // A finished check or a change in the push connection updates the page.
    {
        let r = rebuild.clone();
        let last = std::cell::Cell::new((notify::push_state(), notify::checking_now()));
        notify::watch(&body, move || {
            let (was_push, was_checking) = last.get();
            let now = (notify::push_state(), notify::checking_now());
            last.set(now);
            if was_push != now.0 || (was_checking && !now.1) {
                r();
            }
        });
    }
    let (page, _) = widgets::page(t("Notifications"), &widgets::scroll(&body));
    // Holder keeps a reference cycle only while the page lives.
    page.connect_hidden(move |_| {
        holder.replace(None);
    });
    win.push(&page);
}
