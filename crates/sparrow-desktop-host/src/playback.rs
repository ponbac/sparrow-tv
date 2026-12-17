use std::sync::{Arc, OnceLock, Weak};

use sparrow_guide_session::PlaybackHost;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::{
    PlaybackManager, ScreenWake, android::AndroidPlaybackViewport, tv::TvPlaybackRunner,
    watch_history::ViewingSignals,
};
use sparrow_mpv_player::{Backend, MpvPresentation};
use sparrow_source_http::HttpPlaybackAccess;
use tokio::sync::watch;

pub struct DesktopPlayback {
    runner: OnceLock<TvPlaybackRunner>,
    player: watch::Sender<Option<Weak<MpvPresentation>>>,
    screen_wake: Arc<dyn ScreenWake>,
}

impl DesktopPlayback {
    pub fn new(screen_wake: Arc<dyn ScreenWake>) -> Self {
        Self {
            runner: OnceLock::new(),
            player: watch::Sender::default(),
            screen_wake,
        }
    }
}

/// The Guide only learns that playback is unavailable, so name the failed step here.
fn or_report<T, E>(step: &str, result: Result<T, E>) -> Option<T> {
    if result.is_err() {
        eprintln!("Zippa can’t play channels: couldn’t start {step}.");
    }
    result.ok()
}

impl PlaybackHost for DesktopPlayback {
    fn start(
        &self,
        catalog: &InstalledCatalog,
    ) -> Option<(TvPlaybackRunner, Option<ViewingSignals>)> {
        let core = catalog.core().clone();
        let manager = Arc::new(PlaybackManager::new(
            core.clone(),
            or_report("the stream client", HttpPlaybackAccess::new())?,
            catalog.private_root().to_path_buf(),
            Arc::clone(&self.screen_wake),
        ));
        let player = Arc::new(or_report(
            "the mpv player",
            MpvPresentation::new(&manager, Backend::Software),
        )?);
        let (runner, signals) = or_report(
            "the playback runner",
            TvPlaybackRunner::spawn_recording(core, manager, player.clone()),
        )?;
        player.connect(&runner);
        self.runner.set(runner.clone()).ok()?;
        self.player.send_replace(Some(Arc::downgrade(&player)));
        Some((runner, Some(signals)))
    }

    fn set_picture_bounds(&self, id: u64, docked: Option<[i32; 4]>, fullscreen: Option<[i32; 4]>) {
        let viewport = |[_, _, width, height]: [i32; 4], fullscreen| {
            AndroidPlaybackViewport::parse(
                0,
                0,
                width.max(0) as u32,
                height.max(0) as u32,
                fullscreen,
            )
            .ok()
        };
        if let Some(runner) = self.runner.get() {
            runner.set_viewports(
                id,
                docked.and_then(|rect| viewport(rect, false)),
                fullscreen.and_then(|rect| viewport(rect, true)),
            );
        }
    }
}

impl DesktopPlayback {
    pub(super) fn player(&self) -> Option<Arc<MpvPresentation>> {
        self.player.borrow().as_ref()?.upgrade()
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<Weak<MpvPresentation>>> {
        self.player.subscribe()
    }
}
