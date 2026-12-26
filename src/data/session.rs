// SPDX-License-Identifier: GPL-3.0-only
//! The active router, its ubus client and what its login may do (Sessions.kt). Switching routers or
//! changing one rebuilds the client and reloads the access; every tab watches for that.

use std::cell::RefCell;

use crate::api::calls::BoardInfo;
use crate::api::{Acl, RouterError, Ubus};
use crate::data::routers::{self, Router};
use crate::data::{lock, prefs};
use crate::rt;

/// What the signed-in login may do on the active router, and what the router is.
#[derive(Clone, Default)]
pub struct Access {
    pub acl: Acl,
    pub board: Option<BoardInfo>,
    pub loading: bool,
    pub error: Option<RouterError>,
}

thread_local! {
    static ACCESS: RefCell<Access> = RefCell::new(Access { loading: true, ..Default::default() });
    static GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ACTIVE_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static ACCESS_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// The router that's open (the saved choice, or the first one).
pub fn active() -> Option<Router> {
    let list = routers::all();
    let id = prefs::load().active_router;
    list.iter().find(|s| s.id == id).cloned().or_else(|| list.first().cloned())
}

/// True while the app is locked and the logins are sealed: no client until the next unlock. Goes by the settings:
/// looking at the logins themselves asks the keyring, and the window would wait for that. (A login that is
/// still sealed with background checks on gives [RouterError::Locked] when it is used.)
pub fn blocked() -> bool {
    !lock::is_open() && routers::seal_policy()
}

/// The ubus client of the active router, or None (no router, or locked with sealed logins).
pub fn client() -> Option<Ubus> {
    if blocked() {
        return None;
    }
    active().map(|r| crate::api::client(&r))
}

/// The active router's client, or an error to show.
pub fn require() -> anyhow::Result<Ubus> {
    client().ok_or_else(|| anyhow::Error::new(routers::Locked))
}

pub fn access() -> Access {
    ACCESS.with(|a| a.borrow().clone())
}

/// What the login may do (empty until known).
pub fn acl() -> Acl {
    ACCESS.with(|a| a.borrow().acl.clone())
}

/// The active router may be changed (it isn't in read-only mode).
pub fn writable() -> bool {
    active().is_some_and(|r| !r.read_only)
}

/// Changing `config` with rollback is allowed (not read-only, may apply and write it).
pub fn can_change(config: &str) -> bool {
    let a = acl();
    writable() && a.can_apply() && a.can_write_uci(config)
}

pub fn read_only() -> bool {
    active().is_some_and(|s| s.read_only)
}

fn call(list: &'static std::thread::LocalKey<RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>>) {
    let fs: Vec<_> = list.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

/// Calls `f` when the active router changes (switched, edited, unlocked), while `owner` is alive.
pub fn watch_active(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACTIVE_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f) as std::rc::Rc<dyn Fn()>))));
}

/// Calls `f` when the access, board or connection error change, while `owner` is alive.
pub fn watch_access(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACCESS_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f) as std::rc::Rc<dyn Fn()>))));
}

/// Opens router `id`.
pub fn switch_to(id: &str) {
    prefs::update(|p| p.active_router = id.to_string());
    changed();
}

/// Switches read-only mode for `id`.
pub fn set_read_only(id: &str, on: bool) {
    let _ = routers::update(id, |r| r.read_only = on);
    changed();
}

/// The active router changed (or was edited, or the app unlocked): tell the tabs and reload access.
pub fn changed() {
    call(&ACTIVE_WATCHERS);
    refresh_access(false);
}

/// Learns what the active router's login may do and reads what the router is, keeping the saved model,
/// hostname and OpenWrt version up to date. A saved session that is still good is kept; otherwise,
/// and always with `force` (Retry), this signs in with the saved password.
pub fn refresh_access(force: bool) {
    let generation = GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let Some(client) = client() else {
        ACCESS.with(|a| a.replace(Access::default()));
        call(&ACCESS_WATCHERS);
        return;
    };
    if force {
        // "Retry": a login that was refused goes out once more.
        crate::refused::forget(&client.router().id);
    }
    ACCESS.with(|a| {
        let mut a = a.borrow_mut();
        a.loading = true;
        a.error = None;
    });
    call(&ACCESS_WATCHERS);
    rt::spawn_local(async move {
        let r = rt::run({
            let client = client.clone();
            async move {
                let signed_in = client.refresh_login(force).await?;
                if !signed_in && !client.acl().is_some_and(|a| a.can_call("system", "board")) {
                    client.refresh_login(true).await?;
                }
                let board = if client.acl().is_some_and(|a| a.can_call("system", "board")) { Some(client.board().await?) } else { None };
                // Read after the call: a kept session that had ended was replaced by it, with that sign-in's ACL.
                Ok::<_, RouterError>((client.acl().unwrap_or_default(), board))
            }
        })
        .await;
        if GEN.with(|g| g.get()) != generation {
            return;
        }
        crate::debug(&format!("access: {}", match &r { Ok(_) => "loaded".to_string(), Err(e) => e.to_string() }));
        match r {
            Ok((acl, board)) => {
                if let Some(b) = &board {
                    let r = client.router();
                    if b.hostname != r.hostname || b.model != r.model || b.version != r.open_wrt_version {
                        let b2 = b.clone();
                        let _ = routers::update(&r.id, move |x| {
                            x.hostname = b2.hostname;
                            x.model = b2.model;
                            x.open_wrt_version = b2.version;
                        });
                    }
                }
                ACCESS.with(|a| a.replace(Access { acl, board, loading: false, error: None }));
            }
            Err(e) => {
                ACCESS.with(|a| {
                    let mut a = a.borrow_mut();
                    a.loading = false;
                    a.error = Some(e);
                });
            }
        }
        call(&ACCESS_WATCHERS);
    });
}
