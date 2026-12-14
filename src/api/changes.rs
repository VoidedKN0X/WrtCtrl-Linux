// SPDX-License-Identifier: GPL-3.0-only
//! Every configuration change goes through here, the way LuCI does it (Changes.kt): the changes are
//! staged with uci, applied with a rollback timeout, and confirmed once WrtCtrl can still reach the
//! router afterwards. If a change cut the phone off (Wi-Fi, an interface, the firewall), the
//! confirmation never arrives and OpenWrt restores the previous configuration by itself when the
//! countdown runs out.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::{status, RouterError, Ubus};

pub const TIMEOUT_SECONDS: i64 = 30;
const HOLDOFF_MS: u64 = 4_000;
const RETRY_MS: u64 = 1_500;
const SAFETY_MS: i64 = 1_000;

/// Where a configuration change stands; shown by the apply dialog over every screen.
#[derive(Clone, Debug)]
pub enum ApplyState {
    Idle,
    /// Saving the changes on the router.
    Applying(String),
    /// Applied with rollback: the router puts the old settings back at `deadline` (Unix ms) unless
    /// WrtCtrl can still reach it and confirms before then.
    Confirming { what: String, deadline: i64, timeout: i64 },
    Done(String),
    /// Not confirmed in time (or undone): the router went back to its previous settings.
    RolledBack { what: String, by_user: bool },
    /// Saving failed before anything was applied; nothing changed on the router.
    Failed { what: String, error: RouterError },
}

static LISTENER: Mutex<Option<async_channel::Sender<ApplyState>>> = Mutex::new(None);
static UNDO: AtomicBool = AtomicBool::new(false);
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The window shows every state (see ui::apply).
pub fn set_listener(tx: async_channel::Sender<ApplyState>) {
    if let Ok(mut l) = LISTENER.lock() {
        *l = Some(tx);
    }
}

fn emit(s: ApplyState) {
    if let Some(tx) = LISTENER.lock().ok().and_then(|l| l.clone()) {
        let _ = tx.try_send(s);
    }
}

/// Asks for the applied changes to be undone right away (instead of waiting for the countdown).
pub fn undo() {
    UNDO.store(true, Ordering::SeqCst);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Drops whatever this session staged, so a failed change doesn't linger as an unapplied change.
async fn discard_staged(client: &Ubus) {
    if let Ok(changes) = client.uci_changes().await {
        for (config, _) in changes {
            let _ = client.uci_revert(&config).await;
        }
    }
}

/// Stages the changes with `stage`, then applies them with rollback and confirms. Returns true when
/// the changes were kept. Never fails for a router error; the result goes to the apply dialog.
/// Run it on Tokio.
pub async fn apply<F, Fut>(client: Ubus, what: String, stage: F) -> bool
where
    F: FnOnce(Ubus) -> Fut,
    Fut: Future<Output = Result<(), RouterError>>,
{
    let _g = LOCK.lock().await;
    UNDO.store(false, Ordering::SeqCst);
    emit(ApplyState::Applying(what.clone()));
    if let Err(e) = stage(client.clone()).await {
        discard_staged(&client).await;
        emit(if matches!(e, RouterError::Cancelled) { ApplyState::Idle } else { ApplyState::Failed { what, error: e } });
        return false;
    }
    match client.uci_apply(TIMEOUT_SECONDS).await {
        Ok(()) => {}
        // "No data": nothing was staged, so there's nothing to apply.
        Err(e) if e.is_code(status::NO_DATA) => {
            emit(ApplyState::Done(what));
            return true;
        }
        Err(e @ RouterError::Ubus(..)) => {
            discard_staged(&client).await;
            emit(ApplyState::Failed { what, error: e });
            return false;
        }
        Err(e) => {
            // The router may have applied it anyway; without a confirmation it rolls back on its own.
            emit(ApplyState::Failed { what, error: e });
            return false;
        }
    }
    let deadline = now_ms() + TIMEOUT_SECONDS * 1000;
    emit(ApplyState::Confirming { what: what.clone(), deadline, timeout: TIMEOUT_SECONDS });
    // Give services a moment to restart with the new settings before checking the router is still
    // reachable, as LuCI does: confirming at once would keep a change that cuts the phone off a second later.
    tokio::time::sleep(Duration::from_millis(HOLDOFF_MS)).await;
    while now_ms() < deadline - SAFETY_MS {
        if UNDO.swap(false, Ordering::SeqCst) {
            let _ = client.uci_rollback().await;
            emit(ApplyState::RolledBack { what, by_user: true });
            return false;
        }
        match client.uci_confirm().await {
            Ok(()) => {
                emit(ApplyState::Done(what));
                return true;
            }
            // No pending rollback any more: the router already went back.
            Err(e) if e.is_code(status::NO_DATA) || e.is_code(status::NOT_FOUND) => break,
            // Not reachable (yet): keep trying until the countdown runs out.
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_millis(RETRY_MS)).await;
    }
    emit(ApplyState::RolledBack { what, by_user: false });
    false
}
