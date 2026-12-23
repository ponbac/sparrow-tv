//! Casts a Channel through the real playback owner to a scripted TV.

mod tv;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use sparrow_core::{ChannelQuery, PageLimit, PageRequest};
use sparrow_installed_catalog::{InstalledCatalog, SourceConfigurationUpdate};
use sparrow_installed_playback::{
    PlaybackManager,
    android::{
        AndroidPlaybackAudio, AndroidPlaybackControls, AndroidPlaybackError, AndroidPlaybackPhase,
        AndroidPlaybackStatus, AndroidPlaybackViewport,
    },
    noop_screen_wake,
    tv::{
        CastLink, CastProblem, CastState, Casting as _, TvPauseCause, TvPlaybackCommand,
        TvPlaybackFailure, TvPlaybackPhase, TvPlaybackRunner, TvPlaybackSnapshot, TvPresentation,
        TvPresentationFuture, TvPresentationKey, TvPresentationStop, TvRecoveryFrame, TvTuneTarget,
    },
};
use sparrow_source_http::HttpPlaybackAccess;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    net::TcpListener,
    sync::{Notify, watch},
    time::timeout,
};
use tv::{Act, Nature, Tv};

use crate::{Caster, Rehearsal};

pub const PATIENCE: Duration = Duration::from_secs(15);
const PHONE: u64 = 1;
/// Nine seconds of H.264 and MP2, with a key frame every second. Made with
/// `ffmpeg -f lavfi -i testsrc2=s=64x48:r=12:d=9 -f lavfi -i sine=f=440:r=48000:d=9 \
///   -c:v libx264 -pix_fmt yuv420p -g 12 -sc_threshold 0 -crf 40 -c:a mp2 -b:a 32k -ac 1 \
///   -mpegts_flags +pat_pmt_at_frames -f mpegts tests/fixtures/clip.mpegts`.
const CLIP: &[u8] = include_bytes!("../tests/fixtures/clip.mpegts");

struct Phone {
    runner: TvPlaybackRunner,
    caster: Arc<Caster>,
    screen: Arc<PhoneScreen>,
    provider: Arc<Notify>,
    cast: watch::Receiver<CastState>,
    playback: watch::Receiver<TvPlaybackSnapshot>,
    _catalog: Arc<InstalledCatalog>,
    _root: tempfile::TempDir,
}

/// Plays at once and counts how often it was asked to.
#[derive(Default)]
struct PhoneScreen {
    starts: AtomicUsize,
}

impl TvPresentation for PhoneScreen {
    fn start(
        &self,
        _: TvPresentationKey,
        _: AndroidPlaybackViewport,
        _: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(()) })
    }

    fn stop(&self, _: TvPresentationKey, _: TvPresentationStop) -> TvPresentationFuture<()> {
        Box::pin(async { Ok(()) })
    }

    fn capture_frame(&self, _: TvPresentationKey) -> TvPresentationFuture<Arc<TvRecoveryFrame>> {
        Box::pin(async { Err(AndroidPlaybackError) })
    }

    fn status(&self, _: TvPresentationKey) -> TvPresentationFuture<AndroidPlaybackStatus> {
        Box::pin(async {
            Ok(AndroidPlaybackStatus::from_sample(
                AndroidPlaybackPhase::Playing,
                1,
                0,
                0,
                false,
                AndroidPlaybackAudio::Pending,
            ))
        })
    }

    fn set_controls(
        &self,
        _: TvPresentationKey,
        _: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        Box::pin(async { Ok(()) })
    }

    fn set_viewport(
        &self,
        _: TvPresentationKey,
        _: Option<AndroidPlaybackViewport>,
    ) -> TvPresentationFuture<()> {
        Box::pin(async { Ok(()) })
    }
}

impl Phone {
    /// Watches a Channel on the phone, with `tv` in the room.
    async fn watching(tv: &Tv) -> Self {
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", http.local_addr().unwrap());
        let provider = Arc::new(Notify::new());
        tokio::spawn(provide(http, origin.clone(), Arc::clone(&provider)));
        let root = tempfile::tempdir().unwrap();
        let catalog = InstalledCatalog::prepare(root.path())
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        catalog
            .replace_configuration(
                SourceConfigurationUpdate::parse(format!("{origin}/catalog.m3u"), None).unwrap(),
            )
            .await
            .unwrap();
        let core = catalog.core().clone();
        let page = PageRequest::first(PageLimit::new(1).unwrap());
        let channel = core.list_channels(ChannelQuery::all(page)).unwrap().items()[0]
            .id()
            .clone();

        let screen = Arc::new(PhoneScreen::default());
        let caster = Caster::new(Arc::<PhoneScreen>::clone(&screen), noop_screen_wake());
        let caster = Arc::new(caster.rehearsing(Rehearsal {
            receiver: tv.address,
            relay: None,
        }));
        let manager = Arc::new(PlaybackManager::new(
            core.clone(),
            HttpPlaybackAccess::new().unwrap(),
            catalog.private_root().to_path_buf(),
            Arc::<Caster>::clone(&caster),
        ));
        let runner =
            TvPlaybackRunner::spawn(core, Arc::clone(&manager), Arc::<Caster>::clone(&caster))
                .unwrap();
        caster.attach(&manager, &runner, Arc::new(|_| Some("Channel One".into())));
        let viewport = AndroidPlaybackViewport::parse(0, 0, 64, 48, false).ok();
        runner.set_viewports(PHONE, viewport, viewport);
        runner.host_visibility(PHONE, true).await.unwrap();
        runner
            .commands()
            .send(TvPlaybackCommand::Tune {
                target: TvTuneTarget::new(channel, 1),
                repeat: false,
            })
            .await
            .unwrap();
        let mut phone = Self {
            cast: caster.state(),
            playback: runner.subscribe(),
            runner,
            caster,
            screen,
            provider,
            _catalog: catalog,
            _root: root,
        };
        phone.reaches(TvPlaybackPhase::Playing).await;
        phone
    }

    fn pick_the_tv(&self) {
        self.caster.search(true);
        self.caster.connect("rehearsal");
    }

    async fn command(&self, command: TvPlaybackCommand) {
        self.runner.commands().send(command).await.unwrap();
    }

    async fn reaches(&mut self, phase: TvPlaybackPhase) {
        let wanted = self.playback.wait_for(|snapshot| snapshot.phase == phase);
        let reached = matches!(timeout(PATIENCE, wanted).await, Ok(Ok(_)));
        assert!(
            reached,
            "{:?} instead of {phase:?}",
            self.playback.borrow().phase
        );
    }

    async fn cast_reaches(&mut self, wanted: impl FnMut(&CastState) -> bool) {
        let reached = matches!(
            timeout(PATIENCE, self.cast.wait_for(wanted)).await,
            Ok(Ok(_))
        );
        assert!(reached, "{:?}", self.cast.borrow());
    }

    async fn ends_with(&mut self, problem: Option<CastProblem>) {
        self.cast_reaches(|state| state.link == CastLink::Off && state.problem == problem)
            .await;
        self.reaches(TvPlaybackPhase::Paused(TvPauseCause::User))
            .await;
        assert_eq!(self.screen.starts.load(Ordering::Relaxed), 1);
    }
}

/// Serves the catalog, and one clip per connection that then stays open until
/// `drop_connection` fires.
async fn provide(http: TcpListener, origin: String, drop_connection: Arc<Notify>) {
    while let Ok((stream, _)) = http.accept().await {
        let origin = origin.clone();
        let drop_connection = Arc::clone(&drop_connection);
        tokio::spawn(async move {
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let catalog = line.starts_with("GET /catalog.m3u ");
            while line != "\r\n" {
                line.clear();
                stream.read_line(&mut line).await.unwrap();
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            if catalog {
                let playlist = format!("#EXTM3U\n#EXTINF:-1,Channel One\n{origin}/one.ts\n");
                stream.write_all(playlist.as_bytes()).await.unwrap();
            } else {
                stream.write_all(CLIP).await.ok();
                drop_connection.notified().await;
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_moves_to_the_tv_and_obeys_both_remotes() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;

    phone.pick_the_tv();
    let load = tv.hears("LOAD").await;
    assert_eq!(load["media"]["metadata"]["title"], "Channel One");
    phone.reaches(TvPlaybackPhase::Playing).await;
    assert!(phone.cast.borrow().link.holds_playback());

    // Putting the phone away doesn't concern the TV.
    phone.runner.host_visibility(PHONE, false).await.unwrap();
    phone.runner.host_visibility(PHONE, true).await.unwrap();
    assert_eq!(phone.playback.borrow().phase, TvPlaybackPhase::Playing);

    tv.act(Act::Remote("PAUSED"));
    phone
        .reaches(TvPlaybackPhase::Paused(TvPauseCause::User))
        .await;
    tv.hears("PAUSE").await;
    tv.act(Act::Remote("PLAYING"));
    // Live TV resumes in the present, which takes a new playlist.
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    phone.caster.disconnect();
    tv.hears("STOP").await;
    phone.ends_with(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tv_plays_on_while_connections_drop_and_return() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    let load = tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    phone.provider.notify_waiters();
    timeout(
        PATIENCE,
        phone
            .playback
            .wait_for(|snapshot| matches!(snapshot.phase, TvPlaybackPhase::Recovering { .. })),
    )
    .await
    .unwrap()
    .unwrap();
    phone.reaches(TvPlaybackPhase::Playing).await;
    let playlist = load["media"]["contentId"]
        .as_str()
        .unwrap()
        .replace("master", "live");
    assert!(tv::text(&playlist).await.contains("#EXT-X-DISCONTINUITY\n"));

    tv.act(Act::DropConnection);
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Reconnecting(_)))
        .await;
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Connected(_)))
        .await;
    assert_eq!(phone.playback.borrow().phase, TvPlaybackPhase::Playing);
    // The phone answers in order, so by now a new playlist would have come.
    phone.caster.set_volume(0.5);
    assert!(!tv.heard_before(&["LOAD"], "SET_VOLUME").await);

    // The TV hears about this once it is back.
    tv.act(Act::DropConnection);
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Reconnecting(_)))
        .await;
    phone.command(TvPlaybackCommand::Pause).await;
    tv.hears("PAUSE").await;
    phone
        .reaches(TvPlaybackPhase::Paused(TvPauseCause::User))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tv_that_wakes_up_gets_a_second_chance_and_can_be_called_off() {
    let mut tv = Tv::turn_on(Nature::Asleep).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LAUNCH").await;
    tv.hears("LAUNCH").await;
    phone.caster.disconnect();
    tv.hears("STOP").await;
    phone
        .cast_reaches(|state| state.link == CastLink::Off)
        .await;
    assert_eq!(phone.playback.borrow().phase, TvPlaybackPhase::Playing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_app_on_the_tv_ends_casting() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    tv.act(Act::OpenAnotherApp);
    phone.ends_with(Some(CastProblem::TakenOver)).await;
    // The TV belongs to that app now.
    assert!(!tv.heard_before(&["STOP"], "CLOSED").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_phone_in_the_same_player_ends_casting() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    tv.act(Act::PlaySomethingElse);
    phone.ends_with(Some(CastProblem::TakenOver)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_phone_that_is_faster_keeps_the_tv() {
    let mut tv = Tv::turn_on(Nature::Occupied).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    tv.act(Act::PlaySomethingElse);
    phone.ends_with(Some(CastProblem::TakenOver)).await;
    assert!(!tv.heard_before(&["STOP"], "CLOSED").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calling_it_off_leaves_what_someone_else_watches() {
    let mut tv = Tv::turn_on(Nature::Occupied).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.caster.set_volume(0.9);
    phone.caster.disconnect();
    phone.ends_with(None).await;
    assert!(!tv.heard_before(&["STOP", "SET_VOLUME"], "CLOSED").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tv_in_use_changes_its_volume_only_for_this_phone() {
    let mut tv = Tv::turn_on(Nature::Occupied).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    phone.command(TvPlaybackCommand::ToggleMute).await;
    assert!(!tv.heard_before(&["SET_VOLUME"], "LOAD").await);
    tv.act(Act::CatchUp);
    let volume = tv.hears("SET_VOLUME").await;
    assert_eq!(volume["volume"]["muted"], true);
    phone.reaches(TvPlaybackPhase::Playing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_someone_else_starts_between_two_attempts_is_theirs() {
    let mut tv = Tv::turn_on(Nature::Asleep).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LAUNCH").await;
    tv.act(Act::PlaySomethingElse);
    tv.hears("LOAD").await;
    phone.caster.disconnect();
    phone.ends_with(None).await;
    assert!(!tv.heard_before(&["STOP"], "CLOSED").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_someone_else_uses_after_a_lost_connection_is_theirs() {
    let mut tv = Tv::turn_on(Nature::Occupied).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    tv.act(Act::DropConnection);
    tv.hears("CLOSED").await;
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Reconnecting(_)))
        .await;
    phone.caster.set_volume(0.9);
    phone.ends_with(Some(CastProblem::TakenOver)).await;
    assert!(!tv.heard_before(&["LOAD", "SET_VOLUME"], "CLOSED").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_playlist_from_while_offline_starts_from_nothing() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    phone.command(TvPlaybackCommand::Pause).await;
    tv.hears("PAUSE").await;
    tv.act(Act::SlowDown);
    tv.act(Act::DropConnection);
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Reconnecting(_)))
        .await;
    // This takes a new playlist, just as another Channel does.
    phone.command(TvPlaybackCommand::Resume).await;
    tv.hears("LOAD").await;
    let plays = phone
        .playback
        .wait_for(|snapshot| snapshot.phase == TvPlaybackPhase::Playing);
    assert!(timeout(Duration::from_secs(2), plays).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pause_while_the_tv_wakes_up_counts() {
    let mut tv = Tv::turn_on(Nature::Asleep).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LAUNCH").await;
    phone.command(TvPlaybackCommand::Pause).await;
    phone
        .cast_reaches(|state| matches!(state.link, CastLink::Connected(_)))
        .await;
    phone.caster.set_volume(0.5);
    assert!(!tv.heard_before(&["LOAD"], "SET_VOLUME").await);
    phone
        .reaches(TvPlaybackPhase::Paused(TvPauseCause::User))
        .await;

    phone.command(TvPlaybackCommand::Resume).await;
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    // Picking a TV for a Channel that is paused already means playing it.
    phone.caster.disconnect();
    phone.ends_with(None).await;
    phone.caster.connect("rehearsal");
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_channel_lets_go_of_the_tv() {
    let mut tv = Tv::turn_on(Nature::Awake).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.reaches(TvPlaybackPhase::Playing).await;

    phone.command(TvPlaybackCommand::Stop).await;
    phone
        .cast_reaches(|state| state.link == CastLink::Off && state.problem.is_none())
        .await;
    assert_eq!(phone.playback.borrow().phase, TvPlaybackPhase::Idle);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_that_refuses_the_media_is_no_network_problem() {
    let mut tv = Tv::turn_on(Nature::Picky).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone
        .reaches(TvPlaybackPhase::Failed {
            failure: TvPlaybackFailure::UnsupportedMedia,
            can_restart: true,
        })
        .await;
    assert!(phone.cast.borrow().link.holds_playback());

    // Nothing of this phone's plays there, so it's anyone's.
    tv.act(Act::PlaySomethingElse);
    phone
        .cast_reaches(|state| state.problem == Some(CastProblem::TakenOver))
        .await;
    assert!(
        !tv.heard_before(&["STOP", "LOAD", "SET_VOLUME"], "CLOSED")
            .await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_that_separates_its_guests_is_named() {
    let mut tv = Tv::turn_on(Nature::Isolated).await;
    let mut phone = Phone::watching(&tv).await;
    phone.pick_the_tv();
    tv.hears("LOAD").await;
    phone.ends_with(Some(CastProblem::Isolated)).await;
}
