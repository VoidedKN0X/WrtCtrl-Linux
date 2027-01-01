// SPDX-License-Identifier: GPL-3.0-only
#[cfg(feature = "testhooks")]
pub mod frametest;
pub mod aside;
pub mod stays;
pub mod toast_button;
pub mod touchtext;
pub mod blurbar;
pub mod fit;
pub mod apply;
pub mod clients;
pub mod history;
pub mod home;
#[allow(dead_code)] // shared file, not every app uses all of it
pub mod cover;
pub mod calm;
pub mod inview;
pub mod room;
mod title_slot;
pub mod lock;
pub mod panel;
pub mod unreadable;
pub mod network;
pub mod network_more;
pub mod notifications;
pub mod overview;
pub mod parts;
pub mod settings;
pub mod setup;
pub mod system;
pub mod release;
pub mod ring;
#[cfg(feature = "testhooks")]
pub mod soak;
pub mod util;
pub mod hint;
pub mod widgets;
pub mod wifiqr;
pub mod window;
pub mod you;

use window::Window;

/// Opens what a notification, an app shortcut or WRTCTRL_PAGE points at: a tab name ("overview",
/// "clients", "network", "system"), "reboot" (the Reboot shortcut: the System tab with its
/// confirmation, the hostname still typed), or a screen name for testing.
pub fn open_target(win: &Window, target: &str) {
    if crate::data::lock::enabled() && !crate::data::lock::is_open() {
        lock::open_after_unlock(target);
        return;
    }
    // Screens decide what's allowed when they open: wait (a few seconds at most) for the access.
    if crate::data::session::access().loading && crate::data::session::active().is_some() {
        let (w, target) = (win.clone(), target.to_string());
        crate::rt::spawn_local(async move {
            for _ in 0..50 {
                if !crate::data::session::access().loading {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
            }
            open_now(&w, &target);
        });
        return;
    }
    open_now(win, target);
}

fn open_now(win: &Window, target: &str) {
    if crate::data::session::active().is_none() {
        return;
    }
    let parts: Vec<&str> = target.split('/').collect();
    match parts[0] {
        "overview" | "clients" | "network" | "system" if parts.len() == 1 => win.select_tab(parts[0]),
        "reboot" => {
            win.select_tab("system");
            system::reboot(win);
        }
        "client" if parts.len() == 2 => clients::open_client(win, parts[1]),
        "blocked" => clients::open_blocked(win),
        "wifi" => network::open_wifi(win),
        "dhcp" => network::open_dhcp(win),
        "forwards" => network::open_forwards(win),
        "interfaces" => network::open_interfaces(win),
        "firewall" => network_more::open_firewall(win),
        "hostnames" => network_more::open_hostnames(win),
        "diagnostics" => network_more::open_diagnostics(win),
        "tailscale" => network_more::open_tailscale(win),
        "wireguard" => network_more::open_wireguard(win),
        "ddns" => network_more::open_ddns(win),
        "mwan" => network_more::open_mwan(win),
        "services" => system::open_services(win),
        "packages" => system::open_packages(win),
        "logs" => system::open_logs(win),
        "history" => system::open_history(win),
        "app-lock" => lock::pin_request(win, lock::Request::Enable, || {}),
        "you" => you::open(win),
        #[cfg(feature = "testhooks")]
        "toast" => win.toast("A message that is long enough to wrap over two lines"),
        "settings" => settings::open(win),
        "routers" => settings::open_routers(win),
        "notifications" => notifications::open(win),
        "add-router" => setup::open_add(win),
        // Testing hook: switches the guest Wi-Fi through the apply flow (rollback countdown and confirm).
        #[cfg(feature = "testhooks")]
        "test-guest" => network::test_guest(),
        _ => {}
    }
}
