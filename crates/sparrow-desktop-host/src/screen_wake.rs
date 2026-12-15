use sparrow_installed_playback::{ScreenWake, ScreenWakeError};
use tokio::sync::watch;
/// Playback-side screen-wake sink shared with `PlaybackManager`.
///
/// Updates are non-blocking, idempotent, and infallible so missing desktop
/// idle-inhibit services never fail live playback.
pub struct DesktopScreenWake {
    active: watch::Sender<bool>,
}

impl Default for DesktopScreenWake {
    fn default() -> Self {
        let (active, _) = watch::channel(false);
        Self { active }
    }
}

impl DesktopScreenWake {
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.active.subscribe()
    }
}

impl ScreenWake for DesktopScreenWake {
    fn set_active(&self, active: bool) -> Result<(), ScreenWakeError> {
        self.active.send_if_modified(|current| {
            if *current == active {
                return false;
            }
            *current = active;
            true
        });
        Ok(())
    }
}
