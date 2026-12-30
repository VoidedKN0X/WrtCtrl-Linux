// SPDX-License-Identifier: GPL-3.0-only
//! Errors in plain words, the same everywhere (Errors.kt).

use crate::api::{fresh::Why, RouterError};
use crate::data::routers::Locked;
use crate::data::session;
use crate::i18n::{f, t};

/// A message for `e` the user can act on. `host` names the router.
pub fn error_message(e: &RouterError, host: &str) -> String {
    let base = match e {
        RouterError::Unreachable(_) => f("Can't reach {a0}. Check the address and that your phone is on a network that can reach it.", &[("a0", &host)]),
        RouterError::UntrustedCertificate => f("{a0} uses a certificate your phone doesn't trust.", &[("a0", &host)]),
        RouterError::PinMismatch => f("{a0} presents a different certificate from the one you trusted. WrtCtrl stopped connecting to protect your sign-in.", &[("a0", &host)]),
        RouterError::Unauthorized => t("Wrong username or password.").into(),
        RouterError::Forbidden(_) | RouterError::AccessDenied => t("This login isn't allowed to do this. Check its permissions on the router.").into(),
        RouterError::NotOpenWrt(_) => f("{a0} answered, but not like OpenWrt's ubus API. Check the address and port: use the one you open LuCI on, not AdGuard Home's.", &[("a0", &host)]),
        RouterError::Ubus(code, _) => f("The router returned an error ({a0}).", &[("a0", code)]),
        RouterError::ReadOnly => t("This router is in read-only mode, so nothing was changed. Turn read-only mode off to make changes.").into(),
        RouterError::NotAsExpected(w) => match w {
            Why::Gone => t("This entry isn't on the router any more, or it was changed there. Nothing was changed now."),
            Why::Unreadable => t("The router didn't give these settings in a form WrtCtrl can read. Nothing was changed."),
            Why::HasLease => t("This device already has a static lease. Nothing was changed."),
            Why::IsBlocked => t("This device is already blocked. Nothing was changed."),
        }
        .into(),
        RouterError::Cancelled => t("Cancelled: the change wasn't confirmed with your fingerprint or app PIN.").into(),
        RouterError::CleartextBlocked(h) => f("Blocked an unencrypted (HTTP) connection to {a0}. WrtCtrl only uses HTTP for a router address you chose it for.", &[("a0", h)]),
        RouterError::Locked => t("WrtCtrl is locked. Unlock it and try again.").into(),
        RouterError::Keyring => t("This phone's keyring doesn't answer, so the saved sign-in can't be read now. Try again in a moment.").into(),
        RouterError::LoginGone => t("This sign-in can't be read any more. Sign in again.").into(),
    };
    // The router's own wording helps for ubus errors; network errors' detail is noise.
    match e {
        RouterError::Ubus(_, Some(d)) if !d.trim().is_empty() => f("{a0} ({a1})", &[("a0", &base), ("a1", d)]),
        _ => base,
    }
}

/// The failure `err` in plain words, for the active router. Never shows a raw network error.
pub fn humanize(err: &anyhow::Error) -> String {
    if err.downcast_ref::<Locked>().is_some() {
        return t("WrtCtrl is locked. Unlock it and try again.").into();
    }
    if let Some(m) = err.downcast_ref::<Message>() {
        return m.0.clone();
    }
    if let Some(e) = err.downcast_ref::<RouterError>() {
        return router_error(e);
    }
    t("Something went wrong.").into()
}

/// A router error for the active router in plain words.
pub fn router_error(e: &RouterError) -> String {
    error_message(e, &session::active().map(|r| r.host()).unwrap_or_default())
}

/// An error whose text is already meant for people (shown as is).
#[derive(Debug)]
pub struct Message(pub String);
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Message {}
