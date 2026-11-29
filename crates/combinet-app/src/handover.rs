//! Handing over to another process: an elevated copy of Combinet, or the
//! update installer.
//!
//! Windows shows its approval prompt from inside the call that starts the
//! other process, and keeps delivering window messages while it waits. On the
//! UI thread that re-enters the app in the middle of a click and crashes it,
//! so the call runs on its own thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use combinet_core::Engine;

static BUSY: AtomicBool = AtomicBool::new(false);

/// Run `start`; if it succeeds, turn Combinet off and exit so the other
/// process can take over. Returns at once. A second call while the first is
/// still waiting for approval does nothing.
pub fn hand_over(engine: Arc<Engine>, what: &'static str, start: impl FnOnce() -> anyhow::Result<()> + Send + 'static) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || match start() {
        Ok(()) => {
            log::info!("{what}: handing over and exiting");
            let _ = engine.turn_off();
            std::process::exit(0);
        }
        Err(e) => {
            log::error!("{what}: {e:#}");
            BUSY.store(false, Ordering::SeqCst);
        }
    });
}

/// Restart as administrator: through the scheduled task when it exists (no
/// prompt), otherwise through a Windows approval prompt.
pub fn restart_as_admin(engine: Arc<Engine>) {
    hand_over(engine, "restart as administrator", || {
        if combinet_core::startup::run_admin_task() {
            Ok(())
        } else {
            combinet_core::elevate::relaunch_elevated()
        }
    });
}
