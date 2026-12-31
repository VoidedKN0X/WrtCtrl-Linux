// SPDX-License-Identifier: GPL-3.0-only
//! The Clients tab and a device's page (ClientsScreen.kt, ClientScreen.kt, BlockDialog.kt,
//! BlockedScreen.kt, ClientBandwidth.kt, NotesUnreadable.kt): every device the router knows, with
//! search, sort and filters; a device's addresses, signal and bandwidth, and what the login may do
//! with it (static lease, disconnect, block, Wake-on-LAN, nickname and notes, Open in AdCtrl).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::api::calls::{norm_mac, OptionalPackage, UciSection};
use crate::api::clients::{bandwidth_source, counts_bytes, is_this_phone, phone_addresses, BandwidthSource, BlockRule, BlockRules, BlockSchedule, BlockTarget, ConnEntry, Link, NetClient, PeriodLength, PeriodUsage};
use crate::api::extras::{is_hostname, is_ipv4};
use crate::api::fresh::leases;
use crate::api::RouterError;
use crate::data::notes::{self, ClientNote};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::apply;
use crate::ui::parts::{self, Feed, Series};
use crate::ui::widgets::{self, Group, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Name,
    Ip,
    Online,
    Signal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Online,
    Wired,
    G2,
    G5,
    G6,
}

thread_local! {
    static SORT: Cell<Sort> = const { Cell::new(Sort::Online) };
    static FILTER: Cell<Filter> = const { Cell::new(Filter::All) };
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Sorts IPv4 addresses numerically (192.168.0.9 before 192.168.0.10), anything else after.
fn ip_key(ip: &str) -> u64 {
    let p: Vec<&str> = ip.split('.').collect();
    if p.len() != 4 {
        return u64::MAX;
    }
    p.iter().fold(0u64, |acc, x| acc * 256 + x.parse::<u64>().unwrap_or(0))
}

fn sort_clients(list: &mut [NetClient], sort: Sort) {
    match sort {
        Sort::Name => list.sort_by(|a, b| (a.name().is_empty(), a.name().to_lowercase(), a.mac.clone()).cmp(&(b.name().is_empty(), b.name().to_lowercase(), b.mac.clone()))),
        Sort::Ip => list.sort_by_key(|c| ip_key(c.ipv4.first().map(String::as_str).unwrap_or(""))),
        Sort::Online => list.sort_by(|a, b| (!a.online(), a.name().is_empty(), a.name().to_lowercase()).cmp(&(!b.online(), b.name().is_empty(), b.name().to_lowercase()))),
        Sort::Signal => list.sort_by_key(|c| (c.signal().is_none(), -c.signal().unwrap_or(-200))),
    }
}

fn matches(c: &NetClient, f: Filter) -> bool {
    match f {
        Filter::All => true,
        Filter::Online => c.online(),
        Filter::Wired => c.link == Link::Wired,
        Filter::G2 => c.band() == Some("2g"),
        Filter::G5 => c.band() == Some("5g"),
        Filter::G6 => c.band() == Some("6g"),
    }
}

fn filter_label(f: Filter) -> &'static str {
    match f {
        Filter::All => t("All"),
        Filter::Online => t("Online"),
        Filter::Wired => t("Wired"),
        Filter::G2 => t("2.4 GHz"),
        Filter::G5 => t("5 GHz"),
        Filter::G6 => t("6 GHz"),
    }
}

async fn load_list(client: crate::api::Ubus) -> Result<Vec<NetClient>, RouterError> {
    let id = client.router().id.clone();
    Ok(client.load_clients(&id, &HashMap::new()).await)
}

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let search = gtk::SearchEntry::builder().placeholder_text(t("Name, IP, MAC or vendor")).margin_start(20).margin_end(20).margin_top(4).margin_bottom(4).visible(false).build();
    crate::ui::hint::fits(&search);
    search.update_property(&[gtk::accessible::Property::Label(t("Name, IP, MAC or vendor"))]);
    outer.append(&search);
    let chips_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&chips_holder);
    crate::ui::room::only_with(win.widget(), &chips_holder);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    body.append(&parts::connection_banner(win));
    let notes_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&notes_card);
    let data: Rc<RefCell<Option<Vec<NetClient>>>> = Rc::new(RefCell::new(None));
    let list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let render: Rc<dyn Fn()> = {
        let (win, data, list_box, chips_holder, notes_card) = (win.clone(), data.clone(), list_box.clone(), chips_holder.clone(), notes_card.clone());
        Rc::new(move || render_list(&win, &data, &list_box, &chips_holder, &notes_card))
    };
    let r2 = render.clone();
    let d2 = data.clone();
    let feed = Feed::new(10, load_list, move |b, list| {
        d2.replace(Some(list));
        b.append(&gtk::Box::new(gtk::Orientation::Vertical, 0));
        r2();
    })
    .below_banner();
    body.append(feed.widget());
    body.append(&list_box);
    {
        let r = render.clone();
        search.connect_search_changed(move |s| {
            QUERY.with(|q| q.replace(s.text().to_string()));
            r();
        });
    }
    let s2 = search.clone();
    header.pack_end(&widgets::icon_button("view-sort-descending-symbolic", t("Sort"), {
        let (win, r) = (win.clone(), render.clone());
        move |_| {
            let r = r.clone();
            widgets::choose(&win, t("Sort"), None, vec![(Sort::Name, t("Name").to_string()), (Sort::Ip, t("IP address").into()), (Sort::Online, t("Online first").into()), (Sort::Signal, t("Signal").into())], Some(SORT.with(|s| s.get())), move |v| {
                SORT.with(|s| s.set(v));
                r();
            });
        }
    }));
    header.pack_end(&widgets::icon_button("system-search-symbolic", t("Search"), move |_| {
        let on = !s2.is_visible();
        s2.set_visible(on);
        if on {
            s2.grab_focus();
        } else {
            s2.set_text("");
        }
    }));
    outer.append(&widgets::scroll(&body));
    // Tapping a device opens its page; coming back shows changes (nickname, block) at once.
    let f2 = feed.clone();
    win.nav().connect_popped(move |_, _| f2.refresh());
    outer.upcast()
}

fn clear(b: &gtk::Box) {
    super::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn render_list(win: &Window, data: &Rc<RefCell<Option<Vec<NetClient>>>>, list_box: &gtk::Box, chips_holder: &gtk::Box, notes_card: &gtk::Box) {
    clear(list_box);
    clear(notes_card);
    if let Some(r) = session::active() {
        if let Some(why) = notes::shut(&r.id) {
            let w = win.clone();
            let (d, lb, ch, nc) = (data.clone(), list_box.clone(), chips_holder.clone(), notes_card.clone());
            notes_card.append(&notes_unreadable_card(win, &r.id, why, Rc::new(move || render_list(&w, &d, &lb, &ch, &nc))));
        }
    }
    let Some(all) = data.borrow().clone() else { return };
    let bands: BTreeSet<String> = all.iter().filter_map(|c| c.band().map(str::to_string)).collect();
    let filters: Vec<Filter> = [Filter::All, Filter::Online, Filter::Wired, Filter::G2, Filter::G5, Filter::G6]
        .into_iter()
        .filter(|f| match f {
            Filter::G2 => bands.contains("2g"),
            Filter::G5 => bands.contains("5g"),
            Filter::G6 => bands.contains("6g"),
            Filter::Wired => !bands.is_empty(),
            _ => true,
        })
        .collect();
    let mut current = FILTER.with(|f| f.get());
    if !filters.contains(&current) {
        current = Filter::All;
        FILTER.with(|f| f.set(current));
    }
    clear(chips_holder);
    {
        let (w, d, lb, ch, nc) = (win.clone(), data.clone(), list_box.clone(), chips_holder.clone(), notes_card.clone());
        chips_holder.append(&widgets::chips(filters.iter().map(|f| (*f, filter_label(*f).to_string())).collect(), Some(current), move |v| {
            FILTER.with(|f| f.set(v));
            let (w, d, lb, ch, nc) = (w.clone(), d.clone(), lb.clone(), ch.clone(), nc.clone());
            glib::idle_add_local_once(move || render_list(&w, &d, &lb, &ch, &nc));
        }));
    }
    let q = QUERY.with(|q| q.borrow().trim().to_lowercase());
    let mut shown: Vec<NetClient> = all
        .iter()
        .filter(|c| matches(c, current))
        .filter(|c| q.is_empty() || c.name().to_lowercase().contains(&q) || c.mac.to_lowercase().contains(&q) || c.ipv4.iter().any(|i| i.contains(&q)) || c.vendor.as_ref().is_some_and(|v| v.to_lowercase().contains(&q)))
        .cloned()
        .collect();
    sort_clients(&mut shown, SORT.with(|s| s.get()));
    // (No answer at all: the card above says why. "No devices" would be wrong.)
    if all.is_empty() && session::access().error.is_some() {
        return;
    }
    if shown.is_empty() {
        list_box.append(&widgets::empty("computer-symbolic", t("No devices"), Some(t("No devices match. Change the filter, or pull to refresh."))));
        return;
    }
    let count = gtk::Label::builder().label(f("{a0} online · {a1} known", &[("a0", &all.iter().filter(|c| c.online()).count()), ("a1", &all.len())]).to_uppercase()).xalign(0.0).css_classes(["status-text", "muted"]).margin_start(20).margin_top(8).margin_bottom(8).build();
    list_box.append(&count);
    let blocked = all.iter().filter(|c| c.block_rule.is_some()).count() as i64;
    let g = Group::new(None);
    g.root.set_margin_top(0);
    if blocked > 0 {
        let w = win.clone();
        let r = widgets::nav_row(&p("{n} device blocked from the internet", "{n} devices blocked from the internet", blocked, &[]), None, Some("action-unavailable-symbolic"), move || open_blocked(&w));
        r.add_css_class("critical-title");
        g.add(&r);
    }
    for c in &shown {
        g.add(&client_row(win, c));
    }
    list_box.append(&g.root);
}

fn client_row(win: &Window, c: &NetClient) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(&c.label())).activatable(true).build();
    let sub = [c.ipv4.first().or(c.ipv6.first()).cloned(), c.vendor.clone(), c.randomised_mac.then(|| t("private MAC").to_string())].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    r.set_subtitle(&glib::markup_escape_text(if sub.is_empty() { &c.mac } else { &sub }));
    r.add_css_class("mono-subtitle");
    if !c.online() {
        r.add_css_class("dim-label");
    }
    let icon = gtk::Image::from_icon_name(if c.blocked() {
        "action-unavailable-symbolic"
    } else {
        match c.link {
            Link::Wifi { .. } => "network-wireless-symbolic",
            Link::Wired => "network-wired-symbolic",
            Link::Offline => "computer-symbolic",
        }
    });
    icon.add_css_class(if c.blocked() { "error-text" } else if c.online() { "accent-text" } else { "muted" });
    r.add_prefix(&icon);
    if c.is_static() {
        let pin = gtk::Image::from_icon_name("view-pin-symbolic");
        pin.set_tooltip_text(Some(t("Static lease")));
        pin.add_css_class("muted");
        r.add_suffix(&pin);
    }
    let status = match &c.link {
        Link::Wifi { band, signal, .. } => format!("{}\n{signal}\u{a0}dBm", fmt::band(band).replace(' ', "\u{a0}")),
        Link::Wired => t("Wired").to_uppercase(),
        Link::Offline => t("Offline").to_uppercase(),
    };
    // (Only the words in capitals: units keep their own writing, "5 GHz", "dBm".)
    r.add_suffix(&gtk::Label::builder().label(status).wrap(true).justify(gtk::Justification::Right).xalign(1.0).css_classes(["status-text", if c.online() { "accent-text" } else { "muted" }]).build());
    let (w, mac) = (win.clone(), c.mac.clone());
    r.connect_activated(move |_| open_client(&w, &mac));
    r
}

/// The card shown while the saved nicknames and notes can't be opened (NotesUnreadableCard). While the keyring only
/// doesn't answer nothing is known about them: then there is no "Start empty".
fn notes_unreadable_card(win: &Window, router_id: &str, why: notes::Shut, changed: Rc<dyn Fn()>) -> gtk::Box {
    let silent = why == notes::Shut::Silent;
    let c = parts::card();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let i = gtk::Image::from_icon_name("system-lock-screen-symbolic");
    i.add_css_class("error-text");
    i.set_valign(gtk::Align::Start);
    row.append(&i);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    col.append(&gtk::Label::builder().label(if silent { t("Waiting for the keyring") } else { t("Can’t open your nicknames and notes") }).xalign(0.0).wrap(true).css_classes(["heading"]).build());
    col.append(&widgets::text(
        if silent {
            t("This phone's keyring isn't answering, and it keeps the key to your nicknames and notes. Nothing is lost: WrtCtrl goes on by itself when the keyring answers.")
        } else {
            t("The nicknames and notes you saved for this router’s devices are encrypted on this phone, and the key to open them isn’t available or the file is damaged. They are kept as they are and nothing is overwritten; until they open, devices show without nicknames and new notes can’t be saved.")
        },
        &["dim-label"],
    ));
    row.append(&col);
    c.append(&row);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let retry = gtk::Button::builder().label(t("Try again")).css_classes(["flat"]).build();
    let empty = gtk::Button::builder().label(t("Start empty")).css_classes(["flat"]).build();
    {
        let (id, changed) = (router_id.to_string(), changed.clone());
        retry.connect_clicked(move |_| {
            let (id, changed) = (id.clone(), changed.clone());
            rt::spawn_local(async move {
                rt::run(async move { tokio::task::spawn_blocking(move || notes::retry(&id)).await.ok() }).await;
                changed();
            });
        });
    }
    {
        let (id, changed, win) = (router_id.to_string(), changed.clone(), win.clone());
        empty.connect_clicked(move |_| {
            let (id, changed, w) = (id.clone(), changed.clone(), win.clone());
            widgets::confirm(&win, t("Start with empty nicknames and notes?"), Some(t("The saved nicknames and notes for this router that can’t be opened are set aside on this phone, not deleted, but WrtCtrl can’t show them again. You can then save new ones.")), t("Start empty"), true, move || {
                let (id, changed, win) = (id.clone(), changed.clone(), w.clone());
                rt::spawn_local(async move {
                    let ok = rt::run(async move { tokio::task::spawn_blocking(move || notes::start_empty(&id)).await.unwrap_or(false) }).await;
                    changed();
                    if !ok {
                        win.toast(t("They couldn’t be set aside, so nothing changed. Is this phone’s storage full?"));
                    }
                });
            });
        });
    }
    buttons.append(&retry);
    empty.set_visible(!silent);
    buttons.append(&empty);
    c.append(&buttons);
    c
}

// ---------------------------------------------------------------- AdCtrl

fn adctrl() -> Option<gio::AppInfo> {
    gio::AppInfo::all().into_iter().find(|a| a.id().is_some_and(|id| id == "com.vknxworks.AdCtrl.desktop"))
}

/// Whether AdCtrl is installed ("Open in AdCtrl" shows then).
pub fn adctrl_installed() -> bool {
    adctrl().is_some()
}

/// Opens AdCtrl; coming back from it doesn't count as leaving WrtCtrl for the app lock.
pub fn open_adctrl() {
    if let Some(a) = adctrl() {
        crate::ui::lock::expect_return();
        let _ = a.launch(&[], gio::AppLaunchContext::NONE);
    }
}

// ---------------------------------------------------------------- a device's page

/// "Reject · 22:00–07:00 · Mon Tue" for a block rule.
pub fn block_summary(rule: &BlockRule) -> String {
    let target = if rule.target == BlockTarget::Reject { t("Reject") } else { t("Drop") };
    let Some(s) = &rule.schedule else { return format!("{target}  ·  {}", t("All the time")) };
    let days = if s.days.is_empty() { t("every day").to_string() } else { s.days.iter().map(|d| weekday_short(*d)).collect::<Vec<_>>().join(" ") };
    format!("{target}  ·  {}–{}  ·  {days}", BlockRules::format_time(s.start), BlockRules::format_time(s.stop))
}

/// The short name of weekday `d` (0 = Monday) in the phone's language.
fn weekday_short(d: u8) -> String {
    // 1 January 2024 was a Monday.
    glib::DateTime::from_local(2024, 1, 1 + d as i32, 12, 0, 0.0).ok().map(|x| crate::i18n::format_date(&x, "%a")).map(|s| s.to_string()).unwrap_or_else(|| crate::api::clients::WEEKDAYS[d as usize % 7].into())
}

/// Weekday (0 = Monday) and time of this phone's clock.
fn now_local() -> (u8, (u32, u32, u32)) {
    let n = glib::DateTime::now_local().ok();
    n.map(|n| ((n.day_of_week() - 1).clamp(0, 6) as u8, (n.hour() as u32, n.minute() as u32, n.second() as u32))).unwrap_or((0, (0, 0, 0)))
}

struct ClientData {
    client: Option<NetClient>,
    optional: Vec<OptionalPackage>,
}

pub fn open_client(win: &Window, mac: &str) {
    let mac = norm_mac(mac);
    let (page, header, body) = parts::screen(&mac);
    let history: Rc<RefCell<Vec<(f64, f64)>>> = Rc::new(RefCell::new(vec![]));
    let current: Rc<RefCell<Option<NetClient>>> = Rc::new(RefCell::new(None));
    let optional: Rc<RefCell<Vec<OptionalPackage>>> = Rc::new(RefCell::new(vec![]));
    let notes_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&notes_card);
    let info_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let chart_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let bw_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let actions_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // Everything about the device every 15 s; building it takes several requests on the router.
    let feed = {
        let mac = mac.clone();
        Feed::new(
            15,
            move |client| {
                let mac = mac.clone();
                async move {
                    let optional = client.installed_optional().await;
                    let usage = if optional.contains(&OptionalPackage::Nlbwmon) { client.usage_by_mac().await.unwrap_or_default() } else { HashMap::new() };
                    let id = client.router().id.clone();
                    let list = client.load_clients(&id, &usage).await;
                    Ok(ClientData { client: list.into_iter().find(|c| c.mac == mac), optional })
                }
            },
            {
                let (win, header, current, optional, info_holder, bw_holder, actions_holder, notes_card) = (win.clone(), header.clone(), current.clone(), optional.clone(), info_holder.clone(), bw_holder.clone(), actions_holder.clone(), notes_card.clone());
                let first_bw = Rc::new(Cell::new(true));
                move |b, d: ClientData| {
                    clear(&notes_card);
                    if let Some(r) = session::active() {
                        if let Some(why) = notes::shut(&r.id) {
                            notes_card.append(&notes_unreadable_card(&win, &r.id, why, Rc::new(|| {})));
                        }
                    }
                    let had_nlbw = optional.borrow().contains(&OptionalPackage::Nlbwmon);
                    optional.replace(d.optional.clone());
                    let Some(c) = d.client else {
                        current.replace(None);
                        clear(&info_holder);
                        clear(&actions_holder);
                        b.append(&parts::note(t("This device isn’t known to the router any more.")));
                        return;
                    };
                    widgets::set_page_title(&header, &c.label());
                    current.replace(Some(c.clone()));
                    let phone = is_this_phone(&[c.ipv4.clone(), c.ipv6.clone()].concat(), &phone_addresses());
                    clear(&info_holder);
                    info_holder.append(&client_info(&c, phone));
                    if first_bw.replace(false) || had_nlbw != d.optional.contains(&OptionalPackage::Nlbwmon) {
                        clear(&bw_holder);
                        bw_holder.append(&bandwidth(&c, d.optional.contains(&OptionalPackage::Nlbwmon)));
                    }
                    clear(&actions_holder);
                    actions_holder.append(&actions(&win, &c, &d.optional, phone));
                }
            },
        )
    };
    body.append(feed.widget());
    body.append(&info_holder);
    body.append(&chart_holder);
    body.append(&bw_holder);
    body.append(&actions_holder);
    // Only the Wi-Fi signal (for the chart) every 3 s: one iwinfo request on the network the device is on.
    {
        let (current, history, chart_holder, info_holder) = (current.clone(), history.clone(), chart_holder.clone(), info_holder.clone());
        let mac = mac.clone();
        parts::poll(&chart_holder.clone(), 3, 30, move || {
            let (current, history, chart_holder, info_holder, mac) = (current.clone(), history.clone(), chart_holder.clone(), info_holder.clone(), mac.clone());
            async move {
                let ifname = match current.borrow().as_ref().map(|c| c.link.clone()) {
                    Some(Link::Wifi { ifname, .. }) => ifname,
                    _ => return true,
                };
                let Some(client) = session::client() else { return false };
                if !client.may("iwinfo", "assoclist") {
                    return true;
                }
                let m2 = mac.clone();
                let r = rt::run(async move { client.stations(&ifname).await.map(|l| l.into_iter().find(|s| s.mac == m2)) }).await;
                let Ok(Some(st)) = r else { return r.is_ok() };
                {
                    let mut h = history.borrow_mut();
                    h.push((st.signal as f64, (st.rx_rate * 1000) as f64));
                    if h.len() > 120 {
                        h.remove(0);
                    }
                }
                // The newest signal and rates on top of the 15 s picture, so the numbers match the chart.
                let updated = current.borrow().clone().map(|c| c.with_station(Some(&st)));
                if let Some(c) = updated {
                    let phone = is_this_phone(&[c.ipv4.clone(), c.ipv6.clone()].concat(), &phone_addresses());
                    clear(&info_holder);
                    info_holder.append(&client_info(&c, phone));
                    current.replace(Some(c));
                }
                let h = history.borrow();
                clear(&chart_holder);
                if h.len() >= 2 {
                    let card = parts::card();
                    card.append(&parts::sparkline(t("Signal"), vec![Series { label: t("Signal").into(), values: h.iter().map(|x| Some(x.0 + 100.0)).collect() }], |v| format!("{} dBm", (v - 100.0) as i64), Some(100.0)));
                    card.append(&parts::sparkline(t("Receive rate"), vec![Series { label: t("Receive rate").into(), values: h.iter().map(|x| Some(x.1)).collect() }], fmt::rate, None));
                    chart_holder.append(&card);
                }
                true
            }
        });
    }
    PAGE_FEED.with(|p| p.replace(Some(feed.downgrade())));
    win.push(&page);
}

thread_local! {
    /// The open device page's data, refreshed after a change.
    static PAGE_FEED: RefCell<Option<crate::ui::parts::FeedWeak>> = const { RefCell::new(None) };
}

fn refresh_page() {
    if let Some(f) = PAGE_FEED.with(|p| p.borrow().as_ref().and_then(|w| w.upgrade())) {
        f.refresh();
    }
}

fn client_info(c: &NetClient, this_phone: bool) -> gtk::Box {
    let card = parts::card();
    let head = match &c.link {
        Link::Wifi { band, ssid, .. } => f("On Wi-Fi · {a0} · {a1}", &[("a0", &fmt::band(band)), ("a1", ssid)]),
        Link::Wired => t("Wired · online").into(),
        Link::Offline => t("Offline").into(),
    };
    let l = widgets::wide_label(&head);
    if c.online() {
        l.add_css_class("accent-text");
    }
    card.append(&l);
    card.append(&gtk::Label::builder().label(c.ipv4.first().or(c.ipv6.first()).cloned().unwrap_or_else(|| "—".into())).xalign(0.0).selectable(true).css_classes(["ov-readout"]).build());
    let mut lines = vec![f("mac {a0}", &[("a0", &c.mac)])];
    match (&c.vendor, c.randomised_mac) {
        (Some(v), _) => lines.push(f("vendor {a0}", &[("a0", v)])),
        (None, true) => lines.push(t("Private (random) MAC address, so no vendor").into()),
        _ => {}
    }
    if !c.hostname.is_empty() {
        lines.push(f("hostname {a0}", &[("a0", &c.hostname)]));
    }
    if c.ipv4.len() > 1 {
        lines.push(f("also {a0}", &[("a0", &c.ipv4[1..].join(", "))]));
    }
    if !c.ipv6.is_empty() {
        lines.push(f("ipv6 {a0}", &[("a0", &c.ipv6.join("\n"))]));
    }
    if let Link::Wifi { signal, rx_rate, tx_rate, .. } = &c.link {
        lines.push(f("signal {a0} dBm · rx {a1} · tx {a2}", &[("a0", signal), ("a1", &fmt::rate(*rx_rate as f64 * 1000.0)), ("a2", &fmt::rate(*tx_rate as f64 * 1000.0))]));
    }
    if c.is_static() {
        lines.push(t("Static lease").into());
    } else if let Some(e) = c.lease_expires {
        lines.push(if e <= 0 { t("Lease doesn’t expire").into() } else { f("Lease expires in {a0}", &[("a0", &fmt::uptime(e))]) });
    }
    if c.blocked() {
        lines.push(t("Blocked from the internet").into());
    }
    if this_phone {
        lines.push(t("This is the phone you're using").into());
    }
    card.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["mono", "muted"]).build());
    if !c.note.trim().is_empty() {
        card.append(&widgets::text(&c.note, &[]));
    }
    card
}

fn actions(win: &Window, c: &NetClient, optional: &[OptionalPackage], this_phone: bool) -> gtk::Box {
    let out = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let acl = session::acl();
    let read_only = session::read_only();
    if let Some(u) = c.usage.filter(|_| bandwidth_source(&acl, optional.contains(&OptionalPackage::Nlbwmon)) != BandwidthSource::Nlbwmon) {
        let g = Group::new(Some(t("Data use"))).with_footer(t("From nlbwmon, for its current accounting period."));
        g.add(&widgets::value_row(t("rate|Down"), &fmt::bytes(u.rx_bytes)));
        g.add(&widgets::value_row(t("rate|Up"), &fmt::bytes(u.tx_bytes)));
        g.add(&widgets::value_row(t("Connections"), &u.connections.to_string()));
        out.append(&g.root);
    }
    let g = Group::new(Some(t("Actions")));
    let can_dhcp = session::can_change("dhcp");
    let can_fw = session::can_change("firewall");
    let label = c.label();
    let disabled = |r: &adw::ActionRow, on: bool| {
        r.set_activatable(on);
        if !on {
            r.add_css_class("dim-label");
        }
    };
    if c.is_static() {
        let (w, cl) = (win.clone(), c.clone());
        let r = widgets::nav_row(t("Static lease"), c.static_lease.as_ref().map(|s| s.opt("ip")).as_deref(), Some("view-pin-symbolic"), move || static_dialog(&w, &cl));
        disabled(&r, can_dhcp);
        g.add(&r);
        let (w, cl) = (win.clone(), c.clone());
        let r = widgets::button_row(t("Remove static lease"), None, Some("view-pin-symbolic"), move || {
            let Some(lease) = cl.static_lease.clone() else { return };
            let (lbl, mac) = (cl.label(), cl.mac.clone());
            widgets::confirm(&w, t("Remove static lease"), Some(&f("{a0} gets an address from the pool again at its next DHCP renewal.", &[("a0", &lbl)])), t("Remove"), true, move || {
                let (lease, mac) = (lease.clone(), mac.clone());
                apply::run(f("Remove the static lease of {a0}", &[("a0", &lbl)]), move |c| async move { c.stage_remove_lease(&lease, Some(&mac)).await }, |_| refresh_page());
            });
        });
        disabled(&r, can_dhcp);
        g.add(&r);
    } else {
        let (w, cl) = (win.clone(), c.clone());
        let r = widgets::nav_row(t("Make the lease static"), Some(t("Always give this device the same IP address")), Some("view-pin-symbolic"), move || static_dialog(&w, &cl));
        disabled(&r, can_dhcp);
        g.add(&r);
    }
    if let Link::Wifi { ifname, .. } = &c.link {
        let can = !read_only && acl.can_call(&format!("hostapd.{ifname}"), "del_client");
        let (w, ifname, mac, lbl) = (win.clone(), ifname.clone(), c.mac.clone(), label.clone());
        let r = widgets::button_row(t("Disconnect from Wi-Fi"), Some(t("It can rejoin after a minute")), Some("network-wireless-offline-symbolic"), move || {
            let (w2, ifname, mac, lbl) = (w.clone(), ifname.clone(), mac.clone(), lbl.clone());
            widgets::confirm(&w, t("Disconnect from Wi-Fi"), Some(&f("{a0} is disconnected from Wi-Fi and can’t rejoin for one minute. Its settings don’t change.", &[("a0", &lbl)])), t("Disconnect"), true, move || {
                let (w3, ifname, mac, lbl) = (w2.clone(), ifname.clone(), mac.clone(), lbl.clone());
                widgets::spawn(&w2, async move { session::require()?.deauth(&ifname, &mac).await.map_err(anyhow::Error::new) }, move |_| {
                    w3.toast(&f("{a0} was disconnected", &[("a0", &lbl)]));
                    refresh_page();
                });
            });
        });
        disabled(&r, can);
        g.add(&r);
    }
    match c.block_rule.as_ref().and_then(BlockRules::parse) {
        Some(rule) => {
            let (w, cl, ru) = (win.clone(), c.clone(), rule.clone());
            let r = widgets::nav_row(t("Change the block"), Some(&block_summary(&rule)), Some("alarm-symbolic"), move || block_dialog(&w, &cl, Some(ru.clone()), false));
            disabled(&r, can_fw);
            g.add(&r);
            let (w, cl) = (win.clone(), c.clone());
            let r = widgets::button_row(t("Allow the internet again"), Some(t("Removes WrtCtrl’s block rule")), Some("action-unavailable-symbolic"), move || confirm_unblock(&w, &cl));
            disabled(&r, can_fw);
            g.add(&r);
        }
        None => {
            let (w, cl) = (win.clone(), c.clone());
            let r = widgets::button_row(t("Block from the internet"), Some(if this_phone { t("This is the phone you're using: WrtCtrl asks twice") } else { t("It stays on your local network") }), Some("action-unavailable-symbolic"), move || block_dialog(&w, &cl, None, this_phone));
            if can_fw {
                r.add_css_class("critical-title");
            }
            disabled(&r, can_fw);
            g.add(&r);
        }
    }
    if optional.contains(&OptionalPackage::Etherwake) {
        let can = !read_only && acl.can_exec(&format!("/usr/bin/etherwake -D -i br-lan {}", c.mac));
        let (w, mac, dev) = (win.clone(), c.mac.clone(), if c.dev.is_empty() { "br-lan".to_string() } else { c.dev.clone() });
        let r = widgets::button_row(t("Wake up (Wake-on-LAN)"), Some(t("Sends a magic packet with etherwake")), Some("system-shutdown-symbolic"), move || {
            let (w2, mac, dev) = (w.clone(), mac.clone(), dev.clone());
            widgets::spawn(&w, async move { session::require()?.wake(&mac, &dev).await.map_err(anyhow::Error::new) }, move |_| w2.toast(t("Wake-on-LAN packet sent")));
        });
        disabled(&r, can);
        g.add(&r);
    }
    {
        let (w, cl) = (win.clone(), c.clone());
        let sub = if c.note.trim().is_empty() { t("Only on this phone").to_string() } else { c.note.clone() };
        g.add(&widgets::nav_row(t("Nickname and notes"), Some(&sub), Some("document-edit-symbolic"), move || notes_dialog(&w, &cl)));
    }
    if adctrl_installed() {
        let r = widgets::button_row(t("Open in AdCtrl"), Some(t("DNS filtering and this device’s queries")), Some("security-high-symbolic"), open_adctrl);
        r.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        g.add(&r);
    }
    out.append(&g.root);
    if read_only {
        out.append(&parts::note(t("Read-only mode is on for this router, so changes are off. Turn it off on the You page.")));
    }
    out
}

fn static_dialog(win: &Window, c: &NetClient) {
    let ip0 = c.static_lease.as_ref().map(|s| s.opt("ip")).filter(|s| !s.is_empty()).or_else(|| c.ipv4.first().cloned()).unwrap_or_default();
    let name0 = c.static_lease.as_ref().map(|s| s.opt("name")).filter(|s| !s.is_empty()).unwrap_or_else(|| c.hostname.clone());
    let name0 = leases::form_name(&name0);
    let ip = widgets::entry_row(t("IP address"), &ip0);
    ip.set_input_purpose(gtk::InputPurpose::Number);
    let name = widgets::entry_row(t("Hostname"), &name0);
    let (i2, n2) = (ip.clone(), name.clone());
    let valid = move || {
        let ip_ok = is_ipv4(&i2.text());
        let name_ok = is_hostname(n2.text().trim());
        widgets::mark(&i2, !i2.text().is_empty() && !ip_ok);
        widgets::mark(&n2, !name_ok);
        ip_ok && name_ok
    };
    let (i3, n3, cl) = (ip.clone(), name.clone(), c.clone());
    widgets::form(win, t("Static lease"), Some(t("The device gets this address from DHCP from now on. Applied with rollback.")), &[&ip, &name], None, t("Save"), false, valid, move || {
        let (ipv, namev, cl) = (i3.text().trim().to_string(), n3.text().trim().to_string(), cl.clone());
        let lease = cl.static_lease.clone();
        let mac = cl.mac.clone();
        apply::run(f("Static lease for {a0}", &[("a0", &cl.label())]), move |c| async move { c.stage_static_lease(&mac, &ipv, &namev, lease.as_ref().map(|l| (l, mac.as_str()))).await }, |_| refresh_page());
    });
}

fn notes_dialog(win: &Window, c: &NetClient) {
    let nick = widgets::entry_row(t("Nickname"), &c.nickname);
    let note = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).height_request(90).css_classes(["ctrl-text", "card"]).top_margin(8).bottom_margin(8).left_margin(10).right_margin(10).build();
    note.buffer().set_text(&c.note);
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 4);
    extra.append(&widgets::label(t("Note")));
    extra.append(&note);
    widgets::follows_width(&note);
    widgets::follows_cursor(&note);
    let (n2, t2, cl, w2) = (nick.clone(), note.clone(), c.clone(), win.clone());
    widgets::form(win, t("Nickname and notes"), Some(t("Kept on this phone only, never sent to the router.")), &[&nick], Some(extra.upcast_ref()), t("Save"), false, || true, move || {
        let b = t2.buffer();
        let entry = ClientNote { nickname: n2.text().trim().to_string(), note: b.text(&b.start_iter(), &b.end_iter(), false).trim().to_string() };
        let (Some(router), mac, w) = (session::active(), cl.mac.clone(), w2.clone()) else { return };
        rt::spawn_local(async move {
            // Off the main thread: the notes are encrypted at rest.
            let ok = rt::run(async move { tokio::task::spawn_blocking(move || notes::set(&router.id, &mac, entry)).await.unwrap_or(false) }).await;
            if !ok {
                w.toast(t("The nickname and note weren’t saved"));
            }
            refresh_page();
        });
    });
}

/// Blocking a device from the internet, or changing a block: Reject or Drop, and optionally only at
/// certain times on certain days (the router's local time).
fn block_dialog(win: &Window, c: &NetClient, existing: Option<BlockRule>, this_phone: bool) {
    let label = c.label();
    let target = Rc::new(Cell::new(existing.as_ref().map(|r| r.target).unwrap_or(BlockTarget::Reject)));
    let days: Rc<RefCell<BTreeSet<u8>>> = Rc::new(RefCell::new(existing.as_ref().and_then(|r| r.schedule.as_ref().map(|s| s.days.clone())).unwrap_or_default()));
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 10);
    extra.append(&widgets::text(&f("A firewall rule stops {a0} from reaching the internet (from the LAN to the WAN). It can still reach other devices on your network. Applied with rollback.", &[("a0", &label)]), &["dim-label", "caption"]));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let mut group: Option<gtk::CheckButton> = None;
    for (tg, title, sub) in [(BlockTarget::Reject, t("Reject"), t("The device is told at once that it can't connect")), (BlockTarget::Drop, t("Drop"), t("Its traffic is silently thrown away; apps wait until they give up"))] {
        let r = adw::ActionRow::builder().title(title).subtitle(sub).activatable(true).build();
        let check = gtk::CheckButton::new();
        if let Some(g) = &group {
            check.set_group(Some(g));
        } else {
            group = Some(check.clone());
        }
        check.set_active(target.get() == tg);
        r.add_prefix(&check);
        r.set_activatable_widget(Some(&check));
        let t2 = target.clone();
        check.connect_toggled(move |c| {
            if c.is_active() {
                t2.set(tg);
            }
        });
        list.append(&r);
    }
    let sched = adw::SwitchRow::builder().title(t("Only at certain times")).subtitle(t("For example bedtime on school nights. Off: blocked all the time")).active(existing.as_ref().is_some_and(|r| r.schedule.is_some())).build();
    list.append(&sched);
    extra.append(&list);
    let times = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let start = widgets::entry_row(t("From (HH:MM)"), &existing.as_ref().and_then(|r| r.schedule.as_ref().map(|s| BlockRules::format_time(s.start))).unwrap_or_else(|| "22:00".into()));
    let stop = widgets::entry_row(t("Until (HH:MM)"), &existing.as_ref().and_then(|r| r.schedule.as_ref().map(|s| BlockRules::format_time(s.stop))).unwrap_or_else(|| "07:00".into()));
    times.append(&start);
    times.append(&stop);
    let day_box = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(7).min_children_per_line(4).css_classes(["filter-chips"]).build();
    for d in 0..7u8 {
        let b = gtk::ToggleButton::builder().label(weekday_short(d)).active(days.borrow().contains(&d)).build();
        let dd = days.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                dd.borrow_mut().insert(d);
            } else {
                dd.borrow_mut().remove(&d);
            }
        });
        day_box.append(&b);
    }
    let hint = gtk::Label::builder().wrap(true).xalign(0.0).css_classes(["caption", "dim-label"]).build();
    let sched_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    sched_box.append(&times);
    sched_box.append(&day_box);
    sched_box.append(&hint);
    sched_box.set_visible(sched.is_active());
    extra.append(&sched_box);
    let schedule = {
        let (sched, start, stop, days) = (sched.clone(), start.clone(), stop.clone(), days.clone());
        move || -> Result<Option<BlockSchedule>, &'static str> {
            if !sched.is_active() {
                return Ok(None);
            }
            let (Some(a), Some(b)) = (BlockRules::parse_time(&start.text()), BlockRules::parse_time(&stop.text())) else { return Err(t("Enter the times as HH:MM, like 22:00.")) };
            let s = BlockSchedule { start: a, stop: b, days: days.borrow().clone() };
            if !BlockRules::valid_schedule(&s) {
                return Err(t("From and Until can't be the same time."));
            }
            Ok(Some(s))
        }
    };
    let schedule = Rc::new(schedule);
    let valid = {
        let (schedule, hint, days, start, stop) = (schedule.clone(), hint.clone(), days.clone(), start.clone(), stop.clone());
        move || {
            let r = schedule();
            widgets::mark(&start, BlockRules::parse_time(&start.text()).is_none());
            widgets::mark(&stop, BlockRules::parse_time(&stop.text()).is_none());
            match &r {
                Err(e) => {
                    hint.set_label(e);
                    hint.add_css_class("error-text");
                }
                Ok(_) => {
                    hint.remove_css_class("error-text");
                    hint.set_label(if days.borrow().is_empty() { t("Every day, in the router's time zone. Until earlier than From runs past midnight.") } else { t("Only on the ticked days, in the router's time zone. The router matches the clock: with an overnight time, a ticked day covers its own evening and its own early morning.") });
                }
            }
            r.is_ok()
        }
    };
    let title = if existing.is_some() { f("Change the block of {a0}", &[("a0", &label)]) } else { f("Block {a0}?", &[("a0", &label)]) };
    let (cl, w, ex, sch) = (c.clone(), win.clone(), existing.clone(), schedule.clone());
    let tgt = target.clone();
    let d = widgets::form(win, &title, None, &[], Some(extra.upcast_ref()), if existing.is_some() { t("Save") } else { t("Block from the internet") }, true, valid.clone(), move || {
        let Ok(s) = sch() else { return };
        let target = tgt.get();
        if this_phone && ex.is_none() {
            // Blocking the phone WrtCtrl runs on can cut it off from the internet: ask a second time.
            let (w2, cl2) = (w.clone(), cl.clone());
            let lbl = cl.label();
            widgets::confirm(&w, t("Block this phone?"), Some(&f("{a0} is the phone you're using now. Blocking it cuts this phone off from the internet through this router (WrtCtrl can still reach the router on your network to undo it, but other apps and calls over Wi-Fi stop working). Are you sure?", &[("a0", &lbl)])), t("Block this phone"), true, move || do_block(&w2, &cl2, target, s.clone()));
        } else {
            do_block(&w, &cl, target, s);
        }
    });
    // The schedule's parts follow the switch and are checked as you type and tap.
    let v = Rc::new(valid);
    let recheck = {
        let (d, v) = (d.clone(), v.clone());
        move || d.set_response_enabled("ok", v())
    };
    let recheck = Rc::new(recheck);
    {
        let (r, sb) = (recheck.clone(), sched_box.clone());
        sched.connect_active_notify(move |s| {
            sb.set_visible(s.is_active());
            r();
        });
    }
    for e in [&start, &stop] {
        let r = recheck.clone();
        e.connect_changed(move |_| r());
    }
    let mut child = day_box.first_child();
    while let Some(ch) = child {
        if let Some(tb) = ch.first_child().and_downcast::<gtk::ToggleButton>() {
            let r = recheck.clone();
            tb.connect_toggled(move |_| r());
        }
        child = ch.next_sibling();
    }
    recheck();
}

/// Blocks (or changes the block), then offers to undo a new block.
fn do_block(win: &Window, c: &NetClient, target: BlockTarget, schedule: Option<BlockSchedule>) {
    let label = c.label();
    let mac = c.mac.clone();
    match c.block_rule.clone() {
        Some(section) => {
            apply::run(
                f("Change the block of {a0}", &[("a0", &label)]),
                move |cl| async move {
                    let section = cl.uci_now("firewall", &section).await?;
                    let ops = BlockRules::update_ops(&section, target, schedule.as_ref()).ok_or(RouterError::Ubus(2, None))?;
                    cl.stage(&ops).await
                },
                |_| refresh_page(),
            );
        }
        None => {
            let (w, lbl, m2) = (win.clone(), label.clone(), mac.clone());
            apply::run(
                f("Block {a0} from the internet", &[("a0", &label)]),
                move |cl| async move {
                    cl.not_blocked_yet(std::slice::from_ref(&mac)).await?;
                    let ops = BlockRules::block_ops(&mac, &lbl, target, schedule.as_ref()).ok_or(RouterError::Ubus(2, None))?;
                    cl.stage(&ops).await
                },
                move |ok| {
                    refresh_page();
                    if ok {
                        let (lbl, m2) = (label.clone(), m2.clone());
                        w.toast_undo(&f("{a0} is blocked from the internet", &[("a0", &label)]), move || undo_block(&lbl, &m2));
                    }
                },
            );
        }
    }
}

/// Removes the block WrtCtrl just added for `mac` (only ever its own rule).
fn undo_block(label: &str, mac: &str) {
    let mac = mac.to_string();
    apply::run(
        f("Allow {a0} on the internet again", &[("a0", &label)]),
        move |cl| async move {
            let rules = cl.uci_fresh("firewall", "rule").await?;
            let added = rules.into_iter().find(|r| BlockRules::is_ours(r) && r.words("src_mac").iter().any(|m| norm_mac(m) == mac));
            match added.and_then(|r| BlockRules::unblock_ops(&r, Some(&mac))) {
                Some(ops) => cl.stage(&ops).await,
                None => Ok(()),
            }
        },
        |_| refresh_page(),
    );
}

fn confirm_unblock(win: &Window, c: &NetClient) {
    let Some(section) = c.block_rule.clone() else { return };
    let rule = BlockRules::parse(&section);
    let label = c.label();
    let (w, mac) = (win.clone(), c.mac.clone());
    widgets::confirm(win, t("Allow the internet again"), Some(&f("{a0} can reach the internet again. Applied with rollback.", &[("a0", &label)])), t("Allow the internet again"), false, move || unblock(&w, &section, rule.clone(), &label, Some(&mac)));
}

/// Removes a block (with a `mac`: of that device only), then offers to put it back as it was.
fn unblock(win: &Window, section: &UciSection, rule: Option<BlockRule>, label: &str, mac: Option<&str>) {
    let (s, whole) = (section.clone(), section.clone());
    let (w, lbl, mac) = (win.clone(), label.to_string(), mac.map(str::to_string));
    let one = mac.clone();
    apply::run(
        f("Allow {a0} on the internet again", &[("a0", &label)]),
        move |cl| async move {
            let s = cl.uci_now("firewall", &s).await?;
            let ops = BlockRules::unblock_ops(&s, one.as_deref()).ok_or(RouterError::Ubus(2, None))?;
            cl.stage(&ops).await
        },
        move |ok| {
            refresh_page();
            BLOCKED_FEED.with(|b| {
                if let Some(f) = { let c = b.borrow().as_ref().and_then(|w| w.upgrade()); c } {
                    f.refresh();
                }
            });
            if let (true, Some(r)) = (ok, rule) {
                let (lbl2, mac) = (lbl.clone(), mac.clone());
                w.toast_undo(&f("{a0} can reach the internet again", &[("a0", &lbl)]), move || {
                    let (r, mac, whole) = (r.clone(), mac.clone(), whole.clone());
                    let name = if r.label.is_empty() { lbl2.clone() } else { r.label.clone() };
                    apply::run(
                        f("Block {a0} from the internet", &[("a0", &lbl2)]),
                        move |cl| async move {
                            // The whole rule comes back as it was, unless it still blocks other devices.
                            let (macs, ops) = match mac {
                                Some(m) if r.macs.len() != 1 => (vec![m.clone()], BlockRules::block_ops(&m, &name, r.target, r.schedule.as_ref())),
                                _ => (r.macs.clone(), BlockRules::again_ops(&whole)),
                            };
                            let ops = ops.ok_or(RouterError::Ubus(2, None))?;
                            cl.not_blocked_yet(&macs).await?;
                            cl.stage(&ops).await
                        },
                        |_| {
                            refresh_page();
                            BLOCKED_FEED.with(|b| {
                                if let Some(f) = { let c = b.borrow().as_ref().and_then(|w| w.upgrade()); c } {
                                    f.refresh();
                                }
                            });
                        },
                    );
                });
            }
        },
    );
}

// ---------------------------------------------------------------- bandwidth (ClientBandwidth.kt)

fn bandwidth(c: &NetClient, nlbw_installed: bool) -> gtk::Widget {
    match bandwidth_source(&session::acl(), nlbw_installed) {
        BandwidthSource::Nlbwmon => nlbw_history(&c.mac),
        BandwidthSource::Conntrack => live_rate(c, nlbw_installed),
        BandwidthSource::None => {
            let card = parts::card();
            card.append(&widgets::label(t("Bandwidth")));
            card.append(&widgets::text(t("Per-device bandwidth needs one of these on the router"), &[]));
            card.append(&widgets::text(if nlbw_installed { t("nlbwmon is installed, but WrtCtrl's login may not read its history or the connection list. Copy the permission file from the README to /usr/share/rpcd/acl.d/wrtctrl.json again, run /etc/init.d/rpcd restart and sign in again.") } else { t("• nlbwmon (System › Packages, or apk add nlbwmon) for totals per day or month, or\n• permission for LuCI's connection list (\"luci\": [\"getConntrackList\"] in WrtCtrl's permission file) for a live rate.\nThe README's permission file has both. After changing it, run /etc/init.d/rpcd restart and sign in again.") }, &["dim-label", "caption"]));
            card.upcast()
        }
    }
}

fn nlbw_history(mac: &str) -> gtk::Widget {
    let mac = mac.to_string();
    let feed = Feed::new(
        0,
        move |client| {
            let mac = mac.clone();
            async move { client.nlbw_history(&mac, 12).await }
        },
        |b, periods: Vec<PeriodUsage>| {
            let card = parts::card();
            let title = match crate::api::clients::period_length(&periods.iter().map(|p| p.start).collect::<Vec<_>>()) {
                PeriodLength::Day => t("Data use per day"),
                PeriodLength::Week => t("Data use per week"),
                PeriodLength::Month => t("Data use per month"),
                PeriodLength::Other => t("Data use per period"),
            };
            card.append(&widgets::wide_label(title));
            if periods.iter().all(|p| p.total() == 0) {
                card.append(&widgets::text(t("nlbwmon hasn't counted any traffic for this device yet."), &["dim-label", "caption"]));
            } else {
                card.append(&parts::usage_bars(periods.iter().map(|p| (p.rx_bytes, p.tx_bytes)).collect()));
                let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let date = |d: crate::api::clients::Date| glib::DateTime::from_local(d.0, d.1 as i32, d.2 as i32, 12, 0, 0.0).ok().map(|x| crate::i18n::format_date(&x, "%e %b")).map(|s| s.trim().to_string()).unwrap_or_else(|| d.to_string());
                axis.append(&gtk::Label::builder().label(date(periods[0].start)).hexpand(true).xalign(0.0).css_classes(["caption", "muted"]).build());
                if periods.len() > 1 {
                    axis.append(&gtk::Label::builder().label(date(periods[periods.len() - 1].start)).css_classes(["caption", "muted"]).build());
                }
                card.append(&axis);
                let legend = gtk::Box::new(gtk::Orientation::Horizontal, 16);
                legend.append(&parts::legend(0, t("■ Download").trim_start_matches('■').trim()));
                legend.append(&parts::legend(1, t("■ Upload").trim_start_matches('■').trim()));
                card.append(&legend);
                let last = periods[periods.len() - 1];
                let medium = glib::DateTime::from_local(last.start.0, last.start.1 as i32, last.start.2 as i32, 12, 0, 0.0).ok().map(|x| crate::i18n::format_date(&x, "%e %b %Y")).map(|s| s.trim().to_string()).unwrap_or_default();
                card.append(&gtk::Label::builder().label(f("Since {a0}: {a1} down, {a2} up", &[("a0", &medium), ("a1", &fmt::bytes(last.rx_bytes)), ("a2", &fmt::bytes(last.tx_bytes))])).xalign(0.0).wrap(true).css_classes(["mono", "muted"]).build());
            }
            card.append(&widgets::text(t("From nlbwmon, one bar per accounting period (the last 12). The period is nlbwmon's database interval: monthly by default; set it to one day in /etc/config/nlbwmon (option database_interval '2026-01-01/1') for daily bars."), &["dim-label", "caption"]));
            b.append(&card);
        },
    );
    feed.widget().clone().upcast()
}

fn live_rate(c: &NetClient, nlbw_installed: bool) -> gtk::Widget {
    let card = parts::card();
    let chart = gtk::Box::new(gtk::Orientation::Vertical, 4);
    chart.append(&widgets::label(t("Live rate")));
    chart.append(&widgets::text(t("Measuring…"), &["dim-label", "caption"]));
    card.append(&chart);
    let warn = widgets::text(t("The router doesn't count bytes per connection, so the rate stays at 0. Turn on connection accounting (sysctl net.netfilter.nf_conntrack_acct=1)."), &["warning-text", "caption"]);
    warn.set_visible(false);
    card.append(&warn);
    card.append(&widgets::text(if nlbw_installed { t("Measured every 3 seconds from the router's connection tracking table. nlbwmon is installed, but WrtCtrl's login may not read its history: copy the permission file from the README again for totals per day or month.") } else { t("Measured every 3 seconds from the router's connection tracking table, download and upload together. An estimate: traffic that's offloaded in hardware isn't counted. Install nlbwmon for totals per day or month.") }, &["dim-label", "caption"]));
    let ips: Vec<String> = [c.ipv4.clone(), c.ipv6.clone()].concat();
    let last: Rc<RefCell<Option<(i64, Vec<ConnEntry>)>>> = Rc::new(RefCell::new(None));
    let rates: Rc<RefCell<Vec<f64>>> = Rc::new(RefCell::new(vec![]));
    parts::poll(&card, 3, 30, move || {
        let (ips, last, rates, chart, warn) = (ips.clone(), last.clone(), rates.clone(), chart.clone(), warn.clone());
        async move {
            let Some(client) = session::client() else { return false };
            let Ok(entries) = rt::run(async move { client.conntrack().await }).await else { return false };
            let now = fmt::now_ms();
            let prev = last.replace(Some((now, entries.clone())));
            warn.set_visible(!counts_bytes(&entries));
            if let Some((at, before)) = prev {
                let r = crate::api::clients::rate(&before, &entries, &ips, (now - at) as f64 / 1000.0) * 8.0;
                let mut v = rates.borrow_mut();
                v.push(r);
                if v.len() > 60 {
                    v.remove(0);
                }
            }
            let v = rates.borrow();
            if v.len() >= 2 {
                while let Some(ch) = chart.first_child() {
                    chart.remove(&ch);
                }
                chart.append(&parts::sparkline(t("Live rate"), vec![Series { label: t("Live rate").into(), values: v.iter().map(|x| Some(*x)).collect() }], fmt::rate, None));
            }
            true
        }
    });
    card.upcast()
}

// ---------------------------------------------------------------- blocked devices (BlockedScreen.kt)

thread_local! {
    static BLOCKED_FEED: RefCell<Option<crate::ui::parts::FeedWeak>> = const { RefCell::new(None) };
}

pub fn open_blocked(win: &Window) {
    let (page, _, body) = parts::screen(t("Blocked devices"));
    let feed = {
        let win = win.clone();
        Feed::new(
            15,
            |client| async move {
                let sections: Vec<UciSection> = client.uci_get("firewall", Some("rule")).await?.into_iter().filter(BlockRules::is_ours).collect();
                let id = client.router().id.clone();
                let clients = client.load_clients(&id, &HashMap::new()).await;
                Ok((sections, clients))
            },
            move |b, (sections, clients): (Vec<UciSection>, Vec<NetClient>)| {
                let rules: Vec<(UciSection, BlockRule)> = sections.into_iter().filter_map(|s| BlockRules::parse(&s).map(|r| (s, r))).collect();
                if rules.is_empty() {
                    b.append(&widgets::empty("object-select-symbolic", t("No device is blocked"), Some(t("Block a device from its page in Clients. Only the firewall rules WrtCtrl added (named \"WrtCtrl block …\") show here."))));
                    return;
                }
                let by_mac: HashMap<String, NetClient> = clients.into_iter().map(|c| (c.mac.clone(), c)).collect();
                let name_of = |r: &BlockRule| r.macs.iter().filter_map(|m| by_mac.get(m).map(|c| c.name())).find(|n| !n.is_empty()).unwrap_or_else(|| if r.label.is_empty() { r.macs.first().cloned().unwrap_or_default() } else { r.label.clone() });
                let can_fw = session::can_change("firewall");
                let g = Group::new(None).with_footer(t("Only the firewall rules WrtCtrl added are shown and changed here; the router's other rules are never touched. Changes are applied with rollback."));
                let (wd, tm) = now_local();
                for (section, rule) in rules {
                    let name = name_of(&rule);
                    let now = rule.active_at(wd, tm);
                    let state = if !rule.enabled { t("Rule turned off on the router") } else if now { t("Blocked right now") } else { t("Not blocked right now (outside its times)") };
                    let w = win.clone();
                    let mac = rule.macs.first().cloned();
                    let r = widgets::nav_row(&name, Some(&format!("{}\n{state}", block_summary(&rule))), Some("action-unavailable-symbolic"), move || {
                        if let Some(m) = &mac {
                            open_client(&w, m);
                        }
                    });
                    if now {
                        r.add_css_class("warning-icon");
                    }
                    g.add(&r);
                    if can_fw {
                        let (w, s, ru, n) = (win.clone(), section.clone(), rule.clone(), name.clone());
                        let un = widgets::button_row(t("Allow the internet again"), None, Some("object-select-symbolic"), move || {
                            let (w2, s, ru, n) = (w.clone(), s.clone(), ru.clone(), n.clone());
                            widgets::confirm(&w, t("Allow the internet again"), Some(&f("{a0} can reach the internet again. Applied with rollback.", &[("a0", &n)])), t("Allow the internet again"), false, move || {
                                unblock(&w2, &s, Some(ru.clone()), &n, None)
                            });
                        });
                        un.add_css_class("accent-title");
                        g.add(&un);
                    }
                }
                b.append(&g.root);
                b.append(&parts::note(t("\"Right now\" uses this phone's clock; the router uses its own.")));
            },
        )
    };
    body.append(feed.widget());
    BLOCKED_FEED.with(|b| b.replace(Some(feed.downgrade())));
    win.push(&page);
}
