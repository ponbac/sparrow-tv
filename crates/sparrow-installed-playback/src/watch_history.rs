//! Records Watch History from what the playback owner reports.
//!
//! The owner emits ordered, timestamped viewing signals where it already
//! changes state. A pure recorder turns them into checkpoints and
//! closed records, and one driver task applies those to the private store.
//!
//! The signals come from the owner rather than from its snapshots because it
//! drains several commands before it publishes one: an observer of snapshots
//! can miss a stop followed by a tune, and would have to guess meaning from
//! a snapshot's shape.

mod driver;
mod recorder;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use sparrow_core::{ChannelId, Clock};
use sparrow_installed_catalog::WatchHistoryError;
use tokio::sync::{mpsc, oneshot};

pub use driver::record_watch_history;

/// What the playback owner reports about the picture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ViewingSignal {
    /// The phase became `Playing` for this Channel.
    PictureConfirmed(ChannelId),
    /// The phase left `Playing`.
    PictureLost,
    /// The Playback Session ended: stop, idle, terminal failure or a source
    /// change. A retune or quality switch is not an end.
    SessionEnded,
}

pub(crate) enum ViewingMessage {
    /// A signal with both clocks as the owner read them at the transition,
    /// so time spent in the queue, standby included, never shifts it.
    Signal {
        at: Instant,
        wall: DateTime<Utc>,
        signal: ViewingSignal,
    },
    /// Acknowledged once every message sent before it has been applied.
    Flush(oneshot::Sender<()>),
    /// Clears Watch History after every message sent before it, so no
    /// checkpoint or close from before the clear can land after it.
    Clear(oneshot::Sender<Result<(), WatchHistoryError>>),
}

/// The playback owner's end of the viewing signals.
pub(crate) struct ViewingReporter {
    sender: mpsc::UnboundedSender<ViewingMessage>,
    wall: Arc<dyn Clock>,
}

impl ViewingReporter {
    pub(crate) fn new(sender: mpsc::UnboundedSender<ViewingMessage>, wall: Arc<dyn Clock>) -> Self {
        Self { sender, wall }
    }

    /// Sends `signal` for the transition at `at`, reading the wall clock
    /// now, at the transition. Never blocks; a closed receiver is ignored.
    pub(crate) fn report(&self, signal: ViewingSignal, at: Instant) {
        self.sender
            .send(ViewingMessage::Signal {
                at,
                wall: self.wall.now(),
                signal,
            })
            .ok();
    }
}

/// The receiving end of one playback owner's viewing signals, from
/// [`crate::tv::TvPlaybackRunner::spawn_recording`].
pub struct ViewingSignals(pub(crate) mpsc::UnboundedReceiver<ViewingMessage>);

/// When a viewing counts and how often its checkpoint is written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WatchPolicy {
    /// A viewing with less confirmed playing time leaves no record.
    pub minimum: Duration,
    /// The longest stretch of playing time a checkpoint may lag behind.
    pub checkpoint_interval: Duration,
    /// Playing that resumes after a longer stretch without a confirmed
    /// picture starts a new viewing.
    pub resume_gap: Duration,
}

impl WatchPolicy {
    /// A minute keeps a Channel zapped past out of the history. Five minutes
    /// bounds the playing time lost when the process dies while playing.
    /// Thirty minutes is how long a pause or standby may last and still be
    /// the same viewing.
    pub const STANDARD: Self = Self {
        minimum: Duration::from_secs(60),
        checkpoint_interval: Duration::from_secs(5 * 60),
        resume_gap: Duration::from_secs(30 * 60),
    };
}
