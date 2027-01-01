// SPDX-License-Identifier: GPL-3.0-only
//! The Network tab (NetworkScreen.kt) and its first screens: Wi-Fi (WifiScreen.kt), DHCP
//! (DhcpScreen.kt), port forwards (PortForwardsScreen.kt) and interfaces (InterfacesScreen.kt). Every
//! config change goes through the apply flow, with rollback.

use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::calls::{norm_mac, vals, DeviceStats, DhcpLease, NetInterface, UciSection, UciValue, UciValues, WifiIface, WifiRadio};
use crate::api::extras::{dhcp_option_code, is_dhcp_option, is_hostname, is_ipv4, is_port_spec, RouterFeatures};
use crate::api::fresh::{self, leases, Forward};
use crate::data::{oui, session};
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::ui::apply;
use crate::ui::parts::{self, Feed};
use crate::ui::widgets::{self, Group, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

/// Readable name for uci's encryption value.
pub fn encryption_label(enc: &str) -> String {
    if enc.is_empty() || enc == "none" {
        t("Open").into()
    } else if enc.starts_with("sae-mixed") {
        "WPA2/WPA3".into()
    } else if enc.starts_with("sae") {
        "WPA3".into()
    } else if enc.starts_with("psk2") {
        "WPA2".into()
    } else if enc.starts_with("psk-mixed") {
        "WPA/WPA2".into()
    } else if enc.starts_with("psk") {
        "WPA".into()
    } else if enc.starts_with("owe") {
        "OWE".into()
    } else if enc.starts_with("wpa") {
        t("Enterprise").into()
    } else {
        enc.to_string()
    }
}

fn not_allowed() -> &'static str {
    if crate::data::session::read_only() {
        return t("Read-only mode is on for this router, so changes are off. Turn it off on the You page.");
    }
    t("This login isn’t allowed to change this (see the README for the permissions).")
}

/// A switch that applies its change through `on` (and, when not allowed, flips back).
fn change_switch(title: &str, subtitle: &str, active: bool, allowed: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = widgets::switch_row(title, Some(subtitle), None, active, move |v| on(v));
    r.set_sensitive(allowed);
    r
}

// ---------------------------------------------------------------- the tab

struct TabData {
    radios: Vec<WifiRadio>,
    features: RouterFeatures,
}

pub fn tab(win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    body.append(&parts::connection_banner(win));
    let feed = {
        let win = win.clone();
        Feed::new(
            30,
            |client| async move {
                let radios = if client.may("luci-rpc", "getWirelessDevices") { client.wireless().await? } else { vec![] };
                let features = client.features().await;
                Ok(TabData { radios, features })
            },
            move |b, d: TabData| show_tab(&win, b, d),
        )
        .below_banner()
    };
    body.append(feed.widget());
    TAB_FEED.with(|t| t.replace(Some(feed)));
    widgets::scroll(&body).upcast()
}

thread_local! {
    static TAB_FEED: std::cell::RefCell<Option<Feed>> = const { std::cell::RefCell::new(None) };
}

fn refresh_tab() {
    if let Some(f) = TAB_FEED.with(|t| t.borrow().clone()) {
        f.refresh();
    }
}

fn show_tab(win: &Window, b: &gtk::Box, d: TabData) {
    let guests: Vec<WifiIface> = d.radios.iter().flat_map(|r| r.ifaces.iter()).filter(|i| i.is_guest()).cloned().collect();
    let can_wifi = session::can_change("wireless");
    if !guests.is_empty() {
        let on = guests.iter().any(|g| !g.disabled);
        let g = Group::new(Some(t("Guest Wi-Fi"))).with_footer(t("Switches every guest network (on an interface called guest, or with guest in its name). Applied with rollback."));
        let names = guests.iter().map(|g| if g.ssid.is_empty() { g.section.clone() } else { g.ssid.clone() }).collect::<Vec<_>>().join(", ");
        let sub = if can_wifi { names } else { format!("{names}\n{}", if session::read_only() { t("Read-only mode is on") } else { not_allowed() }) };
        let r = change_switch(t("Guest Wi-Fi"), &sub, on, can_wifi, move |want| switch_guest(&guests, want));
        r.add_prefix(&gtk::Image::from_icon_name("network-wireless-hotspot-symbolic"));
        g.add(&r);
        b.append(&g.root);
    }
    let g = Group::new(None);
    let w = win.clone();
    let wifi_sub = if d.radios.is_empty() { t("No Wi-Fi on this router").to_string() } else { format!("{} · {}", p("{n} radio", "{n} radios", d.radios.len() as i64, &[]), p("{n} network", "{n} networks", d.radios.iter().map(|r| r.ifaces.len()).sum::<usize>() as i64, &[])) };
    g.add(&widgets::nav_row(t("Wi-Fi"), Some(&wifi_sub), Some("network-wireless-symbolic"), move || open_wifi(&w)));
    let rows: [(&str, &str, &str, fn(&Window)); 6] = [
        (t("DHCP"), t("Leases, static leases and pools"), "network-server-symbolic", open_dhcp),
        (t("Port forwards"), t("From the internet to a device on your network"), "network-transmit-receive-symbolic", open_forwards),
        (t("Interfaces"), t("State, addresses, traffic and restart"), "network-wired-symbolic", open_interfaces),
        (t("Firewall"), t("Zones and traffic rules"), "security-high-symbolic", crate::ui::network_more::open_firewall),
        (t("Local hostnames"), t("Names the router’s DNS answers itself"), "tag-symbolic", crate::ui::network_more::open_hostnames),
        (t("Ping and traceroute"), t("Run from the router"), "network-transmit-symbolic", crate::ui::network_more::open_diagnostics),
    ];
    for (title, sub, icon, open) in rows {
        let w = win.clone();
        g.add(&widgets::nav_row(title, Some(sub), Some(icon), move || open(&w)));
    }
    b.append(&g.root);
    // Only what the router has: Tailscale, WireGuard, dynamic DNS and mwan3 each get a row when found.
    let fe = &d.features;
    if fe.tailscale || !fe.wireguard.is_empty() || fe.ddns || fe.mwan3 {
        let g = Group::new(Some(t("Also on this router")));
        if fe.tailscale {
            let w = win.clone();
            g.add(&widgets::nav_row(t("Tailscale"), Some(t("Status and exit node")), Some("network-vpn-symbolic"), move || crate::ui::network_more::open_tailscale(&w)));
        }
        if !fe.wireguard.is_empty() {
            let w = win.clone();
            g.add(&widgets::nav_row(t("WireGuard"), Some(&fe.wireguard.join(", ")), Some("dialog-password-symbolic"), move || crate::ui::network_more::open_wireguard(&w)));
        }
        if fe.ddns {
            let w = win.clone();
            g.add(&widgets::nav_row(t("Dynamic DNS"), Some(t("Registered address and last update")), Some("web-browser-symbolic"), move || crate::ui::network_more::open_ddns(&w)));
        }
        if fe.mwan3 {
            let w = win.clone();
            g.add(&widgets::nav_row(t("Multi-WAN"), Some(t("Which internet connections are up (mwan3)")), Some("network-workgroup-symbolic"), move || crate::ui::network_more::open_mwan(&w)));
        }
        b.append(&g.root);
    }
    // AdGuard Home on this router, and AdCtrl on this phone: DNS filtering is AdCtrl's job.
    if fe.adguard_home && crate::ui::clients::adctrl_installed() {
        let g = Group::new(Some(t("DNS"))).with_footer(t("AdGuard Home runs on this router and answers DNS for your network. Filtering, blocklists and the query log are managed in AdCtrl."));
        let r = widgets::button_row(t("Open in AdCtrl"), Some(t("AdGuard Home on this router: filtering, lists and queries")), Some("security-high-symbolic"), crate::ui::clients::open_adctrl);
        r.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        g.add(&r);
        b.append(&g.root);
    }
    b.append(&parts::note(t("Changes to Wi-Fi, DHCP and the firewall are applied with rollback: if WrtCtrl loses the router afterwards, the router puts the old settings back by itself after 30 seconds.")));
}

/// Testing hook (WRTCTRL_PAGE=test-guest): flips the guest Wi-Fi.
#[cfg(feature = "testhooks")]
pub fn test_guest() {
    crate::rt::spawn_local(async {
        let Some(c) = session::client() else { return };
        let Ok(radios) = crate::rt::run(async move { c.wireless().await }).await else { return };
        let guests: Vec<WifiIface> = radios.iter().flat_map(|r| r.ifaces.iter()).filter(|i| i.is_guest()).cloned().collect();
        let on = !guests.iter().any(|g| !g.disabled);
        switch_guest(&guests, on);
    });
}

/// Switches every guest Wi-Fi network on or off, applied with rollback.
pub fn switch_guest(guests: &[WifiIface], on: bool) {
    let guests = guests.to_vec();
    let what = if on { t("Turn guest Wi-Fi on") } else { t("Turn guest Wi-Fi off") };
    apply::run(
        what.into(),
        move |c| async move { c.wifi_enable(&guests, on).await },
        |_| {
            refresh_tab();
            refresh_open();
        },
    );
}

thread_local! {
    /// The pushed screen showing now, refreshed after a change.
    static OPEN: std::cell::RefCell<Option<parts::FeedWeak>> = const { std::cell::RefCell::new(None) };
}

pub fn set_open(f: &Feed) {
    OPEN.with(|o| o.replace(Some(f.downgrade())));
}

pub fn refresh_open() {
    if let Some(f) = OPEN.with(|o| o.borrow().as_ref().and_then(|w| w.upgrade())) {
        f.refresh();
    }
}

/// Applies a change to `config` and refreshes the screen afterwards.
pub fn change<F, Fut>(what: String, stage: F)
where
    F: FnOnce(crate::api::Ubus) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), crate::api::RouterError>> + Send + 'static,
{
    apply::run(what, stage, |_| {
        refresh_open();
        refresh_tab();
    });
}

/// A pushed screen with a Feed: `title`, the header for actions, and the screen's data.
pub fn feed_screen<T, L, Fut, S>(win: &Window, title: &str, interval_s: u32, load: L, show: S) -> (adw::NavigationPage, adw::HeaderBar, Feed)
where
    T: Send + 'static,
    L: Fn(crate::api::Ubus) -> Fut + 'static,
    Fut: std::future::Future<Output = Result<T, crate::api::RouterError>> + Send + 'static,
    S: Fn(&gtk::Box, T) + 'static,
{
    let (page, header, body) = parts::screen(title);
    let feed = Feed::new(interval_s, load, show);
    body.append(feed.widget());
    set_open(&feed);
    let _ = win;
    (page, header, feed)
}

// ---------------------------------------------------------------- Wi-Fi

pub fn open_wifi(win: &Window) {
    let w = win.clone();
    let (page, _, _) = feed_screen(
        win,
        t("Wi-Fi"),
        30,
        |c| async move {
            let radios = c.wireless().await?;
            let sections = c.uci_get("wireless", Some("wifi-iface")).await.unwrap_or_default();
            Ok((radios, sections))
        },
        move |b, (radios, sections): (Vec<WifiRadio>, Vec<UciSection>)| {
            let can_edit = session::can_change("wireless");
            if radios.is_empty() {
                b.append(&widgets::empty("network-wireless-offline-symbolic", t("No Wi-Fi"), Some(t("This router has no Wi-Fi radios. Add your OpenWrt access point as a router to manage its Wi-Fi."))));
                return;
            }
            for r in &radios {
                let mut foot = vec![];
                if !r.channel.is_empty() {
                    foot.push(f("ch {a0}", &[("a0", &r.channel)]));
                }
                if !r.htmode.is_empty() {
                    foot.push(r.htmode.clone());
                }
                if !r.txpower.is_empty() {
                    foot.push(f("{a0} dBm", &[("a0", &r.txpower)]));
                }
                let g = Group::new(Some(&format!("{} · {}", r.name, fmt::band(&r.band))));
                if !foot.is_empty() {
                    g.set_footer(Some(&foot.join(" · ")));
                }
                let name = r.name.clone();
                let rs = change_switch(t("Radio"), if r.up && !r.disabled { t("On") } else { t("Off") }, !r.disabled, can_edit, move |on| {
                    let name = name.clone();
                    let what = if on { f("Turn radio {a0} on", &[("a0", &name)]) } else { f("Turn radio {a0} off", &[("a0", &name)]) };
                    change(what, move |c| async move { c.uci_set("wireless", &name, &vals(&[("disabled", if on { "0" } else { "1" }.into())])).await });
                });
                rs.add_prefix(&gtk::Image::from_icon_name("network-wireless-symbolic"));
                g.add(&rs);
                for i in &r.ifaces {
                    // Easter egg: a network called "FBI van" (or "FBI Surveillance Van") gets a van.
                    let low = i.ssid.to_lowercase();
                    let fbi = low.contains("fbi") && low.contains("van");
                    let title = format!("{}{}", if i.ssid.is_empty() { &i.section } else { &i.ssid }, if fbi { " 🚐" } else { "" });
                    let mut sub = vec![encryption_label(&i.encryption)];
                    if !i.network.is_empty() {
                        sub.push(i.network.join(", "));
                    }
                    if !i.mode.is_empty() {
                        sub.push(i.mode.clone());
                    }
                    if i.is_guest() {
                        sub.push(t("Guest Wi-Fi").into());
                    }
                    let iface = i.clone();
                    g.add(&change_switch(&title, &sub.join(" · "), !i.disabled, can_edit, move |on| {
                        let iface = iface.clone();
                        let what = if on { f("Turn {a0} on", &[("a0", &iface.ssid)]) } else { f("Turn {a0} off", &[("a0", &iface.ssid)]) };
                        change(what, move |c| async move { c.wifi_enable(&[iface], on).await });
                    }));
                    // A code a visitor's phone scans to join: for a network that is on, in access-point
                    // mode; where a code can't describe it (wifiqr.rs), why there is none.
                    {
                        let sec = sections.iter().find(|s| s.name == i.section);
                        let (key, hidden) = (sec.map(|s| crate::ui::wifiqr::password(&i.encryption, |o| s.opt(o))).unwrap_or_default(), sec.is_some_and(|s| s.opt("hidden") == "1"));
                        if !i.disabled && (i.mode.is_empty() || i.mode == "ap") && !i.ssid.is_empty() {
                            let title = f("QR code to join {a0}", &[("a0", &i.ssid)]);
                            if let Some(why) = crate::ui::wifiqr::no_code(&key, &i.encryption) {
                                g.add(&widgets::row(&title, Some(why), Some("wrtctrl-qr-symbolic")));
                            } else {
                                let (w2, iface) = (w.clone(), i.clone());
                                g.add(&widgets::nav_row(&title, Some(if i.is_guest() { t("For guests: scan it with a phone’s camera") } else { t("Scan it with a phone’s camera") }), Some("wrtctrl-qr-symbolic"), move || crate::ui::wifiqr::show(&w2, &iface, &key, hidden)));
                            }
                        }
                    }
                    if can_edit {
                        let (w2, iface) = (w.clone(), i.clone());
                        let key = sections.iter().find(|s| s.name == i.section).map(|s| s.opt("key")).unwrap_or_default();
                        g.add(&widgets::nav_row(&f("Change {a0}", &[("a0", &(if i.ssid.is_empty() { i.section.clone() } else { i.ssid.clone() }))]), None, Some("document-edit-symbolic"), move || wifi_edit(&w2, &iface, &key)));
                    }
                }
                b.append(&g.root);
            }
            if !can_edit {
                b.append(&parts::note(not_allowed()));
            }
        },
    );
    win.push(&page);
}

/// Whether the network has one password for everybody, told apart as OpenWrt's netifd-wireless.sh does ("wpa-psk2" too).
/// With Enterprise the same field is an old place for the RADIUS server's secret, with WEP the number of the key in use.
pub fn one_password(encryption: &str) -> bool {
    encryption.starts_with("sae") || (encryption.contains("psk") && !encryption.starts_with("wpa3"))
}

/// What a router takes as a new Wi-Fi password (OpenWrt's hostapd.sh): 8 to 63 characters, or a ready-made key of 64 hex
/// digits; WPA3 can't work with such a key. (The password a network has is never checked.)
fn key_fits(k: &str, encryption: &str) -> bool {
    (k.chars().count() >= 8 && k.len() <= 63) || (k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()) && !encryption.starts_with("sae") && !encryption.starts_with("psk3"))
}

/// Changes a network's name and password, with a strong warning: every device on it (maybe this
/// phone) drops off and has to join again.
fn wifi_edit(win: &Window, iface: &WifiIface, current_key: &str) {
    let one = one_password(&iface.encryption);
    let ssid = widgets::entry_row(t("Network name (SSID)"), &iface.ssid);
    let key = adw::PasswordEntryRow::builder().title(t("Password")).text(current_key).build();
    crate::ui::hint::fits(&key);
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let warn = widgets::text(t("Every device on this network drops off and has to join again, maybe this phone too. If WrtCtrl can’t reach the router afterwards, the old settings come back after 30 seconds."), &["warning-text"]);
    extra.append(&warn);
    let key_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    key_list.append(&key);
    let key_hint = widgets::text(t("8 to 63 characters"), &["caption", "dim-label"]);
    if one {
        extra.append(&key_list);
        extra.append(&key_hint);
    }
    let (s2, k2, orig_ssid, orig_key, enc) = (ssid.clone(), key.clone(), iface.ssid.clone(), current_key.to_string(), iface.encryption.clone());
    let valid = move || {
        let s = s2.text().to_string();
        let k = k2.text().to_string();
        let ssid_ok = (1..=32).contains(&s.len());
        let key_ok = !one || k == orig_key || key_fits(&k, &enc);
        widgets::mark(&s2, !ssid_ok);
        if key_ok { k2.remove_css_class("error") } else { k2.add_css_class("error") }
        ssid_ok && key_ok && (s != orig_ssid || k != orig_key)
    };
    let d = widgets::form(win, t("Change network name or password"), None, &[&ssid], Some(extra.upcast_ref()), t("Apply"), true, valid.clone(), {
        let (s3, k3, iface, ck) = (ssid.clone(), key.clone(), iface.clone(), current_key.to_string());
        move || {
            let (s, k, iface) = (s3.text().to_string(), k3.text().to_string(), iface.clone());
            let new_key = if !one || k == ck { None } else { Some(k) };
            change(f("Change Wi-Fi network {a0}", &[("a0", &s)]), move |c| async move {
                let section = c.wifi_now(&iface).await?;
                let mut v: UciValues = vec![];
                if s != iface.ssid {
                    v.push(("ssid".into(), s.into()));
                }
                if let Some(k) = new_key {
                    v.push(("key".into(), UciValue::S(k)));
                }
                c.uci_set("wireless", &section, &v).await
            });
        }
    });
    let d2 = d.clone();
    key.connect_changed(move |_| d2.set_response_enabled("ok", valid()));
}

// ---------------------------------------------------------------- DHCP

struct DhcpData {
    leases: Vec<DhcpLease>,
    hosts: Vec<UciSection>,
    pools: Vec<UciSection>,
}

pub fn open_dhcp(win: &Window) {
    let w = win.clone();
    let (page, header, _) = feed_screen(
        win,
        t("DHCP"),
        15,
        |c| async move { Ok(DhcpData { leases: c.dhcp_leases().await.unwrap_or_default(), hosts: c.uci_get("dhcp", Some("host")).await?, pools: c.uci_get("dhcp", Some("dhcp")).await? }) },
        move |b, d: DhcpData| show_dhcp(&w, b, d),
    );
    if session::can_change("dhcp") {
        let w = win.clone();
        header.pack_end(&widgets::icon_button("list-add-symbolic", t("Add static lease"), move |_| host_dialog(&w, None, "", "", "")));
    }
    win.push(&page);
}

fn show_dhcp(win: &Window, b: &gtk::Box, d: DhcpData) {
    let can_edit = session::can_change("dhcp");
    let g = Group::new(Some(t("Static leases"))).with_footer(if can_edit { t("Tap a lease to change it, or a device in the leases below to make its lease static.") } else { not_allowed() });
    if d.hosts.is_empty() {
        g.add(&widgets::row(t("No static leases"), None, None));
    }
    for h in &d.hosts {
        let mac = h.words("mac").join(", ");
        let name = h.opt("name");
        let title = if name.is_empty() { mac.clone() } else { name.clone() };
        let ip = h.opt("ip");
        let sub = format!("{} · {mac}", if ip.is_empty() { "—" } else { &ip });
        let r = if can_edit {
            let (w, hs) = (win.clone(), h.clone());
            widgets::button_row(&title, Some(&sub), Some("view-pin-symbolic"), move || host_dialog(&w, Some(hs.clone()), &hs.words("mac").first().cloned().unwrap_or_default(), &hs.opt("ip"), &hs.opt("name")))
        } else {
            widgets::row(&title, Some(&sub), Some("view-pin-symbolic"))
        };
        if can_edit {
            let (w, hs) = (win.clone(), h.clone());
            let del = widgets::icon_button("user-trash-symbolic", t("Remove"), move |_| {
                let label = if hs.opt("name").is_empty() { hs.words("mac").join(", ") } else { hs.opt("name") };
                let (hs, lbl2) = (hs.clone(), if hs.opt("name").is_empty() { hs.name.clone() } else { hs.opt("name") });
                widgets::confirm(&w, t("Remove static lease"), Some(&f("{a0} gets an address from the pool again at its next DHCP renewal.", &[("a0", &label)])), t("Remove"), true, move || {
                    let hs = hs.clone();
                    change(f("Remove the static lease of {a0}", &[("a0", &lbl2)]), move |c| async move { c.stage_remove_lease(&hs, None).await });
                });
            });
            del.add_css_class("error-text");
            del.set_valign(gtk::Align::Center);
            r.add_suffix(&del);
        }
        g.add(&r);
    }
    b.append(&g.root);

    let g = Group::new(Some(&f("Active leases ({a0})", &[("a0", &d.leases.len())])));
    if d.leases.is_empty() {
        g.add(&widgets::row(t("No active leases"), None, None));
    }
    let mut leases = d.leases.clone();
    leases.sort_by_key(|l| l.hostname.to_lowercase());
    for l in &leases {
        let is_static = d.hosts.iter().any(|h| leases::has(h, &l.mac));
        let title = if !l.hostname.is_empty() { l.hostname.clone() } else { oui::vendor(&l.mac).unwrap_or_else(|| l.mac.clone()) };
        let lease = if is_static {
            t("Static lease").to_string()
        } else if l.expires <= 0 {
            t("Lease doesn’t expire").into()
        } else {
            f("Lease expires in {a0}", &[("a0", &fmt::uptime(l.expires))])
        };
        let sub = format!("{} · {} · {lease}", l.ip, l.mac);
        let r = if can_edit && !is_static && l.ip.contains('.') {
            let (w, l2) = (win.clone(), l.clone());
            widgets::button_row(&title, Some(&sub), None, move || host_dialog(&w, None, &l2.mac, &l2.ip, &l2.hostname))
        } else {
            widgets::row(&title, Some(&sub), None)
        };
        r.add_css_class("mono-subtitle");
        g.add(&r);
    }
    b.append(&g.root);

    for p in &d.pools {
        let pool = if p.opt("interface").is_empty() { p.name.clone() } else { p.opt("interface") };
        let g = Group::new(Some(&f("Pool: {a0}", &[("a0", &pool)])));
        if p.flag("ignore", false) {
            g.add(&widgets::row(t("DHCP is off on this interface"), None, None));
        } else {
            g.add(&widgets::value_row(t("Start"), &p.opt_or("start", "100")));
            g.add(&widgets::value_row(t("Addresses"), &p.opt_or("limit", "150")));
            g.add(&widgets::value_row(t("Lease time"), &p.opt_or("leasetime", "12h")));
        }
        if !p.opt("dhcpv6").is_empty() {
            g.add(&widgets::value_row(t("DHCPv6"), &p.opt("dhcpv6")));
        }
        if !p.opt("ra").is_empty() {
            g.add(&widgets::value_row(t("Router advertisements"), &p.opt("ra")));
        }
        // DHCP options handed to the devices of this pool (dnsmasq's dhcp-option, e.g. "6,<DNS server>").
        for o in p.list("dhcp_option") {
            let r = widgets::row(dhcp_option_label(&o), Some(&o), Some("preferences-other-symbolic"));
            widgets::at_most_12(&r);
            r.add_css_class("mono-subtitle");
            if can_edit {
                let (w, ps, o2, pool2) = (win.clone(), p.clone(), o.clone(), pool.clone());
                let del = widgets::icon_button("user-trash-symbolic", t("Remove"), move |_| {
                    let (ps, o2, pool2) = (ps.clone(), o2.clone(), pool2.clone());
                    widgets::confirm(&w, t("Remove DHCP option"), Some(&f("Remove {a0} from {a1}? Devices get the router’s default again when they renew their lease.", &[("a0", &o2), ("a1", &pool2)])), t("Remove"), true, move || {
                        let (ps, o2) = (ps.clone(), o2.clone());
                        change(f("Remove DHCP option {a0} from {a1}", &[("a0", &o2), ("a1", &pool2)]), move |c| async move {
                            let pool = c.uci_now("dhcp", &ps).await?;
                            c.stage(&fresh::option_removed(&pool, &o2)?).await
                        });
                    });
                });
                del.add_css_class("error-text");
                del.set_valign(gtk::Align::Center);
                r.add_suffix(&del);
            }
            g.add(&r);
        }
        if can_edit {
            let (w, ps, pool2) = (win.clone(), p.clone(), pool.clone());
            g.add(&widgets::button_row(t("Add DHCP option"), Some(t("For example the DNS server devices should use")), Some("list-add-symbolic"), move || option_dialog(&w, &ps, &pool2)));
        }
        b.append(&g.root);
    }
    b.append(&parts::note(t("A pool’s start, size and lease time are shown, not changed: change them in LuCI.")));
}

/// What a DHCP option is for, for the well-known numbers; "DHCP option" for the rest.
fn dhcp_option_label(option: &str) -> &'static str {
    match dhcp_option_code(option) {
        Some(3) => t("Gateway (option 3)"),
        Some(6) => t("DNS servers (option 6)"),
        Some(15) => t("Domain name (option 15)"),
        Some(42) => t("Time servers (option 42)"),
        _ => t("DHCP option"),
    }
}

fn option_dialog(win: &Window, pool: &UciSection, pool_name: &str) {
    let e = widgets::entry_row(t("Option"), "");
    let hint = widgets::text(t("Number, then its values, separated by commas. For example 6,192.168.0.2 hands out that DNS server."), &["caption", "dim-label"]);
    let e2 = e.clone();
    let valid = move || {
        let v = e2.text().trim().to_string();
        let ok = is_dhcp_option(&v);
        widgets::mark(&e2, !v.is_empty() && !ok);
        ok
    };
    let (e3, ps, pn) = (e.clone(), pool.clone(), pool_name.to_string());
    widgets::form(win, &f("DHCP option for {a0}", &[("a0", &pool_name)]), None, &[&e], Some(hint.upcast_ref()), t("Save"), false, valid, move || {
        let o = e3.text().trim().to_string();
        let ps = ps.clone();
        change(f("Add DHCP option {a0} to {a1}", &[("a0", &o), ("a1", &pn)]), move |c| async move {
            let pool = c.uci_now("dhcp", &ps).await?;
            c.stage(&fresh::option_added(&pool, &o)).await
        });
    });
}

fn host_dialog(win: &Window, section: Option<UciSection>, mac: &str, ip: &str, name: &str) {
    let clean = leases::form_name(name);
    let m = widgets::entry_row(t("MAC address"), mac);
    let i = widgets::entry_row(t("IP address"), ip);
    let n = widgets::entry_row(t("Hostname"), &clean);
    let (m2, i2, n2) = (m.clone(), i.clone(), n.clone());
    let valid = move || {
        let mac_ok = !norm_mac(&m2.text()).is_empty();
        let ip_ok = is_ipv4(&i2.text());
        let name_ok = is_hostname(n2.text().trim());
        widgets::mark(&m2, !m2.text().is_empty() && !mac_ok);
        widgets::mark(&i2, !i2.text().is_empty() && !ip_ok);
        widgets::mark(&n2, !name_ok);
        mac_ok && ip_ok && name_ok
    };
    let title = if section.is_none() { t("Add static lease") } else { t("Static lease") };
    let (m3, i3, n3, old) = (m.clone(), i.clone(), n.clone(), mac.to_string());
    widgets::form(win, title, None, &[&m, &i, &n], None, t("Save"), false, valid, move || {
        let (mac, ip, name, section) = (norm_mac(&m3.text()), i3.text().trim().to_string(), n3.text().trim().to_string(), section.clone().map(|s| (s, old.clone())));
        let label = if name.is_empty() { mac.clone() } else { name.clone() };
        change(f("Static lease for {a0}", &[("a0", &label)]), move |c| async move { c.stage_static_lease(&mac, &ip, &name, section.as_ref().map(|(s, old)| (s, old.as_str()))).await });
    });
}

// ---------------------------------------------------------------- port forwards

fn proto_label(p: &str) -> String {
    match p {
        "tcp udp" => t("TCP + UDP").into(),
        "tcp" => "TCP".into(),
        "udp" => "UDP".into(),
        other => other.to_uppercase(),
    }
}

pub fn open_forwards(win: &Window) {
    let w = win.clone();
    let (page, header, _) = feed_screen(win, t("Port forwards"), 0, |c| async move { c.uci_get("firewall", Some("redirect")).await }, move |b, list: Vec<UciSection>| {
        let can_edit = session::can_change("firewall");
        if list.is_empty() {
            b.append(&widgets::empty("network-transmit-receive-symbolic", t("No port forwards"), Some(t("Nothing on your network is reachable from the internet through a port forward."))));
        }
        for r in &list {
            let name = if r.opt("name").is_empty() { r.name.clone() } else { r.opt("name") };
            let dest_port = if r.opt("dest_port").is_empty() { r.opt("src_dport") } else { r.opt("dest_port") };
            let target = format!("{}{}", if r.opt("dest_ip").is_empty() { t("the router").to_string() } else { r.opt("dest_ip") }, if dest_port.is_empty() { String::new() } else { format!(":{dest_port}") });
            let g = Group::new(Some(&name));
            let src = if r.opt("src_dport").is_empty() { "*".to_string() } else { r.opt("src_dport") };
            let sub = format!("{} · {}", proto_label(&Forward::of(r).proto), f("{a0} → {a1}", &[("a0", &r.opt_or("src", "wan")), ("a1", &r.opt_or("dest", "lan"))]));
            let (rs, n2) = (r.clone(), name.clone());
            g.add(&change_switch(&f("Port {a0} → {a1}", &[("a0", &src), ("a1", &target)]), &sub, r.flag("enabled", true), can_edit, move |on| {
                let rs = rs.clone();
                let what = if on { f("Turn port forward {a0} on", &[("a0", &n2)]) } else { f("Turn port forward {a0} off", &[("a0", &n2)]) };
                change(what, move |c| async move { c.uci_enable("firewall", &rs, on).await });
            }));
            if can_edit {
                let (w2, rs) = (w.clone(), r.clone());
                g.add(&widgets::nav_row(t("Change port forward"), None, Some("document-edit-symbolic"), move || forward_dialog(&w2, Some(rs.clone()))));
                let (w2, rs, n3) = (w.clone(), r.clone(), name.clone());
                let del = widgets::button_row(t("Delete port forward"), None, Some("user-trash-symbolic"), move || {
                    let (rs, n3) = (rs.clone(), n3.clone());
                    widgets::confirm(&w2, t("Delete port forward"), Some(&f("{a0} is removed. Applied with rollback.", &[("a0", &n3)])), t("Remove"), true, move || {
                        let rs = rs.clone();
                        change(f("Delete port forward {a0}", &[("a0", &n3)]), move |c| async move { c.uci_remove("firewall", &rs).await });
                    });
                });
                del.add_css_class("critical-title");
                g.add(&del);
            }
            b.append(&g.root);
        }
        b.append(&parts::note(if can_edit { t("Each change is applied with rollback. Forwards go from the WAN zone to the LAN zone.") } else { not_allowed() }));
    });
    if session::can_change("firewall") {
        let w = win.clone();
        header.pack_end(&widgets::icon_button("list-add-symbolic", t("Add port forward"), move |_| forward_dialog(&w, None)));
    }
    win.push(&page);
}

fn forward_dialog(win: &Window, section: Option<UciSection>) {
    let s = section.clone().unwrap_or_default();
    let name = widgets::entry_row(t("Name"), &s.opt("name"));
    let ext = widgets::entry_row(t("External port"), &s.opt("src_dport"));
    let ip = widgets::entry_row(t("Device IP address"), &s.opt("dest_ip"));
    let port = widgets::entry_row(t("Device port"), &s.opt("dest_port"));
    let proto = Rc::new(std::cell::RefCell::new(Forward::of(&s).proto));
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
    {
        let pr = proto.clone();
        let cur = proto.borrow().clone();
        extra.append(&widgets::chips(["tcp udp", "tcp", "udp"].iter().map(|p| (p.to_string(), proto_label(p))).collect(), Some(cur), move |v| {
            pr.replace(v);
        }));
    }
    extra.append(&widgets::text(&format!("{}\n{}", t("A port (443) or a range (8000-8010)"), t("Empty: the same as the external port")), &["caption", "dim-label"]));
    let (n2, e2, i2, p2) = (name.clone(), ext.clone(), ip.clone(), port.clone());
    let valid = move || {
        let n = n2.text();
        let name_ok = !n.trim().is_empty() && n.len() <= 64;
        let ext_ok = is_port_spec(&e2.text());
        let ip_ok = is_ipv4(&i2.text());
        let port_ok = p2.text().trim().is_empty() || is_port_spec(&p2.text());
        widgets::mark(&n2, !n.is_empty() && !name_ok);
        widgets::mark(&e2, !e2.text().is_empty() && !ext_ok);
        widgets::mark(&i2, !i2.text().is_empty() && !ip_ok);
        widgets::mark(&p2, !port_ok);
        name_ok && ext_ok && ip_ok && port_ok
    };
    let title = if section.is_none() { t("Add port forward") } else { t("Change port forward") };
    let (n3, e3, i3, p3) = (name.clone(), ext.clone(), ip.clone(), port.clone());
    widgets::form(win, title, None, &[&name, &ext, &ip, &port], Some(extra.upcast_ref()), t("Save"), false, valid, move || {
        let text = |r: &adw::EntryRow| r.text().trim().to_string();
        let out = Forward { name: text(&n3), proto: proto.borrow().clone(), external_port: text(&e3), internal_ip: text(&i3), internal_port: text(&p3) };
        let section = section.clone();
        let what = if section.is_none() { f("Add port forward {a0}", &[("a0", &out.name)]) } else { f("Change port forward {a0}", &[("a0", &out.name)]) };
        change(what, move |c| async move {
            match section {
                None => c.uci_add("firewall", "redirect", &out.values()).await.map(|_| ()),
                Some(s) => c.uci_change("firewall", &s, out.changes(&s)).await,
            }
        });
    });
}

// ---------------------------------------------------------------- interfaces

pub fn open_interfaces(win: &Window) {
    let w = win.clone();
    let (page, _, _) = feed_screen(
        win,
        t("Interfaces"),
        5,
        |c| async move { Ok((c.interfaces().await?, c.all_device_stats().await.unwrap_or_default())) },
        move |b, (list, stats): (Vec<NetInterface>, HashMap<String, DeviceStats>)| {
            let acl = session::acl();
            let writable = session::writable();
            for i in list.iter().filter(|i| i.name != "loopback") {
                let g = Group::new(Some(&i.name.to_uppercase()));
                let state = if i.up { t("Up") } else if i.pending { t("Starting") } else { t("Down") };
                let dash = |s: String| if s.is_empty() { "—".to_string() } else { s };
                let mut sub = vec![f("{a0} on {a1}", &[("a0", &dash(i.proto.clone())), ("a1", &dash(i.stats_device()))])];
                if i.up {
                    sub.push(f("up {a0}", &[("a0", &fmt::uptime(i.uptime))]));
                }
                let r = widgets::row(state, Some(&sub.join(" · ")), None);
                r.add_css_class(if i.up { "accent-title" } else { "critical-title" });
                g.add(&r);
                let addrs: Vec<String> = i.ipv4.iter().chain(i.ipv6.iter()).chain(i.ipv6_prefixes.iter()).map(|a| a.to_string()).collect();
                if !addrs.is_empty() {
                    let l = gtk::Label::builder().label(addrs.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["mono", "muted"]).margin_start(16).margin_end(16).margin_top(8).margin_bottom(8).build();
                    g.add(&l);
                }
                if let Some(st) = stats.get(&i.stats_device()) {
                    g.add(&widgets::row(t("Traffic"), Some(&f("received {a0} · sent {a1}", &[("a0", &fmt::bytes(st.rx_bytes)), ("a1", &fmt::bytes(st.tx_bytes))])), None));
                }
                if !i.errors.is_empty() {
                    let r = widgets::row(t("Errors"), Some(&i.errors.join(", ")), None);
                    widgets::at_most_12(&r);
                    r.add_css_class("critical-title");
                    g.add(&r);
                }
                let obj = format!("network.interface.{}", i.name);
                if writable && acl.can_call(&obj, "down") && acl.can_call(&obj, "up") {
                    let (w2, name) = (w.clone(), i.name.clone());
                    g.add(&widgets::button_row(t("Restart interface"), None, Some("view-refresh-symbolic"), move || restart(&w2, &name)));
                }
                b.append(&g.root);
            }
            b.append(&parts::note(t("Restarting isn’t a configuration change, so it has no rollback.")));
        },
    );
    win.push(&page);
}

/// Restarting isn't a config change, so there's no rollback: the LAN (and the WAN) need the name typed.
fn restart(win: &Window, name: &str) {
    let go = {
        let (w, name) = (win.clone(), name.to_string());
        move || {
            let (w2, n2) = (w.clone(), name.clone());
            let name = name.clone();
            widgets::spawn(&w, async move { session::require()?.restart_interface(&n2).await.map_err(anyhow::Error::new) }, move |_| {
                w2.toast(&f("{a0} restarted", &[("a0", &name)]));
                refresh_open();
            });
        }
    };
    let title = f("Restart {a0}?", &[("a0", &name)]);
    if name == "lan" || name.starts_with("wan") {
        let body = if name == "lan" {
            f("{a0} is the network this phone probably reaches the router through. It goes down and comes back up, and WrtCtrl (and every device on it) loses the router for a moment. This isn’t a config change, so there’s no rollback.", &[("a0", &name)])
        } else {
            f("{a0} is your internet connection. It goes down and comes back up: the internet is gone until it reconnects, and your public IP may change.", &[("a0", &name)])
        };
        parts::typed_confirm(win, &title, &body, name, t("Restart interface"), vec![], move |_| go());
    } else {
        widgets::confirm(win, &title, Some(&f("{a0} goes down and comes back up. Devices using it lose their connection for a moment.", &[("a0", &name)])), t("Restart interface"), true, go);
    }
}

#[cfg(test)]
mod tests {
    use super::{key_fits, one_password};

    #[test]
    fn password_field() {
        assert!(["psk", "psk2", "psk2+ccmp", "psk-mixed", "psk3", "psk3-mixed", "sae", "sae-mixed", "wpa-psk2"].iter().all(|e| one_password(e)));
        assert!(!["", "none", "owe", "wep", "wep-open", "wep-shared", "wpa", "wpa2", "wpa3", "wpa3-mixed", "wpa3-192", "8021x", "dpp"].iter().any(|e| one_password(e)));
    }

    #[test]
    fn wifi_passwords() {
        let fits = |k: &str| key_fits(k, "psk2");
        assert!(!fits("") && !fits("1234567") && fits("12345678"));
        assert!(fits(&"x".repeat(63)) && !fits(&"x".repeat(64)) && !fits(&"ü".repeat(32)));
        assert!(fits(&"0aF3".repeat(16)) && !fits(&"a".repeat(65)) && !key_fits(&"0aF3".repeat(16), "sae") && !key_fits(&"0aF3".repeat(16), "psk3-mixed"));
    }
}
