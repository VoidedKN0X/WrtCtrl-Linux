// SPDX-License-Identifier: GPL-3.0-only
//! The Overview tab (OverviewScreen.kt, OverviewData.kt): the router's name, version and uptime, the live
//! WAN throughput as a ring and a graph, CPU, memory and storage, what needs a look, the WAN, the Wi-Fi
//! radios, the router's details, and the way to Clients and Network. Refreshed every 2 seconds while on
//! screen; storage, radios and unsaved changes are read every 15 seconds.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use crate::api::calls::{storage, wan, wan6, CpuTimes, Mount, NetInterface, SystemInfo, WifiRadio};
use crate::api::{RouterError, Ubus};
use crate::data::{prefs, session};
use crate::fmt;
use crate::i18n::{f, t};
use crate::ui::parts::{self, Feed, Series};
use crate::ui::widgets::{self, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

const POLL_S: u32 = 2;
const MAX_POINTS: usize = 90;
const SLOW_MS: i64 = 15_000;

/// Everything the Overview shows, from one refresh. Parts the login may not read are None or empty.
struct Snapshot {
    info: Option<SystemInfo>,
    storage: Option<Mount>,
    cpu: Option<f64>,
    temperature: Option<f64>,
    interfaces: Vec<NetInterface>,
    radios: Vec<WifiRadio>,
    pending_changes: usize,
    rates: Vec<RatePoint>,
}

/// One throughput sample: down and up in bits per second.
#[derive(Clone, Copy)]
struct RatePoint {
    time: i64,
    down: f64,
    up: f64,
}

/// The live WAN graph and CPU counters per router, kept while the app runs (LiveStats).
#[derive(Default)]
struct Live {
    last_rx: i64,
    last_tx: i64,
    last_at: i64,
    last_device: String,
    cpu: Option<CpuTimes>,
    points: VecDeque<RatePoint>,
}

/// The slowly changing parts (OverviewSlow), with when they were read.
#[derive(Default, Clone)]
struct Slow {
    mounts: Option<(Vec<Mount>, i64)>,
    radios: Option<(Vec<WifiRadio>, i64)>,
    changes: Option<(usize, i64)>,
}

static LIVE: Mutex<Option<HashMap<String, Live>>> = Mutex::new(None);

fn with_live<R>(id: &str, f: impl FnOnce(&mut Live) -> R) -> R {
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new).entry(id.to_string()).or_default())
}

fn fresh<T: Clone>(e: &Option<(T, i64)>) -> Option<T> {
    e.as_ref().filter(|(_, at)| fmt::now_ms() - at < SLOW_MS).map(|(v, _)| v.clone())
}

async fn load(client: Ubus, slow: Arc<Mutex<Slow>>) -> Result<Snapshot, RouterError> {
    let id = client.router().id.clone();
    let can = |o: &str, m: &str| client.may(o, m);
    let cached = slow.lock().map(|s| s.clone()).unwrap_or_default();
    let info_f = async { if can("system", "info") { Some(client.system_info().await) } else { None } };
    let mounts_f = async {
        if !can("luci", "getMountPoints") {
            return vec![];
        }
        if let Some(m) = fresh(&cached.mounts) {
            return m;
        }
        match client.mount_points().await {
            Ok(m) => {
                if let Ok(mut s) = slow.lock() {
                    s.mounts = Some((m.clone(), fmt::now_ms()));
                }
                m
            }
            Err(_) => vec![],
        }
    };
    let cpu_f = client.cpu_times();
    let temp_f = client.temperature();
    let ifaces_f = async { if can("network.interface", "dump") { Some(client.interfaces().await) } else { None } };
    let radios_f = async {
        if !can("luci-rpc", "getWirelessDevices") {
            return vec![];
        }
        if let Some(r) = fresh(&cached.radios) {
            return r;
        }
        match client.wireless().await {
            Ok(r) => {
                if let Ok(mut s) = slow.lock() {
                    s.radios = Some((r.clone(), fmt::now_ms()));
                }
                r
            }
            Err(_) => vec![],
        }
    };
    let changes_f = async {
        if !can("uci", "changes") {
            return 0;
        }
        if let Some(c) = fresh(&cached.changes) {
            return c;
        }
        match client.uci_changes().await {
            Ok(c) => {
                let n = c.iter().map(|(_, n)| n).sum();
                if let Ok(mut s) = slow.lock() {
                    s.changes = Some((n, fmt::now_ms()));
                }
                n
            }
            Err(_) => 0,
        }
    };
    let (info, mounts, cpu_now, temperature, ifaces, radios, pending_changes) = futures_util::join!(info_f, mounts_f, cpu_f, temp_f, ifaces_f, radios_f, changes_f);
    let info = info.transpose()?;
    let interfaces = ifaces.transpose()?.unwrap_or_default();
    let cpu = with_live(&id, |l| {
        let f = crate::api::calls::cpu_fraction(l.cpu, cpu_now);
        if cpu_now.is_some() {
            l.cpu = cpu_now;
        }
        f
    });
    let mut rates: Vec<RatePoint> = with_live(&id, |l| l.points.iter().copied().collect());
    if let Some(w) = wan(&interfaces) {
        if can("network.device", "status") {
            let device = w.stats_device();
            if !device.is_empty() {
                if let Ok(st) = client.device_stats(&device).await {
                    let now = fmt::now_ms();
                    rates = with_live(&id, |l| {
                        if l.last_device != device {
                            l.points.clear();
                            l.last_rx = -1;
                        }
                        if l.last_rx >= 0 && now > l.last_at && st.rx_bytes >= l.last_rx && st.tx_bytes >= l.last_tx {
                            let secs = (now - l.last_at) as f64 / 1000.0;
                            l.points.push_back(RatePoint { time: now / 1000, down: (st.rx_bytes - l.last_rx) as f64 * 8.0 / secs, up: (st.tx_bytes - l.last_tx) as f64 * 8.0 / secs });
                            while l.points.len() > MAX_POINTS {
                                l.points.pop_front();
                            }
                        }
                        l.last_rx = st.rx_bytes;
                        l.last_tx = st.tx_bytes;
                        l.last_at = now;
                        l.last_device = device.clone();
                        l.points.iter().copied().collect()
                    });
                }
            }
        }
    }
    Ok(Snapshot { info, storage: storage(&mounts), cpu, temperature, interfaces, radios, pending_changes, rates })
}

/// Something on the Overview that needs a look.
enum Attention {
    WanDown,
    RadioOff(String, String),
    LowMemory(f64),
    StorageFull(f64),
    Updates(usize),
    PendingChanges(usize),
}

fn attention(s: &Snapshot, mem_warn: u32, storage_warn: u32, updates: Option<usize>) -> Vec<Attention> {
    let mut out = vec![];
    if wan(&s.interfaces).is_some_and(|w| !w.up) {
        out.push(Attention::WanDown);
    }
    for r in s.radios.iter().filter(|r| r.disabled || !r.up) {
        out.push(Attention::RadioOff(r.name.clone(), fmt::band(&r.band)));
    }
    if let Some(i) = &s.info {
        if i.mem_fraction() * 100.0 >= mem_warn as f64 {
            out.push(Attention::LowMemory(i.mem_fraction()));
        }
    }
    if let Some(m) = &s.storage {
        if m.fraction() * 100.0 >= storage_warn as f64 {
            out.push(Attention::StorageFull(m.fraction()));
        }
    }
    if let Some(n) = updates.filter(|n| *n > 0) {
        out.push(Attention::Updates(n));
    }
    if s.pending_changes > 0 {
        out.push(Attention::PendingChanges(s.pending_changes));
    }
    out
}

pub fn tab(win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    let head = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&head);
    body.append(&parts::connection_banner(win));
    let slow = Arc::new(Mutex::new(Slow::default()));
    let feed = {
        let (win, slow2) = (win.clone(), slow.clone());
        Feed::new(
            POLL_S,
            move |client| load(client, slow2.clone()),
            move |b, snap| {
                UPTIME.with(|u| u.set(snap.info.as_ref().map(|i| i.uptime)));
                show(&win, b, &snap);
            },
        )
        .below_banner()
    };
    {
        let head = head.clone();
        feed.on_result(move |ok| {
            ONLINE.with(|o| o.set(ok));
            fill_header(&head);
        });
    }
    fill_header(&head);
    {
        let head = head.clone();
        session::watch_access(&head.clone(), move || fill_header(&head));
    }
    body.append(feed.widget());
    // The way to Clients and Network, with the device count every 15 seconds.
    let clients = Feed::new(
        15,
        |client| async move {
            let id = client.router().id.clone();
            let list = client.load_clients(&id, &HashMap::new()).await;
            Ok((list.iter().filter(|c| c.online()).count(), list.len()))
        },
        {
            let win = win.clone();
            move |b, (online, known)| summary_rows(&win, b, Some((online, known)))
        },
    )
    .below_banner();
    body.append(clients.widget());
    {
        let slow = slow.clone();
        let f2 = feed.clone();
        session::watch_active(&body, move || {
            if let Ok(mut s) = slow.lock() {
                *s = Slow::default();
            }
            f2.refresh();
        });
    }
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), {
        let (feed, clients, slow) = (feed.clone(), clients.clone(), slow.clone());
        move |_| {
            if let Ok(mut s) = slow.lock() {
                *s = Slow::default();
            }
            session::refresh_access(true);
            feed.refresh();
            clients.refresh();
        }
    });
    _header.pack_end(&refresh);
    outer.append(&widgets::scroll(&body));
    outer.upcast()
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

thread_local! {
    static UPTIME: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
    static ONLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// "ROUTER · ONLINE", the hostname, and "openwrt 24.10.2 · up 3d 4h".
fn fill_header(head: &gtk::Box) {
    let uptime = UPTIME.with(|u| u.get());
    clear(head);
    let router = session::active();
    let access = session::access();
    let online = ONLINE.with(|o| o.get()) && access.error.is_none();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.set_margin_start(20);
    b.set_margin_end(20);
    b.set_margin_top(8);
    b.set_margin_bottom(8);
    let state = if online { t("Online") } else { t("Offline") };
    let label = widgets::label(&f("Router · {a0}", &[("a0", &state)]));
    if !online {
        label.add_css_class("error-text");
    }
    b.append(&label);
    let name = access.board.as_ref().map(|b| b.hostname.clone()).filter(|h| !h.is_empty()).or_else(|| router.as_ref().map(|r| r.display_name())).unwrap_or_default();
    b.append(&gtk::Label::builder().label(&name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ov-display"]).build());
    let version = access.board.as_ref().map(|b| b.version.clone()).filter(|v| !v.is_empty()).or_else(|| router.as_ref().map(|r| r.open_wrt_version.clone())).unwrap_or_default();
    let mut parts: Vec<String> = vec![];
    if !version.is_empty() {
        parts.push(f("OpenWrt {a0}", &[("a0", &version)]));
    }
    if let Some(u) = uptime {
        parts.push(f("up {a0}", &[("a0", &fmt::uptime(u))]));
    }
    let line = parts.join(" · ");
    let line = if crate::i18n::language() == "de" { line } else { line.to_lowercase() };
    b.append(&gtk::Label::builder().label(&line).xalign(0.0).css_classes(["mono", "muted"]).build());
    head.append(&b);
}

fn show(win: &Window, body: &gtk::Box, s: &Snapshot) {
    let p = prefs::load();
    let w = wan(&s.interfaces);
    body.append(&throughput(&s.rates, w));
    body.append(&stat_cards(s, p.mem_warn_percent, p.overlay_warn_percent));
    let id = session::active().map(|r| r.id).unwrap_or_default();
    body.append(&attention_card(win, &attention(s, p.mem_warn_percent, p.overlay_warn_percent, crate::notify::update_count(&id))));
    body.append(&wan_card(win, w, wan6(&s.interfaces)));
    if !s.radios.is_empty() {
        body.append(&radios_card(win, &s.radios));
    }
    body.append(&router_card(s));
}

/// The WAN download speed in a ring, lit for its share of the fastest moment shown, and the graph.
fn throughput(points: &[RatePoint], w: Option<&NetInterface>) -> gtk::Box {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 10);
    col.set_margin_start(20);
    col.set_margin_end(20);
    col.set_margin_top(6);
    col.set_margin_bottom(6);
    let last = points.last().copied();
    let peak = points.iter().map(|p| p.down).fold(0.0, f64::max);
    let fraction = match last {
        Some(l) if peak > 0.0 => l.down / peak,
        _ => 0.0,
    };
    // PulseRingHero: the download speed big inside one glowing ring, "Up …" and the interface under it.
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 0);
    hero.add_css_class("ring-hero");
    let down = last.map(|l| fmt::rate(l.down)).unwrap_or_else(|| "—".into());
    let (value, unit) = down.rsplit_once(' ').map(|(v, u)| (v.to_string(), u.to_string())).unwrap_or((down.clone(), String::new()));
    let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inside.set_halign(gtk::Align::Center);
    inside.set_valign(gtk::Align::Center);
    let vrow = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    vrow.set_halign(gtk::Align::Center);
    let big = gtk::Label::builder().label(&value).css_classes(["ring-number"]).build();
    // The number shrinks to fit inside the ring when it is long (TextAutoSize, 26 to 56 in steps of 2):
    // about 164 wide inside the stroke, less what the unit takes.
    let unit_w = if unit.is_empty() { 0.0 } else { unit.chars().count() as f64 * 14.5 + 6.0 };
    let fit = (164.0 - unit_w) / (value.chars().count().max(1) as f64 * 0.55);
    let size = ((fit / 2.0).floor() * 2.0).clamp(26.0, 56.0);
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrSize::new_size_absolute((size * gtk::pango::SCALE as f64) as i32));
    big.set_attributes(Some(&attrs));
    vrow.append(&big);
    if !unit.is_empty() {
        vrow.append(&gtk::Label::builder().label(format!(" {unit}")).valign(gtk::Align::End).css_classes(["ring-unit"]).build());
    }
    inside.append(&vrow);
    inside.append(&gtk::Label::builder().label(t("rate|Down")).justify(gtk::Justification::Center).wrap(true).max_width_chars(14).css_classes(["ring-label"]).build());
    let o = gtk::Overlay::new();
    o.set_child(Some(&ring(fraction)));
    o.add_overlay(&inside);
    o.set_halign(gtk::Align::Center);
    hero.append(&o);
    let up = last.map(|l| fmt::rate(l.up)).unwrap_or_else(|| "—".into());
    hero.append(&gtk::Label::builder().label(format!("{} {}", t("rate|Up"), up)).justify(gtk::Justification::Center).wrap(true).css_classes(["ring-line"]).build());
    let sub = [Some(t("WAN throughput").to_string()), w.map(|w| w.stats_device()).filter(|d| !d.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(", ");
    hero.append(&gtk::Label::builder().label(&sub).justify(gtk::Justification::Center).wrap(true).css_classes(["muted"]).build());
    col.append(&hero);
    if points.len() >= 2 {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("ctrl-card");
        card.append(&parts::line_chart(
            points.iter().map(|p| p.time).collect(),
            vec![Series { label: t("rate|Down").into(), values: points.iter().map(|p| Some(p.down)).collect() }, Series { label: t("rate|Up").into(), values: points.iter().map(|p| Some(p.up)).collect() }],
            fmt::rate,
            None,
        ));
        col.append(&card);
    }
    col
}

thread_local! {
    /// What the ring showed last, so a new reading moves on from there instead of filling up again.
    static RING_SHOWN: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// CtrlHeroRing: one ring showing [fraction] in the accent, a sweep from the accent to a lighter tint
/// and back, over soft wide strokes for a glow. 236 by 236 with an 18 wide stroke, moving to a new
/// value over 0.9 s.
fn ring(fraction: f64) -> gtk::Widget {
    const SIZE: i32 = 236;
    const STROKE: f64 = 18.0;
    let area = gtk::DrawingArea::builder().content_width(SIZE).content_height(SIZE).halign(gtk::Align::Center).build();
    let from = RING_SHOWN.with(|r| r.get());
    let target = fraction.clamp(0.0, 1.0);
    RING_SHOWN.with(|r| r.set(target));
    let shown = std::rc::Rc::new(std::cell::Cell::new(from));
    let sh = shown.clone();
    let sg = shown.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let pal = crate::theme::palette();
        let size = w.min(h) as f64;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = size / 2.0 - (STROKE / 2.0 + 8.0);
        let set = |c: crate::theme::Rgb, a: f64| cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, a);
        set(pal.ring_track, 1.0);
        cr.set_line_width(STROKE);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let sweep = sh.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let start = -std::f64::consts::FRAC_PI_2;
        let light = pal.accent.lerp(crate::theme::Rgb(1.0, 1.0, 1.0), 0.45);
        // Drawn in short pieces so the colour runs along the ring: accent, lighter halfway round, accent.
        cr.set_line_width(STROKE);
        let n = ((sweep / std::f64::consts::TAU) * 120.0).ceil().max(1.0) as usize;
        for i in 0..n {
            let a0 = start + sweep * i as f64 / n as f64;
            let a1 = start + sweep * (i + 1) as f64 / n as f64;
            let pos = ((a0 + a1) / 2.0 - start) / std::f64::consts::TAU;
            let f = 1.0 - (pos * 2.0 - 1.0).abs();
            set(pal.accent.lerp(light, f as f32), 1.0);
            cr.set_line_cap(if i > 0 && i + 1 < n { gtk::cairo::LineCap::Butt } else { gtk::cairo::LineCap::Round });
            cr.arc(cx, cy, r, a0, a1 + 0.002);
            let _ = cr.stroke();
        }
    });
    // Moves like the Android ring (tween 900 ms); a reading that didn't change (the overview is built
    // again every 2 seconds) draws once instead of 0.9 s of frames.
    if (target - from).abs() > f64::EPSILON {
        let a2 = area.clone();
        let begin = std::time::Instant::now();
        area.add_tick_callback(move |_, _| {
            let p = (begin.elapsed().as_secs_f64() / 0.9).min(1.0);
            let eased = 1.0 - (1.0 - p).powi(3);
            shown.set(from + (target - from) * eased);
            a2.queue_draw();
            if p >= 1.0 { gtk::glib::ControlFlow::Break } else { gtk::glib::ControlFlow::Continue }
        });
    }
    // The glow (CtrlHeroRing): the lit arc at 55% (35% in light mode) under the ring, blurred 14 like
    // Compose's blur(14.dp) (glow.rs).
    let glow = crate::ui::glow::Glow::new(&crate::ui::flat::Flat::new(&area), 14.0, move |cr, w, h| {
        let sweep = sg.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let pal = crate::theme::palette();
        let c = pal.accent;
        let stroke = STROKE as f64;
        let r = w.min(h) as f64 / 2.0 - (stroke / 2.0 + 8.0);
        let start = -std::f64::consts::FRAC_PI_2;
        cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, if pal.dark { 0.55 } else { 0.35 });
        cr.set_line_width(stroke);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.arc(w as f64 / 2.0, h as f64 / 2.0, r, start, start + sweep);
        let _ = cr.stroke();
    });
    glow.upcast()
}

fn stat_card(label: &str, value: &str, detail: Option<String>, fraction: Option<f64>, warn: Option<u32>) -> gtk::Box {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 8);
    c.add_css_class("ctrl-card");
    c.set_hexpand(true);
    c.append(&widgets::label(label));
    // May shorten only when a large text size leaves too little room for three cards.
    let v = gtk::Label::builder().label(value).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["stat-value"]).build();
    if let Some(wp) = warn {
        match parts::usage_class(fraction, wp) {
            "error" => v.add_css_class("error-text"),
            "warning" => v.add_css_class("warning-text"),
            _ => {}
        }
    }
    c.append(&v);
    c.append(&parts::usage_bar(fraction, warn.unwrap_or(101)));
    if let Some(d) = detail {
        c.append(&gtk::Label::builder().label(&d).xalign(0.0).wrap(true).lines(2).css_classes(["mono", "muted", "caption"]).build());
    }
    c
}

fn stat_cards(s: &Snapshot, mem_warn: u32, storage_warn: u32) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.set_homogeneous(true);
    row.set_margin_start(20);
    row.set_margin_end(20);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    let pct = |f: f64| format!("{}%", fmt::percent(f));
    row.append(&stat_card(t("CPU"), &s.cpu.map(pct).unwrap_or_else(|| "—".into()), s.info.as_ref().filter(|i| !i.load.is_empty()).map(|i| i.load.iter().map(|l| fmt::two(*l)).collect::<Vec<_>>().join(" ")), s.cpu, None));
    row.append(&stat_card(
        t("Memory"),
        &s.info.as_ref().map(|i| pct(i.mem_fraction())).unwrap_or_else(|| "—".into()),
        s.info.as_ref().map(|i| format!("{} / {}", fmt::bytes(i.mem_used()), fmt::bytes(i.mem_total))),
        s.info.as_ref().map(|i| i.mem_fraction()),
        Some(mem_warn),
    ));
    row.append(&stat_card(
        t("Storage"),
        &s.storage.as_ref().map(|m| pct(m.fraction())).unwrap_or_else(|| "—".into()),
        s.storage.as_ref().map(|m| format!("{} / {}", fmt::bytes(m.used()), fmt::bytes(m.size))),
        s.storage.as_ref().map(|m| m.fraction()),
        Some(storage_warn),
    ));
    row
}

fn attention_card(win: &Window, items: &[Attention]) -> gtk::Box {
    let c = parts::card();
    c.append(&widgets::label(t("Needs a look")));
    if items.is_empty() {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let i = gtk::Image::from_icon_name("object-select-symbolic");
        i.add_css_class("ok-text");
        r.append(&i);
        r.append(&gtk::Label::builder().label(t("Nothing needs a look.")).xalign(0.0).wrap(true).build());
        c.append(&r);
    }
    for a in items {
        let (icon, text, critical, target) = match a {
            Attention::WanDown => ("network-offline-symbolic", t("The WAN is down: no internet connection.").to_string(), true, Some("interfaces")),
            Attention::RadioOff(name, band) => ("network-wireless-offline-symbolic", f("Wi-Fi radio {a0} ({a1}) is off.", &[("a0", name), ("a1", band)]), false, Some("wifi")),
            Attention::LowMemory(fr) => ("dialog-warning-symbolic", f("Memory is {a0}% used.", &[("a0", &fmt::percent(*fr))]), *fr > 0.95, None),
            Attention::StorageFull(fr) => ("drive-harddisk-symbolic", f("Storage (overlay) is {a0}% used.", &[("a0", &fmt::percent(*fr))]), *fr > 0.95, None),
            Attention::Updates(n) => ("software-update-available-symbolic", f("{a0} package updates are available.", &[("a0", n)]), false, Some("packages")),
            Attention::PendingChanges(n) => ("document-edit-symbolic", f("{a0} unapplied changes from an earlier change that didn’t finish.", &[("a0", n)]), false, None),
        };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let i = gtk::Image::from_icon_name(icon);
        i.add_css_class(if critical { "error-text" } else { "warning-text" });
        row.append(&i);
        row.append(&gtk::Label::builder().label(&text).xalign(0.0).wrap(true).hexpand(true).build());
        match target {
            Some(tg) => {
                let b = gtk::Button::builder().child(&row).css_classes(["flat"]).build();
                let w = win.clone();
                b.connect_clicked(move |_| crate::ui::open_target(&w, tg));
                c.append(&b);
            }
            None => c.append(&row),
        }
    }
    c
}

fn clickable(win: &Window, child: &gtk::Box, target: &'static str) -> gtk::Button {
    let b = gtk::Button::builder().child(child).css_classes(["flat", "ctrl-card", "card-margin"]).build();
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::open_target(&w, target));
    b
}

fn ipv6_summary(w: &NetInterface, w6: Option<&NetInterface>) -> String {
    let mut addr: Vec<String> = w6.map(|x| x.ipv6.iter().map(|a| a.to_string()).collect()).unwrap_or_default();
    addr.extend(w.ipv6.iter().map(|a| a.to_string()));
    let prefix: Vec<String> = w6.map(|x| x.ipv6_prefixes.iter().map(|a| a.to_string()).collect()).unwrap_or_default();
    match w6 {
        Some(x) if x.up && !addr.is_empty() => addr[0].clone(),
        Some(x) if x.up => t("up, no address yet").into(),
        Some(_) => t("down").into(),
        None if !addr.is_empty() => addr[0].clone(),
        None if !prefix.is_empty() => prefix[0].clone(),
        None => t("none").into(),
    }
}

fn wan_card(win: &Window, w: Option<&NetInterface>, w6: Option<&NetInterface>) -> gtk::Widget {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let l = widgets::label(t("WAN"));
    l.set_hexpand(true);
    head.append(&l);
    if let Some(w) = w {
        head.append(&gtk::Label::builder().label((if w.up { t("Up") } else { t("Down") }).to_uppercase()).css_classes(["status-text", if w.up { "accent-text" } else { "error-text" }]).build());
    }
    c.append(&head);
    let Some(w) = w else {
        c.append(&gtk::Label::builder().label(t("No WAN interface found.")).xalign(0.0).css_classes(["muted"]).build());
        c.add_css_class("ctrl-card");
        c.add_css_class("card-margin");
        return c.upcast();
    };
    c.append(&gtk::Label::builder().label(w.ipv4.first().map(|a| a.address.clone()).unwrap_or_else(|| "—".into())).xalign(0.0).css_classes(["ov-readout"]).selectable(true).build());
    let dash = |s: String| if s.is_empty() { "—".to_string() } else { s };
    let mut lines = vec![f("{a0} on {a1}", &[("a0", &dash(w.proto.clone())), ("a1", &dash(w.stats_device()))])];
    if w.up {
        lines.push(f("up {a0}", &[("a0", &fmt::uptime(w.uptime))]));
    }
    if let Some(g) = w.gateway() {
        lines.push(f("gateway {a0}", &[("a0", &g)]));
    }
    if !w.dns.is_empty() {
        lines.push(f("dns {a0}", &[("a0", &w.dns.join(", "))]));
    }
    lines.push(f("ipv6 {a0}", &[("a0", &ipv6_summary(w, w6))]));
    c.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "muted"]).build());
    if !w.errors.is_empty() {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let i = gtk::Image::from_icon_name("dialog-error-symbolic");
        i.add_css_class("error-text");
        r.append(&i);
        r.append(&gtk::Label::builder().label(w.errors.join(", ")).xalign(0.0).wrap(true).css_classes(["error-text", "caption"]).build());
        c.append(&r);
    }
    clickable(win, &c, "interfaces").upcast()
}

fn radios_card(win: &Window, radios: &[WifiRadio]) -> gtk::Button {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 10);
    c.append(&widgets::label(t("Wi-Fi radios")));
    for r in radios {
        let on = r.up && !r.disabled;
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let band = fmt::band(&r.band);
        col.append(&gtk::Label::builder().label(if band.is_empty() { r.name.clone() } else { band }).xalign(0.0).css_classes(["heading"]).build());
        let mut d = vec![];
        if !r.channel.is_empty() {
            d.push(f("ch {a0}", &[("a0", &r.channel)]));
        }
        if !r.htmode.is_empty() {
            d.push(r.htmode.clone());
        }
        if !r.txpower.is_empty() {
            d.push(f("{a0} dBm", &[("a0", &r.txpower)]));
        }
        d.push(f("{a0} networks", &[("a0", &r.ifaces.iter().filter(|i| !i.disabled).count())]));
        col.append(&gtk::Label::builder().label(d.join(" · ")).xalign(0.0).wrap(true).css_classes(["mono", "muted", "caption"]).build());
        row.append(&col);
        row.append(&gtk::Label::builder().label((if on { t("On") } else { t("Off") }).to_uppercase()).valign(gtk::Align::Center).css_classes(["status-text", if on { "accent-text" } else { "muted" }]).build());
        c.append(&row);
    }
    clickable(win, &c, "wifi")
}

fn router_card(s: &Snapshot) -> gtk::Box {
    let access = session::access();
    let router = session::active();
    let c = parts::card();
    c.append(&widgets::label(t("Router")));
    let board = access.board.clone().unwrap_or_default();
    let model = if board.model.is_empty() { router.map(|r| r.model).unwrap_or_default() } else { board.model.clone() };
    let mut lines = vec![];
    if !model.is_empty() {
        lines.push(model);
    }
    if !board.target.is_empty() {
        lines.push(f("target {a0}", &[("a0", &board.target)]));
    }
    if !board.kernel.is_empty() {
        lines.push(f("kernel {a0}", &[("a0", &board.kernel)]));
    }
    if let Some(i) = s.info.as_ref().filter(|i| i.load.len() >= 3) {
        lines.push(f("load {a0}", &[("a0", &i.load.iter().map(|l| fmt::two(*l)).collect::<Vec<_>>().join("  "))]));
    }
    if let Some(tc) = s.temperature {
        lines.push(f("temperature {a0} °C", &[("a0", &format!("{tc:.0}"))]));
    }
    if let Some(i) = s.info.as_ref().filter(|i| i.swap_total > 0) {
        lines.push(f("swap {a0} / {a1}", &[("a0", &fmt::bytes(i.swap_total - i.swap_free)), ("a1", &fmt::bytes(i.swap_total))]));
    }
    c.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).css_classes(["mono", "muted"]).selectable(true).build());
    c
}

fn summary_rows(win: &Window, b: &gtk::Box, clients: Option<(usize, usize)>) {
    let row = |title: &str, value: String, target: &'static str| {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        r.append(&gtk::Label::builder().label(title).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
        r.append(&gtk::Label::builder().label(value.to_uppercase()).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["status-text", "muted"]).build());
        r.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        let btn = gtk::Button::builder().child(&r).css_classes(["flat", "ov-guests-button"]).build();
        let w = win.clone();
        btn.connect_clicked(move |_| w.select_tab(target));
        btn
    };
    let value = match clients {
        Some((online, known)) => f("{a0} online · {a1} known", &[("a0", &online), ("a1", &known)]),
        None => "…".into(),
    };
    b.append(&row(t("Clients"), value, "clients"));
    b.append(&row(t("Network"), t("Wi-Fi, DHCP, forwards").into(), "network"));
}
