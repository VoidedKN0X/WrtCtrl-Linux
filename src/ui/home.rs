// SPDX-License-Identifier: GPL-3.0-only
//! Overview, Clients, Network and System on the floating tab bar; the profile picture at the top
//! right opens You (AppRoot.kt, CtrlBottomBar.kt, Ui.kt ProfileButton).

use adw::prelude::*;

use crate::data::session;
use crate::i18n::t;
use crate::ui::window::Window;

/// The profile picture, top right on every main screen (ProfileButton): a 44 rounded square with the
/// active router's first letter, and a small accent dot while connected.
pub fn avatar(win: &Window) -> gtk::Widget {
    let b = gtk::Button::builder().tooltip_text(t("You")).css_classes(["square-button", "profile-button"]).valign(gtk::Align::Center).build();
    let dot = gtk::Box::builder().css_classes(["profile-badge"]).halign(gtk::Align::End).valign(gtk::Align::End).can_target(false).visible(false).build();
    let o = gtk::Overlay::new();
    o.set_child(Some(&b));
    o.add_overlay(&dot);
    o.set_valign(gtk::Align::Center);
    let fill = {
        let (b, dot) = (b.clone(), dot.clone());
        move || {
            match session::active() {
                Some(s) => {
                    b.set_icon_name("");
                    b.set_label(&s.initial());
                }
                None => b.set_icon_name("avatar-default-symbolic"),
            }
            // set_label says that the initial is the button's name; it is "You".
            b.reset_relation(gtk::AccessibleRelation::LabelledBy);
            b.update_property(&[gtk::accessible::Property::Label(t("You"))]);
            let a = session::access();
            dot.set_visible(session::active().is_some() && !a.loading && a.error.is_none());
        }
    };
    fill();
    session::watch_active(&b, fill.clone());
    session::watch_access(&b, fill);
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::you::open(&w));
    o.upcast()
}

/// The header of a main tab: the wordmark on the left, the profile picture on the right.
pub fn tab_header(win: &Window) -> adw::HeaderBar {
    let h = adw::HeaderBar::builder().show_title(false).show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["tab-header"]).build();
    // CtrlWordmark: "WrtCtrl" in titleSmall, the muted tone.
    h.pack_start(&gtk::Label::builder().label("WrtCtrl").css_classes(["ctrl-wordmark"]).build());
    h.pack_end(&avatar(win));
    h
}

/// The floating tab bar (CtrlBottomBar): a pill only as wide as its tabs, centred, in the see-through
/// bar tone with a thin edge and a soft shadow. The selected tab is a soft block of a deeper accent tone
/// with its icon and name; the others show just their icon. A light tick on every change.
fn tab_bar(stack: &adw::ViewStack, tabs: &[(&'static str, &'static str, &'static str)]) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("ctrl-tabbar");
    // Large text: the room goes to the name of the tab.
    if gtk::Settings::default().is_some_and(|s| s.gtk_xft_dpi() > 98304 * 6 / 5) {
        bar.add_css_class("large");
    }
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    let mut parts: Vec<(&'static str, gtk::Button, gtk::Image, gtk::Label)> = vec![];
    for (name, title, icon_name) in tabs {
        let img = gtk::Image::from_icon_name(icon_name);
        let label = gtk::Label::builder().label(*title).css_classes(["ctrl-tab-label"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_halign(gtk::Align::Center);
        inner.append(&img);
        inner.append(&label);
        let b = gtk::Button::builder().child(&inner).css_classes(["ctrl-tab"]).tooltip_text(*title).build();
        b.update_property(&[gtk::accessible::Property::Label(title)]);
        let (st, n) = (stack.clone(), *name);
        b.connect_clicked(move |_| {
            if st.visible_child_name().as_deref() != Some(n) {
                crate::ui::widgets::haptic(crate::haptic::TOUCH);
            } else if let Some(page) = st.visible_child() {
                // The tab you are on: back to the top of its list.
                to_top(&page);
            }
            st.set_visible_child_name(n);
        });
        bar.append(&b);
        parts.push((name, b, img, label));
    }
    let update = move |st: &adw::ViewStack| {
        let cur = st.visible_child_name();
        for (name, b, img, label) in &parts {
            let sel = cur.as_deref() == Some(*name);
            if sel {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
            img.set_pixel_size(if sel { 20 } else { 22 });
            label.set_visible(sel);
            b.set_has_tooltip(!sel);
        }
    };
    update(stack);
    stack.connect_visible_child_name_notify(update);
    bar
}

pub fn page(win: &Window) -> adw::NavigationPage {
    let stack = adw::ViewStack::new();
    // (Each tab as high as it needs to be, not as the highest of them: with the keyboard open there is little height.)
    stack.set_vhomogeneous(false);
    let tabs: [(&'static str, &'static str, &'static str); 4] = [
        ("overview", t("Overview"), "view-grid-symbolic"),
        ("clients", t("Clients"), "computer-symbolic"),
        ("network", t("Network"), "network-workgroup-symbolic"),
        ("system", t("System"), "emblem-system-symbolic"),
    ];
    let mut headers = vec![];
    for (name, title, icon) in tabs {
        let h = tab_header(win);
        let content = match name {
            "overview" => crate::ui::overview::tab(win, &h),
            "clients" => crate::ui::clients::tab(win, &h),
            "network" => crate::ui::network::tab(win, &h),
            _ => crate::ui::system::tab(win, &h),
        };
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&h);
        // TabTitle: the tab's name under the wordmark (Overview shows the router's name instead).
        if name != "overview" {
            let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let big = gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["tab-title"]).build();
            // (With the keyboard open on a phone on its side the search field would be below the edge.)
            crate::ui::room::only_with(win.widget(), &big);
            col.append(&big);
            content.set_vexpand(true);
            col.append(&content);
            tv.set_content(Some(&col));
        } else {
            tv.set_content(Some(&content));
        }
        stack.add_titled_with_icon(&tv, Some(name), title, icon);
        headers.push(h);
    }
    let bar = tab_bar(&stack, &tabs);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    // The bar floats over the page with the page blurred behind it (blurbar.rs), like Android's Haze.
    let bar_blur = crate::ui::blurbar::BlurBar::new(&bar, &stack, 999.0, false);
    // The Overview's ring moves to each new reading in up to 18 pictures, well above the bar. Blurring the
    // strip under the bar again for each of them (a round trip to the graphics chip) was most of what
    // watching the Overview cost. A change that comes right after a step of the ring is the ring's:
    // the bar keeps its strip (blurbar's set_elsewhere), unless the page is scrolled so far that the
    // ring is under the bar. Every other change is blurred again at once.
    {
        let (bw, seen) = (bar_blur.downgrade(), std::rc::Rc::new(std::cell::Cell::new(0u64)));
        bar_blur.set_elsewhere(move || {
            let (at, step) = crate::ui::overview::last_ring_step();
            if step == seen.get() || gtk::glib::monotonic_time() - at > 50_000 {
                return false;
            }
            seen.set(step);
            let Some(b) = bw.upgrade() else { return false };
            !crate::ui::overview::ring_under(&b)
        });
    }
    bar_blur.set_halign(gtk::Align::Center);
    bar_blur.set_valign(gtk::Align::End);
    overlay.add_overlay(&bar_blur);
    crate::ui::room::bar(win.widget(), &bar_blur);
    // Tablets and landscape: the tabs move to the header, the floating bar goes.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MinWidth, 700.0, adw::LengthUnit::Sp));
    wide.add_setter(&bar_blur, "visible", Some(&false.to_value()));
    for h in &headers {
        let top = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).visible(false).build();
        h.set_title_widget(Some(&top));
        h.set_show_title(true);
        wide.add_setter(&top, "visible", Some(&true.to_value()));
    }
    win.widget().add_breakpoint(wide);
    win.set_tabs(Some(stack.clone()));
    // The ring and the charts are drawn in the palette's colours: draw them again when it changes.
    let w = win.widget().downgrade();
    crate::theme::on_change(move || {
        fn redraw(w: &gtk::Widget) {
            w.queue_draw();
            let mut c = w.first_child();
            while let Some(ch) = c {
                redraw(&ch);
                c = ch.next_sibling();
            }
        }
        let Some(w) = w.upgrade() else { return false };
        redraw(w.upcast_ref());
        true
    });
    // For checking screens on a device: WRTCTRL_TAB=clients, WRTCTRL_PAGE=you|settings|client/<mac>|…
    if let Ok(t) = crate::test_env("WRTCTRL_TAB") {
        stack.set_visible_child_name(&t);
    }
    if let Ok(p) = crate::test_env("WRTCTRL_PAGE") {
        let w = win.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || crate::ui::open_target(&w, &p));
    }
    // WRTCTRL_TEST_FRAMES=12 (testhooks builds): after 12 s, scrolls the open tab's list for 4 s and prints
    // the frame times.
    #[cfg(feature = "testhooks")]
    crate::ui::frametest::schedule(&stack, "WRTCTRL_TEST_FRAMES");
    // WRTCTRL_TEST_SOAK=<secs> (test builds): every few seconds the next tab or screen, for long runs.
    #[cfg(feature = "testhooks")]
    {
        let steps = ["overview", "clients", "network", "system", "client/aa:bb:cc:dd:ee:01", "wifi", "dhcp", "forwards", "interfaces", "firewall", "hostnames", "diagnostics", "services", "packages", "logs", "you", "settings", "blocked", "ddns", "routers", "notifications", "tailscale", "wireguard", "mwan", "history", "add-router"]
            .into_iter()
            .map(|t| {
                let w = win.clone();
                (t, std::rc::Rc::new(move || crate::ui::open_target(&w, t)) as std::rc::Rc<dyn Fn()>)
            })
            .collect();
        crate::ui::soak::start(win.widget(), "WRTCTRL_TEST_SOAK", "WRTCTRL_TEST_FONT", steps);
    }
    adw::NavigationPage::builder().title("WrtCtrl").tag("home").child(&overlay).build()
}

/// Scrolls the tab's main list back to its top (a tap on the tab that is already open): the first
/// scrolled list on screen under `page` that isn't at its top. Animated over a quarter of a second;
/// at once when animations are off or the way is long. At the top already: nothing happens.
///
/// A tab with no scrolled list under it at all says so in the log: either it is one fixed page, or the
/// handler was given a stack that doesn't hold the tabs' pages and does nothing (MapsCtrl 1.0.11).
fn to_top(page: &gtk::Widget) {
    use adw::prelude::*;
    let mut lists = 0;
    let mut queue = std::collections::VecDeque::from([page.clone()]);
    while let Some(w) = queue.pop_front() {
        if !w.is_mapped() {
            continue;
        }
        if let Some(sc) = w.downcast_ref::<gtk::ScrolledWindow>() {
            lists += 1;
            let adj = sc.vadjustment();
            let from = adj.value();
            if from > adj.lower() {
                let animate = gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()) && from - adj.lower() < 20.0 * adj.page_size().max(1.0);
                if animate {
                    let (a2, to) = (adj.clone(), adj.lower());
                    let target = adw::CallbackAnimationTarget::new(move |v| a2.set_value(v));
                    adw::TimedAnimation::builder().widget(sc).value_from(from).value_to(to).duration(250).easing(adw::Easing::EaseOutCubic).target(&target).build().play();
                } else {
                    adj.set_value(adj.lower());
                }
                return;
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            queue.push_back(x);
        }
    }
    if lists == 0 {
        gtk::glib::g_warning!("tab-to-top", "no scrolled list under the open tab: nothing to scroll");
    }
}
