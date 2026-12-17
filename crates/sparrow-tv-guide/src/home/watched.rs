//! Watched before: the ordinary Channels Watch History names that the
//! catalog still holds, with what is on them now, and the read that finds
//! them off the UI thread.

use std::{
    collections::HashSet,
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use sparrow_core::{
    CatalogAccess, CatalogGeneration, ChannelId, CoreError, GuideProgramme, WatchedChannelKey,
    WatchedFamily, WatchedFamilyQuery,
};

use crate::{GuideFamily, VariantPreferences, time::programme_at};

/// A Watched before card: one Channel family, every Quality Variant of it,
/// found in one catalog generation.
#[derive(Clone)]
pub struct ChannelCard {
    family: GuideFamily,
    generation: CatalogGeneration,
    /// The family's Channel Identifiers, which hold focus across a refresh
    /// that gives the Channel another Channel Number.
    ids: Arc<[ChannelId]>,
    /// Every watched key that names the family. The card stays while any
    /// of them is eligible.
    keys: Vec<WatchedChannelKey>,
}

impl ChannelCard {
    fn new(found: &WatchedFamily, generation: CatalogGeneration) -> Self {
        let family = GuideFamily::from_rows(found.channels());
        let ids = family
            .variants()
            .iter()
            .map(|row| row.channel().id().clone())
            .collect();
        Self {
            family,
            generation,
            ids,
            keys: found.keys().to_vec(),
        }
    }

    pub fn family(&self) -> &GuideFamily {
        &self.family
    }

    /// The catalog generation the family was found in.
    pub fn generation(&self) -> CatalogGeneration {
        self.generation
    }

    pub(crate) fn ids(&self) -> &Arc<[ChannelId]> {
        &self.ids
    }

    pub fn holds(&self, channel: &ChannelId) -> bool {
        self.ids.contains(channel)
    }

    /// The Programme airing at `now` in the schedule the Guide shows for the
    /// family, and none between Programmes: a card shows only what is on.
    pub fn programme_at(
        &self,
        preferences: &VariantPreferences,
        now: DateTime<Utc>,
    ) -> Option<&GuideProgramme> {
        programme_at(self.family.programmes(preferences), now)
    }
}

impl Debug for ChannelCard {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ChannelCard")
            .field("variants", &self.ids.len())
            .finish_non_exhaustive()
    }
}

/// What the Watched before row asks of the catalog: these ranked keys, in
/// this generation, with Programmes in this window.
#[derive(Clone, PartialEq)]
pub(crate) struct WatchedWant {
    pub(crate) generation: CatalogGeneration,
    pub(crate) query: WatchedFamilyQuery,
}

/// One Watched before read: every eligible key, best-ranked first, looked
/// up at once.
pub struct WatchedRead {
    id: u64,
    want: WatchedWant,
}

impl Debug for WatchedRead {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchedRead")
            .field("keys", &self.want.query.keys().len())
            .finish_non_exhaustive()
    }
}

/// What a [`WatchedRead`] found. The host hands it back on the UI thread.
pub struct WatchedCompletion {
    id: u64,
    outcome: WatchedOutcome,
}

enum WatchedOutcome {
    Read(Vec<ChannelCard>),
    /// The catalog moved on: its status must be read again.
    Stale,
    Failed,
}

impl WatchedRead {
    /// Looks the keys up. The caller must run it off the render thread.
    pub fn run(self, catalog: &CatalogAccess) -> WatchedCompletion {
        let want = &self.want;
        let outcome = match catalog.find_watched_families(want.generation, &want.query) {
            Ok(found) => WatchedOutcome::Read(
                found
                    .iter()
                    .map(|family| ChannelCard::new(family, want.generation))
                    .collect(),
            ),
            Err(CoreError::StaleCursor { .. }) => WatchedOutcome::Stale,
            Err(_) => WatchedOutcome::Failed,
        };
        WatchedCompletion {
            id: self.id,
            outcome,
        }
    }

    /// A read the host could not start completes as failed.
    pub fn unavailable(&self) -> WatchedCompletion {
        WatchedCompletion {
            id: self.id,
            outcome: WatchedOutcome::Failed,
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }
}

/// What a completion did.
pub(crate) enum Settled {
    /// It was not the current request, and changed nothing.
    Ignored,
    Taken,
    /// The catalog moved on: Home must ask for its status.
    Stale,
}

/// The cards the last read found, with the request it answered.
struct Accepted {
    want: WatchedWant,
    cards: Vec<ChannelCard>,
}

/// The Watched before row's reads. What the row wants, what is being read
/// and what was last accepted are kept apart, so only the current request
/// can publish.
#[derive(Default)]
pub(crate) struct WatchedState {
    next_id: u64,
    outstanding: Option<(u64, WatchedWant)>,
    accepted: Option<Accepted>,
    /// The latest request that failed. It is not made again until the next
    /// clock tick, or until the row wants another one.
    failed: Option<WatchedWant>,
    /// The generation the row wants read, and the last one whose first
    /// read answered, found or failed: while they differ, the row is
    /// loading. A stale answer settles nothing, and emptying the request
    /// forgets nothing settled.
    wanted: Option<CatalogGeneration>,
    settled: Option<CatalogGeneration>,
}

impl WatchedState {
    /// Brings the reads in line with `want`, and returns the read to make,
    /// if one is due and `may_read`. With nothing wanted, as after a clear,
    /// with Watch History off, or with every watched group hidden, the row
    /// empties at once and no answer still on its way is taken. A read
    /// whose request is no longer wanted can no longer publish.
    pub(crate) fn sync(
        &mut self,
        want: Option<&WatchedWant>,
        may_read: bool,
    ) -> Option<WatchedRead> {
        let Some(want) = want else {
            *self = Self {
                next_id: self.next_id,
                settled: self.settled,
                ..Self::default()
            };
            return None;
        };
        self.wanted = Some(want.generation);
        if self
            .outstanding
            .as_ref()
            .is_some_and(|(_, outstanding)| outstanding != want)
        {
            self.outstanding = None;
        }
        if self.failed.as_ref().is_some_and(|failed| failed != want) {
            self.failed = None;
        }
        if !may_read
            || self.outstanding.is_some()
            || self.failed.is_some()
            || self
                .accepted
                .as_ref()
                .is_some_and(|accepted| accepted.want == *want)
        {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.outstanding = Some((id, want.clone()));
        Some(WatchedRead {
            id,
            want: want.clone(),
        })
    }

    /// Whether `id` is the read the row waits for.
    pub(crate) fn awaits(&self, id: u64) -> bool {
        self.outstanding
            .as_ref()
            .is_some_and(|(read, _)| *read == id)
    }

    /// Lets a failed request be made again.
    pub(crate) fn retry(&mut self) {
        self.failed = None;
    }

    /// Takes a finished read if it is still the current request. Cards of
    /// an older generation go once a read of the new one settles in any
    /// way; a failed read in the same generation keeps them.
    pub(crate) fn complete(&mut self, completion: WatchedCompletion) -> Settled {
        if !self.awaits(completion.id) {
            return Settled::Ignored;
        }
        let (_, want) = self.outstanding.take().expect("the read is outstanding");
        if let WatchedOutcome::Stale = completion.outcome {
            self.keep_generation(want.generation);
            return Settled::Stale;
        }
        self.settled = Some(want.generation);
        if let WatchedOutcome::Read(cards) = completion.outcome {
            self.failed = None;
            self.accepted = Some(Accepted { want, cards });
            return Settled::Taken;
        }
        self.keep_generation(want.generation);
        self.failed = Some(want);
        Settled::Taken
    }

    /// Drops cards found in another generation than `generation`.
    pub(crate) fn keep_generation(&mut self, generation: CatalogGeneration) {
        if self
            .accepted
            .as_ref()
            .is_some_and(|accepted| accepted.want.generation != generation)
        {
            self.accepted = None;
        }
    }

    /// Whether the row waits for its generation's first read to settle.
    pub(crate) fn loading(&self) -> bool {
        self.wanted.is_some() && self.wanted != self.settled
    }

    /// The accepted cards any of whose keys is still `eligible`, so an
    /// exclusion or a history that drops a Channel removes its card at
    /// once, and a failed read keeps the others.
    pub(crate) fn cards(&self, eligible: &HashSet<&WatchedChannelKey>) -> Vec<ChannelCard> {
        self.accepted
            .iter()
            .flat_map(|accepted| &accepted.cards)
            .filter(|card| card.keys.iter().any(|key| eligible.contains(key)))
            .cloned()
            .collect()
    }
}
