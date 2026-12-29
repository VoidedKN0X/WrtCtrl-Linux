// SPDX-License-Identifier: GPL-3.0-only
//! History graphs from collectd (HistoryScreen.kt): processor, load, memory, traffic per
//! interface, temperature, connections and ping, over an hour up to a year. Nothing is polled:
//! the graphs are read once per period when the page opens (one after the other, top to bottom),
//! and again only on "Load again".

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::history::{Catalogue, HistoryData, HistoryGraph, HistoryKind, HistorySpan, RRDTOOL, RRDTOOL_FETCH_EXAMPLE};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, Series};
use crate::ui::widgets;
use crate::ui::window::Window;

fn span_label(s: HistorySpan) -> &'static str {
    match s {
        HistorySpan::Hour => t("Hour"),
        HistorySpan::Day => t("Day"),
        HistorySpan::Week => t("Week"),
        HistorySpan::Month => t("Month"),
        HistorySpan::Year => t("Year"),
    }
}

fn graph_title(g: &HistoryGraph) -> String {
    match g.kind {
        HistoryKind::Cpu if g.instance.is_empty() => t("Processor").into(),
        HistoryKind::Cpu => f("Processor core {a0}", &[("a0", &g.instance)]),
        HistoryKind::Load => t("Load").into(),
        HistoryKind::Memory => t("Memory").into(),
        HistoryKind::Traffic => f("Traffic on {a0}", &[("a0", &g.instance)]),
        HistoryKind::Temperature => f("Temperature ({a0})", &[("a0", &g.instance.trim_start_matches("thermal_"))]),
        HistoryKind::Connections => t("Open connections").into(),
        HistoryKind::Ping => f("Ping to {a0}", &[("a0", &g.instance)]),
    }
}

fn line_label(key: &str) -> &'static str {
    match key {
        "busy" => t("Busy"),
        "load1" => t("1 minute"),
        "load15" => t("15 minutes"),
        "used" => t("Used"),
        "cached" => t("Cache"),
        "rx" => t("Received"),
        "tx" => t("Sent"),
        "temperature" => t("Temperature"),
        "connections" => t("Connections"),
        _ => t("Round trip"),
    }
}

fn format_value(kind: HistoryKind, v: f64) -> String {
    match kind {
        HistoryKind::Cpu => format!("{v:.0} %"),
        HistoryKind::Load => fmt::two(v),
        HistoryKind::Memory => fmt::bytes(v as i64),
        // collectd stores bytes per second; rates are shown in bits like everywhere else in the app.
        HistoryKind::Traffic => fmt::rate(v * 8.0),
        HistoryKind::Temperature => fmt::decimal(&format!("{v:.1} °C")),
        HistoryKind::Connections => format!("{v:.0}"),
        HistoryKind::Ping => fmt::decimal(&format!("{v:.1} ms")),
    }
}

struct Page {
    win: Window,
    body: gtk::Box,
    span: Cell<HistorySpan>,
    /// A new round (another span, "Load again", the page gone) ends the loading of the one before.
    round: Cell<u64>,
    catalogue: RefCell<Option<Catalogue>>,
    cache: RefCell<HashMap<(String, HistorySpan), HistoryData>>,
}

fn clear(b: &gtk::Box) {
    super::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

/// The same height whatever is inside, so the page doesn't jump while graphs arrive.
fn holder() -> gtk::Box {
    let b = parts::card();
    b.set_height_request(196);
    b.set_valign(gtk::Align::Start);
    b
}

fn centred(w: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_vexpand(true);
    b.append(w);
    b
}

fn show_data(card: &gtk::Box, g: &HistoryGraph, data: &HistoryData) {
    clear(card);
    if data.is_empty() {
        card.append(&centred(&widgets::text(t("Nothing recorded in this period"), &["muted"])));
        return;
    }
    let kind = g.kind;
    let series = g.lines.iter().zip(data.values.iter()).map(|(l, v)| Series { label: line_label(l.label).into(), values: v.clone() }).collect();
    card.append(&parts::line_chart(data.times.clone(), series, move |v| format_value(kind, v), (kind == HistoryKind::Cpu).then_some(100.0)));
}

/// Reads the graphs of this round that aren't known yet, one after the other.
fn load_graphs(p: &Rc<Page>, cards: Vec<(HistoryGraph, gtk::Box)>) {
    let (round, span) = (p.round.get(), p.span.get());
    let p = p.clone();
    rt::spawn_local(async move {
        for (g, card) in cards {
            if p.round.get() != round || card.root().is_none() {
                return;
            }
            if p.cache.borrow().contains_key(&(g.id(), span)) {
                continue;
            }
            let Some(client) = session::client() else { return };
            let g2 = g.clone();
            let res = rt::run(async move { client.history(&g2, span).await.map_err(anyhow::Error::new) }).await;
            if p.round.get() != round {
                return;
            }
            match res {
                Ok(data) => {
                    show_data(&card, &g, &data);
                    p.cache.borrow_mut().insert((g.id(), span), data);
                }
                Err(_) => {
                    clear(&card);
                    let b = centred(&widgets::text(t("Couldn’t read this graph"), &["muted"]));
                    let (p2, g2, card2) = (p.clone(), g.clone(), card.clone());
                    let retry = gtk::Button::builder().label(t("Retry")).css_classes(["flat"]).halign(gtk::Align::Center).build();
                    retry.connect_clicked(move |_| {
                        clear(&card2);
                        card2.append(&centred(&widgets::loading()));
                        load_graphs(&p2, vec![(g2.clone(), card2.clone())]);
                    });
                    b.append(&retry);
                    card.append(&b);
                }
            }
        }
    });
}

fn render(p: &Rc<Page>) {
    clear(&p.body);
    p.round.set(p.round.get() + 1);
    let cat = p.catalogue.borrow().clone();
    let Some(cat) = cat else {
        p.body.append(&widgets::loading());
        return;
    };
    if !cat.has_rrdtool {
        p.body.append(&widgets::empty("application-x-addon-symbolic", t("rrdtool isn’t installed"), Some(t("WrtCtrl reads the history with rrdtool, which comes with luci-app-statistics. Install that package on the router, then look here again."))));
        return;
    }
    if cat.graphs.is_empty() {
        p.body.append(&widgets::empty("wrtctrl-chart-symbolic", t("No history yet"), Some(t("collectd hasn’t stored anything WrtCtrl can draw. Graphs appear a few minutes after luci-app-statistics is set up: processor, load, memory, interfaces, temperature, connections and ping."))));
        return;
    }
    let span = p.span.get();
    {
        let p2 = p.clone();
        p.body.append(&widgets::chips(HistorySpan::ALL.iter().map(|s| (*s, span_label(*s).to_string())).collect(), Some(span), move |s| {
            if p2.span.get() != s {
                p2.span.set(s);
                // After the click has been handled: this row of chips is rebuilt.
                let p3 = p2.clone();
                gtk::glib::idle_add_local_once(move || render(&p3));
            }
        }));
    }
    let mut todo = vec![];
    for g in &cat.graphs {
        let title = widgets::label(&graph_title(g));
        title.add_css_class("group-title");
        p.body.append(&title);
        let card = holder();
        match p.cache.borrow().get(&(g.id(), span)) {
            Some(d) => show_data(&card, g, d),
            None => {
                card.append(&centred(&widgets::loading()));
                todo.push((g.clone(), card.clone()));
            }
        }
        p.body.append(&card);
    }
    p.body.append(&parts::note(t("Averages the router recorded itself (collectd). Touch a graph to read a value. Nothing is loaded again until you ask.")));
    load_graphs(p, todo);
}

fn load_catalogue(p: &Rc<Page>, hostname: String) {
    p.catalogue.replace(None);
    p.cache.borrow_mut().clear();
    render(p);
    let round = p.round.get();
    let p = p.clone();
    rt::spawn_local(async move {
        let Some(client) = session::client() else { return };
        let h = hostname.clone();
        let res = rt::run(async move { client.history_catalogue(&h).await.map_err(anyhow::Error::new) }).await;
        if p.round.get() != round || p.body.root().is_none() {
            return;
        }
        match res {
            Ok(c) => {
                p.catalogue.replace(Some(c));
                render(&p);
            }
            Err(e) => {
                clear(&p.body);
                let p2 = p.clone();
                p.body.append(&parts::error_card(&crate::ui::util::humanize(&e), move || load_catalogue(&p2, hostname.clone())));
            }
        }
    });
}

pub fn open(win: &Window, hostname: String) {
    let (page, header, body) = parts::screen(t("History"));
    let acl = session::acl();
    // rpcd lets a login run a command when its permission file names the program or the whole line.
    if !(acl.can_exec(RRDTOOL) || acl.can_exec(RRDTOOL_FETCH_EXAMPLE)) {
        body.append(&widgets::empty("wrtctrl-chart-symbolic", t("History"), Some(t("The router doesn’t let this login read its history yet. Copy the permission file from the README to the router again and restart rpcd; signing in as root needs it too."))));
        win.push(&page);
        return;
    }
    let p = Rc::new(Page { win: win.clone(), body, span: Cell::new(HistorySpan::Day), round: Cell::new(0), catalogue: RefCell::new(None), cache: RefCell::new(HashMap::new()) });
    {
        let (p2, h) = (p.clone(), hostname.clone());
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Load again"), move |_| load_catalogue(&p2, h.clone())));
    }
    {
        // The page is gone: whatever is still loading stops.
        let p2 = p.clone();
        page.connect_hidden(move |_| {
            if p2.body.root().is_none() {
                p2.round.set(p2.round.get() + 1);
            }
        });
    }
    let _ = &p.win;
    load_catalogue(&p, hostname);
    win.push(&page);
}
