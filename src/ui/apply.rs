// SPDX-License-Identifier: GPL-3.0-only
//! Shows every configuration change while it's applied (ApplyDialog.kt): saving, the rollback
//! countdown ("Confirm changes within 30 s") while WrtCtrl checks it can still reach the router, and
//! the outcome. Sits above every screen, so it stays visible when the change came from a dialog that
//! already closed. Also runs changes from the screens ([run]).

use std::cell::{Cell, RefCell};
use std::future::Future;

use adw::prelude::*;
use gtk::glib;

use crate::api::changes::{self, ApplyState};
use crate::api::{RouterError, Ubus};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

thread_local! {
    static OPEN: RefCell<Option<adw::AlertDialog>> = const { RefCell::new(None) };
    /// While "Confirm the change" asks for the PIN: what would lie over its keypad waits here.
    static ASKING: Cell<bool> = const { Cell::new(false) };
    static HELD: RefCell<Option<adw::AlertDialog>> = const { RefCell::new(None) };
}

/// "Confirm the change" opens (true) or is over (false).
pub fn asking(win: &Window, on: bool) {
    ASKING.with(|a| a.set(on));
    if on {
        if let Some(d) = OPEN.with(|o| o.take()) {
            d.force_close();
            HELD.with(|h| h.replace(Some(d)));
        }
    } else if let Some(d) = HELD.with(|h| h.take()) {
        show(win, d);
    }
}

fn close_open() {
    HELD.with(|h| h.take());
    if let Some(d) = OPEN.with(|o| o.borrow_mut().take()) {
        d.force_close();
    }
}

fn show(win: &Window, d: adw::AlertDialog) {
    close_open();
    if ASKING.with(|a| a.get()) {
        HELD.with(|h| h.replace(Some(d)));
        return;
    }
    d.present(Some(win.widget()));
    OPEN.with(|o| o.replace(Some(d)));
}

/// Starts following the apply flow; called once by the window.
pub fn start(win: &Window) {
    let (tx, rx) = async_channel::unbounded::<ApplyState>();
    changes::set_listener(tx);
    let win = win.clone();
    rt::spawn_local(async move {
        while let Ok(st) = rx.recv().await {
            on_state(&win, st);
        }
    });
}

fn host() -> String {
    session::active().map(|r| r.host()).unwrap_or_default()
}

fn body_box() -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, 12)
}

fn on_state(win: &Window, st: ApplyState) {
    match st {
        ApplyState::Idle => close_open(),
        ApplyState::Applying(what) => {
            let d = adw::AlertDialog::new(Some(t("Saving changes…")), Some(&what));
            d.set_can_close(false);
            let b = body_box();
            let p = gtk::ProgressBar::builder().css_classes(["ctrl-progress"]).build();
            p.pulse();
            let pw = p.downgrade();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || match pw.upgrade() {
                Some(p) => {
                    p.pulse();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
            b.append(&p);
            d.set_extra_child(Some(&b));
            show(win, d);
        }
        ApplyState::Confirming { what, deadline, timeout } => {
            let d = adw::AlertDialog::new(Some(&f("Confirm changes within {a0} s", &[("a0", &timeout)])), Some(&what));
            d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
            d.set_can_close(false);
            let b = body_box();
            let left = gtk::Label::builder().css_classes(["big-number", "accent-text"]).build();
            let bar = gtk::ProgressBar::builder().css_classes(["ctrl-progress"]).build();
            b.append(&left);
            b.append(&bar);
            b.append(&crate::ui::widgets::text(t("Applied with rollback. WrtCtrl confirms the changes as soon as it can still reach the router. If it can’t (the change cut this phone off), the router puts the old settings back by itself when the countdown runs out."), &["dim-label", "caption"]));
            d.set_extra_child(Some(&b));
            d.add_response("undo", t("Undo now"));
            d.set_response_appearance("undo", adw::ResponseAppearance::Destructive);
            d.connect_response(Some("undo"), |_, _| changes::undo());
            let tick = {
                let (left, bar) = (left.downgrade(), bar.downgrade());
                move || {
                    let (Some(l), Some(b)) = (left.upgrade(), bar.upgrade()) else { return glib::ControlFlow::Break };
                    let s = ((deadline - crate::fmt::now_ms()) / 1000).max(0);
                    l.set_label(&s.to_string());
                    b.set_fraction((s as f64 / timeout as f64).clamp(0.0, 1.0));
                    glib::ControlFlow::Continue
                }
            };
            tick();
            glib::timeout_add_local(std::time::Duration::from_millis(250), tick);
            show(win, d);
        }
        ApplyState::Done(what) => {
            let d = adw::AlertDialog::new(Some(t("Changes saved")), Some(&what));
            d.add_response("ok", t("OK"));
            let dw = d.downgrade();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1400), move || {
                if let Some(d) = dw.upgrade() {
                    d.close();
                }
            });
            show(win, d);
        }
        ApplyState::RolledBack { what, by_user } => {
            let h = host();
            let body = if by_user {
                f("The changes on {a0} were undone and the previous settings are back.", &[("a0", &h)])
            } else {
                f("WrtCtrl couldn’t reach {a0} after the change, so the router went back to its previous settings. Nothing is lost: try a different setting, or check the connection.", &[("a0", &h)])
            };
            let d = adw::AlertDialog::new(Some(t("Changes undone")), Some(&format!("{what}\n\n{body}")));
            d.add_response("ok", t("OK"));
            show(win, d);
        }
        ApplyState::Failed { what, error } => {
            let d = adw::AlertDialog::new(Some(t("Couldn’t save the changes")), Some(&format!("{what}\n\n{}", crate::ui::util::error_message(&error, &host()))));
            d.add_response("ok", t("OK"));
            show(win, d);
        }
    }
}

/// Applies a change on the active router with rollback, then calls `done` with whether it was kept.
pub fn run<F, Fut>(what: String, stage: F, done: impl FnOnce(bool) + 'static)
where
    F: FnOnce(Ubus) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), RouterError>> + Send + 'static,
{
    let Some(client) = session::client() else { return };
    rt::spawn_local(async move {
        let ok = rt::run(changes::apply(client, what, stage)).await;
        done(ok);
    });
}
