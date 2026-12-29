//! Shared TV Playback Session ownership. The host supplies presentation
//! operations, Channel targets, layout bounds and visibility.
//!
//! The owner holds the selected Channel, transport generation, timers and
//! recovery budget. The Guide renders its snapshots and supplies measured
//! bounds; on Android, Kotlin applies player and surface changes on the UI
//! thread. The tests here control time and fake the host, so a change to the
//! Android host also needs a check with a real Media3 stream.

mod cast;
mod owner;
mod transport;

pub use cast::{CAST_HOST, CastDevice, CastLink, CastProblem, CastState, CastVolume, Casting};

use std::{future::Future, io::Read, pin::Pin, sync::Arc};

use sparrow_core::{CatalogAccess, ChannelFamily, ChannelId, ChannelQuality, ChannelSummary};
use sparrow_installed_catalog::ChosenFrom;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{
    AudioSelection, AudioTrack, AudioTrackId, PlaybackManager, PreferenceStatus,
    android::{
        AndroidPlaybackControls, AndroidPlaybackError, AndroidPlaybackIdentity,
        AndroidPlaybackStatus, AndroidPlaybackViewport,
    },
};

pub type TvHostId = u64;
pub type TvPresentationFuture<T> =
    Pin<Box<dyn Future<Output = Result<T, AndroidPlaybackError>> + Send + 'static>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TvPresentationKey {
    pub host: TvHostId,
    pub identity: AndroidPlaybackIdentity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TvPresentationStop {
    RetainPicture,
    ClearPicture,
}

/// Host operations post only when polled, finish on acknowledgement and return
/// a safe failure if they cannot confirm what happened. A timed-out start must
/// roll back late binding. Clearing an exact key returns success when the host
/// never bound it, already retired it, or replaced it with a different key.
pub trait TvPresentation: Send + Sync + 'static {
    fn start(
        &self,
        key: TvPresentationKey,
        viewport: AndroidPlaybackViewport,
        controls: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()>;
    fn stop(&self, key: TvPresentationKey, stop: TvPresentationStop) -> TvPresentationFuture<()>;
    /// Samples the currently bound visible surface. Callers may abandon the
    /// result; the host can finish sampling afterwards and must then drop it.
    fn capture_frame(&self, key: TvPresentationKey) -> TvPresentationFuture<Arc<TvRecoveryFrame>>;
    /// Whether the Guide flies a captured frame while the host moves the picture.
    fn flies_captured_frame(&self) -> bool {
        false
    }
    fn status(&self, key: TvPresentationKey) -> TvPresentationFuture<AndroidPlaybackStatus>;
    fn set_controls(
        &self,
        key: TvPresentationKey,
        controls: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()>;
    /// Hides the picture when no viewport is available, keeping the exact binding.
    fn set_viewport(
        &self,
        key: TvPresentationKey,
        viewport: Option<AndroidPlaybackViewport>,
    ) -> TvPresentationFuture<()>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TvQualityVariant {
    channel: ChannelId,
    quality: ChannelQuality,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TvTuneTarget {
    pub channel: ChannelId,
    pub number: u32,
    pub quality: Option<ChannelQuality>,
    /// Where the viewer chose it, for the private viewing log.
    pub from: Option<ChosenFrom>,
    /// Every Quality Variant of the same Channel Number, this one included.
    variants: Arc<[TvQualityVariant]>,
}

impl TvTuneTarget {
    pub fn new(channel: ChannelId, number: u32) -> Self {
        Self {
            channel,
            number,
            quality: None,
            from: None,
            variants: Arc::default(),
        }
    }

    pub fn from_family(
        family: &ChannelFamily,
        channel: &ChannelSummary,
        from: Option<ChosenFrom>,
    ) -> Self {
        Self {
            from,
            number: channel.number(),
            channel: channel.id().clone(),
            quality: channel.variant().map(|variant| variant.quality()),
            variants: family
                .variants()
                .iter()
                .filter_map(|channel| {
                    Some(TvQualityVariant {
                        channel: channel.id().clone(),
                        quality: channel.variant()?.quality(),
                    })
                })
                .collect(),
        }
    }

    /// Whether both are one Channel Number, in the same or another quality.
    pub fn same_family(&self, other: &Self) -> bool {
        let mut variants = self.variants.iter();
        self.channel == other.channel || variants.any(|variant| variant.channel == other.channel)
    }

    /// The Channel in this quality, then in the others.
    pub fn channels(&self) -> impl Iterator<Item = &ChannelId> {
        let variants = self.variants.iter().map(|variant| &variant.channel);
        let others = variants.filter(|channel| **channel != self.channel);
        std::iter::once(&self.channel).chain(others)
    }

    /// The same Channel Number at its next lower quality, if it has one.
    fn lowered(&self) -> Option<Self> {
        let quality = self.quality?;
        let lower = self
            .variants
            .iter()
            .filter(|variant| variant.quality < quality)
            .max_by_key(|variant| variant.quality)?;
        Some(Self {
            channel: lower.channel.clone(),
            quality: Some(lower.quality),
            ..self.clone()
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TvPresentationEvent {
    FirstFrame,
    /// The stream broke or ended. Live TV doesn't end.
    StreamInterrupted,
    PlayerUnavailable,
    /// The player can't decode this Channel. A lower Quality Variant may work.
    UnsupportedMedia,
    /// Another app took the audio, or someone paused with the TV's own remote.
    PausedElsewhere,
}

/// Lets the UI correlate Audio Track changes to the on-screen stream generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TvTransportToken(u64);

pub enum TvPlaybackCommand {
    HostVisibility {
        host: TvHostId,
        started: bool,
        applied: oneshot::Sender<Result<(), TvPlaybackFailure>>,
    },
    HostDestroyed {
        host: TvHostId,
        finishing: bool,
    },
    SetViewports {
        host: TvHostId,
        docked: Option<AndroidPlaybackViewport>,
        fullscreen: Option<AndroidPlaybackViewport>,
    },
    Tune {
        target: TvTuneTarget,
        repeat: bool,
    },
    Zap {
        target: TvTuneTarget,
        revision: u64,
    },
    Pause,
    Resume,
    /// Undoes a Pause or Resume that was sent just before it.
    TogglePause,
    Restart,
    Stop,
    StopConfirmed(oneshot::Sender<Result<(), TvPlaybackFailure>>),
    SelectAudio {
        token: TvTransportToken,
        track: AudioTrackId,
    },
    SetVolume(f32),
    ToggleMute,
    Fullscreen,
    ExitFullscreen,
    PresentationEvent {
        key: TvPresentationKey,
        event: TvPresentationEvent,
    },
    StopForSourceChange {
        released: oneshot::Sender<Result<(), TvPlaybackFailure>>,
        resume: oneshot::Receiver<()>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TvPlaybackFailure {
    ChannelUnavailable,
    SourceRejected,
    SourceTimeout,
    SourceUnavailable,
    InvalidSource,
    UnsupportedMedia,
    StreamInterrupted,
    PresentationUnavailable,
    PlayerUnavailable,
    CleanupUnconfirmed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TvPauseCause {
    User,
    Visibility,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TvPlaybackPhase {
    Idle,
    Starting,
    Playing,
    Pausing,
    Paused(TvPauseCause),
    ReplacingAudio,
    Recovering {
        attempt: u8,
        failure: TvPlaybackFailure,
    },
    Stopping,
    Failed {
        failure: TvPlaybackFailure,
        can_restart: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TvPlaybackControls {
    pub volume: f32,
    pub muted: bool,
    pub fullscreen: bool,
}

impl Default for TvPlaybackControls {
    fn default() -> Self {
        Self {
            // Android's volume keys adjust system volume, not the player.
            volume: if cfg!(target_os = "android") {
                1.
            } else {
                0.75
            },
            muted: false,
            fullscreen: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TvPlaybackAudio {
    pub tracks: Vec<AudioTrack>,
    pub selection: AudioSelection,
    pub preference_status: Option<PreferenceStatus>,
}

/// A downsampled BGRA still for recovery. Keep pixels out of diagnostics.
#[derive(PartialEq, Eq)]
pub struct TvRecoveryFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for TvRecoveryFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TvRecoveryFrame")
    }
}

/// Acknowledges one handoff after the still has painted beneath the native picture.
#[derive(Clone, Debug, Default)]
pub struct TvStillHandoff(Arc<tokio::sync::Notify>);

impl TvStillHandoff {
    pub fn painted(&self) {
        self.0.notify_one();
    }
}

impl PartialEq for TvStillHandoff {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TvPlaybackSnapshot {
    /// First visible frame of the Playback Session, retained across transport rebinds.
    pub first_picture: Option<std::time::Instant>,
    pub phase: TvPlaybackPhase,
    pub selected: Option<TvTuneTarget>,
    pub pending_zap: Option<TvTuneTarget>,
    /// Advances when the owner cancels a zap sequence, even if no target was queued yet.
    pub zap_revision: u64,
    pub last_played: Option<TvTuneTarget>,
    pub controls: TvPlaybackControls,
    pub audio: Option<TvPlaybackAudio>,
    pub transport_token: Option<TvTransportToken>,
    pub status: Option<AndroidPlaybackStatus>,
    pub still_handoff: Option<TvStillHandoff>,
    pub recovery_frame: Option<Arc<TvRecoveryFrame>>,
    pub recovery_attempts: u8,
    /// A lower Quality Variant plays in place of the one asked for.
    pub quality_fallback: bool,
}

impl Default for TvPlaybackSnapshot {
    fn default() -> Self {
        Self {
            phase: TvPlaybackPhase::Idle,
            first_picture: None,
            selected: None,
            pending_zap: None,
            zap_revision: 0,
            last_played: None,
            controls: TvPlaybackControls::default(),
            audio: None,
            transport_token: None,
            status: None,
            recovery_frame: None,
            still_handoff: None,
            recovery_attempts: 0,
            quality_fallback: false,
        }
    }
}

/// Holds new tune and zap intents until the durable Source Configuration save ends.
pub struct TvSourceChange {
    _resume: oneshot::Sender<()>,
}

#[derive(Clone)]
pub struct TvPlaybackRunner {
    pending_viewports: Arc<owner::PendingViewports>,
    commands: mpsc::Sender<TvPlaybackCommand>,
    snapshot: watch::Receiver<TvPlaybackSnapshot>,
}

impl TvPlaybackRunner {
    /// Starts one command and timer owner on the caller's Tokio runtime.
    pub fn spawn(
        catalog: CatalogAccess,
        playback: Arc<PlaybackManager>,
        presentation: Arc<dyn TvPresentation>,
    ) -> Result<Self, TvPlaybackFailure> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| TvPlaybackFailure::PlayerUnavailable)?;
        let mut nonce = [0; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut random| random.read_exact(&mut nonce))
            .map_err(|_| TvPlaybackFailure::PlayerUnavailable)?;
        let (commands, inbox) = mpsc::channel(32);
        let owner = owner::Owner::new(
            Some(catalog),
            playback,
            presentation,
            u128::from_be_bytes(nonce),
        );
        let snapshot = owner.published.subscribe();
        let pending_viewports = Arc::clone(&owner.pending_viewports);
        runtime.spawn(owner.run(inbox));
        Ok(Self {
            commands,
            snapshot,
            pending_viewports,
        })
    }

    /// Frame samples replace the pending bounds for their host while the owner is busy.
    pub fn set_viewports(
        &self,
        host: TvHostId,
        docked: Option<AndroidPlaybackViewport>,
        fullscreen: Option<AndroidPlaybackViewport>,
    ) {
        self.pending_viewports.set(host, docked, fullscreen);
    }

    pub fn commands(&self) -> mpsc::Sender<TvPlaybackCommand> {
        self.commands.clone()
    }

    /// Observes Playback Session changes. Diagnostic-only samples remain
    /// available in the latest value without a notification.
    pub fn subscribe(&self) -> watch::Receiver<TvPlaybackSnapshot> {
        self.snapshot.clone()
    }

    pub async fn host_visibility(
        &self,
        host: TvHostId,
        started: bool,
    ) -> Result<(), TvPlaybackFailure> {
        let (applied, acknowledgement) = oneshot::channel();
        self.commands
            .send(TvPlaybackCommand::HostVisibility {
                host,
                started,
                applied,
            })
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)?;
        acknowledgement
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)?
    }

    pub async fn stop_for_source_change(&self) -> Result<TvSourceChange, TvPlaybackFailure> {
        let (released, confirmation) = oneshot::channel();
        let (guard, resume) = oneshot::channel();
        self.commands
            .send(TvPlaybackCommand::StopForSourceChange { released, resume })
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)?;
        confirmation
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)??;
        Ok(TvSourceChange { _resume: guard })
    }

    /// Stops the current session and confirms its transport and picture were released.
    pub async fn stop(&self) -> Result<(), TvPlaybackFailure> {
        let (stopped, confirmation) = oneshot::channel();
        self.commands
            .send(TvPlaybackCommand::StopConfirmed(stopped))
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)?;
        confirmation
            .await
            .map_err(|_| TvPlaybackFailure::CleanupUnconfirmed)?
    }
}
