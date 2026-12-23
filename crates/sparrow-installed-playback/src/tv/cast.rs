//! What the Guide knows about playing on another TV. `sparrow-cast` does the
//! work; the playback owner treats that TV as one more host.

use std::sync::Arc;

use tokio::sync::watch;

use super::TvHostId;

/// The TV being cast to. It keeps the picture while windows come and go.
pub const CAST_HOST: TvHostId = TvHostId::MAX;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CastDevice {
    pub id: Arc<str>,
    /// The name its owner gave it.
    pub name: Arc<str>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum CastLink {
    #[default]
    Off,
    Connecting(CastDevice),
    Connected(CastDevice),
    Reconnecting(CastDevice),
}

impl CastLink {
    pub const fn device(&self) -> Option<&CastDevice> {
        match self {
            Self::Off => None,
            Self::Connecting(device) | Self::Connected(device) | Self::Reconnecting(device) => {
                Some(device)
            }
        }
    }

    /// Whether Channels play on the TV instead of here.
    pub const fn holds_playback(&self) -> bool {
        matches!(self, Self::Connected(_) | Self::Reconnecting(_))
    }
}

/// Why casting ended without being asked to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CastProblem {
    /// The TV didn't answer.
    Unreachable,
    /// The TV answers this device but can't open a connection back to it.
    Isolated,
    /// The TV went away and stayed away.
    Lost,
    /// Something else took over the TV.
    TakenOver,
    /// This device can't look for TVs.
    SearchFailed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastVolume {
    pub level: f64,
    /// An amplifier can keep the volume to itself.
    pub fixed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CastState {
    pub searching: bool,
    /// Sorted by name.
    pub devices: Vec<CastDevice>,
    pub link: CastLink,
    pub volume: Option<CastVolume>,
    /// Stays until the next attempt.
    pub problem: Option<CastProblem>,
}

pub trait Casting: Send + Sync {
    fn state(&self) -> watch::Receiver<CastState>;
    /// Looks for TVs until told to stop.
    fn search(&self, active: bool);
    fn connect(&self, device: &str);
    /// Closes the player on the TV and leaves playback paused here.
    fn disconnect(&self);
    fn set_volume(&self, level: f64);
}
