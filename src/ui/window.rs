// SPDX-License-Identifier: GPL-3.0-only
//! The one window: a navigation stack (tabs at the bottom, pushed screens on top), toasts, and the
//! app lock watching when you leave and come back.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::t;

#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {
    win: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    tabs: RefCell<Option<adw::ViewStack>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Window>> = const { RefCell::new(None) };
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        let nav = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&toasts));
        let win = adw::ApplicationWindow::builder()
            .application(app)
            .title("WrtCtrl")
            .default_width(400)
            .default_height(800)
            .width_request(360)
            .height_request(120)
            .build();
        crate::ui::cover::install(&win, &overlay);
        crate::ui::calm::dialogs(&win);
        crate::ui::inview::pages(&win);
        crate::ui::touchtext::install(&win);
        crate::rt::watch_touch(&win);
        // Test builds, WRTCTRL_DEBUG=frames: how many frames were drawn and how long they took, every 4 s.
        if crate::test_env("WRTCTRL_DEBUG").is_ok_and(|v| v == "frames") {
            win.connect_realize(|w| {
                let Some(clock) = w.frame_clock() else { return };
                let t0 = std::rc::Rc::new(std::cell::Cell::new(std::time::Instant::now()));
                let acc = std::rc::Rc::new(std::cell::Cell::new((0u32, 0u128, 0u32)));
                let (t1, a1) = (t0.clone(), acc.clone());
                clock.connect_before_paint(move |_| t1.set(std::time::Instant::now()));
                let (t2, a2) = (t0.clone(), acc.clone());
                clock.connect_paint(move |_| { let (n, us, p) = a2.get(); a2.set((n, us, p + 1)); let _ = &t2; });
                clock.connect_after_paint(move |_| { let (n, us, p) = a1.get(); a1.set((n + 1, us + t0.get().elapsed().as_micros(), p)); });
                gtk::glib::timeout_add_seconds_local(4, move || { let (n, us, p) = acc.replace((0, 0, 0)); eprintln!("wrtctrl: frames in 4 s: {n} cycles, {p} painted, {} ms in layout+paint", us / 1000); gtk::glib::ControlFlow::Continue });
            });
        }
        // With notifications on, closing the window keeps the checks running in the background.
        win.connect_close_request(|w| {
            if crate::notify::keeps_running() {
                w.set_visible(false);
                crate::ui::lock::on_background();
                gtk::glib::Propagation::Stop
            } else {
                gtk::glib::Propagation::Proceed
            }
        });
        win.connect_is_active_notify(|w| {
            if w.is_active() {
                crate::ui::lock::on_foreground();
            } else {
                crate::ui::lock::on_background();
            }
        });
        // Closed screens are freed (release.rs).
        crate::ui::release::watch(&win, &nav);
        // Test builds: WRTCTRL_TEST_CLOSE=<secs> closes the window after that long (idle measurements).
        #[cfg(feature = "testhooks")]
        if let Some(secs) = std::env::var("WRTCTRL_TEST_CLOSE").ok().and_then(|v| v.parse::<u32>().ok()) {
            let w = win.downgrade();
            gtk::glib::timeout_add_seconds_local_once(secs, move || {
                if let Some(w) = w.upgrade() {
                    gtk::prelude::GtkWindowExt::close(&w);
                }
            });
        }
        let this = Self(Rc::new(Inner { win, nav, toasts, tabs: RefCell::new(None) }));
        CURRENT.with(|c| c.replace(Some(this.clone())));
        this
    }

    pub fn current() -> Option<Window> {
        CURRENT.with(|c| c.borrow().clone())
    }
    /// Calls `f` each time the window comes on the screen after it was hidden or closed.
    pub fn on_show(&self, f: fn()) {
        self.0.win.connect_show(move |_| f());
    }
    pub fn present(&self) {
        self.0.win.present();
    }
    pub fn widget(&self) -> &adw::ApplicationWindow {
        &self.0.win
    }
    pub fn nav(&self) -> &adw::NavigationView {
        &self.0.nav
    }
    pub fn push(&self, p: &adw::NavigationPage) {
        self.0.nav.push(p);
        // A new screen never starts with a text field focused (that pops up the on-screen keyboard).
        let w = self.0.win.clone();
        gtk::glib::idle_add_local_once(move || {
            if GtkWindowExt::focus(&w).is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::TextView>()) && w.visible_dialog().is_none() {
                GtkWindowExt::set_focus(&w, None::<&gtk::Widget>);
            }
        });
    }
    pub fn pop(&self) {
        self.0.nav.pop();
    }
    /// Shows a toast, above the floating tab bar when the tabs show (Android's snackbar sits over
    /// the bottom bar).
    fn show_toast(&self, toast: adw::Toast) {
        let tabs = self.0.nav.visible_page().and_then(|p| p.tag()).is_some_and(|t| t == "home");
        if tabs {
            self.0.toasts.add_css_class("above-bar");
        } else {
            self.0.toasts.remove_css_class("above-bar");
        }
        self.0.toasts.add_toast(toast);
    }
    pub fn toast(&self, t: &str) {
        // A long text wraps instead of being cut off at the edge of the message.
        let toast = adw::Toast::new("");
        // Fewer characters a line when the text is large, or the message is measured wider than the
        // screen, too low for its lines, and the first and last line are cut off.
        let chars = (32.0 / crate::ui::widgets::text_scale()) as i32;
        // (But as many as its longest word has, up to 19: a word stays whole where there is room.)
        let chars = t.split_whitespace().map(|w| w.chars().count() as i32).max().unwrap_or(0).min(19).max(chars);
        let label = gtk::Label::builder().label(t).wrap(t.chars().count() as i32 > chars).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(chars).justify(gtk::Justification::Center).build();
        toast.set_custom_title(Some(&label));
        toast.set_timeout(4);
        self.show_toast(toast);
    }
    /// A toast with an Undo button (a snackbar with an action); `on_undo` runs when it's tapped.
    pub fn toast_undo(&self, text: &str, on_undo: impl Fn() + 'static) {
        let toast = adw::Toast::new("");
        // Wraps like the plain one: a device's name can be long.
        let large = crate::ui::widgets::text_scale();
        let undo = crate::i18n::t("Undo");
        let label = gtk::Label::builder().label(text).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).build();
        toast.set_timeout(8);
        if undo.chars().count() as f64 * large <= 15.0 {
            // In large text the button grows too, so the text gives up room twice.
            label.set_max_width_chars((24.0 / (large * large)).max(9.0) as i32);
            toast.set_custom_title(Some(&label));
            toast.set_button_label(Some(undo));
            toast.connect_button_clicked(move |_| on_undo());
        } else {
            // No room for the button beside the text ("Ongedaan maken" in large text): under it.
            label.set_max_width_chars((26.0 / large) as i32);
            let b = gtk::Button::builder().label(undo).css_classes(["raised"]).halign(gtk::Align::Start).build();
            let me = toast.downgrade();
            b.connect_clicked(move |_| {
                on_undo();
                if let Some(t) = me.upgrade() {
                    t.dismiss();
                }
            });
            let col = gtk::Box::new(gtk::Orientation::Vertical, 8);
            col.set_margin_top(10);
            col.set_margin_bottom(10);
            col.set_margin_start(10);
            col.append(&label);
            col.append(&b);
            toast.set_custom_title(Some(&col));
        }
        self.show_toast(toast);
    }
    pub fn set_tabs(&self, s: Option<adw::ViewStack>) {
        self.0.tabs.replace(s);
    }
    /// Shows a main tab ("overview", "clients", "network", "system"), closing pushed screens.
    pub fn select_tab(&self, name: &str) {
        self.0.nav.pop_to_tag("home");
        if let Some(s) = self.0.tabs.borrow().as_ref() {
            s.set_visible_child_name(name);
        }
    }

    /// Builds the main screen (setup when no router is saved), and the lock screen over it when the
    /// app lock is on.
    pub fn start(&self) {
        self.show_root();
        let w = self.clone();
        let had = std::cell::Cell::new(!crate::data::routers::all().is_empty());
        crate::data::routers::watch(&self.0.nav, move || {
            let has = !crate::data::routers::all().is_empty();
            if has != had.get() {
                had.set(has);
                w.show_root();
            }
            crate::data::session::changed();
        });
        crate::ui::lock::start_confirm_channel();
        crate::ui::apply::start(self);
        if crate::test_env("WRTCTRL_DEBUG").as_deref() == Ok("size") {
            let w = self.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || w.report_wide());
        }
        if crate::data::lock::enabled() && !crate::data::lock::is_open() {
            crate::ui::lock::lock_screen(self);
        } else {
            crate::data::session::refresh_access(false);
        }
        tell_unreadable(self.widget());
        let me = self.clone();
        crate::saved::on_failure(move || {
            let now = me.widget().is_visible() && !(crate::data::lock::enabled() && !crate::data::lock::is_open());
            if now {
                me.toast(crate::i18n::t("This couldn't be saved. Is this phone's storage full?"));
            }
            now
        });
        crate::saved::later();
    }

    /// Debugging aid (WRTCTRL_DEBUG=size): lists the deepest widgets wider than a phone screen.
    pub fn report_wide(&self) {
        fn walk(w: &gtk::Widget, depth: usize, out: &mut Vec<String>) -> bool {
            let (min, _, _, _) = w.measure(gtk::Orientation::Horizontal, -1);
            let mut child_wide = false;
            let mut c = w.first_child();
            while let Some(ch) = c {
                if walk(&ch, depth + 1, out) {
                    child_wide = true;
                }
                c = ch.next_sibling();
            }
            if min > 360 && !child_wide {
                let text = w.downcast_ref::<gtk::Label>().map(|l| l.label().to_string()).unwrap_or_default();
                out.push(format!("{} {} min={} {:?} {}", depth, w.type_().name(), min, w.css_classes(), text));
                let mut c = w.first_child();
                while let Some(ch) = c {
                    let (m, _, _, _) = ch.measure(gtk::Orientation::Horizontal, -1);
                    let lt = ch.downcast_ref::<gtk::Label>().map(|l| l.label().to_string()).unwrap_or_default();
                    out.push(format!("   - {} min={} {:?} {}", ch.type_().name(), m, ch.css_classes(), lt));
                    c = ch.next_sibling();
                }
            }
            min > 360
        }
        let mut out = vec![];
        walk(self.0.win.upcast_ref(), 0, &mut out);
        for l in out {
            eprintln!("wide: {l}");
        }
    }

    /// First start (or every router removed): setup fills the screen, no tabs.
    fn show_root(&self) {
        if crate::data::routers::all().is_empty() {
            self.set_tabs(None);
            self.0.nav.replace(&[crate::ui::setup::first_page(self)]);
        } else {
            self.0.nav.replace(&[crate::ui::home::page(self)]);
        }
    }
}

/// Says once what of the app's own files couldn't be read.
/// Not behind the app lock: the note stays until it is unlocked (lock.rs asks again then).
pub fn tell_unreadable(win: &adw::ApplicationWindow) {
    if crate::ui::cover::shown(win) {
        return;
    }
    let dir = crate::data::prefs::dir();
    crate::ui::unreadable::tell(win, &[
        (dir.join("settings.json"), t("Settings: some are back to what they were at the start, so notifications may be off, and with the app lock changes ask for confirmation. Check them.")),
        (dir.join("routers.json"), t("Routers: one may be missing (add it again), and the others are read-only now, until you turn that off.")),
        (crate::data::lock::lost_file(), t("App lock: what it saved was damaged, so the lock is off now. Set a PIN again.")),
    ]);
}
