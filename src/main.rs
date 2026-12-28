// SPDX-License-Identifier: GPL-3.0-only
//! WrtCtrl for Linux phones: manage your OpenWrt router, on GTK4/libadwaita.

mod api;
mod nethost;
mod data;
mod fmt;
mod haptic;
mod i18n;
// (Shared: each app uses the part it needs.)
#[allow(dead_code)]
mod intact;
mod notify;
mod ntfyctrl;
mod refused;
mod rt;
mod saved;
mod theme;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use gtk::gio;

/// Started at login with --background: check and notify without opening the window.
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub const APP_ID: &str = "com.vknxworks.WrtCtrl";

/// The app id in use: with WRTCTRL_TEST=1 a test instance gets its own (com.vknxworks.WrtCtrl.Test),
/// so it never talks to a running WrtCtrl over D-Bus and keeps its own keyring items.
pub fn app_id() -> &'static str {
    static ID: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ID.get_or_init(|| if crate::test_env("WRTCTRL_TEST").is_ok_and(|v| v == "1") { "com.vknxworks.WrtCtrl.Test" } else { APP_ID })
}

/// Debug output with WRTCTRL_DEBUG set (never anything secret).
pub fn debug(msg: &str) {
    if crate::test_env_os("WRTCTRL_DEBUG").is_some() {
        eprintln!("wrtctrl: {msg}");
    }
}


/// Test runs only (the `testhooks` feature, and unit tests): an environment hook. Release builds
/// never read these (and don't contain their names).
#[allow(dead_code)]
pub fn test_env(name: &str) -> Result<String, std::env::VarError> {
    if cfg!(any(test, feature = "testhooks")) { std::env::var(name) } else { Err(std::env::VarError::NotPresent) }
}

/// [test_env] for `var_os`.
#[allow(dead_code)]
pub fn test_env_os(name: &str) -> Option<std::ffi::OsString> {
    if cfg!(any(test, feature = "testhooks")) { std::env::var_os(name) } else { None }
}

fn main() -> gtk::glib::ExitCode {
    // The main thread owns the main context from here on: a thread that is ready before run() starts would take it otherwise, and the app wouldn't open.
    let context = gtk::glib::MainContext::default();
    let _main = context.acquire();
    data::guard::harden_process();
    // How the lock's file is, before anything is written.
    data::lock::init();
    let _ = rt::rt();
    // "Forgot PIN?" that was cut off is finished before anything shows.
    data::reset::finish();
    // The app lock's state in the keyring and in the app's files are brought in line, off the start
    // path (it asks the keyring). A lock that was taken off by deleting a file comes back on.
    std::thread::spawn(|| {
        let turned_on = data::lock::reconcile();
        gtk::glib::MainContext::default().invoke(move || ui::lock::settled(turned_on));
    });
    gio::resources_register_include!("wrtctrl.gresource").expect("bundled resources");
    let app = adw::Application::builder().application_id(app_id()).flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.connect_startup(|app| {
        // The phone locks its screen or goes to sleep: WrtCtrl locks with it.
        data::guard::on_screen_lock(|| {
            if data::lock::enabled() && data::lock::is_open() {
                ui::lock::lock_now();
            }
        });
        // Icons ship inside the binary, so the phone's icon theme needn't have them.
        if let Some(d) = gtk::gdk::Display::default() {
            gtk::IconTheme::for_display(&d).add_resource_path("/com/vknxworks/WrtCtrl/icons");
        }
        let p = data::prefs::load();
        // The vendor list is unpacked once, in the background, before the Clients tab needs it.
        std::thread::spawn(data::oui::warm);
        // Test hook: WRTCTRL_TEST_FONT / CTRL_FONT_SCALE=1.25 scales every text like the phone's text size setting.
        #[cfg(feature = "testhooks")]
        ui::soak::font("WRTCTRL_TEST_FONT");
        theme::init("/com/vknxworks/WrtCtrl", &p.theme, p.wallpaper_colour, p.reduce_transparency);
        let quit = gio::SimpleAction::new("quit", None);
        let a = app.clone();
        quit.connect_activate(move |_, _| a.quit());
        app.add_action(&quit);
        // Test hook: WRTCTRL_TEST_QUIT=5 quits the app 5 seconds after its start.
        #[cfg(feature = "testhooks")]
        if let Some(s) = std::env::var("WRTCTRL_TEST_QUIT").ok().and_then(|v| v.parse().ok()) {
            let a = app.clone();
            gtk::glib::timeout_add_seconds_local_once(s, move || a.activate_action("quit", None));
        }
        // A tapped notification or an app shortcut: "overview", "clients", "network", "reboot", …
        let open = gio::SimpleAction::new("open", Some(gtk::glib::VariantTy::STRING));
        let a = app.clone();
        open.connect_activate(move |_, v| {
            if let Some(target) = v.and_then(|v| v.str().map(str::to_owned)) {
                activate(&a, true);
                if let Some(w) = ui::window::Window::current() {
                    ui::open_target(&w, &target);
                }
            }
        });
        app.add_action(&open);
        refused::keep_in(data::prefs::dir().join("refused"));
        // NtfyCtrl wakes WrtCtrl for a push or a due check (see ntfyctrl.rs).
        ntfyctrl::install_action(app, notify::on_wake);
        notify::start(app);
    });
    app.connect_shutdown(|_| data::later::last_try(data::sealed::seal_existing));
    app.connect_command_line(|app, cl| {
        let args: Vec<String> = cl.arguments().iter().map(|a| a.to_string_lossy().to_string()).collect();
        let background = args.iter().any(|a| a == "--background");
        activate(app, !background && !BACKGROUND.swap(false, Ordering::SeqCst));
        let mut i = 1;
        while i < args.len() {
            let a = &args[i];
            if a == "--open" {
                if let (Some(t), Some(w)) = (args.get(i + 1), ui::window::Window::current()) {
                    ui::open_target(&w, t);
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        0.into()
    });
    app.connect_activate(|app| activate(app, !BACKGROUND.swap(false, Ordering::SeqCst)));
    let mut args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--background") {
        args.remove(i);
        BACKGROUND.store(true, Ordering::SeqCst);
    }
    app.run_with_args(&args)
}

fn activate(app: &adw::Application, show: bool) {
    // Started at login while NtfyCtrl does the background work: start-up already handed over
    // (registration up to date, own autostart entry gone); nothing more to do.
    // Same with "Run in the background" off (start-up removed the autostart entry): end.
    if !show && ui::window::Window::current().is_none() && (ntfyctrl::in_use() || !data::prefs::load().run_in_background) {
        return;
    }
    if let Some(w) = ui::window::Window::current() {
        if show {
            w.present();
        }
        return;
    }
    // notify::apply holds the app while it keeps running with the window closed (and lets go when
    // that's turned off, so the process ends with its window).
    // Somebody is here: a login that was refused goes out once more. Not for a window made hidden at login.
    if show {
        refused::start_anew();
    }
    let win = ui::window::Window::new(app);
    win.start();
    if show {
        win.present();
    }
    win.on_show(refused::start_anew);
}
