use sparrow_core::{ChannelQuality, ChannelSummary};
use sparrow_installed_playback::tv::{TvPlaybackFailure, TvPlaybackPhase, TvPlaybackSnapshot};
use std::fmt::Write;
pub fn channel_title(channel: &ChannelSummary) -> &str {
    channel
        .variant()
        .map_or_else(|| channel.name(), |variant| variant.base_name())
}

pub fn family_order<'a>(
    channel: &'a ChannelSummary,
    variants: &'a [ChannelSummary],
) -> impl Iterator<Item = &'a ChannelSummary> {
    std::iter::once(channel).chain(
        variants
            .iter()
            .filter(move |candidate| candidate.id() != channel.id()),
    )
}

pub fn quality_name(quality: ChannelQuality) -> &'static str {
    match quality {
        ChannelQuality::Sd => "SD",
        ChannelQuality::Hd => "HD",
        ChannelQuality::Fhd => "FHD",
        ChannelQuality::Uhd => "UHD",
    }
}

pub fn playback_diagnostics(state: &TvPlaybackSnapshot) -> Option<String> {
    let TvPlaybackPhase::Failed {
        failure,
        can_restart,
    } = state.phase
    else {
        return None;
    };
    let failure = match failure {
        TvPlaybackFailure::ChannelUnavailable => "channel-unavailable",
        TvPlaybackFailure::SourceRejected => "source-rejected",
        TvPlaybackFailure::SourceTimeout => "source-timeout",
        TvPlaybackFailure::SourceUnavailable => "source-unavailable",
        TvPlaybackFailure::InvalidSource => "invalid-source",
        TvPlaybackFailure::UnsupportedMedia => "unsupported-media",
        TvPlaybackFailure::StreamInterrupted => "stream-interrupted",
        TvPlaybackFailure::Ended => "ended",
        TvPlaybackFailure::PresentationUnavailable => "presentation-unavailable",
        TvPlaybackFailure::PlayerUnavailable => "player-unavailable",
        TvPlaybackFailure::CleanupUnconfirmed => "cleanup-unconfirmed",
    };
    let mut text = format!(
        "sparrow-safe-playback-diagnostics/v1\nplayback.phase=failed\nplayback.failure={failure}\nplayback.can-restart={can_restart}"
    );
    if let Some(audio) = &state.audio {
        write!(text, "\naudio.track-count={}", audio.tracks.len()).ok()?;
    }
    if let Some(status) = state.status {
        write!(
            text,
            "\nvideo.decoded-frames={}\nvideo.dropped-frames={}",
            status.decoded_frames(),
            status.dropped_frames()
        )
        .ok()?;
    }
    Some(text)
}

pub fn failure_label(failure: TvPlaybackFailure) -> &'static str {
    match failure {
        TvPlaybackFailure::ChannelUnavailable => "This Channel is unavailable.",
        TvPlaybackFailure::SourceRejected => "The Playback Source rejected the connection.",
        TvPlaybackFailure::SourceTimeout => "The Playback Source took too long to respond.",
        TvPlaybackFailure::SourceUnavailable => "The Playback Source is unavailable.",
        TvPlaybackFailure::InvalidSource => "The Playback Source is invalid.",
        TvPlaybackFailure::UnsupportedMedia => "This video or audio format is unsupported.",
        TvPlaybackFailure::StreamInterrupted => "The stream was interrupted.",
        TvPlaybackFailure::Ended => "The stream ended.",
        TvPlaybackFailure::PlayerUnavailable => "The player is unavailable.",
        TvPlaybackFailure::PresentationUnavailable => "The player didn’t respond.",
        TvPlaybackFailure::CleanupUnconfirmed => {
            "The previous Playback Session could not be released."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparrow_core::ChannelId;
    use sparrow_installed_playback::tv::TvTuneTarget;
    use sparrow_installed_playback::{
        AudioSelection,
        android::{AndroidPlaybackAudio, AndroidPlaybackPhase, AndroidPlaybackStatus},
        tv::TvPlaybackAudio,
    };
    #[test]
    fn playback_clipboard_diagnostics_are_allowlisted() {
        let channel = ChannelId::parse(format!("ch1_{}", "abc12345".repeat(8))).unwrap();
        let snapshot = TvPlaybackSnapshot {
            selected: Some(TvTuneTarget::new(channel, 37)),
            audio: Some(TvPlaybackAudio {
                tracks: Vec::new(),
                selection: AudioSelection::None,
                preference_status: None,
            }),
            status: Some(AndroidPlaybackStatus::from_sample(
                AndroidPlaybackPhase::Failed,
                113,
                7,
                98_765,
                true,
                AndroidPlaybackAudio::Absent,
            )),
            phase: TvPlaybackPhase::Failed {
                failure: TvPlaybackFailure::StreamInterrupted,
                can_restart: true,
            },
            ..Default::default()
        };

        assert_eq!(
            playback_diagnostics(&snapshot).as_deref(),
            Some(concat!(
                "sparrow-safe-playback-diagnostics/v1\n",
                "playback.phase=failed\n",
                "playback.failure=stream-interrupted\n",
                "playback.can-restart=true\n",
                "audio.track-count=0\n",
                "video.decoded-frames=113\n",
                "video.dropped-frames=7",
            )),
        );
    }
}
