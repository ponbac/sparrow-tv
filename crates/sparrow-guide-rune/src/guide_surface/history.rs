//! Watch History as Home ranks it: this device's own, and what was received
//! from the viewer's other devices through the Hub. The text stays in memory
//! only.

use super::Guide;
use chrono::{DateTime, TimeDelta, Utc};
use sparrow_core::ReceivedViewing;
use sparrow_hub_client::{HubReceivedViewings, HubState};
use sparrow_installed_catalog::{WatchHistoryState, WatchRecord};
use sparrow_tv_guide::home::{HomeHistory, Viewed, ViewedSubject};
use std::collections::HashSet;

/// How long after this device's clock a received viewing may have ended and
/// still count. A device whose clock runs ahead would otherwise send what looks
/// like the newest viewing, and every other one would fade beside it.
const RECEIVED_AHEAD: TimeDelta = TimeDelta::hours(24);

/// This device's viewings, and the received ones that ended no later than
/// [`RECEIVED_AHEAD`] after `clock`, but for any whose id this device holds
/// too: one it recorded that the Hub gave back. A device that cannot read its
/// own history ranks from nothing, as with no Hub, and what it received waits.
/// Ranking weighs each viewing alone, so two devices that recorded one Event at
/// the same time count it twice, which is accepted for now.
///
/// Also returns when the earliest received viewing held back would count.
pub(super) fn home_history(
    local: &WatchHistoryState,
    received: &[ReceivedViewing],
    clock: DateTime<Utc>,
) -> (HomeHistory, Option<DateTime<Utc>>) {
    let history = match local {
        WatchHistoryState::Loading => return (HomeHistory::Loading, None),
        WatchHistoryState::Off => return (HomeHistory::Off, None),
        WatchHistoryState::Ready(history) => history,
    };
    let mut viewed: Vec<_> = history.records().iter().map(recorded).collect();
    // With nothing received, as with no Hub, there is nothing more to do.
    if received.is_empty() {
        return (HomeHistory::Ready(viewed.into()), None);
    }
    let here: HashSet<&str> = (history.records().iter())
        .map(|record| record.id().as_str())
        .collect();
    let mut held_until = None::<DateTime<Utc>>;
    for viewing in (received.iter()).filter(|viewing| !here.contains(viewing.id())) {
        let counts_from = viewing.ended_at() - RECEIVED_AHEAD;
        if counts_from > clock {
            held_until = Some(held_until.map_or(counts_from, |held| held.min(counts_from)));
        } else {
            viewed.push(received_viewed(viewing));
        }
    }
    (HomeHistory::Ready(viewed.into()), held_until)
}

/// One of this device's own viewings.
fn recorded(record: &WatchRecord) -> Viewed {
    let channel = record.channel();
    Viewed {
        ended_at: record.ended_at(),
        watched_seconds: record.watched_seconds(),
        group: channel.group().to_owned(),
        name: channel.name().to_owned(),
        subject: channel.subject().map(|subject| ViewedSubject {
            title: subject.title().to_owned(),
            sides: (subject.home().zip(subject.away()))
                .map(|(home, away)| (home.to_owned(), away.to_owned())),
            label: subject.label().map(str::to_owned),
            starts_at: subject.starts_at(),
        }),
    }
}

/// A received viewing. Its Channel is found on this device, if it has it, by
/// name and group, as one of its own. A subject without a start, which only a
/// sender other than this app sends, takes the viewing's.
///
/// The name is the one the sender uploaded, which the outbound screen made of
/// its Watch History's: Watched before finds a Channel only when that equals
/// this device's Watch History name for it. The catalog folds compatibility
/// forms as the screen does, but keeps the format characters the screen removes
/// (a soft hyphen, a zero-width joiner), so a Channel whose name holds one is
/// not found there, though For you still counts the viewing. Accepted for now
/// (see tv-guide's Home tests).
fn received_viewed(viewing: &ReceivedViewing) -> Viewed {
    Viewed {
        ended_at: viewing.ended_at(),
        watched_seconds: viewing.watched_seconds(),
        group: viewing.group().as_str().to_owned(),
        name: viewing.channel_name().as_str().to_owned(),
        subject: viewing.subject().map(|subject| ViewedSubject {
            title: subject.title().as_str().to_owned(),
            sides: (subject.sides())
                .map(|(home, away)| (home.as_str().to_owned(), away.as_str().to_owned())),
            label: subject.label().map(|label| label.as_str().to_owned()),
            starts_at: subject.starts_at().unwrap_or_else(|| viewing.started_at()),
        }),
    }
}

/// The viewings received from the viewer's other devices, none while sharing is
/// off.
fn viewings(hub: &HubState) -> &[ReceivedViewing] {
    hub.received().map_or(&[], HubReceivedViewings::viewings)
}

/// What Home does when the viewings received change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReceivedChange {
    /// Nothing it ranks from changed: none were received before or after.
    Keep,
    /// Some arrived, from a read or from what an earlier run kept, and none was
    /// taken away. They wait for Home's next rebuild, so an arrival never moves
    /// a card under the viewer.
    Stage,
    /// A clear, turning sharing off or another Hub took some away: Home ranks
    /// without them at once.
    Rank,
}

pub(super) fn received_change(
    before: Option<&HubReceivedViewings>,
    after: Option<&HubReceivedViewings>,
) -> ReceivedChange {
    let held = |received: Option<&HubReceivedViewings>| {
        received.is_some_and(|received| !received.viewings().is_empty())
    };
    match (before, after) {
        (before, after) if before == after => ReceivedChange::Keep,
        (Some(before), after)
            if held(Some(before)) && after.is_none_or(|after| after.forgets_since(before)) =>
        {
            ReceivedChange::Rank
        }
        (_, after) if held(after) => ReceivedChange::Stage,
        _ => ReceivedChange::Keep,
    }
}

/// The clock [`home_history`] reads. It never steps back, so a clock set back
/// takes nothing away that already counts. It also holds when a received
/// viewing held back would next count, and has no `Debug`, because that moment
/// is the viewing's.
pub(super) struct HistoryClock {
    clock: DateTime<Utc>,
    held_until: Option<DateTime<Utc>>,
}

impl HistoryClock {
    pub(super) const fn new(clock: DateTime<Utc>) -> Self {
        Self {
            clock,
            held_until: None,
        }
    }

    /// [`home_history`] at this clock, remembering what it held back.
    pub(super) fn merge(
        &mut self,
        local: &WatchHistoryState,
        received: &[ReceivedViewing],
    ) -> HomeHistory {
        let (history, held_until) = home_history(local, received, self.clock);
        self.held_until = held_until;
        history
    }

    /// Takes a clock update. Whether a viewing held back counts now, so the
    /// history is to be merged again.
    pub(super) fn advance(&mut self, clock: DateTime<Utc>) -> bool {
        self.clock = self.clock.max(clock);
        self.held_until.is_some_and(|held| held <= self.clock)
    }
}

impl Guide {
    fn merged_history(&mut self) -> HomeHistory {
        (self.history_clock).merge(&self.watch_history, viewings(&self.hub))
    }

    /// Ranks Home at once from this device's history and what was received.
    pub(super) fn rank_history(&mut self) {
        let history = self.merged_history();
        self.home.set_history(history);
    }

    /// Ranks Home from them at its next rebuild.
    pub(super) fn stage_history(&mut self) {
        let history = self.merged_history();
        self.home.stage_history(history);
    }

    /// Follows what was received, when the Hub's state held `before` until now.
    pub(super) fn follow_received(&mut self, before: Option<&HubReceivedViewings>) {
        match received_change(before, self.hub.received()) {
            ReceivedChange::Keep => {}
            ReceivedChange::Stage => self.stage_history(),
            ReceivedChange::Rank => self.rank_history(),
        }
    }
}
