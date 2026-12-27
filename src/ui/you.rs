// SPDX-License-Identifier: GPL-3.0-only
//! You (YouScreen.kt): the router you're connected to, routers and read-only mode, what the login may
//! do, Settings, and About with the support links. Opened from the profile picture on any tab.

use adw::prelude::*;

use crate::data::{routers, session};
use crate::i18n::{f, t};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

const SPONSOR_URL: &str = "https://github.com/sponsors/VoidedKN0X";
const REPO_URL: &str = "https://github.com/VoidedKN0X/WrtCtrl-Linux";
const ISSUES_URL: &str = "https://github.com/VoidedKN0X/WrtCtrl-Linux/issues";
const LICENCE_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

pub fn open(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win) = (holder.clone(), win.clone());
        move || {
            super::widgets::let_go(&holder);
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
            }
            holder.append(&content(&win));
        }
    };
    fill();
    let f2 = fill.clone();
    session::watch_access(&holder, move || f2());
    let f3 = fill.clone();
    routers::watch(&holder, move || f3());
    // The profile header: a square close button and the "PROFILE" label in the middle.
    let header = adw::HeaderBar::builder().show_back_button(false).show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["ctrl-backbar"]).build();
    header.pack_start(&gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t("Back")).action_name("navigation.pop").css_classes(["square-button"]).valign(gtk::Align::Center).build());
    header.set_title_widget(Some(&widgets::label(t("Profile"))));
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&widgets::scroll(&holder)));
    let page = adw::NavigationPage::builder().title(t("You")).child(&tv).build();
    win.push(&page);
}

fn content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let server = session::active();
    let access = session::access();

    // Profile header: a square accent tile with the router's first letter.
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    head.set_margin_start(20);
    head.set_margin_end(20);
    head.set_margin_top(14);
    head.set_margin_bottom(18);
    let tile = gtk::Label::builder().css_classes(["avatar-tile"]).width_request(68).height_request(68).build();
    tile.set_label(&server.as_ref().map(|s| s.initial()).unwrap_or_else(|| "·".into()));
    tile.set_valign(gtk::Align::Center);
    head.append(&tile);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 4);
    texts.set_hexpand(true);
    texts.set_valign(gtk::Align::Center);
    texts.append(&gtk::Label::builder().label(server.as_ref().map(|s| s.display_name()).unwrap_or_else(|| t("Not connected").into())).xalign(0.0).wrap(true).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["title-2"]).build());
    match &server {
        Some(s) => {
            texts.append(&gtk::Label::builder().label(s.host()).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "dim-label"]).build());
            if s.is_plain_http() {
                texts.append(&widgets::text(t("Not encrypted (HTTP)"), &["warning-text", "caption"]));
            }
            let mut lines = vec![];
            if !s.model.is_empty() {
                lines.push(s.model.clone());
            }
            if !s.open_wrt_version.is_empty() {
                lines.push(f("OpenWrt {a0}", &[("a0", &s.open_wrt_version)]));
            }
            if !s.username.is_empty() {
                lines.push(f("Signed in as {a0}", &[("a0", &s.username)]));
            }
            texts.append(&widgets::text(&lines.join("\n"), &["dim-label", "caption"]));
        }
        None => texts.append(&widgets::text(t("WrtCtrl is locked, or no router is selected."), &["dim-label", "caption"])),
    }
    head.append(&texts);
    body.append(&head);

    if let Some(s) = &server {
        let g = Group::new(None);
        let w = win.clone();
        g.add(&widgets::nav_row(t("Routers"), Some(t("Switch, add or remove OpenWrt routers")), Some("network-wireless-symbolic"), move || crate::ui::settings::open_routers(&w)));
        let id = s.id.clone();
        g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this router")), Some("view-reveal-symbolic"), s.read_only, move |on| session::set_read_only(&id, on)));
        body.append(&g.root);
        if let Some(e) = &access.error {
            let l = widgets::text(&crate::ui::util::error_message(e, &s.host()), &["error-text", "caption"]);
            l.set_margin_start(20);
            l.set_margin_end(20);
            l.set_margin_top(4);
            body.append(&l);
        }
        if !access.loading && access.error.is_none() {
            body.append(&crate::ui::setup::access_summary(&access.acl));
        }
    }

    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Settings"), Some(t("Notifications, warnings and appearance")), Some("emblem-system-symbolic"), move || crate::ui::settings::open(&w)));
    body.append(&g.root);

    let g = Group::new(Some(t("About")));
    for (title, sub, icon, url) in [
        (t("Report a bug"), t("Found a problem or have an idea? Open an issue on GitHub"), "dialog-warning-symbolic", ISSUES_URL),
        (t("Source code"), "github.com/VoidedKN0X/WrtCtrl-Linux", "text-x-generic-symbolic", REPO_URL),
        (t("Licence"), t("GNU General Public License v3.0"), "help-about-symbolic", LICENCE_URL),
    ] {
        let w = win.clone();
        g.add(&widgets::nav_row(title, Some(sub), Some(icon), move || widgets::open_url(&w, url)));
    }
    body.append(&g.root);

    // Support is the accent button at the bottom, as in every Ctrl app.
    let foot = gtk::Box::new(gtk::Orientation::Vertical, 14);
    foot.set_margin_start(20);
    foot.set_margin_end(20);
    foot.set_margin_top(12);
    let w = win.clone();
    let support = widgets::cta(t("Support WrtCtrl"), Some("starred-symbolic"), move |_| widgets::open_url(&w, SPONSOR_URL));
    crate::ui::fit::button(&support);
    foot.append(&support);
    let center = |s: &str, css: &[&str]| {
        let l = widgets::text(s, css);
        l.set_xalign(0.5);
        l.set_justify(gtk::Justification::Center);
        l
    };
    foot.append(&center(t("WrtCtrl is free and open source. Sponsor development on GitHub"), &["dim-label", "caption"]));
    foot.append(&center(&format!("WrtCtrl {} · VKNXWorks", env!("CARGO_PKG_VERSION")), &["mono", "dim-label", "caption"]));
    foot.append(&center(t("OPEN SOURCE · TELEMETRY-FREE · ARM64"), &["lock-brand"]));
    body.append(&foot);
    body
}
