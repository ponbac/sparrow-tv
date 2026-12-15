use rune::Pixels;
use sparrow_guide_session::PlaybackHost;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::{
    PlaybackManager, android::AndroidPlaybackViewport, noop_screen_wake, tv::TvPlaybackRunner,
};
use sparrow_mpv_player::{Backend, MpvPresentation};
use sparrow_source_http::HttpPlaybackAccess;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub struct DesktopPlayback {
    pub ambient: sparrow_guide_rune::guide_view::ambient::Ambient,
    runner: OnceLock<TvPlaybackRunner>,
    pub picture: Pixels,
}

impl PlaybackHost for DesktopPlayback {
    fn start(&self, catalog: &InstalledCatalog) -> Option<TvPlaybackRunner> {
        let core = catalog.core().clone();
        let manager = Arc::new(PlaybackManager::new(
            core.clone(),
            HttpPlaybackAccess::new().ok()?,
            catalog.private_root().to_path_buf(),
            noop_screen_wake(),
        ));
        let player = Arc::new(MpvPresentation::new(&manager, Backend::Software).ok()?);
        let runner = TvPlaybackRunner::spawn(core, manager, player.clone()).ok()?;
        player.connect(&runner);
        self.runner.set(runner.clone()).ok()?;
        let mut frames = player.subscribe_frames();
        let player = Arc::downgrade(&player);
        let picture = self.picture.clone();
        let ambient = self.ambient.clone();
        tokio::spawn(async move {
            let mut spare = Vec::new();
            let mut serial = None;
            while frames.changed().await.is_ok() {
                let Some(player) = player.upgrade() else {
                    break;
                };
                let frame = player.latest_frame();
                let next = frame.as_ref().map(|f| f.serial);
                if next == serial {
                    continue;
                }
                serial = next;
                spare = if let Some(frame) = frame {
                    ambient.sample(frame.ambient);
                    // mpv retains the BGRA frame for recovery. Swizzle during the one
                    // copy into Rune's recycled upload buffer.
                    spare.resize(frame.bgra.len(), 0);
                    for (&[b, g, r, a], pixel) in frame
                        .bgra
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(spare.as_chunks_mut::<4>().0)
                    {
                        *pixel = [r, g, b, a];
                    }
                    picture.replace(frame.width, frame.height, spare)
                } else {
                    picture.replace(0, 0, Vec::new())
                };
            }
        });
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
}
