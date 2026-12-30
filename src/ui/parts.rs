// SPDX-License-Identifier: GPL-3.0-only
//! WrtCtrl's own building blocks (Confirm.kt, Health.kt, Errors.kt, Polling.kt, LineChart.kt,
//! Sparkline.kt, ClientBandwidth.kt): the typed confirmation for dangerous actions, usage bars, the
//! connection banner, polling while a screen is on screen, and the charts.

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::RouterError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

// ---------------------------------------------------------------- confirmations

/// Confirmation for the most dangerous actions (TypedConfirmDialog): the button only works once
/// `expected` (a guest ID or node name) has been typed exactly. `extra` adds options (check boxes);
/// `on` gets their states.
pub fn typed_confirm(win: &Window, title: &str, body: &str, expected: &str, confirm_label: &str, extra: Vec<(String, bool)>, on: impl Fn(Vec<bool>) + 'static) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let checks: Vec<gtk::CheckButton> = extra.iter().map(|(l, v)| gtk::CheckButton::builder().label(l).active(*v).build()).collect();
    for c in &checks {
        if let Some(l) = c.last_child().and_downcast::<gtk::Label>() {
            l.set_wrap(true);
        }
        b.append(c);
    }
    // (Above the field: its own title ends in "…" with large text, just where what to type stands.)
    let what = f("Type {a0} to confirm", &[("a0", &expected)]);
    b.append(&crate::ui::widgets::text(&what, &[]));
    let entry = adw::EntryRow::new();
    entry.upcast_ref::<gtk::Widget>().update_property(&[gtk::accessible::Property::Label(&what)]);
    if expected.chars().all(|c| c.is_ascii_digit()) {
        entry.set_input_purpose(gtk::InputPurpose::Digits);
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&entry);
    b.append(&list);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_response_enabled("ok", false);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let (d2, exp) = (d.clone(), expected.to_string());
    entry.connect_changed(move |e| {
        let typed = e.text().trim().to_string();
        d2.set_response_enabled("ok", typed == exp);
        if !typed.is_empty() && typed != exp { e.add_css_class("error") } else { e.remove_css_class("error") }
    });
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(checks.iter().map(|c| c.is_active()).collect());
        }
    });
    d.present(Some(win.widget()));
    entry.grab_focus();
}

// ---------------------------------------------------------------- health

/// CSS class for a usage level: normal below `warn_at`, warning from there, critical from 95 % (or
/// 10 points above `warn_at` when that's lower).
pub fn usage_class(fraction: Option<f64>, warn_at: u32) -> &'static str {
    let Some(fr) = fraction else { return "" };
    let pct = fr * 100.0;
    let critical = (warn_at + 10).min(95) as f64;
    if pct >= critical {
        "error"
    } else if pct >= warn_at as f64 {
        "warning"
    } else {
        ""
    }
}

/// A Signal usage bar (6px, round ends). None draws an empty track (unknown).
pub fn usage_bar(fraction: Option<f64>, warn_at: u32) -> gtk::ProgressBar {
    let p = gtk::ProgressBar::builder().fraction(fraction.unwrap_or(0.0).clamp(0.0, 1.0)).css_classes(["ctrl-progress"]).valign(gtk::Align::Center).hexpand(true).build();
    let c = usage_class(fraction, warn_at);
    if !c.is_empty() {
        p.add_css_class(c);
    }
    p
}

// ---------------------------------------------------------------- banners

/// Shown on the tabs when the active router can't be used right now (ErrorCard): unreachable, a changed
/// certificate, or a login that stopped working. Offers the one action that fixes it.
pub fn connection_banner(win: &Window) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win) = (holder.clone(), win.clone());
        move || {
            super::widgets::let_go(&holder);
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
            }
            let (Some(router), Some(error)) = (session::active(), session::access().error) else { return };
            if matches!(error, RouterError::Locked) {
                return;
            }
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.add_css_class("banner");
            b.add_css_class("error");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let icon = gtk::Image::from_icon_name("network-offline-symbolic");
            icon.set_valign(gtk::Align::Start);
            row.append(&icon);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
            texts.append(&gtk::Label::builder().label(t("Connection problem")).wrap(true).xalign(0.0).css_classes(["heading"]).build());
            texts.append(&gtk::Label::builder().label(crate::ui::util::error_message(&error, &router.host())).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).build());
            texts.set_hexpand(true);
            row.append(&texts);
            b.append(&row);
            let needs_setup = matches!(error, RouterError::PinMismatch | RouterError::Unauthorized | RouterError::LoginGone | RouterError::UntrustedCertificate);
            let cert = matches!(error, RouterError::PinMismatch | RouterError::UntrustedCertificate);
            let label = if needs_setup { if cert { t("Check again") } else { t("Sign in again") } } else { t("Retry") };
            let btn = gtk::Button::builder().label(label).css_classes(["flat"]).halign(gtk::Align::End).build();
            let (w, id) = (win.clone(), router.id.clone());
            btn.connect_clicked(move |_| {
                if needs_setup {
                    crate::ui::setup::open_edit(&w, &id);
                } else {
                    // (Perhaps only the keyring is silent: it may show its password question again.)
                    crate::data::guard::ask_again();
                    session::refresh_access(true);
                }
            });
            b.append(&btn);
            holder.append(&b);
        }
    };
    fill();
    let f2 = fill.clone();
    session::watch_access(&holder, move || f2());
    holder
}

// ---------------------------------------------------------------- polling

/// Runs `refresh` right away and then every `interval_s` while `owner` is on screen and the window is
/// active (PollWhileVisible). After a failed refresh (`refresh` resolves to false) the interval doubles
/// up to `max_s`, so an unreachable router isn't hammered. Stops for good when `owner` is gone.
pub fn poll<F, Fut>(owner: &impl IsA<gtk::Widget>, interval_s: u32, max_s: u32, refresh: F)
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = bool> + 'static,
{
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    let refresh = Rc::new(refresh);
    rt::spawn_local(async move {
        let mut wait = interval_s;
        let mut first = true;
        loop {
            let Some(w) = weak.upgrade() else { return };
            let visible = w.is_mapped() && w.root().and_downcast::<gtk::Window>().is_some_and(|win| win.is_active() || first);
            drop(w);
            if visible {
                first = false;
                let ok = refresh().await;
                wait = if ok { interval_s } else { (wait * 2).min(max_s) };
                glib::timeout_future_seconds(wait).await;
            } else {
                // Off screen or in the background: no timer, wait until it's shown again (or gone).
                until_shown(&weak).await;
            }
        }
    });
}

/// Waits until `w` is mapped or its window becomes active (or `w` goes): no wake-ups meanwhile.
pub async fn until_shown(w: &glib::WeakRef<gtk::Widget>) {
    let Some(widget) = w.upgrade() else { return };
    let (tx, rx) = async_channel::bounded::<()>(1);
    let t = tx.clone();
    let on_map = widget.connect_map(move |_| {
        let _ = t.try_send(());
    });
    let win = widget.root().and_downcast::<gtk::Window>();
    let on_active = win.as_ref().map(|win| {
        let t = tx.clone();
        win.connect_is_active_notify(move |_| {
            let _ = t.try_send(());
        })
    });
    drop(tx);
    drop(widget);
    // Ends when shown, or when the widget is gone with its handler (no sender left).
    let _ = rx.recv().await;
    if let Some(widget) = w.upgrade() {
        widget.disconnect(on_map);
    }
    if let (Some(win), Some(h)) = (win, on_active) {
        win.disconnect(h);
    }
}

// ---------------------------------------------------------------- charts

#[derive(Clone, Debug)]
pub struct Series {
    pub label: String,
    pub values: Vec<Option<f64>>,
}

fn series_color(i: usize) -> gtk::gdk::RGBA {
    if i == 0 { crate::theme::accent_text() } else { crate::theme::text() }
}

fn set(cr: &gtk::cairo::Context, c: &gtk::gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64 * alpha);
}

fn key_swatch(i: usize) -> gtk::DrawingArea {
    let d = gtk::DrawingArea::builder().content_width(12).content_height(3).valign(gtk::Align::Center).build();
    d.set_draw_func(move |_, cr, w, h| {
        set(cr, &series_color(i), 1.0);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        let _ = cr.fill();
    });
    d
}

/// A line chart (LineChart): thin lines, a recessive grid, a legend with each series'
/// latest value, and a crosshair with the values at that time while you touch or drag across it.
/// Gaps (None) break the line. `y_max` fixes the top; otherwise the highest value.
pub fn line_chart(times: Vec<i64>, series: Vec<Series>, format: impl Fn(f64) -> String + 'static, y_max: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let top = y_max.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let top = if top <= 0.0 { 1.0 } else { top };
    let n = times.len();
    let touch: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let format = Rc::new(format);
    let legend = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(16).row_spacing(4).max_children_per_line(4).build();
    let values: Vec<gtk::Label> = series
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            if series.len() > 1 {
                b.append(&key_swatch(i));
            }
            b.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).build());
            let v = gtk::Label::builder().css_classes(["caption-heading", "numeric"]).build();
            b.append(&v);
            legend.append(&b);
            v
        })
        .collect();
    root.append(&legend);
    let area = gtk::DrawingArea::builder().content_height(140).hexpand(true).build();
    root.append(&area);
    let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let left = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["caption", "muted"]).build();
    let right = gtk::Label::builder().xalign(1.0).css_classes(["caption", "muted"]).build();
    axis.append(&left);
    axis.append(&right);
    root.append(&axis);
    let span = if n >= 2 { times[n - 1] - times[0] } else { 0 };
    let label = move |t: i64| if span > 86_400 { crate::fmt::short_time(t) } else { crate::fmt::clock(t)[..5.min(crate::fmt::clock(t).len())].to_string() };
    let series = Rc::new(series);
    let update = {
        let (series, touch, format, times) = (series.clone(), touch.clone(), format.clone(), times.clone());
        move || {
            let idx = touch.get();
            for (i, s) in series.iter().enumerate() {
                let v = match idx {
                    Some(k) => s.values.get(k).cloned().flatten(),
                    None => s.values.iter().rev().flatten().next().cloned(),
                };
                values[i].set_label(&v.map(|v| format(v)).unwrap_or_else(|| "—".into()));
            }
            match idx {
                Some(k) => {
                    left.set_label(&times.get(k).map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&format(top));
                }
                None => {
                    left.set_label(&times.first().map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&times.last().map(|t| label(*t)).unwrap_or_default());
                }
            }
        }
    };
    update();
    {
        let (series, touch) = (series.clone(), touch.clone());
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            let grid = crate::theme::grid();
            cr.set_line_width(1.0);
            for (i, fr) in [0.0, 0.5, 1.0].iter().enumerate() {
                let y = (h - fr * h).clamp(0.5, h - 0.5);
                set(cr, &grid, 1.0);
                if i == 0 {
                    cr.set_dash(&[], 0.0);
                } else {
                    cr.set_dash(&[6.0, 6.0], 0.0);
                }
                cr.move_to(0.0, y);
                cr.line_to(w, y);
                let _ = cr.stroke();
            }
            cr.set_dash(&[], 0.0);
            if n < 2 {
                return;
            }
            let x_of = |i: usize| w * i as f64 / (n - 1) as f64;
            let y_of = |v: f64| h - (v / top).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
            for (si, s) in series.iter().enumerate() {
                let c = series_color(si);
                if series.len() == 1 {
                    // A soft area under a single series.
                    let mut started = false;
                    let mut first_x = 0.0;
                    let mut last_x = 0.0;
                    for (i, v) in s.values.iter().enumerate() {
                        if let Some(v) = v {
                            if !started {
                                cr.move_to(x_of(i), h);
                                first_x = x_of(i);
                                started = true;
                            }
                            cr.line_to(x_of(i), y_of(*v));
                            last_x = x_of(i);
                        }
                    }
                    if started {
                        cr.line_to(last_x, h);
                        cr.line_to(first_x, h);
                        cr.close_path();
                        set(cr, &c, 0.14);
                        let _ = cr.fill();
                    }
                }
                set(cr, &c, 1.0);
                cr.set_line_width(2.0);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                let mut drawing = false;
                for (i, v) in s.values.iter().enumerate() {
                    match v {
                        None => drawing = false,
                        Some(v) if !drawing => {
                            cr.move_to(x_of(i), y_of(*v));
                            drawing = true;
                        }
                        Some(v) => cr.line_to(x_of(i), y_of(*v)),
                    }
                }
                let _ = cr.stroke();
            }
            if let Some(i) = touch.get() {
                let x = x_of(i);
                set(cr, &crate::theme::muted(), 1.0);
                cr.set_line_width(1.0);
                cr.move_to(x, 0.0);
                cr.line_to(x, h);
                let _ = cr.stroke();
                for (si, s) in series.iter().enumerate() {
                    if let Some(Some(v)) = s.values.get(i) {
                        set(cr, &series_color(si), 1.0);
                        cr.arc(x, y_of(*v), 4.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    }
                }
            }
        });
    }
    let update = Rc::new(update);
    let at = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move |x: f64| {
            if n < 2 {
                return;
            }
            let w = area.width().max(1) as f64;
            touch.set(Some(((x / w) * (n - 1) as f64).round().clamp(0.0, (n - 1) as f64) as usize));
            area.queue_draw();
            update();
        }
    };
    let release = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move || {
            touch.set(None);
            area.queue_draw();
            update();
        }
    };
    let drag = gtk::GestureDrag::new();
    let start_x = Rc::new(Cell::new(0.0));
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_begin(move |_, x, _| {
            sx.set(x);
            at(x);
        });
    }
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            // By finger the page's "back" takes a drag to the right otherwise, and the page closes.
            crate::ui::aside::right(g, dx, dy);
            at(sx.get() + dx)
        });
    }
    {
        let r = release.clone();
        drag.connect_drag_end(move |_, _, _| r());
    }
    area.add_controller(drag);
    // Repaint with the new colours when the theme changes.
    let a2 = area.downgrade();
    adw::StyleManager::default().connect_dark_notify(move |_| {
        if let Some(a) = a2.upgrade() {
            a.queue_draw();
        }
    });
    root
}

/// A small trend line without axes (Sparkline): a title with the latest value(s), the line below.
/// `top` fixes the scale (1.0 for fractions).
pub fn sparkline(title: &str, series: Vec<Series>, format: impl Fn(f64) -> String, top: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    head.append(&gtk::Label::builder().label(title).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build());
    for (i, s) in series.iter().enumerate() {
        if series.len() > 1 {
            head.append(&key_swatch(i));
            head.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).margin_end(4).build());
        }
        let v = s.values.iter().rev().flatten().next().map(|v| format(*v)).unwrap_or_else(|| "—".into());
        head.append(&gtk::Label::builder().label(&v).css_classes(["caption-heading", "numeric"]).margin_end(6).build());
    }
    root.append(&head);
    let max = top.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let max = if max <= 0.0 { 1.0 } else { max };
    let area = gtk::DrawingArea::builder().content_height(36).hexpand(true).build();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        set(cr, &crate::theme::grid(), 1.0);
        cr.set_line_width(1.0);
        cr.move_to(0.0, h - 0.5);
        cr.line_to(w, h - 0.5);
        let _ = cr.stroke();
        for (si, s) in series.iter().enumerate() {
            let n = s.values.len();
            if n < 2 {
                continue;
            }
            set(cr, &series_color(si), 1.0);
            cr.set_line_width(1.5);
            let mut drawing = false;
            for (i, v) in s.values.iter().enumerate() {
                let x = w * i as f64 / (n - 1) as f64;
                match v {
                    None => drawing = false,
                    Some(v) => {
                        let y = h - (v / max).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
                        if drawing {
                            cr.line_to(x, y);
                        } else {
                            cr.move_to(x, y);
                            drawing = true;
                        }
                    }
                }
            }
            let _ = cr.stroke();
        }
    });
    root.append(&area);
    root
}

/// A titled card with a column inside (CtrlCard).
pub fn card() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("ctrl-card");
    b.add_css_class("card-margin");
    b
}


/// One bar per period, download (accent) stacked under upload (ClientBandwidth.kt UsageBars); the
/// tallest period fills the height.
pub fn usage_bars(periods: Vec<(i64, i64)>) -> gtk::DrawingArea {
    let max = periods.iter().map(|(a, b)| a + b).max().unwrap_or(1).max(1) as f64;
    let area = gtk::DrawingArea::builder().content_height(120).hexpand(true).build();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        let n = periods.len().max(1) as f64;
        let slot = w / n;
        let bar = (slot * 0.6).min(28.0);
        for (i, (down, up)) in periods.iter().enumerate() {
            let x = i as f64 * slot + (slot - bar) / 2.0;
            let hd = h * (*down as f64 / max);
            let hu = h * (*up as f64 / max);
            if hd > 0.0 {
                set(cr, &series_color(0), 1.0);
                rounded(cr, x, h - hd, bar, hd);
            }
            if hu > 0.0 {
                set(cr, &series_color(1), 1.0);
                rounded(cr, x, h - hd - hu, bar, hu);
            }
        }
    });
    let a2 = area.downgrade();
    adw::StyleManager::default().connect_dark_notify(move |_| {
        if let Some(a) = a2.upgrade() {
            a.queue_draw();
        }
    });
    area
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    let r = 3.0f64.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    let _ = cr.fill();
}

/// The swatch colour of series `i` as a legend label ("■ Download").
pub fn legend(i: usize, text: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    b.append(&key_swatch(i));
    b.append(&gtk::Label::builder().label(text).css_classes(["caption", "muted"]).build());
    b
}

// ---------------------------------------------------------------- router data (RouterData.kt)

/// An error card with the reason and a Retry button (ErrorCard).
pub fn error_card(message: &str, retry: impl Fn() + 'static) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("banner");
    b.add_css_class("error");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    icon.set_valign(gtk::Align::Start);
    row.append(&icon);
    row.append(&gtk::Label::builder().label(message).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).build());
    b.append(&row);
    let btn = gtk::Button::builder().label(t("Retry")).css_classes(["flat"]).halign(gtk::Align::End).build();
    btn.connect_clicked(move |_| retry());
    b.append(&btn);
    b
}

/// Data from the active router for one screen (rememberRouterData): loaded when the screen opens, then
/// every `interval_s` while it's on screen (0: once), again when the router changes, and on
/// [Feed::refresh]. A failed refresh shows an error card with Retry above what was shown last.
#[derive(Clone)]
pub struct Feed(Rc<FeedInner>);

struct FeedInner {
    root: gtk::Box,
    error: gtk::Box,
    content: gtk::Box,
    spinner: gtk::Widget,
    reload: RefCellFn,
    result: std::cell::RefCell<Option<Rc<dyn Fn(bool)>>>,
    busy: Cell<bool>,
    loaded: Cell<bool>,
    /// Under the tab's connection banner: a connection problem is shown there once, not again here.
    below_banner: Cell<bool>,
    /// `show` keeps what is still right in the content box itself, instead of getting it emptied.
    keep: Cell<bool>,
}

type RefCellFn = std::cell::RefCell<Option<Rc<dyn Fn()>>>;

/// See [Feed::downgrade].
#[derive(Clone)]
pub struct FeedWeak(std::rc::Weak<FeedInner>);

impl FeedWeak {
    pub fn upgrade(&self) -> Option<Feed> {
        self.0.upgrade().map(Feed)
    }
}

impl Feed {
    /// `load` runs on Tokio with the active router's client; `show` fills the (emptied) content box.
    pub fn new<T, L, Fut, S>(interval_s: u32, load: L, show: S) -> Feed
    where
        T: Send + 'static,
        L: Fn(crate::api::Ubus) -> Fut + 'static,
        Fut: Future<Output = Result<T, RouterError>> + Send + 'static,
        S: Fn(&gtk::Box, T) + 'static,
    {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let error = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let spinner = crate::ui::widgets::loading();
        root.append(&error);
        root.append(&spinner);
        root.append(&content);
        let feed = Feed(Rc::new(FeedInner { root, error, content, spinner, reload: std::cell::RefCell::new(None), result: std::cell::RefCell::new(None), busy: Cell::new(false), loaded: Cell::new(false), below_banner: Cell::new(false), keep: Cell::new(false), }));
        let (load, show) = (Rc::new(load), Rc::new(show));
        let weak = Rc::downgrade(&feed.0);
        let run = move |done: Option<Box<dyn FnOnce(bool)>>| {
            let Some(me) = weak.upgrade() else { return };
            let Some(client) = session::client() else {
                me.spinner.set_visible(false);
                let msg = crate::ui::util::router_error(&RouterError::Locked);
                set_error(&me, Some(&msg));
                if let Some(d) = done {
                    d(false);
                }
                return;
            };
            if me.busy.replace(true) {
                if let Some(d) = done {
                    d(true);
                }
                return;
            }
            let fut = load(client);
            let (weak, show) = (Rc::downgrade(&me), show.clone());
            rt::spawn_local(async move {
                let r = rt::run(fut).await;
                let Some(me) = weak.upgrade() else { return };
                me.busy.set(false);
                me.spinner.set_visible(false);
                let ok = r.is_ok();
                match r {
                    Ok(v) => {
                        set_error(&me, None);
                        if !me.keep.get() {
                            super::widgets::let_go(&me.content);
                        }
                        while let Some(c) = me.content.first_child().filter(|_| !me.keep.get()) {
                            me.content.remove(&c);
                        }
                        me.loaded.set(true);
                        show(&me.content, v);
                    }
                    Err(e) => {
                        let msg = crate::ui::util::router_error(&e);
                        set_error(&me, Some(&msg));
                    }
                }
                let hook = me.result.borrow().clone();
                if let Some(h) = hook {
                    h(ok);
                }
                if let Some(d) = done {
                    d(ok);
                }
            });
        };
        let run = Rc::new(run);
        {
            let run = run.clone();
            feed.0.reload.replace(Some(Rc::new(move || run(None))));
        }
        if interval_s > 0 {
            let run = run.clone();
            poll(&feed.0.root, interval_s, interval_s.max(60) * 4, move || {
                let (tx, rx) = async_channel::bounded::<bool>(1);
                run(Some(Box::new(move |ok| {
                    let _ = tx.try_send(ok);
                })));
                async move { rx.recv().await.unwrap_or(false) }
            });
        } else {
            run(None);
        }
        let f2 = feed.clone();
        session::watch_active(&feed.0.root, move || f2.refresh());
        feed
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.0.root
    }

    /// A reference that doesn't keep the screen alive.
    pub fn downgrade(&self) -> FeedWeak {
        FeedWeak(Rc::downgrade(&self.0))
    }

    /// Loads again now (after a change).
    pub fn refresh(&self) {
        let r = self.0.reload.borrow().clone();
        if let Some(r) = r {
            r();
        }
    }

    /// The tab shows [connection_banner] above this: a connection problem isn't repeated as a card.
    pub fn below_banner(self) -> Self {
        self.0.below_banner.set(true);
        self
    }

    /// `show` gets the content box as the last refresh left it and changes only what differs (for a
    /// page that refreshes every few seconds: building every card again each time costs far more
    /// than the request).
    pub fn keeps_content(self) -> Self {
        self.0.keep.set(true);
        self
    }

    /// Calls `f` after every load with whether it worked.
    pub fn on_result(&self, f: impl Fn(bool) + 'static) {
        self.0.result.replace(Some(Rc::new(f)));
    }

}

fn set_error(me: &Rc<FeedInner>, msg: Option<&str>) {
    super::widgets::let_go(&me.error);
    while let Some(c) = me.error.first_child() {
        me.error.remove(&c);
    }
    if let Some(m) = msg {
        // The banner above already says it (the same connection problem).
        if me.below_banner.get() && session::access().error.is_some_and(|e| !matches!(e, RouterError::Locked)) {
            return;
        }
        let weak = Rc::downgrade(me);
        me.error.append(&error_card(m, move || {
            if let Some(me) = weak.upgrade() {
                let r = me.reload.borrow().clone();
                if let Some(r) = r {
                    r();
                }
            }
        }));
    }
}

/// A muted note under a group (the read-only and "not allowed" hints).
pub fn note(text: &str) -> gtk::Label {
    let l = crate::ui::widgets::text(text, &["caption", "dim-label"]);
    l.set_margin_start(20);
    l.set_margin_end(20);
    l.set_margin_top(8);
    l.set_margin_bottom(8);
    l
}

/// A pushed screen with a scrolled body: returns the page, its header and the body box.
pub fn screen(title: &str) -> (adw::NavigationPage, adw::HeaderBar, gtk::Box) {
    let body = crate::ui::widgets::column();
    let (page, header) = crate::ui::widgets::page(title, &crate::ui::widgets::scroll(&body));
    (page, header, body)
}

/// The same, for a page that can show a long text of the router: a mouse press on it doesn't move the page.
pub fn screen_with_output(title: &str) -> (adw::NavigationPage, adw::HeaderBar, gtk::Box) {
    let body = crate::ui::widgets::column();
    let sc = crate::ui::widgets::scroll(&body);
    crate::ui::stays::stays(&sc);
    let (page, header) = crate::ui::widgets::page(title, &sc);
    (page, header, body)
}

/// What a card shows, as text: every label, icon name and style class in it. Two cards built from
/// different readings with the same fingerprint look the same.
pub fn fingerprint(w: &impl IsA<gtk::Widget>) -> String {
    fn walk(w: &gtk::Widget, out: &mut String) {
        out.push_str(w.type_().name());
        for c in w.css_classes() {
            out.push('.');
            out.push_str(&c);
        }
        if let Some(l) = w.downcast_ref::<gtk::Label>() {
            out.push('=');
            out.push_str(&l.label());
        } else if let Some(i) = w.downcast_ref::<gtk::Image>() {
            out.push('=');
            out.push_str(&i.icon_name().unwrap_or_default());
        }
        if !w.is_visible() {
            out.push('!');
        }
        out.push('(');
        let mut c = w.first_child();
        while let Some(x) = c {
            walk(&x, out);
            c = x.next_sibling();
        }
        out.push(')');
    }
    let mut out = String::new();
    walk(w.upcast_ref(), &mut out);
    out
}
