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
    presented: Option<TvPresentationKey>,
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
        key: TvPresentationKey,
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
            engine.presented = Some(key);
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

fn fhd_with_hd_lower() -> TvTuneTarget {
    TvTuneTarget {
        quality: Some(ChannelQuality::Fhd),
        lower: Some(TvQualityVariant {
            channel: target(2).channel,
            quality: ChannelQuality::Hd,
        }),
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
        .presentation_event(&first, TvPresentationEvent::Ended, Instant::now())
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Starting);
}

/// `(selected, Stopping)` is a switch to the selected Channel: the owner
/// starts it once the old session stops, while a Tune of it fills the
/// screen. Home's card for that Channel therefore sends nothing.
#[tokio::test]
async fn a_tune_of_the_channel_being_switched_to_fills_the_screen() {
    for tune_again in [false, true] {
        let (_fixture, mut owner) = setup();
        visible(&mut owner, 1).await;
        tune(&mut owner, target(1)).await;
        owner
            .command(Command::Tune {
                target: target(2),
                repeat: false,
            })
            .await;
        assert_eq!(owner.snapshot.phase, Phase::Stopping);
        assert_eq!(owner.snapshot.selected, Some(target(2)));
        if tune_again {
            owner
                .command(Command::Tune {
                    target: target(2),
                    repeat: false,
                })
                .await;
        }
        assert!(owner.drive().await);
        assert_eq!(owner.snapshot.phase, Phase::Starting);
        open(&mut owner).await;
        assert!(owner.drive().await);
        assert_eq!(owner.snapshot.selected, Some(target(2)));
        assert_eq!(owner.snapshot.controls.fullscreen, tune_again);
    }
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
        .presentation_event(&second, TvPresentationEvent::AudioFocusLost, Instant::now())
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    owner.host_stopped(2, false, false).await.unwrap();
    visible(&mut owner, 3).await;
    assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
    assert!(!owner.drive().await);
}

#[tokio::test]
async fn an_initial_timeout_uses_one_lower_variant_before_the_finite_recovery_budget() {
    let (fixture, mut owner) = setup();
    visible(&mut owner, 1).await;
    fixture
        .0
        .lock()
        .unwrap()
        .fail_open
        .extend([PlaybackAccessError::TimedOut; 5]);
    owner
        .command(Command::Tune {
            target: fhd_with_hd_lower(),
            repeat: false,
        })
        .await;
    open(&mut owner).await;
    assert_eq!(
        owner.snapshot.quality_fallback,
        Some((ChannelQuality::Fhd, ChannelQuality::Hd))
    );
    assert_eq!(
        owner.snapshot.selected.as_ref().unwrap().channel,
        target(2).channel
    );
    assert!(
        fixture
            .calls()
            .ends_with(&[Call::Open(target(1).channel), Call::StopTransport])
    );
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
async fn an_initial_rejection_plays_the_lower_variant() {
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
            target: fhd_with_hd_lower(),
            repeat: false,
        })
        .await;
    open(&mut owner).await;
    assert_eq!(
        owner.snapshot.quality_fallback,
        Some((ChannelQuality::Fhd, ChannelQuality::Hd))
    );

    open(&mut owner).await;
    assert!(owner.drive().await);
    let key = owner.current_picture().unwrap().clone();
    owner
        .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
        .await;
    assert_eq!(owner.snapshot.phase, Phase::Playing);
    assert_eq!(
        owner.snapshot.selected.as_ref().unwrap().channel,
        target(2).channel
    );
    assert_eq!(opens(&fixture), [target(1).channel, target(2).channel]);
}

#[tokio::test]
async fn a_rejection_is_final_once_no_lower_variant_is_left() {
    for (tuned, rejections, expected_opens) in [
        (target(1), 1, vec![target(1).channel]),
        (
            fhd_with_hd_lower(),
            2,
            vec![target(1).channel, target(2).channel],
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
        viewings: None,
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
        viewings: None,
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
            TvPresentationEvent::Ended,
            Some(Failure::Ended),
        ),
        (
            "stopped",
            AndroidPlaybackPhase::Stopped,
            TvPresentationEvent::Ended,
            Some(Failure::Ended),
        ),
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
        let high = fhd_with_hd_lower();
        let key = tune(&mut owner, high.clone()).await;
        fixture.0.lock().unwrap().status_state = Some(sample);
        owner.on_deadline(owner.status_at.unwrap()).await;
        assert_eq!(owner.snapshot.phase, Phase::Playing);
        assert_eq!(owner.snapshot.status.unwrap().phase(), sample_phase);
        assert_eq!(owner.snapshot.selected, Some(high.clone()));
        assert_eq!(owner.snapshot.quality_fallback, None);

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
            assert_eq!(owner.snapshot.quality_fallback, None);
        } else {
            assert_eq!(owner.snapshot.phase, Phase::Starting);
            assert_eq!(
                owner.snapshot.selected.as_ref().unwrap().channel,
                target(2).channel
            );
            assert_eq!(
                owner.snapshot.quality_fallback,
                Some((ChannelQuality::Fhd, ChannelQuality::Hd))
            );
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
        let high = fhd_with_hd_lower();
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
        assert_eq!(owner.snapshot.quality_fallback, None);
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

mod viewing_signals {
    use crate::{
        AudioTrack, AudioTrackId,
        selected_transport_stream::AudioCodec,
        watch_history::{ViewingMessage, ViewingReporter, ViewingSignal},
    };
    use chrono::{DateTime, Utc};
    use sparrow_core::{Clock, SystemClock};

    use super::*;

    use ViewingSignal::{PictureConfirmed, PictureLost, SessionEnded};

    fn recorded() -> (Arc<Fixture>, Owner, mpsc::UnboundedReceiver<ViewingMessage>) {
        recorded_with(Arc::new(SystemClock))
    }

    fn recorded_with(
        wall: Arc<dyn Clock>,
    ) -> (Arc<Fixture>, Owner, mpsc::UnboundedReceiver<ViewingMessage>) {
        let fixture = Arc::new(Fixture::default());
        let (viewings, signals) = mpsc::unbounded_channel();
        let owner = fixture
            .owner()
            .with_viewing_signals(ViewingReporter::new(viewings, wall));
        (fixture, owner, signals)
    }

    /// A wall clock the test sets by hand.
    struct SetClock(Mutex<DateTime<Utc>>);

    #[async_trait::async_trait]
    impl Clock for SetClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }

        async fn wait_until(&self, _: DateTime<Utc>) {}
    }

    /// The signals sent since the last call, checking that time never runs
    /// backwards.
    fn take(signals: &mut mpsc::UnboundedReceiver<ViewingMessage>) -> Vec<ViewingSignal> {
        let mut taken = Vec::new();
        let mut last = None;
        while let Ok(message) = signals.try_recv() {
            let ViewingMessage::Signal { at, signal, .. } = message else {
                panic!("the owner sends only signals");
            };
            assert!(last.is_none_or(|last| last <= at));
            last = Some(at);
            taken.push(signal);
        }
        taken
    }

    fn confirmed(number: u32) -> ViewingSignal {
        PictureConfirmed(target(number).channel)
    }

    /// A visible host and a confirmed picture of Channel 1.
    async fn playing() -> (
        Arc<Fixture>,
        Owner,
        mpsc::UnboundedReceiver<ViewingMessage>,
        TvPresentationKey,
    ) {
        let (fixture, mut owner, mut signals) = recorded();
        visible(&mut owner, 1).await;
        let key = tune(&mut owner, target(1)).await;
        assert_eq!(take(&mut signals), [confirmed(1)]);
        (fixture, owner, signals, key)
    }

    /// Tunes while a session is still open: the old one is released first.
    async fn retune(owner: &mut Owner, target: TvTuneTarget) {
        owner
            .command(Command::Tune {
                target,
                repeat: false,
            })
            .await;
        assert!(owner.drive().await);
        open(owner).await;
        assert!(owner.drive().await);
        let key = owner.current_picture().unwrap().clone();
        owner
            .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
            .await;
        assert_eq!(owner.snapshot.phase, Phase::Playing);
    }

    #[tokio::test]
    async fn a_signal_carries_the_wall_clock_read_at_its_transition() {
        let noon = DateTime::parse_from_rfc3339("2026-12-05T12:00:00Z")
            .unwrap()
            .to_utc();
        let wall = Arc::new(SetClock(Mutex::new(noon)));
        let (_, mut owner, mut signals) = recorded_with(wall.clone());
        visible(&mut owner, 1).await;
        tune(&mut owner, target(1)).await;
        owner.command(Command::Pause).await;
        // The clock moves on before the queue is read.
        *wall.0.lock().unwrap() = noon + Duration::from_secs(3_600);
        let walls: Vec<DateTime<Utc>> = std::iter::from_fn(|| signals.try_recv().ok())
            .map(|message| match message {
                ViewingMessage::Signal { wall, .. } => wall,
                ViewingMessage::Flush(_) | ViewingMessage::Clear(_) => {
                    panic!("the owner sends only signals")
                }
            })
            .collect();
        assert_eq!(walls, [noon, noon]);
    }

    /// A status poll hands the owner the instant the poll began; the picture
    /// is confirmed only after the host has acknowledged, and the viewing
    /// starts there, on both clocks.
    #[tokio::test]
    async fn a_picture_is_confirmed_when_the_transition_happens_not_when_its_poll_began() {
        let (_, mut owner, mut signals) = recorded();
        visible(&mut owner, 1).await;
        owner
            .command(Command::Tune {
                target: target(1),
                repeat: false,
            })
            .await;
        open(&mut owner).await;
        assert!(owner.drive().await);
        let key = owner.current_picture().unwrap().clone();
        let poll_began = Instant::now();
        let transition_after = std::time::Instant::now();
        owner
            .presentation_event(&key, TvPresentationEvent::FirstFrame, poll_began)
            .await;
        let Ok(ViewingMessage::Signal { at, signal, .. }) = signals.try_recv() else {
            panic!("the first picture is reported");
        };
        assert_eq!(signal, confirmed(1));
        assert!(at >= transition_after);
    }

    #[tokio::test]
    async fn stopping_ends_the_session_once() {
        let (_, mut owner, mut signals, _) = playing().await;
        owner.command(Command::Stop).await;
        assert!(owner.drive().await);
        assert_eq!(owner.snapshot.phase, Phase::Idle);
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }

    #[tokio::test]
    async fn a_stop_then_a_tune_to_the_same_channel_ends_between_two_pictures() {
        let (_, mut owner, mut signals, _) = playing().await;
        owner.command(Command::Stop).await;
        retune(&mut owner, target(1)).await;
        assert_eq!(
            take(&mut signals),
            [PictureLost, SessionEnded, confirmed(1)]
        );
    }

    #[tokio::test]
    async fn a_retune_or_quality_switch_does_not_end_the_session() {
        let (_, mut owner, mut signals, _) = playing().await;
        retune(&mut owner, target(2)).await;
        assert_eq!(take(&mut signals), [PictureLost, confirmed(2)]);
    }

    #[tokio::test]
    async fn an_early_stall_falls_back_to_the_lower_variant_without_ending() {
        let (_, mut owner, mut signals) = recorded();
        visible(&mut owner, 1).await;
        let high = TvTuneTarget {
            quality: Some(ChannelQuality::Fhd),
            lower: Some(TvQualityVariant {
                channel: target(2).channel,
                quality: ChannelQuality::Hd,
            }),
            ..target(1)
        };
        let key = tune(&mut owner, high).await;
        owner
            .command(Command::PresentationEvent {
                key,
                event: TvPresentationEvent::StreamInterrupted,
            })
            .await;
        assert_eq!(
            owner.snapshot.quality_fallback.map(|(_, to)| to),
            Some(ChannelQuality::Hd)
        );
        open(&mut owner).await;
        assert!(owner.drive().await);
        let key = owner.current_picture().unwrap().clone();
        owner
            .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
            .await;
        assert_eq!(
            take(&mut signals),
            [confirmed(1), PictureLost, confirmed(2)]
        );
    }

    #[tokio::test]
    async fn a_user_pause_loses_the_picture_and_hiding_reports_nothing_more() {
        let (_, mut owner, mut signals, _) = playing().await;
        owner.command(Command::Pause).await;
        assert_eq!(take(&mut signals), [PictureLost]);
        owner.host_stopped(1, false, false).await.unwrap();
        assert_eq!(owner.snapshot.phase, Phase::Paused(TvPauseCause::User));
        visible(&mut owner, 2).await;
        assert_eq!(take(&mut signals), []);
    }

    #[tokio::test]
    async fn hiding_a_playing_picture_loses_it() {
        let (_, mut owner, mut signals, _) = playing().await;
        owner.host_stopped(1, false, false).await.unwrap();
        assert_eq!(
            owner.snapshot.phase,
            Phase::Paused(TvPauseCause::Visibility)
        );
        assert_eq!(take(&mut signals), [PictureLost]);
    }

    #[tokio::test]
    async fn a_handoff_between_visible_hosts_is_not_a_departure() {
        let (_, mut owner, mut signals, _) = playing().await;
        visible(&mut owner, 2).await;
        open(&mut owner).await;
        assert!(owner.drive().await);
        let key = owner.current_picture().unwrap().clone();
        owner
            .presentation_event(&key, TvPresentationEvent::FirstFrame, Instant::now())
            .await;
        owner.host_stopped(1, false, false).await.unwrap();
        assert_eq!(take(&mut signals), [PictureLost, confirmed(1)]);
    }

    #[tokio::test]
    async fn finishing_the_activity_ends_the_session() {
        let (_, mut owner, mut signals, _) = playing().await;
        owner
            .command(Command::HostDestroyed {
                host: 1,
                finishing: true,
            })
            .await;
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }

    #[tokio::test]
    async fn recovery_and_restart_lose_the_picture_without_ending() {
        let (_, mut owner, mut signals, key) = playing().await;
        owner
            .presentation_event(&key, TvPresentationEvent::StreamInterrupted, Instant::now())
            .await;
        assert!(matches!(owner.snapshot.phase, Phase::Recovering { .. }));
        assert_eq!(take(&mut signals), [PictureLost]);

        let (_, mut owner, mut signals, _) = playing().await;
        owner.command(Command::Restart).await;
        assert_eq!(owner.snapshot.phase, Phase::Starting);
        assert_eq!(take(&mut signals), [PictureLost]);
    }

    #[tokio::test]
    async fn replacing_the_audio_track_loses_the_picture_without_ending() {
        let (_, mut owner, mut signals, _) = playing().await;
        let track = AudioTrackId::parse(format!("atrk1_{:032x}", 7)).unwrap();
        owner.snapshot.audio = Some(TvPlaybackAudio {
            tracks: vec![AudioTrack::fixture(
                track.clone(),
                None,
                None,
                AudioCodec::AacAdts,
                false,
            )],
            selection: AudioSelection::None,
            preference_status: None,
        });
        let token = owner.snapshot.transport_token.unwrap();
        owner.command(Command::SelectAudio { token, track }).await;
        assert_eq!(owner.snapshot.phase, Phase::ReplacingAudio);
        assert_eq!(take(&mut signals), [PictureLost]);
    }

    #[tokio::test]
    async fn a_terminal_failure_ends_the_session() {
        let (_, mut owner, mut signals, key) = playing().await;
        owner
            .presentation_event(&key, TvPresentationEvent::Ended, Instant::now())
            .await;
        assert!(matches!(owner.snapshot.phase, Phase::Failed { .. }));
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }

    #[tokio::test]
    async fn unconfirmed_cleanup_ends_the_session() {
        let (fixture, mut owner, mut signals, _) = playing().await;
        fixture.0.lock().unwrap().fail_release = true;
        owner
            .command(Command::Tune {
                target: target(2),
                repeat: false,
            })
            .await;
        assert!(owner.drive().await);
        assert!(owner.cleanup_is_blocked());
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }

    #[tokio::test]
    async fn a_source_change_ends_the_session() {
        let (_, mut owner, mut signals, _) = playing().await;
        let (released, _confirmation) = oneshot::channel();
        let (_guard, resume) = oneshot::channel();
        owner
            .command(Command::StopForSourceChange { released, resume })
            .await;
        assert_eq!(owner.snapshot.phase, Phase::Idle);
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }

    #[tokio::test]
    async fn closing_the_command_queue_ends_the_session() {
        let (_, owner, mut signals, _) = playing().await;
        let (commands, inbox) = mpsc::channel(1);
        drop(commands);
        owner.run(inbox).await;
        assert_eq!(take(&mut signals), [PictureLost, SessionEnded]);
    }
}

mod watch_history_end_to_end {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    use sparrow_core::{ChannelQuery, PageLimit, PageRequest};
    use sparrow_installed_catalog::{
        CatalogStartupError, InstalledCatalog, SourceConfigurationUpdate,
    };

    use futures_util::FutureExt;
    use sparrow_core::ChannelSummary;

    use crate::{
        tv::TvPlaybackRunner,
        watch_history::{
            ViewingMessage, ViewingSignal, ViewingSignals, WatchPolicy, record_watch_history,
        },
    };

    use super::*;

    /// Serves one invented playlist once on loopback.
    fn serve_playlist(body: String) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            assert!(stream.read(&mut request).unwrap() > 0);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body.as_bytes()).unwrap();
        });
        (format!("http://{address}/catalog.m3u"), server)
    }

    /// An installed catalog of one invented Channel, `Fjord Sport HD`.
    async fn fjord_catalog(data: &std::path::Path) -> (Arc<InstalledCatalog>, ChannelSummary) {
        let (catalog, channels) =
            catalog_of(data, &[("Fjordline", "Fjord Sport HD".to_owned())]).await;
        (catalog, channels[0].clone())
    }

    /// An installed catalog of `channels`, each a Channel Group and a name,
    /// and its Channels in catalog order.
    async fn catalog_of(
        data: &std::path::Path,
        channels: &[(&str, String)],
    ) -> (Arc<InstalledCatalog>, Vec<ChannelSummary>) {
        let catalog = InstalledCatalog::prepare(data)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        let mut playlist = String::from("#EXTM3U\n");
        for (index, (group, name)) in channels.iter().enumerate() {
            playlist.push_str(&format!(
                "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://media.fixture.invalid/{index}\n"
            ));
        }
        let (location, server) = serve_playlist(playlist);
        catalog
            .replace_configuration(SourceConfigurationUpdate::parse(location, None).unwrap())
            .await
            .unwrap();
        server.join().unwrap();
        let listed = catalog
            .core()
            .list_channels(ChannelQuery::all(PageRequest::first(
                PageLimit::new(PageLimit::MAX).unwrap(),
            )))
            .unwrap()
            .items()
            .to_vec();
        (catalog, listed)
    }

    fn noon() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-12-05T12:00:00Z")
            .unwrap()
            .to_utc()
    }

    fn read_json(path: &std::path::Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// A recording runner whose recorder counts a viewing from its first
    /// picture, playing `channel` once its first frame is presented.
    async fn playing(
        catalog: &Arc<InstalledCatalog>,
        channel: &ChannelSummary,
    ) -> (
        TvPlaybackRunner,
        tokio::task::JoinHandle<Result<(), sparrow_installed_catalog::WatchHistoryError>>,
    ) {
        let fixture = Arc::new(Fixture::default());
        let (viewings, signals) = mpsc::unbounded_channel();
        let runner = TvPlaybackRunner::launch(
            &tokio::runtime::Handle::current(),
            fixture.owner(),
            Some(viewings),
        );
        let recording = tokio::spawn(record_watch_history(
            Arc::clone(catalog),
            Some(ViewingSignals(signals)),
            WatchPolicy {
                minimum: Duration::ZERO,
                ..WatchPolicy::STANDARD
            },
        ));
        let commands = runner.commands();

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
                target: TvTuneTarget::new(channel.id().clone(), channel.number()),
                repeat: false,
            })
            .await
            .unwrap();
        let mut updates = runner.subscribe();
        updates
            .wait_for(|state| state.transport_token.is_some())
            .await
            .unwrap();
        let key = fixture.0.lock().unwrap().presented.clone().unwrap();
        commands
            .send(Command::PresentationEvent {
                key,
                event: TvPresentationEvent::FirstFrame,
            })
            .await
            .unwrap();
        updates
            .wait_for(|state| state.phase == Phase::Playing)
            .await
            .unwrap();
        (runner, recording)
    }

    #[tokio::test]
    async fn a_viewing_from_first_frame_to_stop_is_on_disk_after_the_flush() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let (runner, recording) = playing(&catalog, &channel).await;
        runner.stop().await.unwrap();
        runner.flush_watch_history().await;

        let root = catalog.private_root();
        let stored = read_json(&root.join("watch-history-v1.json"));
        let records = stored["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["channelName"], "Fjord Sport");
        assert_eq!(records[0]["group"], "Fjordline");
        assert_eq!(records[0].get("subject"), None);
        assert!(!root.join("watch-open-v1.json").exists());
        assert_eq!(catalog.watch_history().records().len(), 1);

        // The recorder ends once the runner and its owner are gone.
        drop(runner);
        assert_eq!(recording.await.unwrap(), Ok(()));
    }

    /// Watch History records an Event's start, which is its latest
    /// Carrier's, even for a viewing of a Carrier that started earlier.
    #[tokio::test]
    async fn a_viewing_of_a_pre_show_records_the_events_start() {
        let data = tempfile::TempDir::new().unwrap();
        let today = chrono::Utc::now().date_naive();
        let listing = |time: &str| {
            format!(
                "NEXT | ALPHA FC VS BETA UNITED | {} {time} UTC | PPV 1",
                today.format("%a %d %b")
            )
        };
        let (catalog, channels) = catalog_of(
            data.path(),
            &[
                ("Fjordline", listing("10:00")),
                ("Tideline", listing("10:55")),
            ],
        )
        .await;
        let pre_show = channels
            .iter()
            .find(|channel| channel.name().contains("10:00"))
            .unwrap();
        let (runner, recording) = playing(&catalog, pre_show).await;
        runner.stop().await.unwrap();
        runner.flush_watch_history().await;

        let stored = read_json(&catalog.private_root().join("watch-history-v1.json"));
        let kickoff = today.and_hms_opt(10, 55, 0).unwrap().and_utc();
        assert_eq!(
            stored["records"][0]["subject"]["startsAt"],
            kickoff.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
        );
        drop(runner);
        assert_eq!(recording.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn a_clear_then_a_stop_then_a_flush_are_each_acknowledged() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let (runner, recording) = playing(&catalog, &channel).await;

        let cleared = runner.clear_watch_history();
        runner.stop().await.unwrap();
        runner.flush_watch_history().await;
        assert_eq!(cleared.await, Some(Ok(())));

        let root = catalog.private_root();
        assert_eq!(
            read_json(&root.join("watch-history-v1.json"))["records"],
            serde_json::json!([]),
            "the stop's close of the forgotten viewing never lands"
        );
        assert!(!root.join("watch-open-v1.json").exists());
        drop(runner);
        assert_eq!(recording.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn a_flush_without_a_recorder_returns_at_once() {
        let fixture = Arc::new(Fixture::default());
        let runner =
            TvPlaybackRunner::launch(&tokio::runtime::Handle::current(), fixture.owner(), None);
        assert_eq!(runner.flush_watch_history().now_or_never(), Some(()));
    }

    #[tokio::test]
    async fn a_clear_without_a_recorder_is_not_handled() {
        let fixture = Arc::new(Fixture::default());
        let runner =
            TvPlaybackRunner::launch(&tokio::runtime::Handle::current(), fixture.owner(), None);
        assert_eq!(runner.clear_watch_history().now_or_never(), Some(None));
    }

    /// Sends `messages` to a recorder on `catalog` and returns its task.
    fn record(
        catalog: &Arc<InstalledCatalog>,
        messages: impl IntoIterator<Item = ViewingMessage>,
    ) -> (
        mpsc::UnboundedSender<ViewingMessage>,
        tokio::task::JoinHandle<Result<(), sparrow_installed_catalog::WatchHistoryError>>,
    ) {
        let (viewings, signals) = mpsc::unbounded_channel();
        for message in messages {
            viewings.send(message).unwrap();
        }
        let recording = tokio::spawn(record_watch_history(
            Arc::clone(catalog),
            Some(ViewingSignals(signals)),
            WatchPolicy::STANDARD,
        ));
        (viewings, recording)
    }

    /// A viewing that played 70 s from `first` and was checkpointed when
    /// its picture was lost.
    fn checkpointed_viewing(
        channel: &ChannelSummary,
        first: std::time::Instant,
    ) -> [ViewingMessage; 2] {
        [
            ViewingMessage::Signal {
                at: first,
                wall: noon(),
                signal: ViewingSignal::PictureConfirmed(channel.id().clone()),
            },
            ViewingMessage::Signal {
                at: first + Duration::from_secs(70),
                wall: noon() + Duration::from_secs(70),
                signal: ViewingSignal::PictureLost,
            },
        ]
    }

    #[tokio::test]
    async fn a_clear_forgets_the_checkpointed_open_viewing() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(120))
            .expect("the monotonic clock has run two minutes");
        let (flushed, acknowledgement) = oneshot::channel();
        let (viewings, recording) = record(
            &catalog,
            checkpointed_viewing(&channel, first)
                .into_iter()
                .chain([ViewingMessage::Flush(flushed)]),
        );
        acknowledgement.await.unwrap();
        let root = catalog.private_root();
        assert!(root.join("watch-open-v1.json").exists());

        let (cleared, acknowledgement) = oneshot::channel();
        viewings.send(ViewingMessage::Clear(cleared)).unwrap();
        viewings
            .send(ViewingMessage::Signal {
                at: first + Duration::from_secs(80),
                wall: noon() + Duration::from_secs(80),
                signal: ViewingSignal::SessionEnded,
            })
            .unwrap();
        assert_eq!(acknowledgement.await.unwrap(), Ok(()));
        drop(viewings);
        assert_eq!(recording.await.unwrap(), Ok(()));

        assert!(catalog.watch_history().records().is_empty());
        assert_eq!(
            read_json(&root.join("watch-history-v1.json"))["records"],
            serde_json::json!([])
        );
        assert!(!root.join("watch-open-v1.json").exists());
    }

    #[tokio::test]
    async fn a_failed_clear_keeps_the_viewing_and_puts_its_checkpoint_back() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(120))
            .expect("the monotonic clock has run two minutes");
        let (flushed, acknowledgement) = oneshot::channel();
        let (viewings, recording) = record(
            &catalog,
            checkpointed_viewing(&channel, first)
                .into_iter()
                .chain([ViewingMessage::Flush(flushed)]),
        );
        acknowledgement.await.unwrap();
        let root = catalog.private_root().to_path_buf();
        let checkpoint = root.join("watch-open-v1.json");
        let id = read_json(&checkpoint)["viewing"]["id"].clone();
        // The clear removes the checkpoint, then fails to empty the history.
        let blocker = root.join(".watch-history-v1.pending");
        std::os::unix::fs::symlink(data.path(), &blocker).unwrap();

        let (cleared, acknowledgement) = oneshot::channel();
        viewings.send(ViewingMessage::Clear(cleared)).unwrap();
        assert!(acknowledgement.await.unwrap().is_err());
        assert_eq!(read_json(&checkpoint)["viewing"]["id"], id);

        let (flushed, acknowledgement) = oneshot::channel();
        for message in [
            ViewingMessage::Signal {
                at: first + Duration::from_secs(80),
                wall: noon() + Duration::from_secs(80),
                signal: ViewingSignal::PictureConfirmed(channel.id().clone()),
            },
            ViewingMessage::Signal {
                at: first + Duration::from_secs(90),
                wall: noon() + Duration::from_secs(90),
                signal: ViewingSignal::PictureLost,
            },
            ViewingMessage::Flush(flushed),
        ] {
            viewings.send(message).unwrap();
        }
        acknowledgement.await.unwrap();
        let viewing = &read_json(&checkpoint)["viewing"];
        assert_eq!(viewing["id"], id, "the same viewing, still recording");
        assert_eq!(viewing["watchedSeconds"], 80);

        std::fs::remove_file(&blocker).unwrap();
        drop(viewings);
        assert_eq!(recording.await.unwrap(), Ok(()));
        let records = read_json(&root.join("watch-history-v1.json"))["records"].clone();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["id"], id);
        assert_eq!(records[0]["watchedSeconds"], 80);
    }

    /// Opens the catalog again once the one before has let go of it.
    async fn reopen(data: &std::path::Path) -> Arc<InstalledCatalog> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match InstalledCatalog::prepare(data) {
                Ok(prepared) => return prepared.finish_open().await.unwrap(),
                Err(CatalogStartupError::AlreadyRunning) => assert!(
                    std::time::Instant::now() < deadline,
                    "the catalog is still open"
                ),
                Err(error) => panic!("the catalog did not open: {error:?}"),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn signal(at: std::time::Instant, after: u64, signal: ViewingSignal) -> ViewingMessage {
        ViewingMessage::Signal {
            at: at + Duration::from_secs(after),
            wall: noon() + Duration::from_secs(after),
            signal,
        }
    }

    /// Blocks the history's pending file, so a clear removes the checkpoint
    /// and then fails to empty the history.
    fn fail_the_next_clear(
        catalog: &InstalledCatalog,
        data: &std::path::Path,
    ) -> std::path::PathBuf {
        let blocker = catalog.private_root().join(".watch-history-v1.pending");
        std::os::unix::fs::symlink(data, &blocker).unwrap();
        blocker
    }

    /// The clear was queued before a loss at 59 s and failed 65 s after the
    /// first picture: nothing may count the time after the loss.
    #[tokio::test]
    async fn a_failed_clear_writes_no_checkpoint_the_viewing_never_had() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(65))
            .expect("the monotonic clock has run a minute");
        let blocker = fail_the_next_clear(&catalog, data.path());
        let (cleared, acknowledgement) = oneshot::channel();
        let (flushed, applied) = oneshot::channel();
        let (viewings, recording) = record(
            &catalog,
            [
                signal(
                    first,
                    0,
                    ViewingSignal::PictureConfirmed(channel.id().clone()),
                ),
                ViewingMessage::Clear(cleared),
                signal(first, 59, ViewingSignal::PictureLost),
                ViewingMessage::Flush(flushed),
            ],
        );
        assert!(acknowledgement.await.unwrap().is_err());
        applied.await.unwrap();
        let root = catalog.private_root().to_path_buf();
        assert!(!root.join("watch-open-v1.json").exists());

        std::fs::remove_file(&blocker).unwrap();
        drop(viewings);
        assert_eq!(recording.await.unwrap(), Ok(()));
        drop(catalog);
        let reopened = reopen(data.path()).await;
        assert!(
            reopened
                .load_watch_history()
                .await
                .unwrap()
                .records()
                .is_empty()
        );
        assert!(!root.join("watch-open-v1.json").exists());
    }

    /// Checkpointed at 90 seconds, playing again, and a clear failing at two
    /// minutes: the 90 second checkpoint comes back as it was. Playing time
    /// stays under five minutes, so no tick writes a newer one meanwhile.
    #[tokio::test]
    async fn a_failed_clear_puts_back_the_last_checkpoint_as_it_was() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(120))
            .expect("the monotonic clock has run two minutes");
        let (flushed, applied) = oneshot::channel();
        let (viewings, recording) = record(
            &catalog,
            [
                signal(
                    first,
                    0,
                    ViewingSignal::PictureConfirmed(channel.id().clone()),
                ),
                signal(first, 90, ViewingSignal::PictureLost),
                signal(
                    first,
                    91,
                    ViewingSignal::PictureConfirmed(channel.id().clone()),
                ),
                ViewingMessage::Flush(flushed),
            ],
        );
        applied.await.unwrap();
        let checkpoint = catalog.private_root().join("watch-open-v1.json");
        let written = read_json(&checkpoint);
        assert_eq!(written["viewing"]["watchedSeconds"], 90);
        fail_the_next_clear(&catalog, data.path());

        let (cleared, acknowledgement) = oneshot::channel();
        viewings.send(ViewingMessage::Clear(cleared)).unwrap();
        assert!(acknowledgement.await.unwrap().is_err());
        assert_eq!(read_json(&checkpoint), written);
        recording.abort();
    }

    /// The process is killed right after a failed clear, with the viewing
    /// paused, so no later signal could have written its checkpoint.
    #[tokio::test]
    async fn a_paused_viewing_survives_a_failed_clear_and_a_kill() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(120))
            .expect("the monotonic clock has run two minutes");
        let (cleared, acknowledgement) = oneshot::channel();
        let (flushed, checkpointed) = oneshot::channel();
        let (viewings, recording) = record(
            &catalog,
            checkpointed_viewing(&channel, first)
                .into_iter()
                .chain([ViewingMessage::Flush(flushed)]),
        );
        checkpointed.await.unwrap();
        let root = catalog.private_root().to_path_buf();
        let id = read_json(&root.join("watch-open-v1.json"))["viewing"]["id"].clone();
        let blocker = root.join(".watch-history-v1.pending");
        std::os::unix::fs::symlink(data.path(), &blocker).unwrap();
        viewings.send(ViewingMessage::Clear(cleared)).unwrap();
        assert!(acknowledgement.await.unwrap().is_err());

        recording.abort();
        assert!(recording.await.unwrap_err().is_cancelled());
        drop(viewings);
        drop(catalog);
        std::fs::remove_file(&blocker).unwrap();

        let reopened = reopen(data.path()).await;
        let history = reopened.load_watch_history().await.unwrap();
        let [recovered] = history.records() else {
            panic!("one record, got {}", history.records().len());
        };
        assert_eq!(recovered.id().as_str(), id);
        assert_eq!(recovered.watched_seconds(), 70);
    }

    /// A first picture and a picture loss 70 s later, both queued while the
    /// five-minute checkpoint is overdue: the loss is applied first, so no
    /// checkpoint counts the 290 s after it.
    #[tokio::test]
    async fn queued_signals_are_applied_before_an_overdue_checkpoint() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let first = std::time::Instant::now()
            .checked_sub(Duration::from_secs(360))
            .expect("the monotonic clock has run six minutes");
        let wall = noon();
        let (viewings, signals) = mpsc::unbounded_channel();
        let (flushed, acknowledgement) = oneshot::channel();
        for message in [
            ViewingMessage::Signal {
                at: first,
                wall,
                signal: ViewingSignal::PictureConfirmed(channel.id().clone()),
            },
            ViewingMessage::Signal {
                at: first + Duration::from_secs(70),
                wall: wall + Duration::from_secs(70),
                signal: ViewingSignal::PictureLost,
            },
            ViewingMessage::Flush(flushed),
        ] {
            viewings.send(message).unwrap();
        }
        let recording = tokio::spawn(record_watch_history(
            Arc::clone(&catalog),
            Some(ViewingSignals(signals)),
            WatchPolicy::STANDARD,
        ));
        acknowledgement.await.unwrap();

        let root = catalog.private_root();
        let viewing = &read_json(&root.join("watch-open-v1.json"))["viewing"];
        assert_eq!(viewing["watchedSeconds"], 70);
        assert_eq!(viewing["startedAt"], "2026-12-05T12:00:00.000Z");
        assert_eq!(viewing["endedAt"], "2026-12-05T12:01:10.000Z");

        drop(viewings);
        assert_eq!(recording.await.unwrap(), Ok(()));
        let records = read_json(&root.join("watch-history-v1.json"))["records"].clone();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["watchedSeconds"], 70);
        assert!(!root.join("watch-open-v1.json").exists());
    }

    /// The owner confirmed a picture and lost it 100 s later. The loss sat in
    /// the queue while the device slept an hour, during which the monotonic
    /// clock stood still, and the next picture came a second after waking.
    #[tokio::test]
    async fn a_loss_delivered_after_a_standby_keeps_the_gap() {
        let data = tempfile::TempDir::new().unwrap();
        let (catalog, channel) = fjord_catalog(data.path()).await;
        let now = std::time::Instant::now();
        let at = |seconds_ago: u64| {
            now.checked_sub(Duration::from_secs(seconds_ago))
                .expect("the monotonic clock has run two minutes")
        };
        let wall = noon();
        let (viewings, signals) = mpsc::unbounded_channel();
        let (flushed, acknowledgement) = oneshot::channel();
        for message in [
            ViewingMessage::Signal {
                at: at(102),
                wall,
                signal: ViewingSignal::PictureConfirmed(channel.id().clone()),
            },
            ViewingMessage::Signal {
                at: at(2),
                wall: wall + Duration::from_secs(100),
                signal: ViewingSignal::PictureLost,
            },
            ViewingMessage::Signal {
                at: at(1),
                wall: wall + Duration::from_secs(3_600 + 101),
                signal: ViewingSignal::PictureConfirmed(channel.id().clone()),
            },
            ViewingMessage::Flush(flushed),
        ] {
            viewings.send(message).unwrap();
        }
        let recording = tokio::spawn(record_watch_history(
            Arc::clone(&catalog),
            Some(ViewingSignals(signals)),
            WatchPolicy {
                minimum: Duration::ZERO,
                ..WatchPolicy::STANDARD
            },
        ));
        acknowledgement.await.unwrap();
        drop(viewings);
        assert_eq!(recording.await.unwrap(), Ok(()));

        let stored = read_json(&catalog.private_root().join("watch-history-v1.json"));
        let records = stored["records"].as_array().unwrap();
        assert_eq!(records.len(), 2, "more than 30 minutes apart on the wall");
        assert_eq!(records[0]["startedAt"], "2026-12-05T12:00:00.000Z");
        assert_eq!(records[0]["endedAt"], "2026-12-05T12:01:40.000Z");
        assert_eq!(records[0]["watchedSeconds"], 100);
        assert_eq!(records[1]["startedAt"], "2026-12-05T13:01:41.000Z");
    }
}
