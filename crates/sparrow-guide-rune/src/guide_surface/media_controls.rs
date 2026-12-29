//! Lets headsets, media keys and the desktop's media panel control playback,
//! also while another app has the focus.

use super::{Guide, Message};
use rune::{
    MediaAction, MediaCommand, MediaPlayback, MediaPlaybackState as State, MediaSession,
    MediaSessionConfig, NowPlaying, Tx,
};
use sparrow_core::ChannelDirection;
use sparrow_guide_session::FormFactor;
use sparrow_installed_playback::tv::{
    TvPlaybackCommand as Command, TvPlaybackPhase as Phase, TvPlaybackSnapshot,
};

const ACTIONS: [MediaAction; 6] = [
    MediaAction::Play,
    MediaAction::Pause,
    MediaAction::TogglePlayPause,
    MediaAction::Stop,
    MediaAction::NextTrack,
    MediaAction::PreviousTrack,
];

#[derive(Default)]
pub(super) struct MediaControls {
    /// Taken when the first Channel plays.
    config: Option<MediaSessionConfig>,
    pub(super) session: Option<MediaSession>,
}

/// The player's own bar smooths over short changes, but other apps should offer
/// what Play and Pause would do now.
fn transport(playback: &TvPlaybackSnapshot) -> State {
    if playback.selected.is_none() {
        return State::Stopped;
    }
    match playback.phase {
        Phase::Playing => State::Playing,
        // Play restarts a Channel that failed.
        Phase::Pausing
        | Phase::Paused(_)
        | Phase::Failed {
            can_restart: true, ..
        } => State::Paused,
        Phase::Failed { .. } => State::Stopped,
        Phase::Idle
        | Phase::Starting
        | Phase::ReplacingAudio
        | Phase::Recovering { .. }
        | Phase::Stopping => State::Buffering,
    }
}

impl Guide {
    pub fn enable_media_controls(&mut self) {
        self.media.config =
            Some(MediaSessionConfig::new("zippa", "Zippa").desktop_entry("xyz.ponbac.sparrow"));
    }

    pub(super) fn sync_media_controls(&mut self, tx: &mut Tx) {
        let state = self.media_state(tx.window_visible());
        if state != State::Stopped
            && let Some(config) = self.media.config.take()
        {
            self.open_media_session(config);
        }
        let Some(session) = &self.media.session else {
            return;
        };
        let changed = session.playback().state != state;
        if state == State::Stopped {
            // A press from before playback stopped, or moved to a TV, is too late.
            session.set_actions(&[]);
            session.drain_commands();
            if changed {
                session.clear();
            }
            return;
        }
        if let Some(playing) = self.now_playing() {
            session.set_now_playing(Some(playing));
        }
        if changed {
            session.set_actions(&ACTIONS);
            session.set_playback(match state {
                State::Playing => MediaPlayback::playing(0., 1.),
                State::Paused => MediaPlayback::paused(0.),
                _ => MediaPlayback::buffering(0.),
            });
        }
        for command in session.drain_commands() {
            self.media_command(command, tx.clock());
        }
    }

    pub(super) fn media_command(&mut self, command: MediaCommand, clock: f64) -> bool {
        let command = match command {
            MediaCommand::Play => Command::Resume,
            MediaCommand::Pause => Command::Pause,
            MediaCommand::TogglePlayPause => return self.toggle_pause(),
            MediaCommand::Stop => return self.external_playback_intent(Command::Stop),
            MediaCommand::NextTrack => return self.zap(ChannelDirection::Next, false, clock),
            MediaCommand::PreviousTrack => {
                return self.zap(ChannelDirection::Previous, false, clock);
            }
            _ => return false,
        };
        self.send_playback(command)
    }

    pub(super) fn media_state(&self, visible: bool) -> State {
        // Android stops playback with its window. A desktop plays on behind others.
        let here = self.activation.is_some() && (visible || self.form == FormFactor::Desktop);
        // Casting has a media session of its own.
        if !here || self.playback.cast.device().is_some() {
            return State::Stopped;
        }
        transport(&self.playback.state)
    }

    /// Returns nothing while the name of a new Channel loads.
    pub(super) fn now_playing(&self) -> Option<NowPlaying> {
        let (channel, programme) = self.playing_names();
        let playing = NowPlaying::new();
        Some(match (channel, programme) {
            (Some(channel), Some(programme)) => playing.title(programme).artist(channel),
            (Some(channel), None) => playing.title(channel),
            (None, _) if self.playback.loads_subject() => return None,
            (None, _) => playing.title("Zippa"),
        })
    }

    /// Connecting to the desktop's message bus can block.
    fn open_media_session(&self, config: MediaSessionConfig) {
        let wake = self.sender.1.get().cloned();
        let open = move || {
            let session = MediaSession::open(config)
                .inspect_err(|error| eprintln!("Media controls are unavailable: {error}"))
                .ok()?;
            session.set_waker(wake?);
            Some(Message::MediaSession(session))
        };
        self.deliver(async { tokio::task::spawn_blocking(open).await.ok()? });
    }
}
