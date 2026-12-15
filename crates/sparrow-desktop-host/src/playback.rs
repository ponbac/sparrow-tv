use std::{
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use sparrow_guide_session::PlaybackHost;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::{
    PlaybackManager, ScreenWake, android::AndroidPlaybackViewport, tv::TvPlaybackRunner,
};
use sparrow_mpv_player::{Backend, MpvPresentation};
use sparrow_source_http::HttpPlaybackAccess;
use tokio::sync::watch;

pub struct DesktopPlayback {
    runner: OnceLock<TvPlaybackRunner>,
    player: watch::Sender<Option<Weak<MpvPresentation>>>,
    ambient_epoch: AtomicU64,
    screen_wake: Arc<dyn ScreenWake>,
}

impl DesktopPlayback {
    pub fn new(screen_wake: Arc<dyn ScreenWake>) -> Self {
        Self {
            runner: OnceLock::new(),
            player: watch::Sender::default(),
            ambient_epoch: AtomicU64::default(),
            screen_wake,
        }
    }
}

impl PlaybackHost for DesktopPlayback {
    fn start(&self, catalog: &InstalledCatalog) -> Option<TvPlaybackRunner> {
        let core = catalog.core().clone();
        let manager = Arc::new(PlaybackManager::new(
            core.clone(),
            HttpPlaybackAccess::new().ok()?,
            catalog.private_root().to_path_buf(),
            Arc::clone(&self.screen_wake),
        ));
        let player = Arc::new(MpvPresentation::new(&manager, Backend::Software).ok()?);
        let runner = TvPlaybackRunner::spawn(core, manager, player.clone()).ok()?;
        player.connect(&runner);
        self.runner.set(runner.clone()).ok()?;
        self.player.send_replace(Some(Arc::downgrade(&player)));
        Some(runner)
    }

    fn embedded_picture(&self) -> bool {
        true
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

    fn set_ambient_sampling(&self, _id: u64, epoch: u64) {
        self.ambient_epoch.store(epoch, Ordering::Relaxed);
    }

    fn picture_reveal_duration(&self) -> Duration {
        Duration::from_millis(200)
    }
}

impl DesktopPlayback {
    pub(super) fn player(&self) -> Option<Arc<MpvPresentation>> {
        self.player.borrow().as_ref()?.upgrade()
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<Weak<MpvPresentation>>> {
        self.player.subscribe()
    }
    pub fn ambient_epoch(&self) -> u64 {
        self.ambient_epoch.load(Ordering::Relaxed)
    }
}
