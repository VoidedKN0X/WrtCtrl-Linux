// SPDX-License-Identifier: GPL-3.0-only
//! The System tab (SystemScreen.kt) and its screens: services (ServicesScreen.kt), packages
//! (PackagesScreen.kt) and the system log (LogsScreen.kt), the firmware check, a config backup,
//! optional packages and reboot.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::api::calls::{LogLine, OptionalPackage, PackageManager, PackageResult, PackageUpdate, Service};
use crate::api::extras::{FirmwareCheck, FIRMWARE_CHECK_ARGS, UCLIENT_FETCH};
use crate::api::{RouterError, PACKAGE_MANAGER};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, Feed};
use crate::ui::widgets::{self, Group, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

fn not_allowed() -> &'static str {
    if crate::data::session::read_only() {
        return t("Read-only mode is on for this router, so changes are off. Turn it off on the You page.");
    }
    t("This login isn’t allowed to change this (see the README for the permissions).")
}

fn unlocks(p: OptionalPackage) -> &'static str {
    match p {
        OptionalPackage::Nlbwmon => t("Data use per device on each client’s page"),
        OptionalPackage::Etherwake => t("Wake-on-LAN for wired devices"),
        OptionalPackage::Collectd => t("History graphs (luci-app-statistics)"),
    }
}

fn hostname() -> String {
    let a = session::access();
    let r = session::active();
    a.board.map(|b| b.hostname).filter(|h| !h.is_empty()).or_else(|| r.as_ref().map(|r| r.hostname.clone()).filter(|h| !h.is_empty())).or_else(|| r.map(|r| r.name)).unwrap_or_default()
}

pub fn open_history(win: &Window) {
    crate::ui::history::open(win, hostname());
}

thread_local! {
    /// The firmware check's result for the router it was made for.
    static FIRMWARE: RefCell<Option<(String, Result<FirmwareCheck, String>)>> = const { RefCell::new(None) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

pub fn tab(win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    body.append(&parts::connection_banner(win));
    let g = Group::new(None);
    let rows: [(&str, &str, &str, fn(&Window)); 3] = [
        (t("Services"), t("Running, enabled at boot, start, stop, restart"), "emblem-system-symbolic", open_services),
        (t("Packages"), t("Updates, with apk or opkg"), "package-x-generic-symbolic", open_packages),
        (t("System log"), t("Search and filter"), "text-x-generic-symbolic", open_logs),
    ];
    for (title, sub, icon, open) in rows {
        let w = win.clone();
        g.add(&widgets::nav_row(title, Some(sub), Some(icon), move || open(&w)));
    }
    // Only when collectd is installed (known once the optional packages have been looked up).
    let history = {
        let w = win.clone();
        widgets::nav_row(t("History"), Some(t("Graphs of the past hour up to a year")), Some("wrtctrl-chart-symbolic"), move || open_history(&w))
    };
    history.set_visible(false);
    g.add(&history);
    body.append(&g.root);
    let rest = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&rest);
    let optional: Rc<RefCell<Option<Vec<OptionalPackage>>>> = Rc::new(RefCell::new(None));
    let render: Rc<dyn Fn()> = {
        let (win, rest, optional) = (win.clone(), rest.clone(), optional.clone());
        Rc::new(move || render(&win, &rest, &optional))
    };
    RENDER.with(|r| r.replace(Some(render.clone())));
    let feed = {
        let (optional, render, history) = (optional.clone(), render.clone(), history.clone());
        Feed::new(0, |c| async move { Ok(c.installed_optional().await) }, move |_, list| {
            history.set_visible(list.contains(&OptionalPackage::Collectd));
            optional.replace(Some(list));
            render();
        })
        .below_banner()
    };
    OPTIONAL_FEED.with(|o| o.replace(Some(feed.clone())));
    body.append(feed.widget());
    {
        let r = render.clone();
        session::watch_access(&rest, move || r());
    }
    {
        let (r, o, history) = (render.clone(), optional.clone(), history.clone());
        session::watch_active(&rest, move || {
            history.set_visible(false);
            o.replace(None);
            r();
        });
    }
    render();
    widgets::scroll(&body).upcast()
}

thread_local! {
    static RENDER: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static OPTIONAL_FEED: RefCell<Option<Feed>> = const { RefCell::new(None) };
}

fn rerender() {
    if let Some(r) = RENDER.with(|r| r.borrow().clone()) {
        r();
    }
}

fn render(win: &Window, rest: &gtk::Box, optional: &Rc<RefCell<Option<Vec<OptionalPackage>>>>) {
    super::widgets::let_go(rest);
    while let Some(c) = rest.first_child() {
        rest.remove(&c);
    }
    let Some(router) = session::active() else { return };
    let acl = session::acl();
    let writable = !router.read_only;
    // Firmware
    let access = session::access();
    let version = access.board.as_ref().map(|b| b.version.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| router.open_wrt_version.clone());
    let can_check = acl.can_exec(&format!("{UCLIENT_FETCH} {}", FIRMWARE_CHECK_ARGS.join(" ")));
    let g = Group::new(Some(t("Firmware"))).with_footer(t("The router itself asks sysupgrade.openwrt.org for the list of releases, only when you tap. Your phone still talks to nothing but the router. WrtCtrl never installs firmware: upgrade in LuCI or with owut."));
    g.add(&widgets::row(t("Installed OpenWrt version"), Some(if version.is_empty() { t("Unknown") } else { &version }), Some("software-update-available-symbolic")));
    let result = FIRMWARE.with(|fw| fw.borrow().clone()).filter(|(id, _)| *id == router.id).map(|(_, r)| r);
    let checking = CHECKING.with(|c| c.get());
    let sub = if !can_check {
        t("This login isn’t allowed to run the check (see the README for the permissions).").to_string()
    } else if checking {
        t("The router is asking OpenWrt’s upgrade server…").into()
    } else {
        match &result {
            None => t("Tap to check").into(),
            Some(Err(e)) => e.clone(),
            Some(Ok(r)) if r.not_a_release => t("This is a snapshot or a custom build, so there is no release to compare it with.").into(),
            Some(Ok(r)) if r.newer.is_empty() => f("Up to date: {a0} is the newest release for it.", &[("a0", &r.current)]),
            Some(Ok(r)) => f("Newer release available: {a0}", &[("a0", &r.newer.join(", "))]),
        }
    };
    let r = widgets::row(t("Check for a newer release"), Some(&sub), Some("view-refresh-symbolic"));
    if !can_check {
        r.add_css_class("dim-label");
    } else if matches!(&result, Some(Ok(x)) if !x.newer.is_empty()) && !checking {
        r.add_css_class("accent-title");
    }
    if can_check && !checking && !version.is_empty() {
        r.set_activatable(true);
        let (rid, v) = (router.id.clone(), version.clone());
        r.connect_activated(move |_| check_firmware(&rid, &v));
    }
    g.add(&r);
    rest.append(&g.root);
    // Backup
    let can_backup = acl.can_backup();
    let g = Group::new(Some(t("Backup"))).with_footer(t("The same archive as LuCI’s Backup › Generate archive. It holds your settings, including passwords and keys: keep it somewhere safe."));
    let r = widgets::row(t("Download config backup"), Some(if can_backup { t("Save it to a file you choose") } else { t("This login isn’t allowed to change this (see the README for the permissions).") }), Some("document-save-symbolic"));
    if can_backup {
        r.set_activatable(true);
        let w = win.clone();
        r.connect_activated(move |_| save_backup(&w));
    } else {
        r.add_css_class("dim-label");
    }
    g.add(&r);
    rest.append(&g.root);
    // Optional packages
    let installed = optional.borrow().clone();
    let g = Group::new(Some(t("Optional packages"))).with_footer(t("WrtCtrl only shows what an optional package makes possible when it’s installed. Installing always asks first."));
    for p in OptionalPackage::ALL {
        let has = installed.as_ref().is_some_and(|l| l.contains(&p));
        let can_install = writable && acl.can_exec(&format!("{PACKAGE_MANAGER} install {}", p.pkg()));
        let state = match &installed {
            None => t("Checking…"),
            Some(_) if has => t("Installed"),
            Some(_) if can_install => t("Not installed · tap to install"),
            Some(_) => t("Not installed"),
        };
        let r = widgets::row(p.pkg(), Some(&format!("{}\n{state}", unlocks(p))), Some("application-x-addon-symbolic"));
        if has {
            r.add_css_class("accent-title");
        }
        if !has && installed.is_some() && can_install {
            r.set_activatable(true);
            let w = win.clone();
            r.connect_activated(move |_| install(&w, p));
        }
        g.add(&r);
    }
    rest.append(&g.root);
    // Reboot
    let can_reboot = writable && acl.can_call("system", "reboot");
    let g = Group::new(None);
    let r = widgets::row(t("Reboot"), Some(if can_reboot { t("Asks for the router’s hostname") } else if !writable { t("Read-only mode is on") } else { not_allowed() }), Some("system-reboot-symbolic"));
    if can_reboot {
        r.add_css_class("critical-title");
        r.set_activatable(true);
        let w = win.clone();
        r.connect_activated(move |_| reboot(&w));
    } else {
        r.add_css_class("dim-label");
    }
    g.add(&r);
    rest.append(&g.root);
    if !writable {
        rest.append(&parts::note(t("Read-only mode is on for this router, so changes are off. Turn it off on the You page.")));
    }
}

fn check_firmware(router_id: &str, version: &str) {
    let Some(client) = session::client() else { return };
    CHECKING.with(|c| c.set(true));
    rerender();
    let (id, v) = (router_id.to_string(), version.to_string());
    rt::spawn_local(async move {
        let r = rt::run(async move { client.firmware_check(&v).await }).await;
        let r = r.map_err(|e| match e {
            None => t("The router couldn’t get the release list. Check that it has internet access.").to_string(),
            Some(e) => crate::ui::util::router_error(&e),
        });
        CHECKING.with(|c| c.set(false));
        FIRMWARE.with(|fw| fw.replace(Some((id, r))));
        rerender();
    });
}

fn save_backup(win: &Window) {
    let stamp = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default();
    let host = hostname();
    let name = format!("backup-{}-{stamp}.tar.gz", if host.is_empty() { "openwrt".to_string() } else { host });
    let dialog = gtk::FileDialog::builder().title(t("Download config backup")).initial_name(&name).modal(true).build();
    crate::ui::lock::expect_return();
    let w = win.clone();
    dialog.save(Some(win.widget()), gio::Cancellable::NONE, move |r| {
        let Ok(file) = r else { return };
        let Some(path) = file.path() else { return };
        let w2 = w.clone();
        widgets::spawn(
            &w,
            async move {
                let bytes = session::require()?.download_backup().await.map_err(anyhow::Error::new)?;
                std::fs::write(&path, &bytes).map_err(|_| anyhow::Error::new(crate::ui::util::Message(t("Couldn’t write the file").into())))?;
                Ok(bytes.len())
            },
            move |n| w2.toast(&f("Backup saved ({a0})", &[("a0", &fmt::bytes(n as i64))])),
        );
    });
}

fn install(win: &Window, p: OptionalPackage) {
    let w = win.clone();
    widgets::confirm(win, &f("Install {a0}?", &[("a0", &p.pkg())]), Some(&f("{a0} is installed on the router with its package manager. It adds: {a1}.", &[("a0", &p.pkg()), ("a1", &unlocks(p))])), t("Install"), false, move || {
        w.toast(&f("Installing {a0}…", &[("a0", &p.pkg())]));
        let w2 = w.clone();
        widgets::spawn(&w, async move { session::require()?.install_package(p.pkg()).await.map_err(anyhow::Error::new) }, move |r: PackageResult| {
            w2.toast(&if r.code == 0 { f("{a0} installed", &[("a0", &p.pkg())]) } else { f("Couldn’t install {a0}: see the System log", &[("a0", &p.pkg())]) });
            if let Some(feed) = OPTIONAL_FEED.with(|o| o.borrow().clone()) {
                feed.refresh();
            }
        });
    });
}

/// The reboot confirmation: the router's hostname must be typed exactly. Also opened by the Reboot
/// app shortcut.
pub fn reboot(win: &Window) {
    let acl = session::acl();
    if !(session::writable() && acl.can_call("system", "reboot")) {
        if session::access().loading {
            // The shortcut came before the access was known: ask again in a moment.
            let w = win.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || reboot(&w));
        }
        return;
    }
    let host = hostname();
    let w = win.clone();
    let expected = host.clone();
    parts::typed_confirm(win, &f("Reboot {a0}?", &[("a0", &expected)]), t("The router restarts: the internet and your network are gone for a minute or two. Type the hostname to confirm."), &expected, t("Reboot"), vec![], move |_| {
        let (w2, h2) = (w.clone(), host.clone());
        widgets::spawn(&w, async move { session::require()?.reboot().await.map_err(anyhow::Error::new) }, move |_| w2.toast(&f("{a0} is rebooting", &[("a0", &h2)])));
    });
}

// ---------------------------------------------------------------- services

/// Services whose stop or restart can cut WrtCtrl (and everyone else) off the router for a while.
const CRITICAL_SERVICES: [&str; 8] = ["network", "firewall", "uhttpd", "rpcd", "dnsmasq", "odhcpd", "dropbear", "adguardhome"];

pub fn open_services(win: &Window) {
    let (page, _, body) = parts::screen(t("Services"));
    let search = gtk::SearchEntry::builder().placeholder_text(t("Find a service")).margin_start(20).margin_end(20).margin_top(8).margin_bottom(4).build();
    crate::ui::hint::fits(&search);
    search.update_property(&[gtk::accessible::Property::Label(t("Find a service"))]);
    body.append(&search);
    let data: Rc<RefCell<Vec<Service>>> = Rc::new(RefCell::new(vec![]));
    let asked = Rc::new(Cell::new(false));
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let render: Rc<dyn Fn()> = {
        let (win, data, list, search) = (win.clone(), data.clone(), list.clone(), search.clone());
        let asked = asked.clone();
        Rc::new(move || {
            super::widgets::let_go(&list);
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            let q = search.text().trim().to_lowercase();
            let can_act = session::writable() && session::acl().can_call("rc", "init");
            let g = Group::new(None);
            g.root.set_margin_top(4);
            let mut any = false;
            for s in data.borrow().iter().filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q)) {
                let r = adw::ActionRow::builder().title(glib::markup_escape_text(&s.name)).build();
                let state = format!("{} · {}", if s.running { t("Running") } else { t("Stopped") }, if s.enabled { t("Starts at boot") } else { t("Not at boot") });
                r.set_subtitle(&state.to_uppercase());
                r.add_css_class("mono-subtitle");
                if s.running {
                    r.add_css_class("accent-subtitle");
                }
                if can_act {
                    let (w, s2) = (win.clone(), s.clone());
                    let b = widgets::icon_button("view-more-symbolic", &f("Actions for {a0}", &[("a0", &s.name)]), move |_| service_menu(&w, &s2));
                    b.set_valign(gtk::Align::Center);
                    r.add_suffix(&b);
                }
                g.add(&r);
                any = true;
            }
            if any {
                list.append(&g.root);
            } else if asked.get() {
                list.append(&widgets::empty("network-server-symbolic", t("No services"), if q.is_empty() { None } else { Some(t("No service matches your search.")) }));
            }
        })
    };
    let feed = {
        let (data, render) = (data.clone(), render.clone());
        Feed::new(10, |c| async move { c.services().await }, move |_, l| {
            data.replace(l);
            asked.set(true);
            render();
        })
    };
    {
        let r = render.clone();
        search.connect_search_changed(move |_| r());
    }
    SERVICES_FEED.with(|s| s.replace(Some(feed.downgrade())));
    body.append(feed.widget());
    body.append(&list);
    win.push(&page);
}

thread_local! {
    static SERVICES_FEED: RefCell<Option<crate::ui::parts::FeedWeak>> = const { RefCell::new(None) };
}

fn service_menu(win: &Window, s: &Service) {
    let toggle = if s.enabled { ("disable", t("Don’t start at boot")) } else { ("enable", t("Start at boot")) };
    let options: Vec<(&'static str, String)> = vec![("start", t("action|Start").into()), ("restart", t("Restart").into()), ("reload", t("Reload").into()), ("stop", t("Stop").into()), (toggle.0, toggle.1.into())];
    let (w, s) = (win.clone(), s.clone());
    widgets::choose(win, &f("Actions for {a0}", &[("a0", &s.name)]), None, options, None, move |action| {
        // Anything that stops a service, or keeps it from starting at boot, asks first.
        if matches!(action, "stop" | "disable" | "restart") {
            let body = if CRITICAL_SERVICES.contains(&s.name.as_str()) {
                f("{a0} is essential: stopping or restarting it can cut you (and WrtCtrl) off the router or the internet until it’s back.", &[("a0", &s.name)])
            } else if action == "disable" {
                f("{a0} won’t start the next time the router boots.", &[("a0", &s.name)])
            } else {
                f("{a0} stops for a moment. Anything that depends on it is interrupted.", &[("a0", &s.name)])
            };
            let label = match action {
                "stop" => t("Stop"),
                "disable" => t("Don’t start at boot"),
                _ => t("Restart"),
            };
            let (w2, s2) = (w.clone(), s.clone());
            widgets::confirm(&w, &f("{a0} {a1}?", &[("a0", &action), ("a1", &s.name)]), Some(&body), label, true, move || do_action(&w2, &s2, action));
        } else {
            do_action(&w, &s, action);
        }
    });
}

fn do_action(win: &Window, s: &Service, action: &'static str) {
    let (w, name) = (win.clone(), s.name.clone());
    let n2 = name.clone();
    widgets::spawn(win, async move { session::require()?.service_action(&n2, action).await.map_err(anyhow::Error::new) }, move |_| {
        w.toast(&f("{a0}: {a1} done", &[("a0", &name), ("a1", &action)]));
        if let Some(feed) = SERVICES_FEED.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) {
            feed.refresh();
        }
    });
}

// ---------------------------------------------------------------- packages

/// Packages whose upgrade on a running router is known to be risky (OpenWrt recommends a sysupgrade).
const CORE_PACKAGES: [&str; 22] = ["base-files", "busybox", "kernel", "procd", "ubus", "ubusd", "libubox", "rpcd", "uhttpd", "netifd", "fstools", "apk-mbedtls", "apk-openssl", "opkg", "dropbear", "firewall4", "nftables", "dnsmasq", "odhcpd", "musl", "libc", "libgcc"];

pub fn open_packages(win: &Window) {
    let (page, header, body) = parts::screen_with_output(t("Packages"));
    let selected: Rc<RefCell<BTreeSet<String>>> = Rc::new(RefCell::new(BTreeSet::new()));
    let status = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let output = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let busy = Rc::new(Cell::new(false));
    let feed: Rc<RefCell<Option<Feed>>> = Rc::new(RefCell::new(None));
    let show = {
        let (win, selected, busy, status, output, feed2) = (win.clone(), selected.clone(), busy.clone(), status.clone(), output.clone(), feed.clone());
        move |b: &gtk::Box, (pm, list): (PackageManager, Vec<PackageUpdate>)| {
            if let Some(r) = session::active() {
                crate::notify::set_update_count(&r.id, list.len());
            }
            let acl = session::acl();
            let can_upgrade = session::writable() && acl.can_upgrade_packages();
            b.append(&gtk::Label::builder().label(f("Package manager: {a0}", &[("a0", &(if pm == PackageManager::Apk { "apk" } else { "opkg" }))]).to_uppercase()).xalign(0.0).wrap(true).css_classes(["status-text", "muted"]).margin_start(20).margin_top(6).margin_bottom(6).build());
            let warn = parts::card();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let i = gtk::Image::from_icon_name("dialog-warning-symbolic");
            i.add_css_class("warning-text");
            i.set_valign(gtk::Align::Start);
            row.append(&i);
            row.append(&widgets::text(t("Upgrading packages on a running OpenWrt router can break it, especially core packages like the kernel, base-files or libc. OpenWrt recommends a firmware upgrade (sysupgrade) instead for those. Keep a backup."), &["caption"]));
            warn.append(&row);
            b.append(&warn);
            if list.is_empty() {
                b.append(&widgets::empty("package-x-generic-symbolic", t("Up to date"), Some(t("No package updates in the current lists. Refresh the lists to check again."))));
                return;
            }
            selected.borrow_mut().retain(|n| list.iter().any(|p| &p.name == n));
            let g = Group::new(None);
            let upgrade_sel = gtk::Button::builder().css_classes(["cta"]).build();
            let set_sel_label = {
                let (u, s) = (upgrade_sel.clone(), selected.clone());
                move || {
                    u.set_label(&f("Upgrade selected ({a0})", &[("a0", &s.borrow().len())]));
                    u.set_sensitive(!s.borrow().is_empty());
                }
            };
            let set_sel_label = Rc::new(set_sel_label);
            for p in &list {
                let r = adw::ActionRow::builder().title(glib::markup_escape_text(&p.name)).subtitle(glib::markup_escape_text(&format!("{} → {}", p.installed, p.available))).build();
                r.add_css_class("mono-subtitle");
                if can_upgrade {
                    let c = gtk::CheckButton::builder().active(selected.borrow().contains(&p.name)).valign(gtk::Align::Center).build();
                    let (s, n, l) = (selected.clone(), p.name.clone(), set_sel_label.clone());
                    c.connect_toggled(move |c| {
                        if c.is_active() {
                            s.borrow_mut().insert(n.clone());
                        } else {
                            s.borrow_mut().remove(&n);
                        }
                        l();
                    });
                    r.add_prefix(&c);
                    r.set_activatable_widget(Some(&c));
                }
                g.add(&r);
            }
            b.append(&g.root);
            if can_upgrade {
                let buttons = gtk::Box::new(gtk::Orientation::Vertical, 10);
                buttons.set_margin_start(20);
                buttons.set_margin_end(20);
                buttons.set_margin_top(12);
                set_sel_label();
                let all = gtk::Button::builder().label(f("Upgrade all ({a0})", &[("a0", &list.len())])).css_classes(["cta"]).build();
                {
                    let (w, s, busy, status, output, feed) = (win.clone(), selected.clone(), busy.clone(), status.clone(), output.clone(), feed2.clone());
                    upgrade_sel.connect_clicked(move |_| confirm_upgrade(&w, s.borrow().iter().cloned().collect(), &busy, &status, &output, &feed));
                }
                {
                    let (w, names, busy, status, output, feed) = (win.clone(), list.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), busy.clone(), status.clone(), output.clone(), feed2.clone());
                    all.connect_clicked(move |_| confirm_upgrade(&w, names.clone(), &busy, &status, &output, &feed));
                }
                buttons.append(&upgrade_sel);
                buttons.append(&all);
                b.append(&buttons);
            } else {
                b.append(&parts::note(not_allowed()));
            }
        }
    };
    let fd = Feed::new(0, |c| async move {
        let pm = c.package_manager().await;
        let list = c.upgradable(pm).await?;
        Ok((pm, list))
    }, show);
    feed.replace(Some(fd.clone()));
    // The feed's content refers back to the feed: let go once the screen is closed (release.rs).
    {
        let f2 = feed.clone();
        crate::ui::release::on_close(&status, move || {
            f2.take();
        });
    }
    body.append(&status);
    body.append(fd.widget());
    body.append(&output);
    if session::writable() && session::acl().can_exec(&format!("{PACKAGE_MANAGER} update")) {
        let (busy, status, output, feed) = (busy.clone(), status.clone(), output.clone(), feed.clone());
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh package lists"), move |_| {
            run_pkg(t("Refreshing the package lists…").into(), &busy, &status, &output, &feed, |c| async move { c.update_package_lists().await });
        }));
    }
    win.push(&page);
}

fn confirm_upgrade(win: &Window, names: Vec<String>, busy: &Rc<Cell<bool>>, status: &gtk::Box, output: &gtk::Box, feed: &Rc<RefCell<Option<Feed>>>) {
    if names.is_empty() || busy.get() {
        return;
    }
    let core: Vec<&String> = names.iter().filter(|n| CORE_PACKAGES.contains(&n.as_str()) || n.starts_with("kmod-") || n.starts_with("libc")).collect();
    let mut body = f("These packages are upgraded on the router: {a0}", &[("a0", &names.join(", "))]);
    if !core.is_empty() {
        body.push_str("\n\n");
        body.push_str(&f("Careful: {a0} are core packages. Upgrading them on a running router can leave it unable to boot.", &[("a0", &core.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))]));
    }
    let (busy, status, output, feed) = (busy.clone(), status.clone(), output.clone(), feed.clone());
    let n = names.len();
    widgets::confirm(win, &f("Upgrade {a0} packages?", &[("a0", &n)]), Some(&body), t("Upgrade"), true, move || {
        let names = names.clone();
        run_pkg(f("Upgrading {a0} packages…", &[("a0", &n)]), &busy, &status, &output, &feed, move |c| async move { c.upgrade_packages(&names).await });
    });
}

fn run_pkg<F, Fut>(label: String, busy: &Rc<Cell<bool>>, status: &gtk::Box, output: &gtk::Box, feed: &Rc<RefCell<Option<Feed>>>, op: F)
where
    F: FnOnce(crate::api::Ubus) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<PackageResult, RouterError>> + Send + 'static,
{
    if busy.replace(true) {
        return;
    }
    let Some(client) = session::client() else {
        busy.set(false);
        return;
    };
    let clear = |b: &gtk::Box| {
        while let Some(c) = b.first_child() {
            b.remove(&c);
        }
    };
    clear(status);
    status.set_margin_start(20);
    status.set_margin_end(20);
    status.set_margin_top(8);
    status.append(&gtk::Label::builder().label(&label).xalign(0.0).build());
    let p = gtk::ProgressBar::builder().css_classes(["ctrl-progress"]).build();
    status.append(&p);
    let pw = p.downgrade();
    glib::timeout_add_local(std::time::Duration::from_millis(120), move || match pw.upgrade() {
        Some(p) => {
            p.pulse();
            glib::ControlFlow::Continue
        }
        None => glib::ControlFlow::Break,
    });
    let (busy, status, output, feed) = (busy.clone(), status.clone(), output.clone(), feed.clone());
    rt::spawn_local(async move {
        let r = rt::run(async move { op(client).await }).await;
        busy.set(false);
        while let Some(c) = status.first_child() {
            status.remove(&c);
        }
        while let Some(c) = output.first_child() {
            output.remove(&c);
        }
        match r {
            Ok(o) => {
                let head = gtk::Label::builder().label(if o.code == 0 { f("Done (exit code {a0})", &[("a0", &o.code)]) } else { f("Failed (exit code {a0})", &[("a0", &o.code)]) }).xalign(0.0).css_classes(["heading", if o.code == 0 { "accent-text" } else { "error-text" }]).margin_start(20).margin_top(8).margin_bottom(8).build();
                output.append(&head);
                let text = gtk::Label::builder().label(if o.output.trim().is_empty() { "—".to_string() } else { o.output.clone() }).xalign(0.0).selectable(true).css_classes(["mono", "caption"]).build();
                let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).child(&text).css_classes(["md-code"]).margin_start(20).margin_end(20).build();
                output.append(&sc);
            }
            Err(e) => {
                status.append(&gtk::Label::builder().label(crate::ui::util::router_error(&e)).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["error-text"]).build());
            }
        }
        if let Some(f) = { let c = feed.borrow().clone(); c } {
            f.refresh();
        }
    });
}

// ---------------------------------------------------------------- the system log

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    Kernel,
    Dnsmasq,
    Hostapd,
    Errors,
}

impl LogFilter {
    fn matches(self, l: &LogLine) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::Kernel => l.msg.starts_with("kernel:") || l.source.eq_ignore_ascii_case("kernel"),
            LogFilter::Dnsmasq => l.msg.contains("dnsmasq"),
            LogFilter::Hostapd => l.msg.contains("hostapd"),
            LogFilter::Errors => (0..=3).contains(&l.priority),
        }
    }
}

pub fn open_logs(win: &Window) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let search = gtk::SearchEntry::builder().placeholder_text(t("Search the log")).margin_start(20).margin_end(20).margin_top(8).margin_bottom(4).build();
    crate::ui::hint::fits(&search);
    search.update_property(&[gtk::accessible::Property::Label(t("Search the log"))]);
    body.append(&search);
    let filter = Rc::new(Cell::new(LogFilter::All));
    let lines: Rc<RefCell<Vec<LogLine>>> = Rc::new(RefCell::new(vec![]));
    let asked = Rc::new(Cell::new(false));
    // One text view for the whole log: hundreds of lines stay quick to show and to refresh.
    let view = gtk::TextView::builder().editable(false).cursor_visible(false).wrap_mode(gtk::WrapMode::WordChar).left_margin(18).right_margin(18).top_margin(6).bottom_margin(18).css_classes(["log", "log-view"]).build();
    let buffer = view.buffer();
    let head_tag = buffer.create_tag(Some("head"), &[("scale", &0.82f64), ("weight", &600i32)]);
    let err_tag = buffer.create_tag(Some("err"), &[]);
    let colour = {
        let (head_tag, err_tag) = (head_tag.clone(), err_tag.clone());
        move || {
            if let Some(h) = &head_tag {
                h.set_foreground_rgba(Some(&crate::theme::muted()));
            }
            if let Some(e) = &err_tag {
                let dark = adw::StyleManager::default().is_dark();
                e.set_foreground_rgba(Some(&if dark { gtk::gdk::RGBA::new(0.984, 0.443, 0.522, 1.0) } else { gtk::gdk::RGBA::new(0.820, 0.169, 0.290, 1.0) }));
            }
        }
    };
    colour();
    adw::StyleManager::default().connect_dark_notify(move |_| colour());
    let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&view).build();
    let render: Rc<dyn Fn()> = {
        let (lines, buffer, search, filter, scroller) = (lines.clone(), buffer.clone(), search.clone(), filter.clone(), scroller.clone());
        let asked = asked.clone();
        Rc::new(move || {
            let adj = scroller.vadjustment();
            let at_bottom = adj.value() + adj.page_size() >= adj.upper() - 40.0;
            buffer.set_text("");
            let q = search.text().trim().to_lowercase();
            let f = filter.get();
            let mut end = buffer.end_iter();
            // Newest at the bottom, as LuCI shows it.
            for l in lines.borrow().iter().filter(|l| f.matches(l) && (q.is_empty() || l.msg.to_lowercase().contains(&q))) {
                let err = (0..=3).contains(&l.priority);
                let time = if l.time > 0 { glib::DateTime::from_unix_local(l.time / 1000).ok().map(|d| crate::i18n::format_date(&d, "%b %e %H:%M:%S")).map(|s| s.to_string()).unwrap_or_default() } else { String::new() };
                let head = if err { format!("{}  ·  {}\n", time.to_uppercase(), t("error").to_uppercase()) } else { format!("{}\n", time.to_uppercase()) };
                if err {
                    buffer.insert_with_tags_by_name(&mut end, &head, &["head", "err"]);
                } else {
                    buffer.insert_with_tags_by_name(&mut end, &head, &["head"]);
                }
                buffer.insert(&mut end, &format!("{}\n\n", l.msg));
            }
            if asked.get() && buffer.char_count() == 0 {
                buffer.insert(&mut end, if lines.borrow().is_empty() { t("The log is empty.") } else { t("No line matches.") });
            }
            if at_bottom {
                let a = adj.clone();
                glib::idle_add_local_once(move || a.set_value(a.upper()));
            }
        })
    };
    {
        let (f2, r) = (filter.clone(), render.clone());
        let chips = widgets::chips(vec![(LogFilter::All, t("All").to_string()), (LogFilter::Kernel, t("Kernel").into()), (LogFilter::Dnsmasq, t("dnsmasq").into()), (LogFilter::Hostapd, t("hostapd").into()), (LogFilter::Errors, t("Errors").into())], Some(LogFilter::All), move |v| {
            f2.set(v);
            r();
        });
        body.append(&chips);
        crate::ui::room::only_with(win.widget(), &chips);
    }
    {
        let r = render.clone();
        search.connect_search_changed(move |_| r());
    }
    // What the last refresh showed, so the next one only downloads the newest lines and joins them on.
    let shown: std::sync::Arc<std::sync::Mutex<Option<Vec<LogLine>>>> = std::sync::Arc::new(std::sync::Mutex::new(None));
    let feed = {
        let (lines, render) = (lines.clone(), render.clone());
        Feed::new(
            5,
            move |c| {
                let shown = shown.clone();
                async move {
                    let prev = shown.lock().ok().and_then(|s| s.clone());
                    let l = c.system_log_update(prev.as_deref()).await?;
                    if let Ok(mut s) = shown.lock() {
                        *s = Some(l.clone());
                    }
                    Ok(l)
                }
            },
            move |_, l| {
                if !asked.replace(true) || *lines.borrow() != l {
                    lines.replace(l);
                    render();
                }
            },
        )
    };
    // (Large text on a phone on its side: loading or an error with search and filters above it is higher than the screen.)
    let above = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).child(feed.widget()).build();
    body.append(&above);
    // (With nothing in it, the scroll bar alone still kept it 46 px high: a gap above the log.)
    let a = above.downgrade();
    feed.on_result(move |ok| {
        let Some(a) = a.upgrade() else { return };
        a.set_vscrollbar_policy(if ok { gtk::PolicyType::Never } else { gtk::PolicyType::Automatic });
    });
    body.append(&scroller);
    {
        let adj = scroller.vadjustment();
        glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || adj.set_value(adj.upper()));
    }
    let (page, _) = widgets::page(t("System log"), &body);
    win.push(&page);
}
