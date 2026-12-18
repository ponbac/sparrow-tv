//! A pure reducer from viewing signals to Watch History effects. It does no
//! I/O, reads no clock and creates no ids: each signal arrives with its
//! [`Moment`], and a new viewing with its [`Opening`].

use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use sparrow_core::ChannelId;
use sparrow_installed_catalog::{WatchRecord, WatchRecordId, WatchedChannel};

use super::WatchPolicy;

/// When a signal happened, on the monotonic clock and on the wall clock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moment {
    pub(crate) at: Instant,
    pub(crate) wall: DateTime<Utc>,
}

/// What starts a viewing: its id, and the Channel as the catalog resolved it
/// when its picture was first confirmed.
pub(crate) struct Opening {
    pub(crate) id: WatchRecordId,
    pub(crate) channel: WatchedChannel,
    /// The catalog's own family of the Channel, captured now. It is the
    /// guide row, never a comparison of names: a family folds case and
    /// spacing, and two Channels with one name can be two families.
    pub(crate) family: Box<[ChannelId]>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum RecorderEffect {
    /// Replace the checkpoint of the open viewing.
    Checkpoint(WatchRecord),
    /// Append the closed viewing and remove its checkpoint.
    Close(WatchRecord),
}

pub(crate) struct Recorder {
    policy: WatchPolicy,
    open: Option<Viewing>,
}

struct Viewing {
    id: WatchRecordId,
    channel: WatchedChannel,
    family: Box<[ChannelId]>,
    started_at: DateTime<Utc>,
    first_picture: Instant,
    /// The last moment the picture was confirmed playing.
    last_playing: Moment,
    /// When the current stretch of `Playing` began.
    playing_since: Option<Instant>,
    /// Playing time of the stretches already over.
    watched: Duration,
    /// Playing time the checkpoint holds.
    saved: Duration,
    /// The last checkpoint written, as it was.
    checkpoint: Option<WatchRecord>,
}

impl Viewing {
    fn watched_at(&self, now: Instant) -> Duration {
        self.watched
            + self
                .playing_since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    /// Its span and playing time follow the monotonic clock, so a wall clock
    /// change cannot stretch or shrink them.
    fn record_at(&self, now: Instant) -> WatchRecord {
        let last = if self.playing_since.is_some() {
            now.max(self.last_playing.at)
        } else {
            self.last_playing.at
        };
        let span = last.saturating_duration_since(self.first_picture);
        let watched = self.watched_at(now).min(span);
        WatchRecord::new(
            self.id.clone(),
            self.started_at,
            self.started_at + span,
            u32::try_from(watched.as_secs()).unwrap_or(u32::MAX),
            self.channel.clone(),
        )
    }

    fn stop_playing(&mut self, moment: Moment) {
        if let Some(since) = self.playing_since.take() {
            let at = moment.at.max(since);
            self.watched += at - since;
            self.last_playing = Moment { at, ..moment };
        }
    }

    /// Whether a picture of `channel` at `moment` continues this viewing.
    /// The gap is read on the wall clock, which keeps running in standby.
    fn continues(&self, channel: &ChannelId, moment: Moment, resume_gap: Duration) -> bool {
        self.family.contains(channel)
            && (self.playing_since.is_some()
                || moment.wall.signed_duration_since(self.last_playing.wall)
                    <= TimeDelta::from_std(resume_gap).unwrap_or(TimeDelta::MAX))
    }
}

impl Recorder {
    pub(crate) const fn new(policy: WatchPolicy) -> Self {
        Self { policy, open: None }
    }

    /// Continues the open viewing, or closes it and asks `open` for the next
    /// one. `open` runs only then; `None` from it, a Channel that cannot be
    /// recorded, opens nothing.
    pub(crate) fn picture_confirmed(
        &mut self,
        channel: &ChannelId,
        moment: Moment,
        open: impl FnOnce() -> Option<Opening>,
    ) -> Option<RecorderEffect> {
        if let Some(viewing) = self.open.as_mut()
            && viewing.continues(channel, moment, self.policy.resume_gap)
        {
            if viewing.playing_since.is_none() {
                viewing.playing_since = Some(moment.at);
                viewing.last_playing = moment;
            }
            return None;
        }
        let closed = self.session_ended(moment);
        self.open = open().map(|opening| Viewing {
            id: opening.id,
            channel: opening.channel,
            family: opening.family,
            started_at: moment.wall,
            first_picture: moment.at,
            last_playing: moment,
            playing_since: Some(moment.at),
            watched: Duration::ZERO,
            saved: Duration::ZERO,
            checkpoint: None,
        });
        closed
    }

    /// Leaving `Playing` writes anything unsaved, so the checkpoint is
    /// current before the app can be hidden. Android has no exit hook, so
    /// that checkpoint may be the viewing's last.
    pub(crate) fn picture_lost(&mut self, moment: Moment) -> Option<RecorderEffect> {
        self.open.as_mut()?.stop_playing(moment);
        let open = self.open.as_ref()?;
        (open.watched >= self.policy.minimum && open.watched > open.saved)
            .then(|| self.checkpoint(moment.at))
    }

    /// Ends the open viewing at its last playing moment. One under the
    /// minimum was never checkpointed and leaves nothing.
    pub(crate) fn session_ended(&mut self, moment: Moment) -> Option<RecorderEffect> {
        let mut open = self.open.take()?;
        open.stop_playing(moment);
        (open.watched >= self.policy.minimum)
            .then(|| RecorderEffect::Close(open.record_at(moment.at)))
    }

    /// Drops the open viewing after Watch History was cleared: the rest of
    /// its stretch is not recorded, and the next confirmed picture opens a
    /// new viewing. A gap in a viewing the owner asked to forget is better
    /// than a record that mixes cleared and new time.
    pub(crate) fn forget(&mut self) {
        self.open = None;
    }

    /// The open viewing's checkpoint may be gone. Returns the last one
    /// written, to write again exactly as it was; nothing when none was.
    /// It is not computed afresh: the clock could count playing time after a
    /// picture loss still queued behind the clear.
    /// The viewing is marked unsaved, so the next tick or picture loss
    /// writes a current one.
    pub(crate) fn restore_checkpoint(&mut self) -> Option<RecorderEffect> {
        let open = self.open.as_mut()?;
        open.saved = Duration::ZERO;
        open.checkpoint.clone().map(RecorderEffect::Checkpoint)
    }

    /// When the open viewing's checkpoint falls a whole interval behind.
    pub(crate) fn next_checkpoint(&self) -> Option<Instant> {
        let open = self.open.as_ref()?;
        let since = open.playing_since?;
        let until_minimum = self.policy.minimum.saturating_sub(open.watched);
        let until_interval =
            (open.saved + self.policy.checkpoint_interval).saturating_sub(open.watched);
        Some(since + until_minimum.max(until_interval))
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Option<RecorderEffect> {
        let open = self.open.as_ref()?;
        let watched = open.watched_at(now);
        (open.playing_since.is_some()
            && watched >= self.policy.minimum
            && watched.saturating_sub(open.saved) >= self.policy.checkpoint_interval)
            .then(|| self.checkpoint(now))
    }

    fn checkpoint(&mut self, at: Instant) -> RecorderEffect {
        let open = self
            .open
            .as_mut()
            .expect("a checkpoint has an open viewing");
        open.saved = open.watched_at(at);
        let checkpoint = open.record_at(at);
        open.checkpoint = Some(checkpoint.clone());
        RecorderEffect::Checkpoint(checkpoint)
    }
}

#[cfg(test)]
#[path = "recorder_tests.rs"]
mod tests;
