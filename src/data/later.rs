// SPDX-License-Identifier: GPL-3.0-only
//! What was written as an ordinary file because the keyring didn't answer is encrypted as soon as it does:
//! tried again while the app runs, and once more when it closes.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

static WAITING: AtomicBool = AtomicBool::new(false);

/// [seal] says whether nothing ordinary is left. It runs on a thread of its own and may ask the keyring.
pub fn later(seal: fn() -> bool) {
    if cfg!(test) || WAITING.swap(true, SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let mut wait = 20;
        loop {
            std::thread::sleep(Duration::from_secs(wait));
            // (Off before the try: what is written during it starts its own wait.)
            WAITING.store(false, SeqCst);
            if seal() || WAITING.swap(true, SeqCst) {
                return;
            }
            wait = (wait * 2).min(600);
        }
    });
}

/// The app closes: one more try for what still waits, for three seconds at most.
pub fn last_try(seal: fn() -> bool) {
    if !WAITING.load(SeqCst) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(seal());
    });
    let _ = rx.recv_timeout(Duration::from_secs(3));
}
