use sparrow_core::ChannelId;
use sparrow_installed_playback::tv::{TvPlaybackPhase as Phase, TvPlaybackSnapshot};
use sparrow_tv_guide::GuideFamily;
#[derive(PartialEq)]
pub(crate) struct PlayingMarker {
    pub channel: ChannelId,
    pub base: u32,
    pub elapsed: u32,
    pub edge: u32,
}

impl PlayingMarker {
    pub(crate) fn new(snapshot: &TvPlaybackSnapshot) -> Option<Self> {
        let channel = snapshot.selected.as_ref()?.channel.clone();
        let (base, elapsed, edge) = match snapshot.phase {
            Phase::Playing => (0x2e1622, 0x4d1f2b, 0xff5d5d),
            Phase::Starting | Phase::ReplacingAudio => (0x2e2250, 0x49346b, 0x513680),
            Phase::Recovering { .. } => (0x2e2213, 0x4a3419, 0xc06a00),
            Phase::Pausing | Phase::Paused(_) => (0x282639, 0x39374d, 0x625e79),
            Phase::Stopping | Phase::Failed { .. } | Phase::Idle => return None,
        };
        Some(Self {
            channel,
            base,
            elapsed,
            edge,
        })
    }

    pub fn matches(&self, family: &GuideFamily) -> bool {
        family
            .variants()
            .iter()
            .any(|row| row.channel().id() == &self.channel)
    }
}
