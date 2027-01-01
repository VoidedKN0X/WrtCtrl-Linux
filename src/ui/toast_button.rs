// SPDX-License-Identifier: GPL-3.0-only
//! A message with a button ("Undo"): the button beside the text while both fit on one line, else under the text.
//! Beside a longer text libadwaita shortens the button ("Rückgä…"), and with large text the close button leaves the
//! screen. Call [set] on the toast in place of its title and `set_button_label`. The same file in every Ctrl app.

use adw::prelude::*;

/// What the text and the button don't get of the window's width: the close button and the margins.
const BESIDE: i32 = 111;
/// Between the text and the button.
const GAP: i32 = 12;

/// `on` runs when the button is tapped, before the toast goes; once, also when a second tap comes while it goes.
pub fn set(toast: &adw::Toast, text: &str, button: &str, on: impl Fn() + 'static) {
    let tapped = std::cell::Cell::new(false);
    let on = move || {
        if !tapped.replace(true) {
            on();
        }
    };
    let width = match gtk::gio::Application::default().and_downcast::<gtk::Application>().and_then(|a| a.active_window()).map_or(0, |w| w.width()) {
        0 => 360,
        w => w,
    };
    let label = gtk::Label::builder().label(text).build();
    let b = gtk::Button::builder().label(button).css_classes(["raised"]).build();
    // No more characters a line than there is room for, in a narrow window or with large text, or the message is measured
    // too low for its lines and the button leaves it.
    let m = label.pango_context().metrics(None, None);
    let letter = m.approximate_char_width().max(m.approximate_digit_width()).max(1) as f64 / gtk::pango::SCALE as f64;
    let chars = (((width - 136) as f64 / letter) as i32).clamp(8, 30);
    let wide = |w: &gtk::Widget| w.measure(gtk::Orientation::Horizontal, -1).1;
    if wide(label.upcast_ref()) + GAP + wide(b.upcast_ref()) <= width - BESIDE {
        toast.set_custom_title(Some(&label));
        toast.set_button_label(Some(button));
        toast.connect_button_clicked(move |_| on());
        return;
    }
    label.set_wrap(text.chars().count() as i32 > chars);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(chars);
    label.set_xalign(0.0);
    b.set_halign(gtk::Align::Start);
    let me = toast.downgrade();
    b.connect_clicked(move |_| {
        on();
        if let Some(t) = me.upgrade() {
            t.dismiss();
        }
    });
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_top(10).margin_bottom(10).build();
    col.append(&label);
    col.append(&b);
    toast.set_custom_title(Some(&col));
}
