use std::{collections::VecDeque, sync::Mutex};

use sparrow_core::{ChannelId, ChannelQuality};

use crate::{AudioSelection, android::AndroidPlaybackError};

use super::{
    super::{TvPlaybackAudio, TvPresentationFuture, TvQualityVariant, transport::Reply},
    *,
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Call {
    Open(ChannelId),
    Reopen,
    SelectAudio,
    Suspend,
    StopTransport,
    Capture,
    StartPicture,
    StopPicture(TvPresentationStop),
    Lifecycle(bool),
    Wake,
    Viewport(TvPresentationKey, Option<bool>),
}

#[derive(Default)]
struct Engine {
    calls: Vec<Call>,
    serial: u64,
    transport_open: bool,
    picture_open: bool,
    retained_picture: Option<TvPresentationKey>,
    fail_start_picture: bool,
    fail_open: VecDeque<PlaybackAccessError>,
    blocked_open: Option<oneshot::Receiver<()>>,
    cancel_open: Option<oneshot::Sender<()>>,
    status_state: Option<&'static str>,
    status_unavailable: bool,
    frame_count: Option<u64>,
    fail_release: bool,
    fail_capture: bool,
    stall_capture: bool,
    flies_captured_frame: bool,
    controls_unavailable: bool,
    viewport_unavailable: bool,
}

#[derive(Default)]
struct Fixture(Arc<Mutex<Engine>>);

impl Fixture {
    fn owner(self: &Arc<Self>) -> Owner {
        Owner::new(None, self.clone(), self.clone(), 1)
    }

    fn calls(&self) -> Vec<Call> {
        self.0.lock().unwrap().calls.clone()
    }
}

impl Transport for Fixture {
    fn admit_open(self: Arc<Self>, session: PlaybackSessionId, request: Open) -> Reply<Opening> {
        Box::pin(async move {
            let mut engine = self.0.lock().unwrap();
            assert!(!engine.transport_open && !engine.picture_open);
            engine.calls.push(match request {
                Open::Start(channel) => Call::Open(channel),
                Open::Reopen => Call::Reopen,
                Open::Restart(..) => Call::SelectAudio,
            });
            let response: Opening = if let Some(blocked) = engine.blocked_open.take() {
                Box::pin(async move {
                    blocked.await.ok();
                    Err(PlaybackManagerError::Cancelled)
                })
            } else if let Some(error) = engine.fail_open.pop_front() {
                Box::pin(async move { Err(PlaybackManagerError::Access(error)) })
            } else {
                engine.serial += 1;
                engine.transport_open = true;
                let handle =
                    NativeStreamHandle::parse(format!("stream1_{:016x}", engine.serial)).unwrap();
                Box::pin(async move {
                    Ok(Opened {
                        identity: AndroidPlaybackIdentity::new(session, handle),
                        audio: TvPlaybackAudio {
                            tracks: Vec::new(),
                            selection: AudioSelection::None,
                            preference_status: None,
                        },
                    })
                })
            };
            Ok(response)
        })
    }

    fn suspend(self: Arc<Self>, _: PlaybackSessionId, _: Option<NativeStreamHandle>) -> Reply<()> {
        Box::pin(async move {
            let mut engine = self.0.lock().unwrap();
            engine.calls.push(Call::Suspend);
            engine.transport_open = false;
            if let Some(cancel) = engine.cancel_open.take() {
                cancel.send(()).ok();
            }
            Ok(())
        })
    }

    fn stop(self: Arc<Self>, _: PlaybackSessionId, _: Option<NativeStreamHandle>) -> Reply<()> {
        Box::pin(async move {
            let mut engine = self.0.lock().unwrap();
            engine.calls.push(Call::StopTransport);
            engine.transport_open = false;
            Ok(())
        })
    }

    fn validate(self: Arc<Self>, _: PlaybackSessionId, _: NativeStreamHandle) -> Reply<()> {
        Box::pin(async move {
            assert!(self.0.lock().unwrap().transport_open);
            Ok(())
        })
    }

    fn lifecycle(self: Arc<Self>, visible: bool) -> Reply<()> {
        Box::pin(async move {
            let mut engine = self.0.lock().unwrap();
            engine.calls.push(Call::Lifecycle(visible));
            if !visible {
                engine.transport_open = false;
            }
            Ok(())
        })
    }

    fn wake(self: Arc<Self>, _: PlaybackSessionId) -> Reply<()> {
        Box::pin(async move {
            self.0.lock().unwrap().calls.push(Call::Wake);
            Ok(())
        })
    }
}

impl TvPresentation for Fixture {
    fn capture_frame(&self, _: TvPresentationKey) -> TvPresentationFuture<Arc<TvRecoveryFrame>> {
        let engine = self.0.clone();
        Box::pin(async move {
            let stall = {
                let mut engine = engine.lock().unwrap();
                assert!(engine.picture_open);
                engine.calls.push(Call::Capture);
                engine.stall_capture
            };
            if stall {
                std::future::pending::<()>().await;
            }
            let engine = engine.lock().unwrap();
            if engine.fail_capture {
                Err(AndroidPlaybackError)
            } else {
                Ok(Arc::new(TvRecoveryFrame {
                    width: 1,
                    height: 1,
                    bgra: vec![42; 4],
                }))
            }
        })
    }

    fn start(
        &self,
        _: TvPresentationKey,
        _: AndroidPlaybackViewport,
        _: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        let engine = Arc::clone(&self.0);
        Box::pin(async move {
            let mut engine = engine.lock().unwrap();
            assert!(engine.transport_open && !engine.picture_open);
            engine.calls.push(Call::StartPicture);
            if engine.fail_start_picture {
                return Err(AndroidPlaybackError);
            }
            engine.retained_picture = None;
            engine.picture_open = true;
            Ok(())
        })
    }

    fn stop(&self, key: TvPresentationKey, how: TvPresentationStop) -> TvPresentationFuture<()> {
        let engine = Arc::clone(&self.0);
        Box::pin(async move {
            let mut engine = engine.lock().unwrap();
            assert!(!engine.transport_open);
            engine.calls.push(Call::StopPicture(how));
            if engine.fail_release {
                return Err(AndroidPlaybackError);
            }
            engine.picture_open = false;
            match how {
                TvPresentationStop::RetainPicture => engine.retained_picture = Some(key),
                TvPresentationStop::ClearPicture
                    if engine.retained_picture.as_ref() == Some(&key) =>
                {
                    engine.retained_picture = None;
                }
                TvPresentationStop::ClearPicture => {}
            }
            Ok(())
        })
    }

    fn flies_captured_frame(&self) -> bool {
        self.0.lock().unwrap().flies_captured_frame
    }

    fn status(
        &self,
        _: TvPresentationKey,
    ) -> TvPresentationFuture<crate::android::AndroidPlaybackStatus> {
        let engine = Arc::clone(&self.0);
        Box::pin(async move {
            let engine = engine.lock().unwrap();
            if engine.status_unavailable {
                return Err(AndroidPlaybackError);
            }
            let state = engine.status_state.unwrap_or("playing");
            let frames = engine.frame_count.unwrap_or(1);
            crate::android::AndroidPlaybackStatus::parse_json(&format!(
                r#"{{"state":"{state}","decodedFrames":{frames},"droppedFrames":0,"bufferedDurationMs":1,"silent":false,"audio":"pending"}}"#
            ))
        })
    }

    fn set_controls(
        &self,
        _: TvPresentationKey,
        _: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        let engine = Arc::clone(&self.0);
        Box::pin(async move {
            if engine.lock().unwrap().controls_unavailable {
                return Err(AndroidPlaybackError);
            }
            Ok(())
        })
    }

    fn set_viewport(
        &self,
        key: TvPresentationKey,
        viewport: Option<AndroidPlaybackViewport>,
    ) -> TvPresentationFuture<()> {
        let engine = Arc::clone(&self.0);
        Box::pin(async move {
            let mut engine = engine.lock().unwrap();
            engine.calls.push(Call::Viewport(
                key,
                viewport.map(AndroidPlaybackViewport::fullscreen),
            ));
            if engine.viewport_unavailable {
                return Err(AndroidPlaybackError);
            }
            Ok(())
        })
    }
}

fn setup() -> (Arc<Fixture>, Owner) {
    let fixture = Arc::new(Fixture::default());
    let owner = fixture.owner();
    (fixture, owner)
}

fn target(number: u32) -> TvTuneTarget {
    TvTuneTarget::new(
        ChannelId::parse(format!("ch1_{number:064x}")).unwrap(),
        number,
    )
}

/// Channel 1 in FHD, with HD as Channel 2 and SD as Channel 3.
fn fhd_hd_sd() -> TvTuneTarget {
    let variant = |number, quality| TvQualityVariant {
        channel: target(number).channel,
        quality,
    };
    TvTuneTarget {
        quality: Some(ChannelQuality::Fhd),
        variants: Arc::new([
            variant(3, ChannelQuality::Sd),
            variant(1, ChannelQuality::Fhd),
            variant(2, ChannelQuality::Hd),
        ]),
        ..target(1)
    }
}

fn opens(fixture: &Fixture) -> Vec<ChannelId> {
    fixture
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Open(channel) => Some(channel),
            _ => None,
        })
        .collect()
}

async fn visible(owner: &mut Owner, host: TvHostId) {
    owner.host_started(host).await.unwrap();
    owner
        .command(Command::SetViewports {
            host,
            docked: AndroidPlaybackViewport::parse(40, 24, 640, 360, false).ok(),
            fullscreen: AndroidPlaybackViewport::parse(0, 0, 1920, 1080, true).ok(),
        })
        .await;
}

async fn open(owner: &mut Owner) {
    assert!(owner.drive().await);
    let result = opened(owner.session.as_mut().unwrap().opening.as_mut()).await;
    owner.complete_open(result).await;
}

async fn tune(owner: &mut Owner, target: TvTuneTarget) -> TvPresentationKey {
    owner
        .command(Command::Tune {
            target,
            repeat: false,
        })
        .await;
    present(owner).await
}

/// Opens the selected target and shows its first frame.
async fn present(owner: &mut Owner) -> TvPresentationKey {
    open(owner).await;
    assert!(owner.drive().await);
    let key = owner.current_picture().unwrap().clone();
    owner
        .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);
    key
}

#[tokio::test]
async fn retune_releases_the_exact_picture_before_the_latest_target_and_ignores_old_callbacks() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let first = tune(&mut owner, target(1)).await;
    owner
        .command(Command::Tune {
            target: target(2),
            repeat: false,
        })
        .await;
    owner
        .command(Command::Tune {
            target: target(3),
            repeat: false,
        })
        .await;
    owner
        .presentation_event(
            &first,
            TvPresentationEvent::StreamInterrupted,
            Instant::now(),
        )
        .await;
    assert!(owner.drive().await);
    open(&mut owner).await;
    assert!(owner.drive().await);
    assert_eq!(owner.snapshot.selected, Some(target(3)));
    assert_eq!(
        &fixture.calls()[4..],
        [
            Call::StopTransport,
            Call::StopPicture(TvPresentationStop::ClearPicture),
            Call::Open(target(3).channel),
            Call::StartPicture,
        ]
    );
    owner
        .presentation_event(
            &first,
            TvPresentationEvent::PlayerUnavailable,
            Instant::now(),
        )
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);
}

#[tokio::test]
async fn cleanup_without_confirmation_blocks_new_provider_connections_until_a_successful_stop() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    fixture.0.lock().unwrap().fail_release = true;
    owner
        .command(Command::Tune {
            target: target(2),
            repeat: false,
        })
        .await;
    assert!(owner.drive().await);
    assert_eq!(
        owner.snapshot.phase,
        Phase::Failed {
            failure: Failure::CleanupUnconfirmed,
            can_restart: false
        }
    );
    owner
        .command(Command::Tune {
            target: target(3),
            repeat: false,
        })
        .await;
    assert!(!owner.drive().await);
    assert!(!fixture.calls().contains(&Call::Open(target(3).channel)));

    fixture.0.lock().unwrap().fail_release = false;
    owner.command(Command::Stop).await;
    assert!(owner.drive().await);
    assert_eq!(owner.snapshot.phase, Phase::Idle);
    assert!(!fixture.0.lock().unwrap().picture_open);
}

#[tokio::test]
async fn a_visibility_pause_reopens_the_pinned_session_but_user_pause_survives_home() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let first = tune(&mut owner, target(1)).await;
    owner.host_stopped(1, false, false).await.unwrap();
    assert_eq!(
        owner.snapshot.phase,
        Phase::Paused(TvPauseCause::Visibility)
    );
    assert!(fixture.calls().ends_with(&[
        Call::Lifecycle(false),
        Call::StopPicture(TvPresentationStop::ClearPicture)
    ]));
    visible(&mut owner, 2).await;
    open(&mut owner).await;
    assert!(owner.drive().await);
    let second = owner.current_picture().unwrap().clone();
    assert_eq!(second.identity.session_id(), first.identity.session_id());
    assert_ne!(
        second.identity.stream_handle(),
        first.identity.stream_handle()
    );
    assert_eq!(second.host, 2);
    owner
        .presentation_event(
            &second,
            TvPresentationEvent::PausedElsewhere,
            Instant::now(),
        )
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    owner.host_stopped(2, false, false).await.unwrap();
    visible(&mut owner, 3).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(!owner.drive().await);
}

#[tokio::test]
async fn a_cast_tv_keeps_the_channel_while_windows_come_and_go() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let local = tune(&mut owner, target(1)).await;

    visible(&mut owner, CAST_HOST).await;
    let cast = present(&mut owner).await;
    assert_eq!(cast.host, CAST_HOST);
    assert_eq!(cast.identity.session_id(), local.identity.session_id());

    let calls = fixture.calls().len();
    owner.host_stopped(1, false, false).await.unwrap();
    visible(&mut owner, 2).await;
    owner.host_stopped(2, true, true).await.unwrap();
    visible(&mut owner, 3).await;
    assert_eq!(fixture.calls().len(), calls);
    assert_eq!(owner.snapshot.phase, Phase::Playing);

    // Nobody expects sound from the phone when casting ends.
    owner.host_stopped(CAST_HOST, false, false).await.unwrap();
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    owner.command(Command::Resume).await;
    assert_eq!(present(&mut owner).await.host, 3);

    // Not even halfway through a Channel change.
    visible(&mut owner, CAST_HOST).await;
    present(&mut owner).await;
    owner
        .command(Command::Tune {
            target: target(2),
            repeat: false,
        })
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Stopping);
    owner.host_stopped(CAST_HOST, false, false).await.unwrap();
    assert!(!owner.drive().await);
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn a_tv_that_goes_away_during_a_failed_cleanup_is_gone() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    visible(&mut owner, CAST_HOST).await;
    tune(&mut owner, target(1)).await;
    owner
        .command(Command::Tune {
            target: target(2),
            repeat: false,
        })
        .await;
    fixture.0.lock().unwrap().fail_release = true;
    owner.host_stopped(CAST_HOST, false, false).await.ok();
    assert_eq!(owner.visible_host(), Some(1));
    assert_eq!(
        owner.snapshot.phase,
        Phase::Failed {
            failure: Failure::CleanupUnconfirmed,
            can_restart: false
        }
    );
}

#[tokio::test]
async fn an_unsupported_channel_plays_its_lower_variant_and_then_fails() {
    let (_, mut owner) = setup();
    visible(&mut owner, 1).await;
    let target = TvTuneTarget {
        variants: fhd_hd_sd().variants[1..].into(),
        ..fhd_hd_sd()
    };
    tune(&mut owner, target).await;
    // What this device plays can still be too much for the TV.
    visible(&mut owner, CAST_HOST).await;
    let first = present(&mut owner).await;
    owner
        .presentation_event(
            &first,
            TvPresentationEvent::UnsupportedMedia,
            Instant::now(),
        )
        .await;
    let lowered = present(&mut owner).await;
    assert!(owner.snapshot.quality_fallback);
    owner
        .presentation_event(
            &lowered,
            TvPresentationEvent::UnsupportedMedia,
            Instant::now(),
        )
        .await;
    assert_eq!(
        owner.snapshot.phase,
        Phase::Failed {
            failure: Failure::UnsupportedMedia,
            can_restart: true
        }
    );
    owner.command(Command::Resume).await;
    assert_eq!(owner.snapshot.first_picture, None);
    present(&mut owner).await;
}

#[tokio::test]
async fn a_second_toggle_undoes_the_first() {
    let (_, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    owner.command(Command::TogglePause).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    owner.command(Command::TogglePause).await;
    // The Channel has not started again when the next press comes.
    assert_eq!(owner.snapshot.phase, Phase::Starting);
    owner.command(Command::TogglePause).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn initial_timeouts_walk_every_lower_variant_before_the_finite_recovery_budget() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    fixture
        .0
        .lock()
        .unwrap()
        .fail_open
        .extend([PlaybackAccessError::TimedOut; 6]);
    owner
        .command(Command::Tune {
            target: fhd_hd_sd(),
            repeat: false,
        })
        .await;
    for number in [2, 3] {
        open(&mut owner).await;
        assert!(owner.snapshot.quality_fallback);
        assert_eq!(
            owner.snapshot.selected.as_ref().unwrap().channel,
            target(number).channel
        );
        assert!(
            fixture
                .calls()
                .ends_with(&[Call::Open(target(number - 1).channel), Call::StopTransport])
        );
    }
    for (index, seconds) in [1, 5, 15].into_iter().enumerate() {
        let before = Instant::now();
        open(&mut owner).await;
        let deadline = owner.retry_at.unwrap();
        assert!(deadline >= before + Duration::from_secs(seconds));
        assert!(deadline <= Instant::now() + Duration::from_secs(seconds));
        assert_eq!(
            owner.snapshot.phase,
            Phase::Recovering {
                attempt: index as u8 + 1,
                failure: Failure::SourceTimeout
            }
        );
        owner.on_deadline(deadline).await;
    }
    open(&mut owner).await;
    assert_eq!(
        owner.snapshot.phase,
        Phase::Failed {
            failure: Failure::SourceTimeout,
            can_restart: true
        }
    );
    assert_eq!(owner.snapshot.recovery_attempts, 3);
    assert!(owner.session.is_none());
}

#[tokio::test]
async fn initial_rejections_play_the_next_accepted_variant() {
    for (rejections, number) in [(1, 2), (2, 3)] {
        let (fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        fixture
            .0
            .lock()
            .unwrap()
            .fail_open
            .extend(vec![PlaybackAccessError::Rejected; rejections]);
        owner
            .command(Command::Tune {
                target: fhd_hd_sd(),
                repeat: false,
            })
            .await;
        for _ in 0..rejections {
            open(&mut owner).await;
        }
        present(&mut owner).await;
        assert!(owner.snapshot.quality_fallback);
        assert_eq!(
            owner.snapshot.selected.as_ref().unwrap().channel,
            target(number).channel
        );
        assert_eq!(
            opens(&fixture),
            (1..=number)
                .map(|number| target(number).channel)
                .collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn a_lowered_variant_that_has_settled_is_retried_instead_of_lowered_again() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    fixture
        .0
        .lock()
        .unwrap()
        .fail_open
        .push_back(PlaybackAccessError::Rejected);
    owner
        .command(Command::Tune {
            target: fhd_hd_sd(),
            repeat: false,
        })
        .await;
    open(&mut owner).await;
    let key = present(&mut owner).await;
    let settled = owner.session.as_ref().unwrap().first_frame.unwrap() + EARLY_STALL;

    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, settled)
        .await;
    let recovering = |owner: &Owner, attempt, failure| {
        assert_eq!(owner.snapshot.phase, Phase::Recovering { attempt, failure });
        assert_eq!(
            owner.snapshot.selected.as_ref().unwrap().channel,
            target(2).channel
        );
    };
    recovering(&owner, 1, Failure::StreamInterrupted);

    fixture
        .0
        .lock()
        .unwrap()
        .fail_open
        .push_back(PlaybackAccessError::TimedOut);
    owner.on_deadline(owner.retry_at.unwrap()).await;
    open(&mut owner).await;
    recovering(&owner, 2, Failure::SourceTimeout);
}

#[tokio::test]
async fn a_rejection_is_final_once_no_lower_variant_is_left() {
    for (tuned, rejections, expected_opens) in [
        (target(1), 1, vec![target(1).channel]),
        (
            fhd_hd_sd(),
            3,
            vec![target(1).channel, target(2).channel, target(3).channel],
        ),
    ] {
        let (fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        fixture
            .0
            .lock()
            .unwrap()
            .fail_open
            .extend(vec![PlaybackAccessError::Rejected; rejections]);
        owner
            .command(Command::Tune {
                target: tuned,
                repeat: false,
            })
            .await;
        for _ in 0..rejections {
            open(&mut owner).await;
        }
        assert_eq!(
            owner.snapshot.phase,
            Phase::Failed {
                failure: Failure::SourceRejected,
                can_restart: true,
            }
        );
        assert_eq!(owner.snapshot.recovery_attempts, 0);
        assert!(!owner.drive().await);
        assert_eq!(opens(&fixture), expected_opens);
    }
}

#[tokio::test]
async fn held_center_does_not_fullscreen_and_zap_commits_only_the_latest_target() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    owner
        .command(Command::Zap {
            target: target(2),
            revision: owner.snapshot.zap_revision,
        })
        .await;
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: true,
        })
        .await;
    assert!(!owner.snapshot.controls.fullscreen);
    assert_eq!(owner.snapshot.pending_zap, Some(target(2)));
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    assert!(owner.snapshot.controls.fullscreen);
    assert!(owner.snapshot.pending_zap.is_none());
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Viewport(key, Some(true))])
    );
    let revision = owner.snapshot.zap_revision;
    for number in [2, 3] {
        owner
            .command(Command::Zap {
                target: target(number),
                revision,
            })
            .await;
    }
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    owner.command(Command::Fullscreen).await;
    assert_eq!(owner.snapshot.pending_zap, Some(target(3)));
    let deadline = owner.zap_at.unwrap();
    owner.on_deadline(deadline - Duration::from_millis(1)).await;
    assert_eq!(owner.snapshot.selected, Some(target(1)));
    owner.on_deadline(deadline).await;
    assert_eq!(owner.snapshot.selected, Some(target(3)));
    assert!(owner.snapshot.pending_zap.is_none());
    assert!(owner.drive().await);
    open(&mut owner).await;
    assert!(fixture.calls().ends_with(&[Call::Open(target(3).channel)]));
    assert!(owner.snapshot.controls.fullscreen);
}

#[tokio::test]
async fn pause_and_host_suspension_reject_zaps_from_a_cancelled_sequence() {
    let visibility = |started| Command::HostVisibility {
        host: 1,
        started,
        applied: tokio::sync::oneshot::channel().0,
    };
    for (cancel, resume) in [
        (Command::Pause, Command::Resume),
        (visibility(false), visibility(true)),
    ] {
        let (_, mut owner) = setup();
        visible(&mut owner, 1).await;
        tune(&mut owner, target(1)).await;
        let revision = owner.snapshot.zap_revision;
        owner
            .command(Command::Zap {
                target: target(2),
                revision,
            })
            .await;
        assert_eq!(owner.snapshot.pending_zap, Some(target(2)));

        owner.command(cancel).await;
        owner.command(resume).await;
        assert_eq!(owner.snapshot.selected, Some(target(1)));
        assert!(owner.snapshot.pending_zap.is_none());
        assert_ne!(owner.snapshot.zap_revision, revision);

        owner
            .command(Command::Zap {
                target: target(3),
                revision,
            })
            .await;
        assert!(owner.snapshot.pending_zap.is_none());
        owner
            .command(Command::Zap {
                target: target(2),
                revision: owner.snapshot.zap_revision,
            })
            .await;
        assert_eq!(owner.snapshot.pending_zap, Some(target(2)));
    }
}

#[tokio::test]
async fn a_moving_picture_is_captured_before_it_leaves_its_place() {
    let (fixture, mut owner) = setup();
    fixture.0.lock().unwrap().flies_captured_frame = true;
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    for (command, full) in [
        (Command::Fullscreen, true),
        (Command::ExitFullscreen, false),
    ] {
        owner.command(command).await;
        assert!(
            fixture
                .calls()
                .ends_with(&[Call::Capture, Call::Viewport(key.clone(), Some(full))])
        );
    }
}

#[tokio::test]
async fn a_fullscreen_pause_can_move_the_exact_retained_picture_back_to_the_dock() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    owner.command(Command::Fullscreen).await;
    owner.command(Command::Pause).await;
    owner.command(Command::ExitFullscreen).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(!owner.snapshot.controls.fullscreen);
    assert!(fixture.calls().ends_with(&[
        Call::Viewport(key.clone(), Some(true)),
        Call::Suspend,
        Call::StopPicture(TvPresentationStop::RetainPicture),
        Call::Viewport(key.clone(), Some(false)),
    ]));

    // The Activity can remove the retained picture before the next viewport request.
    fixture.0.lock().unwrap().viewport_unavailable = true;
    owner.command(Command::Fullscreen).await;
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Viewport(key, Some(true))])
    );
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn queued_retunes_and_restart_apply_the_latest_bounds_to_the_retained_picture() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    owner.command(Command::Fullscreen).await;
    // The owner drains queued commands before reconciling a retune.
    for selected in [target(2), target(1)] {
        owner
            .command(Command::Tune {
                target: selected,
                repeat: false,
            })
            .await;
    }
    owner.command(Command::ExitFullscreen).await;
    assert_eq!(owner.snapshot.phase, Phase::Stopping);
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Viewport(key.clone(), Some(true))])
    );

    owner.command(Command::Restart).await;
    assert!(owner.drive().await);
    assert!(fixture.calls().ends_with(&[
        Call::Suspend,
        Call::StopPicture(TvPresentationStop::RetainPicture),
        Call::Viewport(key, Some(false)),
        Call::Reopen,
    ]));
}

#[tokio::test]
async fn finishing_an_activity_clears_the_retired_picture_and_stops_a_user_paused_session() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    owner.command(Command::Pause).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    owner
        .command(Command::HostDestroyed {
            host: 1,
            finishing: true,
        })
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Idle);
    assert!(owner.session.is_none());
    assert!(fixture.calls().ends_with(&[
        Call::Suspend,
        Call::StopPicture(TvPresentationStop::RetainPicture),
        Call::StopTransport,
        Call::StopPicture(TvPresentationStop::ClearPicture),
        Call::Lifecycle(false),
    ]));
}

#[tokio::test]
async fn stopping_a_pending_open_releases_it_without_starting_a_presentation() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let (cancel, blocked) = oneshot::channel();
    {
        let mut engine = fixture.0.lock().unwrap();
        engine.cancel_open = Some(cancel);
        engine.blocked_open = Some(blocked);
    }
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    assert!(owner.drive().await);
    tokio::time::timeout(Duration::from_secs(1), async {
        while !fixture.calls().contains(&Call::Open(target(1).channel)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    owner.command(Command::Stop).await;
    assert!(owner.drive().await);
    assert_eq!(owner.snapshot.phase, Phase::Idle);
    assert!(owner.session.is_none());
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Suspend, Call::StopTransport])
    );
    assert!(!fixture.calls().contains(&Call::StartPicture));
}

#[tokio::test]
async fn viewport_bursts_leave_the_command_queue_available() {
    let (_, owner) = setup();
    let (commands, _inbox) = mpsc::channel(1);
    let runner = super::super::TvPlaybackRunner {
        commands,
        pending_viewports: Arc::clone(&owner.pending_viewports),
        snapshot: owner.published.subscribe(),
    };
    for left in 0..100 {
        let dock = AndroidPlaybackViewport::parse(left, 0, 100, 100, false).unwrap();
        runner.set_viewports(1, Some(dock), None);
    }
    runner.commands().try_send(Command::ExitFullscreen).unwrap();
}

#[tokio::test]
async fn source_change_confirms_release_and_fences_tune_until_the_guard_drops() {
    let (fixture, owner) = setup();
    let (commands, inbox) = mpsc::channel(32);
    let snapshot = owner.published.subscribe();
    let runner = super::super::TvPlaybackRunner {
        pending_viewports: Arc::clone(&owner.pending_viewports),
        commands: commands.clone(),
        snapshot,
    };
    let owner_task = tokio::spawn(owner.run(inbox));
    runner.host_visibility(1, true).await.unwrap();
    commands
        .send(Command::SetViewports {
            host: 1,
            docked: AndroidPlaybackViewport::parse(40, 24, 640, 360, false).ok(),
            fullscreen: None,
        })
        .await
        .unwrap();
    commands
        .send(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        runner
            .subscribe()
            .wait_for(|state| state.transport_token.is_some()),
    )
    .await
    .unwrap()
    .unwrap();

    let guard = runner.stop_for_source_change().await.unwrap();
    assert!(fixture.calls().ends_with(&[
        Call::StopTransport,
        Call::StopPicture(TvPresentationStop::ClearPicture)
    ]));
    commands
        .send(Command::Tune {
            target: target(2),
            repeat: false,
        })
        .await
        .unwrap();
    runner.host_visibility(1, true).await.unwrap();
    assert!(!fixture.calls().contains(&Call::Open(target(2).channel)));

    drop(guard);
    commands
        .send(Command::Tune {
            target: target(3),
            repeat: false,
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        runner
            .subscribe()
            .wait_for(|state| state.transport_token.is_some() && state.selected == Some(target(3))),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(fixture.calls().contains(&Call::Open(target(3).channel)));
    drop(runner);
    drop(commands);
    owner_task.await.unwrap();
}

#[tokio::test]
async fn sampled_failure_does_not_override_the_exact_presentation_event() {
    for (sample, sample_phase, event, failure) in [
        (
            "failed",
            AndroidPlaybackPhase::Failed,
            TvPresentationEvent::PlayerUnavailable,
            Some(Failure::PlayerUnavailable),
        ),
        (
            "stopped",
            AndroidPlaybackPhase::Stopped,
            TvPresentationEvent::StreamInterrupted,
            None,
        ),
    ] {
        let (fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        let high = fhd_hd_sd();
        let key = tune(&mut owner, high.clone()).await;
        fixture.0.lock().unwrap().status_state = Some(sample);
        owner.on_deadline(owner.status_at.unwrap()).await;
        assert_eq!(owner.snapshot.phase, Phase::Playing);
        assert_eq!(owner.snapshot.status.unwrap().phase(), sample_phase);
        assert_eq!(owner.snapshot.selected, Some(high.clone()));
        assert!(!owner.snapshot.quality_fallback);

        owner
            .command(Command::PresentationEvent { key, event })
            .await;
        if let Some(failure) = failure {
            assert_eq!(
                owner.snapshot.phase,
                Phase::Failed {
                    failure,
                    can_restart: true,
                }
            );
            assert_eq!(owner.snapshot.selected, Some(high));
            assert!(!owner.snapshot.quality_fallback);
        } else {
            assert_eq!(owner.snapshot.phase, Phase::Starting);
            assert_eq!(
                owner.snapshot.selected.as_ref().unwrap().channel,
                target(2).channel
            );
            assert!(owner.snapshot.quality_fallback);
        }
    }
}

#[tokio::test]
async fn decoder_deadlines_use_first_frame_progress_and_reset_recovery_after_sixty_seconds() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    {
        let mut engine = fixture.0.lock().unwrap();
        engine.status_state = Some("starting");
        engine.frame_count = Some(0);
    }
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    open(&mut owner).await;
    assert!(owner.drive().await);
    let startup = owner.start_by.unwrap();
    owner.on_deadline(startup - Duration::from_millis(1)).await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);
    fixture.0.lock().unwrap().status_state = Some("failed");
    owner.on_deadline(startup).await;
    assert_eq!(
        owner.snapshot.phase,
        Phase::Recovering {
            attempt: 1,
            failure: Failure::StreamInterrupted
        }
    );

    owner.on_deadline(owner.retry_at.unwrap()).await;
    open(&mut owner).await;
    assert!(owner.drive().await);
    let key = owner.current_picture().unwrap().clone();
    let first = Instant::now();
    owner
        .presentation_event(&key, TvPresentationEvent::FirstFrame, first)
        .await;
    fixture.0.lock().unwrap().status_state = None;
    for elapsed in 1..60 {
        fixture.0.lock().unwrap().frame_count = Some(elapsed);
        owner
            .on_deadline(first + Duration::from_secs(elapsed))
            .await;
        assert_eq!(owner.snapshot.recovery_attempts, 1);
    }
    fixture.0.lock().unwrap().frame_count = Some(60);
    owner.on_deadline(first + Duration::from_secs(60)).await;
    assert_eq!(owner.snapshot.recovery_attempts, 0);
    owner.on_deadline(first + Duration::from_secs(69)).await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);
    let captures = || {
        fixture
            .calls()
            .iter()
            .filter(|c| **c == Call::Capture)
            .count()
    };
    let before_interruption = captures();
    assert!((1..=30).contains(&before_interruption));
    let mut snapshots = owner.published.subscribe();
    let ack = tokio::spawn(async move {
        snapshots
            .wait_for(|s| s.still_handoff.is_some())
            .await
            .unwrap()
            .still_handoff
            .as_ref()
            .unwrap()
            .painted();
    });
    owner.on_deadline(first + Duration::from_secs(70)).await;
    ack.await.unwrap();
    assert_eq!(captures(), before_interruption);
    assert!(owner.snapshot.recovery_frame.is_some());
    let calls = fixture.calls();
    let capture = calls.iter().rposition(|c| *c == Call::Capture).unwrap();
    assert!(calls[capture + 1..].contains(&Call::StopPicture(TvPresentationStop::ClearPicture)));

    assert!(fixture.0.lock().unwrap().retained_picture.is_none());
    assert_eq!(
        owner.snapshot.phase,
        Phase::Recovering {
            attempt: 1,
            failure: Failure::StreamInterrupted
        }
    );
    owner.on_deadline(owner.retry_at.unwrap()).await;
    open(&mut owner).await;
    assert!(owner.drive().await);
    let key = owner.current_picture().unwrap().clone();
    assert!(matches!(owner.snapshot.phase, Phase::Recovering { .. }));
    owner
        .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
        .await;
    assert!(owner.snapshot.recovery_frame.is_none());
    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
        .await;
    assert!(owner.snapshot.recovery_frame.is_some());
    owner.select(target(2), false);
    assert!(owner.snapshot.recovery_frame.is_none());
}

/// Drops the playing stream and returns the wait before the next attempt.
async fn drop_stream(owner: &mut Owner) -> Duration {
    let key = owner.current_picture().unwrap().clone();
    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
        .await;
    owner.retry_at.unwrap() - Instant::now()
}

/// When each attempt comes, in seconds from now, and the failure that ends them
/// while the provider keeps answering with `error`.
async fn attempts_until_given_up(
    fixture: &Fixture,
    owner: &mut Owner,
    error: PlaybackAccessError,
) -> (Vec<u64>, Failure) {
    let began = Instant::now();
    let mut attempts = Vec::new();
    while let Some(at) = owner.retry_at {
        attempts.push((at - began).as_secs());
        tokio::time::advance(at.saturating_duration_since(Instant::now())).await;
        fixture.0.lock().unwrap().fail_open.push_back(error);
        owner.on_deadline(at).await;
        open(owner).await;
    }
    let Phase::Failed { failure, .. } = owner.snapshot.phase else {
        panic!("still {:?}", owner.snapshot.phase);
    };
    (attempts, failure)
}

#[tokio::test(start_paused = true)]
async fn a_dropped_stream_outlasts_an_outage_and_a_provider_that_still_counts_it() {
    for (error, attempts, failure) in [
        (
            PlaybackAccessError::Unavailable,
            vec![0, 1, 6, 11, 16, 21, 31],
            Failure::SourceUnavailable,
        ),
        (
            PlaybackAccessError::Rejected,
            vec![0, 1, 6, 11],
            Failure::SourceRejected,
        ),
        (
            PlaybackAccessError::InvalidResponse,
            vec![0, 1, 6, 11],
            Failure::InvalidSource,
        ),
    ] {
        let (fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        tune(&mut owner, target(1)).await;
        drop_stream(&mut owner).await;
        assert_eq!(
            attempts_until_given_up(&fixture, &mut owner, error).await,
            (attempts, failure)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn only_the_provider_is_undecided_during_a_reconnect() {
    for (event, lowered) in [
        (TvPresentationEvent::PlayerUnavailable, false),
        (TvPresentationEvent::UnsupportedMedia, true),
    ] {
        let (_, mut owner) = setup();
        visible(&mut owner, 1).await;
        let key = tune(&mut owner, fhd_hd_sd()).await;
        let settled = owner.session.as_ref().unwrap().first_frame.unwrap() + EARLY_STALL;
        owner
            .presentation_event(&key, TvPresentationEvent::StreamInterrupted, settled)
            .await;
        // What played on this device can be too much for the TV.
        visible(&mut owner, CAST_HOST).await;
        owner.on_deadline(owner.retry_at.unwrap()).await;
        open(&mut owner).await;
        assert!(owner.drive().await);
        let key = owner.current_picture().unwrap().clone();
        owner.presentation_event(&key, event, Instant::now()).await;
        assert_eq!(owner.snapshot.quality_fallback, lowered);
        assert_eq!(
            matches!(owner.snapshot.phase, Phase::Failed { .. }),
            !lowered
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_channel_that_needed_a_second_start_reconnects_like_any_other() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    owner.select(target(1), false);
    let refuse = |error| fixture.0.lock().unwrap().fail_open.push_back(error);
    refuse(PlaybackAccessError::Unavailable);
    open(&mut owner).await;
    owner.on_deadline(owner.retry_at.unwrap()).await;
    present(&mut owner).await;
    assert_eq!(drop_stream(&mut owner).await, Duration::from_secs(1));
    refuse(PlaybackAccessError::Rejected);
    owner.on_deadline(owner.retry_at.unwrap()).await;
    open(&mut owner).await;
    assert!(matches!(owner.snapshot.phase, Phase::Recovering { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_after_the_reconnect_succeeded_fails_at_once() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    drop_stream(&mut owner).await;
    owner.on_deadline(owner.retry_at.unwrap()).await;
    present(&mut owner).await;
    owner.command(Command::Pause).await;
    owner.command(Command::Resume).await;
    fixture
        .0
        .lock()
        .unwrap()
        .fail_open
        .push_back(PlaybackAccessError::Rejected);
    open(&mut owner).await;
    assert!(matches!(
        owner.snapshot.phase,
        Phase::Failed {
            failure: Failure::SourceRejected,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn repeated_drops_share_one_budget_until_the_picture_is_stable() {
    let (_, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    for seconds in [0, 1, 5] {
        assert_eq!(drop_stream(&mut owner).await, Duration::from_secs(seconds));
        owner.on_deadline(owner.retry_at.unwrap()).await;
        present(&mut owner).await;
    }
    let first_frame = owner.session.as_ref().unwrap().first_frame.unwrap();
    owner.session.as_mut().unwrap().last_frame = Some(first_frame + STABLE_TIME);
    owner.on_deadline(first_frame + STABLE_TIME).await;
    assert_eq!(drop_stream(&mut owner).await, Duration::ZERO);
}

#[tokio::test]
async fn a_parked_picture_recovers_with_its_cached_still() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    owner.session.as_mut().unwrap().clean_frame = Some(Arc::new(TvRecoveryFrame {
        width: 1,
        height: 1,
        bgra: vec![7; 4],
    }));
    // The Guide parks the native picture while it flies a still.
    owner
        .command(Command::SetViewports {
            host: 1,
            docked: None,
            fullscreen: None,
        })
        .await;
    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
        .await;
    assert_eq!(
        owner
            .snapshot
            .recovery_frame
            .as_ref()
            .map(|frame| frame.bgra[0]),
        Some(7)
    );
    assert!(!fixture.calls().contains(&Call::Capture));
}

#[tokio::test]
async fn a_stalled_capture_does_not_hold_up_the_next_command() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    fixture.0.lock().unwrap().stall_capture = true;
    tokio::time::timeout(Duration::from_millis(500), async {
        assert!(owner.capture_frame(key).await.is_none());
        owner.command(Command::Pause).await;
    })
    .await
    .expect("pause waited for the abandoned capture");
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn failed_capture_keeps_the_confirmed_native_picture() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    fixture.0.lock().unwrap().fail_capture = true;
    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
        .await;
    assert!(owner.snapshot.recovery_frame.is_none());
    assert_eq!(
        fixture.0.lock().unwrap().retained_picture.as_ref(),
        Some(&key)
    );
}

#[tokio::test]
async fn visible_host_handoffs_preserve_the_pending_recovery_deadline_and_budget() {
    let (_, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    owner
        .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
        .await;
    let original_deadline = owner.retry_at.unwrap();

    visible(&mut owner, 2).await;
    owner.host_stopped(2, false, false).await.unwrap();
    assert_eq!(owner.visible_host(), Some(1));
    assert_eq!(owner.retry_at, Some(original_deadline));
    assert_eq!(owner.snapshot.recovery_attempts, 1);
    owner
        .on_deadline(original_deadline - Duration::from_millis(1))
        .await;
    assert_eq!(
        owner.snapshot.phase,
        Phase::Recovering {
            attempt: 1,
            failure: Failure::StreamInterrupted,
        }
    );
    owner.on_deadline(original_deadline).await;
    assert!(matches!(owner.snapshot.phase, Phase::Recovering { .. }));
}

#[tokio::test]
async fn pausing_retires_the_live_status() {
    let (_, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    owner.on_deadline(owner.status_at.unwrap()).await;
    assert_eq!(
        owner.snapshot.status.unwrap().phase(),
        AndroidPlaybackPhase::Playing
    );

    owner.command(Command::Pause).await;

    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(owner.snapshot.status.is_none());
}

#[tokio::test]
async fn frame_samples_update_diagnostics_without_notifying_viewers() {
    let (fixture, mut owner) = setup();
    let mut updates = owner.published.subscribe();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    owner.on_deadline(owner.status_at.unwrap()).await;
    owner.publish();
    assert_eq!(updates.borrow_and_update().phase, Phase::Playing);

    fixture.0.lock().unwrap().frame_count = Some(2);
    owner.on_deadline(owner.status_at.unwrap()).await;
    owner.publish();

    assert_eq!(updates.borrow().status.unwrap().decoded_frames(), 2);
    assert!(!updates.has_changed().unwrap());

    owner.command(Command::Pause).await;
    owner.publish();
    assert!(updates.has_changed().unwrap());
    let snapshot = updates.borrow_and_update();
    assert_eq!(snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(snapshot.status.is_none());
}

#[tokio::test]
async fn changing_the_inactive_viewport_keeps_the_current_picture_in_place() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    let before = fixture.calls().len();

    owner
        .command(Command::SetViewports {
            host: 1,
            docked: AndroidPlaybackViewport::parse(40, 24, 640, 360, false).ok(),
            fullscreen: None,
        })
        .await;

    assert_eq!(fixture.calls().len(), before);
    owner.command(Command::Fullscreen).await;
    assert_eq!(&fixture.calls()[before..], &[Call::Viewport(key, None)]);
}

#[tokio::test]
async fn missing_geometry_hides_the_exact_live_or_retained_picture() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let key = tune(&mut owner, target(1)).await;
    let before = fixture.calls().len();

    owner
        .command(Command::SetViewports {
            host: 1,
            docked: None,
            fullscreen: None,
        })
        .await;
    assert_eq!(
        &fixture.calls()[before..],
        &[Call::Viewport(key.clone(), None)]
    );
    assert_eq!(owner.snapshot.phase, Phase::Playing);

    owner.command(Command::Pause).await;
    owner
        .command(Command::SetViewports {
            host: 1,
            docked: Some(AndroidPlaybackViewport::parse(40, 24, 640, 360, false).unwrap()),
            fullscreen: None,
        })
        .await;
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Viewport(key.clone(), Some(false))])
    );
    owner.command(Command::Fullscreen).await;
    assert!(fixture.calls().ends_with(&[Call::Viewport(key, None)]));
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn suspension_can_cancel_an_admitted_reopen_with_no_provider_reply() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    tune(&mut owner, target(1)).await;
    owner.command(Command::Pause).await;

    let (cancel, blocked) = oneshot::channel();
    {
        let mut engine = fixture.0.lock().unwrap();
        engine.cancel_open = Some(cancel);
        engine.blocked_open = Some(blocked);
    }
    owner.command(Command::Resume).await;
    assert!(owner.drive().await);
    assert!(fixture.calls().ends_with(&[Call::Reopen]));
    tokio::time::timeout(Duration::from_secs(1), owner.command(Command::Pause))
        .await
        .unwrap();

    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(fixture.calls().ends_with(&[Call::Reopen, Call::Suspend]));
    assert!(!fixture.0.lock().unwrap().transport_open);
}

#[tokio::test]
async fn start_rejection_clears_the_previous_retained_picture() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let old = tune(&mut owner, target(1)).await;
    owner.command(Command::Pause).await;
    {
        let mut engine = fixture.0.lock().unwrap();
        assert_eq!(engine.retained_picture, Some(old));
        engine.fail_start_picture = true;
    }

    owner.command(Command::Resume).await;
    open(&mut owner).await;
    assert!(owner.drive().await);

    assert_eq!(
        owner.snapshot.phase,
        Phase::Recovering {
            attempt: 1,
            failure: Failure::PresentationUnavailable,
        }
    );
    assert!(fixture.0.lock().unwrap().retained_picture.is_none());
}

#[tokio::test]
async fn layout_loss_and_restore_do_not_arm_a_decoder_deadline_during_provider_open() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    let (cancel, blocked) = oneshot::channel();
    {
        let mut engine = fixture.0.lock().unwrap();
        engine.cancel_open = Some(cancel);
        engine.blocked_open = Some(blocked);
    }
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    assert!(owner.drive().await);
    owner
        .command(Command::SetViewports {
            host: 1,
            docked: None,
            fullscreen: None,
        })
        .await;
    assert!(!owner.drive().await);
    visible(&mut owner, 1).await;
    assert!(!owner.drive().await);

    owner.on_deadline(Instant::now() + START_TIMEOUT).await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);
    assert_eq!(owner.next_deadline(), None);
    assert!(fixture.calls().ends_with(&[Call::Open(target(1).channel)]));

    owner.command(Command::Pause).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
}

#[tokio::test]
async fn sampled_pause_resets_start_and_stall_watchdogs_until_rendering_resumes() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    owner
        .command(Command::Tune {
            target: target(1),
            repeat: false,
        })
        .await;
    open(&mut owner).await;
    assert!(owner.drive().await);

    fixture.0.lock().unwrap().status_state = Some("paused");
    let startup = owner.start_by.unwrap();
    owner.on_deadline(startup).await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);
    owner.on_deadline(startup + START_TIMEOUT).await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);

    fixture.0.lock().unwrap().status_state = Some("playing");
    let first = startup + START_TIMEOUT + STATUS_INTERVAL;
    owner.on_deadline(first).await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);

    fixture.0.lock().unwrap().status_state = Some("paused");
    let resumed = first + STALL_TIMEOUT;
    owner.on_deadline(resumed).await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);

    fixture.0.lock().unwrap().status_state = Some("playing");
    owner
        .on_deadline(resumed + STALL_TIMEOUT - STATUS_INTERVAL)
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);
    owner.on_deadline(resumed + STALL_TIMEOUT).await;
    assert!(matches!(owner.snapshot.phase, Phase::Recovering { .. }));
}

#[tokio::test]
async fn generic_presentation_ack_errors_use_the_recovery_budget_without_downgrading() {
    for operation in ["start", "status", "controls", "viewport"] {
        let (fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        let high = fhd_hd_sd();
        if operation == "start" {
            fixture.0.lock().unwrap().fail_start_picture = true;
            owner
                .command(Command::Tune {
                    target: high.clone(),
                    repeat: false,
                })
                .await;
            open(&mut owner).await;
            assert!(owner.drive().await);
        } else {
            tune(&mut owner, high.clone()).await;
            match operation {
                "status" => {
                    fixture.0.lock().unwrap().status_unavailable = true;
                    owner.on_deadline(owner.status_at.unwrap()).await;
                }
                "controls" => {
                    fixture.0.lock().unwrap().controls_unavailable = true;
                    owner.command(Command::ToggleMute).await;
                }
                "viewport" => {
                    fixture.0.lock().unwrap().viewport_unavailable = true;
                    owner.command(Command::Fullscreen).await;
                }
                _ => unreachable!(),
            }
        }

        assert_eq!(owner.snapshot.selected, Some(high));
        assert!(!owner.snapshot.quality_fallback);
        assert_eq!(owner.snapshot.recovery_attempts, 1, "{operation}");
        assert_eq!(
            owner.snapshot.phase,
            Phase::Recovering {
                attempt: 1,
                failure: Failure::PresentationUnavailable,
            },
            "{operation}"
        );
        assert!(!fixture.0.lock().unwrap().transport_open);
    }
}
