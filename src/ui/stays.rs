// SPDX-License-Identifier: GPL-3.0-only
//! A tap on a text gives it the focus (a message, or a GtkLabel that can be marked), and GTK brings a text taller than the
//! page into sight by its end. So the page follows the focus for a keyboard only, not for a finger or a mouse.
//! One call per page that scrolls and can hold such a text.

use adw::prelude::*;
use gtk::glib;

pub fn stays(page: &gtk::ScrolledWindow) {
    use gtk::gdk::EventType as E;
    let Some(v) = page.child().and_downcast::<gtk::Viewport>() else { return };
    let c = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    c.connect_event(move |_, e| {
        match e.event_type() {
            E::TouchBegin | E::ButtonPress => v.set_scroll_to_focus(false),
            // Once the tap has been dealt with.
            E::TouchEnd | E::TouchCancel | E::ButtonRelease => {
                let v = v.clone();
                glib::idle_add_local_once(move || v.set_scroll_to_focus(true));
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    page.add_controller(c);
}
