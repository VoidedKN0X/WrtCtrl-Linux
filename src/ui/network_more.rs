// SPDX-License-Identifier: GPL-3.0-only
//! The rest of the Network tab's screens: the firewall (FirewallScreen.kt), local hostnames
//! (HostnamesScreen.kt), ping and traceroute (DiagnosticsScreen.kt), and what the router has when it
//! has it: Tailscale, WireGuard, dynamic DNS and multi-WAN (TailscaleScreen.kt, WireGuardScreen.kt,
//! DdnsScreen.kt, MultiWanScreen.kt).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::calls::{vals, UciSection};
use crate::api::extras::{is_diag_host, is_dns_name, is_ipv4, is_ipv6, DdnsService, DiagTool, MwanInterface, MwanStatus, TailscalePeer, TailscaleStatus, WgInstance, WgPeerConfig, TAILSCALE};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::network::{change, feed_screen, refresh_open};
use crate::ui::parts;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

fn not_allowed() -> &'static str {
    t("This login isn’t allowed to change this (see the README for the permissions).")
}

fn switch(title: &str, subtitle: &str, active: bool, allowed: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = widgets::switch_row(title, Some(subtitle), None, active, on);
    r.set_sensitive(allowed);
    r
}

// ---------------------------------------------------------------- firewall

/// "tcp udp" → "TCP + UDP"; nothing set → None (any protocol).
fn rule_proto(raw: &[String]) -> Option<String> {
    let parts: Vec<String> = raw.iter().flat_map(|r| r.split([' ', ',']).map(|x| x.trim().to_lowercase()).collect::<Vec<_>>()).filter(|x| !x.is_empty()).collect();
    if parts.is_empty() || parts == ["all"] || parts == ["any"] {
        return None;
    }
    if parts == ["tcpudp"] {
        return Some("TCP + UDP".into());
    }
    Some(parts.iter().map(|p| p.to_uppercase()).collect::<Vec<_>>().join(" + "))
}

/// One line for a firewall rule: where from, where to, protocol, ports and what happens.
fn rule_summary(r: &UciSection) -> String {
    let zone = |z: String| {
        if z.is_empty() {
            t("this router").to_string()
        } else if z == "*" {
            t("any zone").to_string()
        } else {
            z
        }
    };
    let ports = r.list("dest_port").join(", ");
    let mut out = vec![f("{a0} → {a1}", &[("a0", &zone(r.opt("src"))), ("a1", &zone(r.opt("dest")))])];
    if let Some(p) = rule_proto(&r.list("proto")) {
        out.push(p);
    }
    if !ports.is_empty() {
        out.push(f("port {a0}", &[("a0", &ports)]));
    }
    out.push(r.opt_or("target", "DROP").to_uppercase());
    out.join(" · ")
}

/// The zones' names, and those of them that face the internet (the ones that masquerade).
fn zone_names(all: &[UciSection]) -> (Vec<String>, Vec<String>) {
    let name = |z: &UciSection| if z.opt("name").is_empty() { z.name.clone() } else { z.opt("name") };
    let zones: Vec<&UciSection> = all.iter().filter(|s| s.kind == "zone").collect();
    (zones.iter().map(|z| name(z)).collect(), zones.iter().filter(|z| z.flag("masq", false)).map(|z| name(z)).collect())
}

thread_local! {
    /// What the firewall page last read: the header's Add button starts from its zones.
    static FIREWALL: std::cell::RefCell<Option<Vec<UciSection>>> = const { std::cell::RefCell::new(None) };
}

pub fn open_firewall(win: &Window) {
    FIREWALL.with(|f| f.replace(None));
    let w = win.clone();
    let (page, header, _) = feed_screen(win, t("Firewall"), 0, |c| async move { c.uci_get("firewall", None).await }, move |b, all: Vec<UciSection>| {
        FIREWALL.with(|f| f.replace(Some(all.clone())));
        let can_edit = session::can_change("firewall");
        let policy = |s: &UciSection, d: &str| f("Input {a0} · Output {a1} · Forward {a2}", &[("a0", &s.opt_or("input", d).to_uppercase()), ("a1", &s.opt_or("output", d).to_uppercase()), ("a2", &s.opt_or("forward", d).to_uppercase())]);
        if let Some(d) = all.iter().find(|s| s.kind == "defaults") {
            let g = Group::new(Some(t("Defaults")));
            g.add(&widgets::row(t("Policies"), Some(&policy(d, "REJECT")), Some("security-high-symbolic")));
            b.append(&g.root);
        }
        let zones: Vec<&UciSection> = all.iter().filter(|s| s.kind == "zone").collect();
        let forwardings: Vec<&UciSection> = all.iter().filter(|s| s.kind == "forwarding").collect();
        let rules: Vec<&UciSection> = all.iter().filter(|s| s.kind == "rule").collect();
        let g = Group::new(Some(&f("Zones ({a0})", &[("a0", &zones.len())])));
        if zones.is_empty() {
            g.add(&widgets::row(t("No zones"), None, None));
        }
        for z in &zones {
            let name = if z.opt("name").is_empty() { z.name.clone() } else { z.opt("name") };
            let to: Vec<String> = forwardings.iter().filter(|x| x.opt("src") == name).map(|x| x.opt("dest")).filter(|d| !d.is_empty()).collect();
            let networks: Vec<String> = z.list("network").iter().flat_map(|n| n.split(' ').map(str::to_string).collect::<Vec<_>>()).filter(|n| !n.is_empty()).collect();
            let mut lines = vec![policy(z, "DROP")];
            if !networks.is_empty() {
                lines.push(f("Networks: {a0}", &[("a0", &networks.join(", "))]));
            }
            lines.push(if to.is_empty() { t("Forwards to no other zone").into() } else { f("Forwards to: {a0}", &[("a0", &to.join(", "))]) });
            if z.flag("masq", false) {
                lines.push(t("Masquerading (NAT)").into());
            }
            let r = widgets::row(&name, Some(&lines.join("\n")), Some("security-medium-symbolic"));
            widgets::at_most_12(&r);
            g.add(&r);
        }
        b.append(&g.root);
        let g = Group::new(Some(&f("Traffic rules ({a0})", &[("a0", &rules.len())])));
        if rules.is_empty() {
            g.add(&widgets::row(t("No traffic rules"), None, None));
        }
        for r in &rules {
            let name = if r.opt("name").is_empty() { r.name.clone() } else { r.opt("name") };
            let (section, n2) = (r.name.clone(), name.clone());
            g.add(&switch(&name, &rule_summary(r), r.flag("enabled", true), can_edit, move |on| {
                let (section, n2) = (section.clone(), n2.clone());
                let what = if on { f("Switch firewall rule {a0} on", &[("a0", &n2)]) } else { f("Switch firewall rule {a0} off", &[("a0", &n2)]) };
                change(what, move |c| async move { c.uci_set("firewall", &section, &vals(&[("enabled", if on { "1" } else { "0" }.into())])).await });
            }));
        }
        // Rules that block a device belong to Blocked devices and are changed there.
        let editable: Vec<UciSection> = rules.iter().filter(|r| !crate::api::clients::BlockRules::is_ours(r)).map(|r| (*r).clone()).collect();
        if can_edit && !editable.is_empty() {
            let (w2, all2) = (w.clone(), all.clone());
            g.add(&widgets::nav_row(t("Change or delete a rule"), None, Some("document-edit-symbolic"), move || {
                let options: Vec<(String, String)> = editable.iter().map(|r| (r.name.clone(), if r.opt("name").is_empty() { r.name.clone() } else { r.opt("name") })).collect();
                let (w3, all3, editable) = (w2.clone(), all2.clone(), editable.clone());
                widgets::choose(&w2, t("Change or delete a rule"), None, options, None, move |section: String| {
                    if let Some(r) = editable.iter().find(|r| r.name == section) {
                        rule_page(&w3, Some(r.clone()), &all3);
                    }
                });
            }));
        }
        b.append(&g.root);
        b.append(&parts::note(if can_edit { t("Changes are applied with rollback: if one cuts your phone off, the router puts the old settings back by itself. Zones are shown, not changed. Rules named “WrtCtrl block …” belong to Blocked devices.") } else { not_allowed() }));
    });
    if session::can_change("firewall") {
        let w = win.clone();
        header.pack_end(&widgets::icon_button("list-add-symbolic", t("Add traffic rule"), move |_| {
            // Only once the firewall has been read: a new rule starts from its zones.
            if let Some(all) = FIREWALL.with(|f| f.borrow().clone()) {
                rule_page(&w, None, &all);
            }
        }));
    }
    win.push(&page);
}

fn target_label(target: &str) -> String {
    match target {
        "ACCEPT" => t("Allow").into(),
        "REJECT" => t("Refuse").into(),
        "DROP" => t("Drop silently").into(),
        other => other.to_string(),
    }
}

fn proto_choice_label(p: &str) -> String {
    match p {
        "tcp udp" => t("TCP + UDP").into(),
        "all" => t("Any").into(),
        other => other.to_uppercase(),
    }
}

/// One traffic rule on a page of its own: what it's called, what happens, between which zones,
/// and optionally which addresses and ports. `section` None: a new rule.
fn rule_page(win: &Window, section: Option<UciSection>, all: &[UciSection]) {
    use crate::api::rules::{self, Problem, TrafficRule};
    use std::cell::RefCell;
    let (zones, outside) = zone_names(all);
    let initial = match &section {
        Some(s) => rules::of(s),
        None => rules::blank(if zones.iter().any(|z| z == "lan") { "lan" } else { zones.first().map(String::as_str).unwrap_or("") }, if zones.iter().any(|z| z == "wan") { "wan" } else { "*" }),
    };
    let is_new = section.is_none();
    let (page, _, body) = parts::screen(if is_new { t("Add traffic rule") } else { t("Change traffic rule") });
    let rule = Rc::new(RefCell::new(initial.clone()));

    let name = widgets::entry_row(t("Name"), &initial.name);
    let src_ip = widgets::entry_row(t("Source address (optional)"), &initial.src_ip);
    let dest_ip = widgets::entry_row(t("Destination address (optional)"), &initial.dest_ip);
    let port = widgets::entry_row(t("Destination port (optional)"), &initial.dest_port);
    port.set_input_purpose(gtk::InputPurpose::Digits);
    let zones_wrong = widgets::text(t("Pick a zone for From or To: a rule from this router to this router does nothing."), &["caption", "error-text", "form-note"]);
    let internet = widgets::text(t("This lets traffic from the internet in. Be sure that’s what you want."), &["caption", "warning-text", "form-note"]);
    let port_hint = widgets::text(t("A port (443) or a range (8000-8010)"), &["caption", "dim-label", "form-note"]);
    let save = widgets::cta(t("Save"), None, |_| {});

    // What the page shows follows the rule: marks, warnings, the port field and Save.
    let refresh: Rc<dyn Fn()> = {
        let (rule, initial, outside) = (rule.clone(), initial.clone(), outside.clone());
        let (name, src_ip, dest_ip, port, zones_wrong, internet, port_hint, save) = (name.clone(), src_ip.clone(), dest_ip.clone(), port.clone(), zones_wrong.clone(), internet.clone(), port_hint.clone(), save.clone());
        Rc::new(move || {
            let r = rule.borrow().clone();
            let p = rules::problems(&r);
            widgets::mark(&name, !r.name.is_empty() && p.contains(&Problem::Name));
            widgets::mark(&src_ip, p.contains(&Problem::SrcIp));
            widgets::mark(&dest_ip, p.contains(&Problem::DestIp));
            widgets::mark(&port, p.contains(&Problem::Port));
            let ports = rules::has_ports(&r.proto);
            port.set_visible(ports);
            port_hint.set_visible(ports);
            zones_wrong.set_visible(p.contains(&Problem::Zones));
            internet.set_visible(rules::lets_the_internet_in(&r, &outside));
            save.set_sensitive(p.is_empty() && (is_new || r != initial));
        })
    };
    let bind = |e: &adw::EntryRow, set: fn(&mut TrafficRule, String)| {
        let (rule, refresh) = (rule.clone(), refresh.clone());
        e.connect_changed(move |e| {
            set(&mut rule.borrow_mut(), e.text().to_string());
            refresh();
        });
    };
    bind(&name, |r, v| r.name = v);
    bind(&src_ip, |r, v| r.src_ip = v);
    bind(&dest_ip, |r, v| r.dest_ip = v);
    bind(&port, |r, v| r.dest_port = v);

    let g = Group::new(None);
    g.add(&name);
    body.append(&g.root);

    let zone_label = |z: &str| match z {
        "" => t("this router").to_string(),
        "*" => t("any zone").to_string(),
        other => other.to_string(),
    };
    // A zone or protocol the rule already has stays on offer, also when it isn't one of the usual ones.
    let with = |mut list: Vec<String>, extra: &str| {
        if !list.iter().any(|x| x == extra) {
            list.push(extra.to_string());
        }
        list
    };
    let zone_options = |current: &str| -> Vec<(String, String)> {
        let mut list = vec![String::new()];
        list.extend(zones.iter().cloned());
        list.push("*".into());
        with(list, current).into_iter().map(|z| (z.clone(), zone_label(&z))).collect()
    };
    let choice = |title: &str, options: Vec<(String, String)>, selected: String, set: fn(&mut TrafficRule, String)| {
        let (rule, refresh) = (rule.clone(), refresh.clone());
        widgets::choice_row(win, title, None, options, selected, move |v: String| {
            set(&mut rule.borrow_mut(), v);
            refresh();
        })
    };
    let g = Group::new(None);
    g.add(&choice(t("What happens"), with(rules::TARGETS.iter().map(|x| x.to_string()).collect(), &initial.target).into_iter().map(|x| (x.clone(), target_label(&x))).collect(), initial.target.clone(), |r, v| r.target = v));
    g.add(&choice(t("From"), zone_options(&initial.src), initial.src.clone(), |r, v| r.src = v));
    g.add(&choice(t("To"), zone_options(&initial.dest), initial.dest.clone(), |r, v| r.dest = v));
    g.add(&choice(t("Protocol"), with(rules::PROTOS.iter().map(|x| x.to_string()).collect(), &initial.proto).into_iter().map(|x| (x.clone(), proto_choice_label(&x))).collect(), initial.proto.clone(), |r, v| r.proto = v));
    body.append(&g.root);
    body.append(&zones_wrong);

    let g = Group::new(None);
    g.add(&src_ip);
    g.add(&dest_ip);
    g.add(&port);
    body.append(&g.root);
    body.append(&widgets::text(t("An address or a network, like 192.168.0.50 or 192.168.0.0/24"), &["caption", "dim-label", "form-note"]));
    body.append(&port_hint);
    body.append(&internet);

    {
        let (w, rule, section) = (win.clone(), rule.clone(), section.clone());
        save.connect_clicked(move |_| {
            let out = rule.borrow().clone();
            if !rules::problems(&out).is_empty() {
                return;
            }
            let mut values = rules::values(&out);
            let n = out.name.trim().to_string();
            w.pop();
            match section.clone() {
                None => change(f("Add firewall rule {a0}", &[("a0", &n)]), move |c| async move {
                    values.push(("enabled".into(), "1".into()));
                    c.uci_add("firewall", "rule", &values).await.map(|_| ())
                }),
                Some(s) => {
                    let gone = rules::cleared(&out, &s);
                    change(f("Change firewall rule {a0}", &[("a0", &n)]), move |c| async move {
                        c.uci_set("firewall", &s.name, &values).await?;
                        if !gone.is_empty() {
                            c.uci_delete("firewall", &s.name, &gone).await?;
                        }
                        Ok(())
                    })
                }
            }
        });
    }
    save.set_margin_top(18);
    save.set_margin_start(16);
    save.set_margin_end(16);
    body.append(&save);
    if let Some(s) = section {
        let shown = if s.opt("name").is_empty() { s.name.clone() } else { s.opt("name") };
        let w = win.clone();
        let g = Group::new(None);
        let del = widgets::button_row(t("Delete rule"), None, Some("user-trash-symbolic"), move || {
            let (w2, section, shown2) = (w.clone(), s.name.clone(), shown.clone());
            widgets::confirm(&w, t("Delete rule"), Some(&f("{a0} is removed. Applied with rollback.", &[("a0", &shown)])), t("Remove"), true, move || {
                let section = section.clone();
                w2.pop();
                change(f("Delete firewall rule {a0}", &[("a0", &shown2)]), move |c| async move { c.uci_delete("firewall", &section, &[]).await });
            });
        });
        del.add_css_class("critical-title");
        g.add(&del);
        body.append(&g.root);
    }
    refresh();
    win.push(&page);
}

// ---------------------------------------------------------------- local hostnames

pub fn open_hostnames(win: &Window) {
    let w = win.clone();
    let (page, header, _) = feed_screen(win, t("Local hostnames"), 0, |c| async move { c.uci_get("dhcp", Some("domain")).await }, move |b, list: Vec<UciSection>| {
        let can_edit = session::can_change("dhcp");
        if list.is_empty() {
            b.append(&widgets::empty("tag-symbolic", t("No local hostnames"), Some(t("Give a device or service on your network a name, such as nas.lan, that the router’s DNS answers itself."))));
        } else {
            let g = Group::new(Some(&f("Hostnames ({a0})", &[("a0", &list.len())])));
            for h in &list {
                let name = if h.opt("name").is_empty() { h.name.clone() } else { h.opt("name") };
                let ip = if h.opt("ip").is_empty() { "—".to_string() } else { h.opt("ip") };
                let r = if can_edit {
                    let (w2, hs) = (w.clone(), h.clone());
                    widgets::button_row(&name, Some(&ip), Some("tag-symbolic"), move || hostname_dialog(&w2, Some(hs.clone())))
                } else {
                    widgets::row(&name, Some(&ip), Some("tag-symbolic"))
                };
                if can_edit {
                    let (w2, section, n2) = (w.clone(), h.name.clone(), name.clone());
                    let del = widgets::icon_button("user-trash-symbolic", t("Remove"), move |_| {
                        let (section, n2) = (section.clone(), n2.clone());
                        widgets::confirm(&w2, t("Remove hostname"), Some(&f("Remove {a0}? The router’s DNS stops answering for this name.", &[("a0", &n2)])), t("Remove"), true, move || {
                            let section = section.clone();
                            change(f("Remove hostname {a0}", &[("a0", &n2)]), move |c| async move { c.uci_delete("dhcp", &section, &[]).await });
                        });
                    });
                    del.add_css_class("error-text");
                    del.set_valign(gtk::Align::Center);
                    r.add_suffix(&del);
                }
                g.add(&r);
            }
            b.append(&g.root);
        }
        b.append(&parts::note(if can_edit { t("These are dnsmasq’s own DNS entries on the router. If another DNS server answers your devices (AdGuard Home, for example), they only work when that server asks the router for local names, or as DNS rewrites there.") } else { not_allowed() }));
    });
    if session::can_change("dhcp") {
        let w = win.clone();
        header.pack_end(&widgets::icon_button("list-add-symbolic", t("Add hostname"), move |_| hostname_dialog(&w, None)));
    }
    win.push(&page);
}

fn hostname_dialog(win: &Window, section: Option<UciSection>) {
    let s = section.clone().unwrap_or_default();
    let name = widgets::entry_row(t("Hostname"), &s.opt("name"));
    let ip = widgets::entry_row(t("IP address"), &s.opt("ip"));
    let hint = widgets::text(t("For example nas.lan"), &["caption", "dim-label"]);
    let (n2, i2) = (name.clone(), ip.clone());
    let valid = move || {
        let n = n2.text().trim().to_string();
        let i = i2.text().trim().to_string();
        let name_ok = is_dns_name(&n);
        let ip_ok = is_ipv4(&i) || is_ipv6(&i);
        widgets::mark(&n2, !n.is_empty() && !name_ok);
        widgets::mark(&i2, !i.is_empty() && !ip_ok);
        name_ok && ip_ok
    };
    let title = if section.is_none() { t("Add hostname") } else { t("Edit hostname") };
    let (n3, i3) = (name.clone(), ip.clone());
    widgets::form(win, title, None, &[&name, &ip], Some(hint.upcast_ref()), t("Save"), false, valid, move || {
        let (n, i, section) = (n3.text().trim().to_string(), i3.text().trim().to_string(), section.clone());
        let values = vals(&[("name", n.as_str().into()), ("ip", i.as_str().into())]);
        let what = if section.is_none() { f("Add hostname {a0}", &[("a0", &n)]) } else { f("Change hostname {a0}", &[("a0", &n)]) };
        change(what, move |c| async move {
            match section {
                None => c.uci_add("dhcp", "domain", &values).await.map(|_| ()),
                Some(s) => c.uci_set("dhcp", &s.name, &values).await,
            }
        });
    });
}

// ---------------------------------------------------------------- ping and traceroute

thread_local! {
    static DIAG_HOST: RefCell<String> = RefCell::new("openwrt.org".into());
}

pub fn open_diagnostics(win: &Window) {
    let (page, _, body) = parts::screen(t("Ping and traceroute"));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "group-body"]).margin_top(14).build();
    let host = widgets::entry_row(t("Hostname or IP address"), &DIAG_HOST.with(|h| h.borrow().clone()));
    host.set_input_purpose(gtk::InputPurpose::Url);
    list.append(&host);
    body.append(&list);
    let trace = Rc::new(Cell::new(false));
    let v6 = Rc::new(Cell::new(false));
    let chips = gtk::Box::new(gtk::Orientation::Vertical, 0);
    {
        let tr = trace.clone();
        chips.append(&widgets::chips(vec![(false, t("Ping").to_string()), (true, t("Traceroute").to_string())], Some(false), move |v| tr.set(v)));
        let v = v6.clone();
        chips.append(&widgets::chips(vec![(false, "IPv4".to_string()), (true, "IPv6".to_string())], Some(false), move |x| v.set(x)));
    }
    body.append(&chips);
    let output = gtk::Label::builder().xalign(0.0).selectable(true).wrap(false).css_classes(["mono"]).build();
    let out_card = parts::card();
    let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).child(&output).build();
    out_card.append(&sc);
    out_card.set_visible(false);
    let foot = parts::note(t("Sends five pings from the router. Takes up to ten seconds."));
    let running = Rc::new(Cell::new(false));
    let run_btn = widgets::cta(t("Run"), Some("media-playback-start-symbolic"), |_| {});
    run_btn.set_margin_start(20);
    run_btn.set_margin_end(20);
    run_btn.set_margin_top(8);
    run_btn.set_margin_bottom(8);
    let run: Rc<dyn Fn()> = {
        let (host, trace, v6, output, out_card, running, btn, w) = (host.clone(), trace.clone(), v6.clone(), output.clone(), out_card.clone(), running.clone(), run_btn.clone(), win.clone());
        Rc::new(move || {
            let h = host.text().trim().to_string();
            if !is_diag_host(&h) || running.get() {
                return;
            }
            let Some(client) = session::client() else { return };
            DIAG_HOST.with(|d| d.replace(h.clone()));
            let tool = match (trace.get(), v6.get()) {
                (true, true) => DiagTool::Traceroute6,
                (true, false) => DiagTool::Traceroute,
                (false, true) => DiagTool::Ping6,
                (false, false) => DiagTool::Ping,
            };
            running.set(true);
            btn.set_sensitive(false);
            if let Some(c) = btn.child().and_downcast::<adw::ButtonContent>() {
                c.set_label(t("Running…"));
            }
            output.set_label("");
            out_card.set_visible(false);
            let (output, out_card, running, btn) = (output.clone(), out_card.clone(), running.clone(), btn.clone());
            let _ = &w;
            rt::spawn_local(async move {
                let r = rt::run(async move { client.diagnose(tool, &h).await }).await;
                let (text, failed) = match r {
                    Ok(r) => {
                        let s = [r.stdout.trim(), r.stderr.trim()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n");
                        (if s.is_empty() { t("The command printed nothing.").to_string() } else { s }, r.code != 0)
                    }
                    Err(e) => (crate::ui::util::router_error(&e), true),
                };
                output.set_label(&text);
                if failed { output.add_css_class("error-text") } else { output.remove_css_class("error-text") }
                out_card.set_visible(true);
                running.set(false);
                btn.set_sensitive(true);
                if let Some(c) = btn.child().and_downcast::<adw::ButtonContent>() {
                    c.set_label(t("Run"));
                }
            });
        })
    };
    {
        let r = run.clone();
        run_btn.connect_clicked(move |_| r());
    }
    {
        let r = run.clone();
        host.connect_entry_activated(move |_| r());
    }
    {
        let b = run_btn.clone();
        let check = move |e: &adw::EntryRow| {
            let ok = is_diag_host(e.text().trim());
            widgets::mark(e, !e.text().is_empty() && !ok);
            b.set_sensitive(ok);
        };
        check(&host);
        host.connect_changed(check);
    }
    {
        // The footer follows the tool.
        let (foot, trace) = (foot.clone(), trace.clone());
        glib_timeout(&body, move || foot.set_label(if trace.get() { t("Shows the route from the router, up to 20 hops. Takes up to 20 seconds.") } else { t("Sends five pings from the router. Takes up to ten seconds.") }));
    }
    body.append(&run_btn);
    body.append(&out_card);
    body.append(&foot);
    win.push(&page);
}

/// Runs `f` twice a second while `owner` is alive.
fn glib_timeout(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        if weak.upgrade().is_none() {
            return gtk::glib::ControlFlow::Break;
        }
        f();
        gtk::glib::ControlFlow::Continue
    });
}

// ---------------------------------------------------------------- Tailscale

pub fn open_tailscale(win: &Window) {
    let w = win.clone();
    let (page, _, _) = feed_screen(win, t("Tailscale"), 15, |c| async move { c.tailscale_status().await }, move |b, st: Option<TailscaleStatus>| {
        let Some(st) = st else {
            b.append(&widgets::empty("network-vpn-symbolic", t("No answer from Tailscale"), Some(t("Tailscale is installed, but it gave no status. Check that its service is running (System › Services)."))));
            return;
        };
        let can_switch = session::writable() && session::acl().can_exec(&format!("{TAILSCALE} set --exit-node=100.64.0.1 --exit-node-allow-lan-access=true"));
        let g = Group::new(Some(t("Status")));
        let state = match st.state.as_str() {
            "Running" => t("Connected").to_string(),
            "Stopped" => t("Stopped").into(),
            "NeedsLogin" => t("Not signed in").into(),
            "Starting" => t("Starting").into(),
            "" => t("Unknown").into(),
            s => s.to_string(),
        };
        let r = widgets::row(t("Tailscale"), Some(&state), None);
        if st.running() {
            r.add_css_class("accent-title");
        }
        g.add(&r);
        let me: Vec<String> = std::iter::once(st.name.clone()).chain(st.ips.iter().cloned()).filter(|x| !x.is_empty()).collect();
        if !me.is_empty() {
            g.add(&widgets::row(t("This router"), Some(&me.join(" · ")), None));
        }
        if !st.tailnet.is_empty() {
            g.add(&widgets::row(t("Tailnet"), Some(&st.tailnet), None));
        }
        if !st.version.is_empty() {
            g.add(&widgets::row(t("Version"), Some(&st.version), None));
        }
        for h in &st.health {
            let r = widgets::row(t("Tailscale reports"), Some(h), Some("dialog-warning-symbolic"));
            widgets::at_most_12(&r);
            r.add_css_class("warning-icon");
            g.add(&r);
        }
        b.append(&g.root);
        if st.running() {
            let options: Vec<&TailscalePeer> = st.peers.iter().filter(|p| p.exit_node_option || p.exit_node).collect();
            let current = st.exit_node();
            let foot = if !can_switch {
                not_allowed()
            } else if options.is_empty() {
                t("No device in your tailnet offers to be an exit node. Turn that on for a device in Tailscale first.")
            } else {
                t("With an exit node, the router sends its internet traffic through that device. The local network stays reachable. This isn’t undone automatically: if the internet stops working, come back here and pick No exit node.")
            };
            let g = Group::new(Some(t("Exit node"))).with_footer(foot);
            let none = widgets::row(t("No exit node"), Some(t("Internet traffic leaves through the router’s own connection")), None);
            if current.is_none() {
                none.add_suffix(&selected());
            } else if can_switch {
                none.set_activatable(true);
                let w2 = w.clone();
                none.connect_activated(move |_| choose_exit(&w2, None));
            }
            g.add(&none);
            for p in options {
                let ip = p.ips.first().cloned().unwrap_or_default();
                let sub = [ip.clone(), if p.online { t("online").to_string() } else { t("offline").to_string() }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                let r = widgets::row(if p.name.is_empty() { &ip } else { &p.name }, Some(&sub), Some("network-vpn-symbolic"));
                if p.exit_node {
                    r.add_suffix(&selected());
                } else if can_switch && !ip.is_empty() {
                    r.set_activatable(true);
                    let (w2, p2) = (w.clone(), p.clone());
                    r.connect_activated(move |_| choose_exit(&w2, Some(p2.clone())));
                }
                g.add(&r);
            }
            b.append(&g.root);
        }
        let g = Group::new(Some(&f("Devices ({a0})", &[("a0", &st.peers.len())])));
        if st.peers.is_empty() {
            g.add(&widgets::row(t("No other devices in this tailnet"), None, None));
        }
        for p in &st.peers {
            let sub = p.ips.iter().take(1).cloned().chain([p.os.clone(), if p.online { t("online").to_string() } else { t("offline").to_string() }]).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
            let r = widgets::row(if p.name.is_empty() { p.ips.first().map(String::as_str).unwrap_or("") } else { &p.name }, Some(&sub), Some("computer-symbolic"));
            if p.online {
                r.add_css_class("accent-icon");
            }
            g.add(&r);
        }
        b.append(&g.root);
    });
    win.push(&page);
}

fn selected() -> gtk::Image {
    let i = gtk::Image::from_icon_name("object-select-symbolic");
    i.set_tooltip_text(Some(t("Selected")));
    i.add_css_class("accent-text");
    i
}

fn choose_exit(win: &Window, peer: Option<TailscalePeer>) {
    let name = peer.as_ref().map(|p| if p.name.is_empty() { p.ips.first().cloned().unwrap_or_default() } else { p.name.clone() }).unwrap_or_default();
    let (title, body, label) = match &peer {
        None => (t("Stop using the exit node?"), t("Internet traffic leaves through the router’s own connection again.").to_string(), t("Stop using it")),
        Some(_) => (t("Use this exit node?"), f("The router will send its internet traffic through {a0}. If that device is offline or slow, the internet stops working or slows down for everything that goes through the router’s Tailscale. The local network stays reachable, so you can switch back here.", &[("a0", &name)]), t("Use exit node")),
    };
    let w = win.clone();
    widgets::confirm(win, title, Some(&body), label, peer.is_some(), move || {
        let ip = peer.as_ref().and_then(|p| p.ips.first().cloned());
        let (w2, name, is_none) = (w.clone(), name.clone(), peer.is_none());
        widgets::spawn(&w, async move { session::require()?.tailscale_exit_node(ip.as_deref()).await.map_err(anyhow::Error::new) }, move |r| {
            if r.code == 0 {
                w2.toast(&if is_none { t("No exit node any more").to_string() } else { f("Exit node is now {a0}", &[("a0", &name)]) });
            } else {
                let msg = if r.stderr.trim().is_empty() { r.stdout.clone() } else { r.stderr.clone() };
                w2.toast(&f("Tailscale refused: {a0}", &[("a0", &msg.trim().lines().next().unwrap_or(""))]));
            }
            refresh_open();
        });
    });
}

// ---------------------------------------------------------------- WireGuard

struct WgData {
    ifaces: Vec<String>,
    running: HashMap<String, WgInstance>,
    peers: HashMap<String, Vec<WgPeerConfig>>,
}

pub fn open_wireguard(win: &Window) {
    let (page, _, _) = feed_screen(
        win,
        t("WireGuard"),
        15,
        |c| async move {
            let ifaces: Vec<String> = c.interfaces().await?.into_iter().filter(|i| i.proto == "wireguard").map(|i| i.name).collect();
            // The live state needs the wg tool and LuCI's WireGuard support; without them the peers still show.
            let running = c.wireguard_instances().await.unwrap_or_default().into_iter().map(|i| (i.name.clone(), i)).collect();
            let mut peers = HashMap::new();
            for i in &ifaces {
                peers.insert(i.clone(), c.wireguard_peers(i).await?);
            }
            Ok(WgData { ifaces, running, peers })
        },
        |b, d: WgData| {
            let can_edit = session::can_change("network");
            if d.ifaces.is_empty() {
                b.append(&widgets::empty("dialog-password-symbolic", t("No WireGuard interface"), Some(t("This router has no interface that uses WireGuard."))));
                return;
            }
            for iface in &d.ifaces {
                let live = d.running.get(iface);
                let peers = d.peers.get(iface).cloned().unwrap_or_default();
                let g = Group::new(Some(iface));
                let r = widgets::row(t("Interface"), Some(&match live {
                    None => t("Not running").to_string(),
                    Some(l) => f("Running · port {a0}", &[("a0", &(if l.listen_port.is_empty() { "—".to_string() } else { l.listen_port.clone() }))]),
                }), Some("dialog-password-symbolic"));
                if live.is_some() {
                    r.add_css_class("accent-icon");
                }
                g.add(&r);
                if peers.is_empty() {
                    g.add(&widgets::row(t("No peers"), None, None));
                }
                for p in &peers {
                    let st = live.and_then(|l| l.peers.iter().find(|x| x.public_key == p.public_key));
                    let name = if p.description.is_empty() { format!("{}…", p.public_key.chars().take(12).collect::<String>()) } else { p.description.clone() };
                    let mut lines = vec![];
                    if !p.allowed_ips.is_empty() {
                        lines.push(p.allowed_ips.join(", "));
                    }
                    lines.push(match st {
                        _ if p.disabled => t("Switched off").to_string(),
                        None => t("No live state").into(),
                        Some(s) if s.latest_handshake <= 0 => t("Never connected").into(),
                        Some(s) => f("Last handshake {a0}", &[("a0", &fmt::relative(s.latest_handshake))]),
                    });
                    if let (Some(s), false) = (st, p.disabled) {
                        if !s.endpoint.is_empty() {
                            lines.push(s.endpoint.clone());
                        }
                        lines.push(f("{a0} received · {a1} sent", &[("a0", &fmt::bytes(s.rx_bytes)), ("a1", &fmt::bytes(s.tx_bytes))]));
                    }
                    let (section, n2) = (p.section.clone(), name.clone());
                    g.add(&switch(&name, &lines.join("\n"), !p.disabled, can_edit, move |on| {
                        let (section, n2) = (section.clone(), n2.clone());
                        let what = if on { f("Switch WireGuard peer {a0} on", &[("a0", &n2)]) } else { f("Switch WireGuard peer {a0} off", &[("a0", &n2)]) };
                        change(what, move |c| async move { c.uci_set("network", &section, &vals(&[("disabled", if on { "0" } else { "1" }.into())])).await });
                    }));
                }
                b.append(&g.root);
            }
            b.append(&parts::note(if can_edit { t("Switching a peer off or on restarts its WireGuard interface. It is applied with rollback: if your phone reaches the router through that peer and loses it, the router puts the old setting back by itself.") } else { not_allowed() }));
        },
    );
    win.push(&page);
}

// ---------------------------------------------------------------- dynamic DNS

pub fn open_ddns(win: &Window) {
    let (page, _, _) = feed_screen(win, t("Dynamic DNS"), 30, |c| async move { c.ddns_services().await }, |b, list: Vec<DdnsService>| {
        if list.is_empty() {
            b.append(&widgets::empty("web-browser-symbolic", t("No dynamic DNS service"), Some(t("Dynamic DNS is installed, but no service is set up yet. Add one in LuCI."))));
            return;
        }
        for s in &list {
            let g = Group::new(Some(&s.section));
            let state = if !s.enabled {
                t("Switched off")
            } else if s.running {
                t("Running")
            } else {
                t("Stopped")
            };
            let r = widgets::row(t("Service"), Some(state), Some("web-browser-symbolic"));
            if s.enabled && !s.running {
                r.add_css_class("warning-title");
            }
            if s.enabled && s.running {
                r.add_css_class("accent-icon");
            }
            g.add(&r);
            if !s.lookup_host.is_empty() {
                g.add(&widgets::row(t("Hostname"), Some(&format!("{}{}", s.lookup_host, if s.ipv6 { " · IPv6" } else { "" })), None));
            }
            if !s.provider.is_empty() {
                g.add(&widgets::row(t("Provider"), Some(&s.provider), None));
            }
            g.add(&widgets::row(t("Registered address"), Some(if s.ip.is_empty() { t("Unknown") } else { &s.ip }), None));
            g.add(&widgets::row(t("Last update"), Some(if s.last_update.is_empty() { t("Not yet") } else { &s.last_update }), None));
            if !s.next_update.is_empty() {
                // ddns-scripts' own words for a service without a next update.
                let next = match s.next_update.as_str() {
                    "Disabled" => t("Switched off"),
                    "Stopped" => t("Stopped"),
                    "Verify" => t("Checking now"),
                    "Run once" => t("Runs once"),
                    other => other,
                };
                g.add(&widgets::row(t("Next update"), Some(next), None));
            }
            b.append(&g.root);
        }
        b.append(&parts::note(t("Status only. The times are the router’s, in its own date format. Services are set up in LuCI.")));
    });
    win.push(&page);
}

// ---------------------------------------------------------------- multi-WAN

fn mwan_state(i: &MwanInterface) -> String {
    match i.status.as_str() {
        "online" if i.online_seconds > 0 => f("Online for {a0}", &[("a0", &fmt::uptime(i.online_seconds))]),
        "online" => t("Online").into(),
        "offline" if i.offline_seconds > 0 => f("Offline for {a0}", &[("a0", &fmt::uptime(i.offline_seconds))]),
        "offline" => t("Offline").into(),
        "connecting" => t("Connecting").into(),
        "disconnecting" => t("Disconnecting").into(),
        "disabled" => t("Not tracked").into(),
        "error" => t("Error").into(),
        _ => t("Unknown").into(),
    }
}

pub fn open_mwan(win: &Window) {
    let (page, _, _) = feed_screen(win, t("Multi-WAN"), 10, |c| async move { c.mwan_status().await }, |b, st: MwanStatus| {
        if st.interfaces.is_empty() {
            b.append(&widgets::empty("network-workgroup-symbolic", t("No connections tracked"), Some(t("mwan3 is installed, but it tracks no interface yet. Set it up in LuCI."))));
            return;
        }
        for i in &st.interfaces {
            let g = Group::new(Some(&i.name));
            let state = format!("{}{}", mwan_state(i), if i.enabled { String::new() } else { format!(" · {}", t("switched off in mwan3")) });
            let r = widgets::row(t("State"), Some(&state), Some("network-transmit-receive-symbolic"));
            match i.status.as_str() {
                "online" => r.add_css_class("accent-icon"),
                "offline" | "error" => r.add_css_class("critical-title"),
                _ => {}
            }
            g.add(&r);
            for tr in &i.track_ips {
                g.add(&widgets::row(&tr.ip, Some(&if tr.status == "up" { f("Reachable · {a0} ms · {a1}% lost", &[("a0", &tr.latency_ms), ("a1", &tr.loss_percent)]) } else { t("Not reachable").to_string() }), None));
            }
            if i.track_ips.is_empty() {
                g.add(&widgets::row(t("No test addresses"), None, None));
            }
            b.append(&g.root);
        }
        if !st.policies.is_empty() {
            let g = Group::new(Some(t("Policies"))).with_footer(t("How each policy shares new connections over the connections that are up right now."));
            for (name, members) in &st.policies {
                let sub = if members.is_empty() { t("No connection available").to_string() } else { members.iter().map(|(i, p)| format!("{i} {p}%")).collect::<Vec<_>>().join(" · ") };
                g.add(&widgets::row(name, Some(&sub), Some("mail-forward-symbolic")));
            }
            b.append(&g.root);
        }
    });
    win.push(&page);
}
