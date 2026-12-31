// SPDX-License-Identifier: GPL-3.0-only
//! Adds an OpenWrt router, or changes the address or sign-in of a saved one (SetupScreen.kt,
//! SecurityDialogs.kt, AccessSummary.kt).
//!
//! 1. An http:// address is only contacted after the "unencrypted connection" warning. An https://
//!    address with a certificate the phone doesn't trust shows its SHA-256 fingerprint to confirm and
//!    pin (nothing has been sent to the router at that point).
//! 2. Then it signs in with `session.login`, which also says what the login may do (its rpcd ACL).
//! 3. The model, hostname and OpenWrt version are read, and the router is saved on Continue.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::calls::BoardInfo;
use crate::api::{self, tls, Acl, RouterError, Ubus};
use crate::data::routers::{self, address, Router, Secrets};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::util::error_message;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// The first start (or every router removed): setup fills the screen, no tabs.
pub fn first_page(win: &Window) -> adw::NavigationPage {
    let content = form(win, None, true);
    let tv = adw::ToolbarView::new();
    let h = adw::HeaderBar::new();
    h.set_show_title(false);
    tv.add_top_bar(&h);
    tv.set_content(Some(&content));
    adw::NavigationPage::builder().title("WrtCtrl").tag("home").child(&tv).build()
}

pub fn open_add(win: &Window) {
    let (p, _) = widgets::page(t("Add router"), &form(win, None, false));
    // An http:// address accepted here but not saved is forgotten on leaving; a saved one stays allowed.
    p.connect_hidden(|_| routers::clear_pending_http());
    win.push(&p);
}

pub fn open_edit(win: &Window, id: &str) {
    let Some(r) = routers::by_id(id) else { return };
    let (p, _) = widgets::page(t("Router and sign-in"), &form(win, Some(r), false));
    p.connect_hidden(|_| routers::clear_pending_http());
    win.push(&p);
}

/// Everything learned from a successful sign-in, shown before the router is saved.
struct Connected {
    router: Router,
    secrets: Secrets,
    board: Option<BoardInfo>,
    acl: Acl,
}

/// What WrtCtrl looks for in the login's ACL (see the README's least-privilege setup).
fn capabilities() -> Vec<(&'static str, &'static str, fn(&Acl) -> bool)> {
    vec![
        (t("Router and WAN status"), "system.info", |a| a.can_call("system", "info") && a.can_call("network.interface", "dump")),
        (t("Connected devices"), "luci-rpc.getHostHints", |a| a.can_call("luci-rpc", "getHostHints") && a.can_call("luci-rpc", "getDHCPLeases")),
        (t("Change DHCP and static leases"), "uci dhcp: write", |a| a.can_apply() && a.can_write_uci("dhcp")),
        (t("Change port forwards and block devices"), "uci firewall: write", |a| a.can_apply() && a.can_write_uci("firewall")),
        (t("Restart interfaces"), "network.interface.*: up, down", |a| a.can_call("network.interface.wan", "up") && a.can_call("network.interface.wan", "down")),
        (t("Start, stop and restart services"), "rc.init", |a| a.can_call("rc", "init")),
        (t("Read the system log"), "log.read", |a| a.can_call("log", "read")),
        (t("Update packages"), "package-manager-call", |a| a.can_upgrade_packages()),
        (t("Reboot"), "system.reboot", |a| a.can_call("system", "reboot")),
    ]
}

/// Lists what the signed-in login is allowed to do, with what each item needs (AccessSummary).
pub fn access_summary(acl: &Acl) -> gtk::Box {
    let caps = capabilities();
    let nothing = !caps.iter().any(|(_, _, ok)| ok(acl));
    let g = Group::new(Some(t("What this login can do"))).with_footer(if nothing { t("This login can't do anything WrtCtrl needs. Check its permissions in /etc/config/rpcd and /usr/share/rpcd/acl.d (see the README).") } else { t("This comes from the login's rpcd permissions (ACL) on the router. Anything it can't do is greyed out in the app.") });
    for (label, needs, ok) in caps {
        let allowed = ok(acl);
        let r = widgets::row(label, Some(&format!("{}  ·  {needs}", if allowed { t("Allowed") } else { t("Not allowed") })), None);
        let i = gtk::Image::from_icon_name(if allowed { "object-select-symbolic" } else { "action-unavailable-symbolic" });
        i.add_css_class(if allowed { "ok-text" } else { "muted" });
        r.add_suffix(&i);
        if !allowed {
            r.add_css_class("dim-label");
        }
        g.add(&r);
    }
    g.root
}

/// One line about a router: who signs in, which OpenWrt, and whether the connection is encrypted.
pub fn router_summary(r: &Router) -> String {
    let mut parts = vec![f("Signed in as {a0}", &[("a0", &r.username)])];
    if !r.open_wrt_version.is_empty() {
        parts.push(f("OpenWrt {a0}", &[("a0", &r.open_wrt_version)]));
    }
    // The login travels unencrypted: say so wherever the router is shown.
    parts.push(if r.is_plain_http() {
        t("Not encrypted (HTTP)").into()
    } else if !r.cert_pin.is_empty() {
        t("Trusted certificate (pinned)").into()
    } else {
        t("Certificate trusted by the phone").into()
    });
    parts.join("  ·  ")
}

struct State {
    /// The host a certificate was trusted for here (or the saved one), and its pin.
    pinned_host: String,
    pin: String,
    busy: bool,
}

fn pin_for(st: &State, base: &str) -> String {
    let host = host_of(base);
    // A certificate pin only means something over HTTPS; an http:// address never keeps one.
    if address::is_https(base) && !st.pinned_host.is_empty() && host.eq_ignore_ascii_case(&st.pinned_host) { st.pin.clone() } else { String::new() }
}

fn host_of(base: &str) -> String {
    url::Url::parse(base).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_default()
}

fn form(win: &Window, existing: Option<Router>, first: bool) -> gtk::ScrolledWindow {
    let body = widgets::column();
    let existing_secrets = existing.as_ref().and_then(|r| routers::secrets(&r.id).ok());
    let st = Rc::new(RefCell::new(State { pinned_host: existing.as_ref().map(|r| r.host()).unwrap_or_default(), pin: existing.as_ref().map(|r| r.cert_pin.clone()).unwrap_or_default(), busy: false }));

    let intro = gtk::Box::new(gtk::Orientation::Vertical, 10);
    if first {
        intro.set_margin_start(20);
        intro.set_margin_end(20);
        intro.set_margin_top(12);
        let icon = gtk::Image::builder().icon_name("network-wireless-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
        icon.set_size_request(72, 72);
        intro.append(&icon);
        intro.append(&gtk::Label::builder().label(t("Add your OpenWrt router")).xalign(0.0).wrap(true).css_classes(["title-1"]).build());
        intro.append(&widgets::text(t("WrtCtrl signs in to your router's ubus API, the same API LuCI uses. A dedicated login that can only do what the app needs is the safest way in: see the README."), &["dim-label"]));
        body.append(&intro);
    }

    // The form, swapped for the result once connected.
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
    {
        let intro = intro.clone();
        stack.connect_visible_child_name_notify(move |s| intro.set_visible(s.visible_child_name().as_deref() != Some("result")));
    }
    let form_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&form_box, Some("form"));
    body.append(&stack);

    let fields = Group::new(None);
    let addr = widgets::entry_row(t("Address"), existing.as_ref().map(|r| r.url.as_str()).unwrap_or(""));
    addr.set_input_purpose(gtk::InputPurpose::Url);
    let name = widgets::entry_row(t("Name (optional)"), existing.as_ref().map(|r| r.name.as_str()).unwrap_or(""));
    fields.add(&addr);
    fields.add(&name);
    form_box.append(&fields.root);
    let login = Group::new(None).with_footer(t("The rpcd login, the same as for LuCI. A dedicated login with only the permissions WrtCtrl needs is safer than root."));
    let user = widgets::entry_row(t("Username"), existing.as_ref().map(|r| r.username.as_str()).unwrap_or(""));
    let password = adw::PasswordEntryRow::builder().title(t("Password")).build();
    crate::ui::hint::fits(&password);
    login.add(&user);
    login.add(&password);
    form_box.append(&login.root);
    let pw_note = widgets::text(t("Type the password again: it's only reused for the same address and username."), &["dim-label", "caption"]);
    pw_note.set_margin_start(20);
    pw_note.set_margin_end(20);
    pw_note.set_margin_top(6);
    form_box.append(&pw_note);

    let error = widgets::text("", &["error-text"]);
    error.set_margin_start(20);
    error.set_margin_end(20);
    error.set_margin_top(10);
    error.set_visible(false);
    form_box.append(&error);
    let connect = gtk::Button::builder().label(t("Connect")).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    form_box.append(&connect);
    let spinner = adw::Spinner::builder().width_request(24).height_request(24).margin_top(10).visible(false).build();
    form_box.append(&spinner);
    // First start only: bring the settings and the list of routers over from a file.
    if first {
        let b = gtk::Button::builder().label(t("Import settings from a file")).css_classes(["flat"]).halign(gtk::Align::Center).margin_top(8).build();
        crate::ui::fit::button(&b);
        let w = win.clone();
        b.connect_clicked(move |_| crate::ui::settings::import(&w));
        form_box.append(&b);
    }

    let result_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&result_box, Some("result"));

    // The saved password is only ever sent to the address and username it was saved for. Changing
    // either needs it typed again, so an edited address can't receive the old password.
    let can_reuse = {
        let (existing, secrets, addr, user) = (existing.clone(), existing_secrets.clone(), addr.clone(), user.clone());
        move || {
            let Some(e) = &existing else { return false };
            secrets.as_ref().is_some_and(|s| !s.password.is_empty()) && address::normalize(&addr.text()).as_deref() == Some(e.url.as_str()) && user.text().trim() == e.username
        }
    };
    let refresh: Rc<dyn Fn()> = {
        let (st, addr, fields, user, password, connect, can_reuse, existing, pw_note) = (st.clone(), addr.clone(), fields.clone(), user.clone(), password.clone(), connect.clone(), can_reuse.clone(), existing.clone(), pw_note.clone());
        Rc::new(move || {
            let text = addr.text().to_string();
            let resolved = address::normalize(&text);
            if text.trim().is_empty() {
                fields.set_footer(Some(t("192.168.1.1 or https://router.lan")));
                addr.remove_css_class("error");
            } else if let Some(u) = &resolved {
                let mut s = f("Connects to {a0}", &[("a0", u)]);
                if !address::is_https(u) {
                    s.push('\n');
                    s.push_str(t("Not encrypted (HTTP), how OpenWrt serves LuCI by default. Fine on your home network or a VPN, risky anywhere else. Use https:// if you set up HTTPS on the router."));
                }
                fields.set_footer(Some(&s));
                addr.remove_css_class("error");
            } else {
                fields.set_footer(Some(t("Enter your router's address, like 192.168.1.1 or https://router.lan")));
                addr.add_css_class("error");
            }
            let reuse = can_reuse();
            password.set_title(&if reuse { format!("{}  ••••••••", t("Password")) } else { t("Password").to_string() });
            pw_note.set_visible(existing.is_some() && !reuse && password.text().is_empty());
            let s = st.borrow();
            let ok = !s.busy && resolved.is_some() && !user.text().trim().is_empty() && (!password.text().is_empty() || reuse);
            connect.set_sensitive(ok);
            connect.set_label(if s.busy { t("Connecting…") } else { t("Connect") });
        })
    };
    for e in [&addr, &user] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    {
        let r = refresh.clone();
        password.connect_changed(move |_| r());
    }
    refresh();
    // For testing on a device: WRTCTRL_TEST_SETUP="address,username,password" fills the form.
    let test = crate::test_env("WRTCTRL_TEST_SETUP").ok();
    if let Some(v) = &test {
        let p: Vec<&str> = v.splitn(3, ',').collect();
        if p.len() == 3 {
            // The test address was accepted for plain HTTP by whoever set the variable.
            if let Some(b) = address::normalize(p[0]) {
                routers::allow_http(&b);
            }
            addr.set_text(p[0]);
            user.set_text(p[1]);
            password.set_text(p[2]);
        }
    }

    let show_error: Rc<dyn Fn(Option<String>)> = {
        let error = error.clone();
        Rc::new(move |m: Option<String>| {
            error.set_label(m.as_deref().unwrap_or(""));
            error.set_visible(m.is_some());
        })
    };
    let set_busy: Rc<dyn Fn(bool)> = {
        let (st, spinner, refresh) = (st.clone(), spinner.clone(), refresh.clone());
        Rc::new(move |b: bool| {
            st.borrow_mut().busy = b;
            spinner.set_visible(b);
            refresh();
        })
    };
    let connect_fn: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let password_row = password.clone();
    {
        let (win, st, addr, user, password, name, existing, secrets, can_reuse, show_error, set_busy, result_box, stack, connect_fn2) =
            (win.clone(), st.clone(), addr.clone(), user.clone(), password.clone(), name.clone(), existing.clone(), existing_secrets.clone(), can_reuse.clone(), show_error.clone(), set_busy.clone(), result_box.clone(), stack.clone(), connect_fn.clone());
        let f: Rc<dyn Fn()> = Rc::new(move || {
            let Some(base) = address::normalize(&addr.text()) else { return };
            let host = host_of(&base);
            if !address::is_https(&base) && !routers::http_allowed(&base) {
                // A new router over plain HTTP only on your own network or VPN (a saved one stays).
                if crate::nethost::public_plain_http(&base) {
                    (show_error)(Some(t(crate::nethost::REFUSED).to_string()));
                    return;
                }
                (show_error)(None);
                let (b2, c2) = (base.clone(), connect_fn2.clone());
                let d = adw::AlertDialog::new(Some(t("Use an unencrypted connection?")), Some(&f("{a0} is an http:// address. Then your router password, your session and everything WrtCtrl shows and changes are sent unencrypted, and anyone on the network can read them. That's fine on your home network or a VPN, but risky anywhere else. WrtCtrl only uses HTTP for this address.", &[("a0", &host)])));
                d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Use HTTP"))]);
                d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
                d.set_close_response("cancel");
                d.connect_response(None, move |_, r| {
                    if r == "ok" {
                        routers::allow_http(&b2);
                        if let Some(c) = { let v = c2.borrow().clone(); v } {
                            c();
                        }
                    }
                });
                d.present(Some(win.widget()));
                return;
            }
            let username = user.text().trim().to_string();
            let pass = if password.text().is_empty() && can_reuse() { secrets.as_ref().map(|s| s.password.clone()).unwrap_or_default() } else { password.text().to_string() };
            let pin = pin_for(&st.borrow(), &base);
            let draft = Router { id: existing.as_ref().map(|e| e.id.clone()).unwrap_or_default(), name: name.text().trim().to_string(), url: base.clone(), username: username.clone(), cert_pin: pin.clone(), ..Default::default() };
            (show_error)(None);
            (set_busy)(true);
            let (win, st, show_error, set_busy, result_box, stack, existing, c3) = (win.clone(), st.clone(), show_error.clone(), set_busy.clone(), result_box.clone(), stack.clone(), existing.clone(), connect_fn2.clone());
            rt::spawn_local(async move {
                let r = rt::run(sign_in(draft, base.clone(), username, pass, pin)).await;
                (set_busy)(false);
                match r {
                    Ok(c) => show_connected(&win, &result_box, &stack, existing, c),
                    Err(e @ (RouterError::UntrustedCertificate | RouterError::PinMismatch)) => {
                        let changed = matches!(e, RouterError::PinMismatch);
                        let b3 = base.clone();
                        let cert = rt::run(async move { tokio::task::spawn_blocking(move || tls::fetch_cert(&b3)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r) }).await;
                        match cert {
                            Ok(info) => {
                                let (st, c3) = (st.clone(), c3.clone());
                                trust_dialog(&win, &info.clone(), changed, move || {
                                    {
                                        let mut s = st.borrow_mut();
                                        s.pinned_host = info.host.clone();
                                        s.pin = info.sha256.clone();
                                    }
                                    if let Some(c) = { let v = c3.borrow().clone(); v } {
                                        c();
                                    }
                                });
                            }
                            // A plain connection problem reads like the connection test; anything else
                            // means the certificate itself couldn't be read.
                            Err(_) => (show_error)(Some(f("Couldn't read the certificate {a0} presents, so it can't be checked. Try again, or check the address.", &[("a0", &host)]))),
                        }
                    }
                    Err(e) => (show_error)(Some(error_message(&e, &host))),
                }
            });
        });
        connect_fn.replace(Some(f.clone()));
        // It holds itself (to ask again after the HTTP question): let go once the screen is closed.
        {
            let c = connect_fn.clone();
            crate::ui::release::on_close(&connect, move || {
                c.take();
            });
        }
        connect.connect_clicked(move |_| f());
        let r = refresh.clone();
        let c2 = connect.clone();
        password_row.connect_entry_activated(move |_| {
            r();
            if c2.is_sensitive() {
                c2.emit_clicked();
            }
        });
    }
    if test.is_some() {
        let c = connect.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || c.emit_clicked());
    }
    widgets::scroll(&body)
}

/// Signs in and reads what the router is (SetupScreen.connect).
async fn sign_in(draft: Router, base: String, username: String, password: String, pin: String) -> Result<Connected, RouterError> {
    let http = api::http_client(&pin);
    let login = api::login(&http, &base, &username, &password).await?;
    let secrets = Secrets { password, session: login.session.clone(), session_issued_at: crate::fmt::now_ms(), session_timeout: login.timeout };
    let board = if login.acl.can_call("system", "board") { Ubus::new(draft.clone(), Some(secrets.clone())).board().await.ok() } else { None };
    let mut router = draft;
    if router.name.trim().is_empty() {
        router.name = board.as_ref().map(|b| b.hostname.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| router.host());
    }
    if let Some(b) = &board {
        router.hostname = b.hostname.clone();
        router.model = b.model.clone();
        router.open_wrt_version = b.version.clone();
    }
    Ok(Connected { router, secrets, board, acl: login.acl })
}

fn show_connected(win: &Window, result_box: &gtk::Box, stack: &gtk::Stack, existing: Option<Router>, c: Connected) {
    while let Some(ch) = result_box.first_child() {
        result_box.remove(&ch);
    }
    let head = gtk::Box::new(gtk::Orientation::Vertical, 6);
    head.set_margin_start(20);
    head.set_margin_end(20);
    head.set_margin_top(20);
    let icon = gtk::Image::builder().icon_name("network-wireless-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
    icon.set_size_request(72, 72);
    head.append(&icon);
    head.append(&gtk::Label::builder().label(f("Connected to {a0}", &[("a0", &c.router.name)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["title-1"]).build());
    let mut lines = vec![];
    if !c.router.model.is_empty() {
        lines.push(c.router.model.clone());
    }
    match c.board.as_ref().map(|b| b.description.clone()).filter(|d| !d.is_empty()) {
        Some(d) => lines.push(d),
        None if !c.router.open_wrt_version.is_empty() => lines.push(f("OpenWrt {a0}", &[("a0", &c.router.open_wrt_version)])),
        None => {}
    }
    lines.push(f("Signed in as {a0}", &[("a0", &c.router.username)]));
    head.append(&widgets::text(&lines.join("\n"), &["dim-label"]));
    result_box.append(&head);
    // Keep the read-only choice when editing; a login that can't change anything starts read-only.
    let ro = Rc::new(Cell::new(existing.as_ref().map(|e| e.read_only).unwrap_or_else(|| c.acl.is_read_only())));
    let g = Group::new(None);
    let suggest = c.acl.is_read_only();
    let footer = move |on: bool| if suggest && on { Some(t("This login can only look, not change anything, so read-only mode is turned on.")) } else { None };
    let (gg, ro2) = (g.clone(), ro.clone());
    g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this router")), None, ro.get(), move |on| {
        ro2.set(on);
        gg.set_footer(footer(on));
    }));
    g.set_footer(footer(ro.get()));
    result_box.append(&g.root);
    result_box.append(&access_summary(&c.acl));
    let editing = existing.is_some();
    let save = gtk::Button::builder().label(if editing { t("Save") } else { t("Continue") }).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    let (win, c) = (win.clone(), Rc::new(c));
    save.connect_clicked(move |b| {
        let mut r = c.router.clone();
        r.read_only = ro.get();
        b.set_sensitive(false);
        match routers::add(r, &c.secrets) {
            Ok(saved) => {
                session::switch_to(&saved.id);
                if editing {
                    win.pop();
                } else {
                    win.nav().pop_to_tag("home");
                }
            }
            Err(e) => {
                b.set_sensitive(true);
                win.toast(&crate::ui::util::humanize(&e));
            }
        }
    });
    result_box.append(&save);
    stack.set_visible_child_name("result");
    if crate::test_env("WRTCTRL_TEST_SETUP").is_ok() {
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || save.emit_clicked());
    }
}

/// Asks the user to confirm a self-signed certificate by its SHA-256 fingerprint (trust on first use).
fn trust_dialog(win: &Window, cert: &tls::CertInfo, changed: bool, on_trust: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some(if changed { t("Certificate changed") } else { t("Trust this certificate?") }), None);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let intro = if changed {
        f("{a0} now presents a different certificate from the one you trusted. Only continue if you replaced or renewed it yourself.", &[("a0", &cert.host)])
    } else {
        f("{a0} uses a certificate your phone doesn't know, like the self-signed certificate OpenWrt creates for HTTPS.", &[("a0", &cert.host)])
    };
    b.append(&widgets::text(&intro, if changed { &["error-text"] } else { &[] }));
    b.append(&widgets::text(t("Check that this SHA-256 fingerprint matches your router's (on the router, run: openssl x509 -in /etc/uhttpd.crt -noout -fingerprint -sha256):"), &[]));
    b.append(&gtk::Label::builder().label(tls::pretty(&cert.sha256)).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).xalign(0.0).css_classes(["code", "ctrl-card"]).build());
    if !cert.subject.is_empty() {
        b.append(&widgets::text(&f("Issued to: {a0}", &[("a0", &cert.subject)]), &["dim-label", "caption"]));
    }
    b.append(&widgets::text(t("From now on WrtCtrl only accepts this exact certificate from this router."), &["dim-label", "caption"]));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Trust"))]);
    d.set_response_appearance("ok", if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on_trust();
        }
    });
    d.present(Some(win.widget()));
}
