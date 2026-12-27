//! Linux services shared by the desktop renderers.
#![cfg(target_os = "linux")]
pub mod agent_control;
mod playback;
mod screen_wake;
pub mod updater;
pub use playback::DesktopPlayback;
pub use screen_wake::DesktopScreenWake;
use sparrow_guide_session::catalog::Catalog;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

pub fn shutdown(
    catalog: Arc<Catalog>,
    agent: Option<agent_control::Server>,
    relaunch_slot: Arc<Mutex<Option<updater::VerifiedRelaunch>>>,
) {
    if let Some(runtime) = catalog.runtime() {
        let shutdown = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async {
                if let Some(agent) = agent {
                    agent.shutdown().await;
                }
                if let Some(runner) = catalog.runner()
                    && runner.stop().await.is_err()
                {
                    eprintln!("Couldn’t confirm Playback Session cleanup.");
                }
            })
            .await
        });
        if shutdown.is_err() {
            // Dropping the runtime can wait for the same stalled teardown.
            eprintln!("Zippa shutdown timed out.");
            std::process::exit(1);
        }
        // A slow disk costs the last lines of the logs, never the relaunch.
        runtime.block_on(async {
            let logs = catalog.finish_logs();
            tokio::time::timeout(Duration::from_secs(1), logs)
                .await
                .ok()
        });
    }
    drop(catalog);
    if let Some(relaunch) = relaunch_slot.lock().unwrap().take() {
        updater::exec_verified_relaunch(relaunch);
    }
}
