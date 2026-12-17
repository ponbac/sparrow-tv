//! A device's Follows taking in the Hub's: its list, once per round, and
//! its reply to each POST.
//!
//! Only teams and titles are sent and merged. A Sport or Channel record in
//! the device's file is left exactly as it is: this build makes none, and
//! the Hub refuses a Sport id it does not know, which would fail the whole
//! POST.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use super::{
    Follow, FollowState, Follows, HubFollow, HubFollowKind, HubMark, Identity, Offer,
    sync::{hub_order, hub_prefers},
};

/// What merging the Hub's list did, in one value for the round that ran
/// it. `Debug` shows kinds and counts, never text.
#[derive(Clone, Debug)]
pub struct HubMerge {
    /// Whether the Follows changed, so the file must be written.
    pub changed: bool,
    /// The records to post, as they stand after the merge: every pending
    /// team and title, except those left unresolved and those an
    /// unreadable item holds back.
    pub send: Vec<Follow>,
    pub counts: HubCounts,
}

/// What a merge did not take in. Counts only.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HubCounts {
    /// Active items pulled from the Hub and not kept, for the bound.
    pub over: usize,
    /// Sport, Channel and unknown items: never kept.
    pub other: usize,
    /// Records whose identity the Hub lists in a form this build cannot
    /// keep, or in more than one item: left as they are and not sent.
    pub unresolved: usize,
    /// Identities with no record here that the Hub lists in a form this
    /// build cannot keep and that do not say they are removed, or lists in
    /// more than one item: Follows the Hub may have that this device does
    /// not show.
    pub unkept: usize,
    /// Items whose identity could not be told.
    pub unreadable: usize,
}

/// What taking in a POST's reply did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubAcknowledged {
    /// Whether the Follows changed, so the file must be written.
    pub changed: bool,
    /// Records left as they are because the Hub answered for them with a
    /// row this build cannot keep. Each would be offered again every round
    /// until that row is edited on the Hub.
    pub unrepresentable: usize,
}

/// A POST's reply that does not answer what was sent: not as many items,
/// an item of another identity in a sent record's place (of another kind,
/// for one this build cannot keep), an item this build cannot place, or a
/// version weaker than the one sent. Nothing of it
/// is applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplyMismatch;

/// What the Hub's list holds of one identity.
#[derive(Clone, Copy)]
enum Listed<'a> {
    One(&'a HubFollow),
    /// Two or more items. A Hub lists one row per identity, so two mean a
    /// stored key that is not what its value derives to (a legacy row),
    /// and which of them is this identity cannot be told. Not a contest to
    /// settle: the identity is unresolved.
    Many,
}

impl<'a> Listed<'a> {
    /// The one item, when this build keeps it.
    fn kept(self) -> Option<&'a Follow> {
        match self {
            Self::One(item) => item.kept(),
            Self::Many => None,
        }
    }
}

impl Follow {
    /// This record with `mark`, its version unchanged.
    pub(super) fn marked(&self, mark: HubMark) -> Self {
        Self {
            offer: Some(Offer {
                state: self.state(),
                revision: self.revision(),
                mark,
            }),
            ..self.clone()
        }
    }

    fn mark(&self) -> Option<HubMark> {
        self.offer.map(|offer| offer.mark)
    }

    /// A removal a Hub already holds, which may give way to a Follow when
    /// the list is full: it has been told everywhere it needs to be.
    pub(super) fn gives_way(&self) -> bool {
        self.identity.kind.sent()
            && self.state() == FollowState::Removed
            && self.mark() == Some(HubMark::Held)
    }

    /// The order in which records that may give way do: the oldest stamp
    /// first, then by identity.
    pub(super) fn gives_way_before(&self, other: &Self) -> Ordering {
        (self.updated_at.as_str().cmp(other.updated_at.as_str()))
            .then_with(|| self.identity.cmp(&other.identity))
    }
}

impl Follows {
    /// Takes in the Hub's list, read item by item, once per round, and says
    /// what to post. Pure: the store runs it against the Follows as they
    /// are when its lock is held.
    ///
    /// For each team or title record, by what the list holds of its
    /// identity:
    ///
    /// - kept, against a record some Hub was offered: the Hub's version if
    ///   the Hub prefers it, held; this very version, held; otherwise the
    ///   device's wins and is pending.
    /// - kept and active, against a record no Hub was offered: the Hub's
    ///   version, held.
    /// - kept and removed, against a record no Hub was offered: see the
    ///   comment where it is decided.
    /// - not keepable, or more than one item: left as it is and not sent
    ///   ("unresolved").
    /// - nothing: a record no Hub was offered is offered at revision 1; a
    ///   pending one stays pending; a held one becomes pending, since the
    ///   Hub's database was recreated or this is another Hub. With any
    ///   unreadable item in the list absence proves nothing, and these
    ///   records are left exactly as they are, unsent, for this round.
    ///
    /// Tombstones stay, held or pending: a later follow on this device
    /// advances its revision past them and wins without a clock. A kept,
    /// active item with no record here is added, held, within the bound;
    /// a removed one is not, since a tombstone is kept only for a name
    /// this device has a record of.
    ///
    /// The bound keeps, in order: every record not yet sent and every
    /// Sport or Channel record; every resident held active record; newly
    /// pulled active items, newest first; then resident held tombstones
    /// that this list holds as kept, newest first. So a pulled Follow
    /// takes the place of the oldest tombstone the Hub was just seen to
    /// hold, and of nothing else.
    pub fn merge_hub(&mut self, list: &[HubFollow]) -> HubMerge {
        let mut counts = HubCounts::default();
        let mut hub: HashMap<&Identity, Listed<'_>> = HashMap::new();
        for item in list {
            let Some(identity) = item.identity() else {
                match item.kind() {
                    HubFollowKind::Unreadable => counts.unreadable += 1,
                    _ => counts.other += 1,
                }
                continue;
            };
            hub.entry(identity)
                .and_modify(|listed| *listed = Listed::Many)
                .or_insert(Listed::One(item));
        }
        let absence_proves = counts.unreadable == 0;

        let mut merged = Vec::with_capacity(self.records.len());
        let mut unsent = HashSet::new();
        // Identities this list holds as kept: only a tombstone among them
        // is known to be on the Hub now, and may give way.
        let mut confirmed = HashSet::new();
        for record in &self.records {
            if !record.identity.kind.sent() {
                merged.push(record.clone());
                continue;
            }
            let next = match hub.get(&record.identity).map(|listed| listed.kept()) {
                Some(Some(kept)) => {
                    confirmed.insert(&record.identity);
                    merge_one(record, kept)
                }
                Some(None) => {
                    counts.unresolved += 1;
                    unsent.insert(&record.identity);
                    record.clone()
                }
                None if !absence_proves => {
                    unsent.insert(&record.identity);
                    record.clone()
                }
                None => record.marked(HubMark::Pending),
            };
            merged.push(next);
        }

        let mut pulled = Vec::new();
        for (identity, listed) in &hub {
            if self.find(identity).is_some() {
                continue;
            }
            match listed {
                Listed::One(item) => match item.kept() {
                    Some(kept) if kept.state() == FollowState::Active => pulled.push(kept),
                    Some(_) => {}
                    None if item.removed() => {}
                    None => counts.unkept += 1,
                },
                Listed::Many => counts.unkept += 1,
            }
        }
        // Newest first, then by identity.
        pulled.sort_by(|a, b| {
            (b.updated_at.as_str().cmp(a.updated_at.as_str()))
                .then_with(|| a.identity.cmp(&b.identity))
        });
        let mut tombstones: Vec<&Follow> = (merged.iter())
            .filter(|record| record.gives_way() && confirmed.contains(&record.identity))
            .collect();
        tombstones.sort_by(|a, b| a.gives_way_before(b));
        let room = Self::MAX - (merged.len() - tombstones.len());
        let taken = pulled.len().min(room);
        counts.over = pulled.len() - taken;
        let evicted: HashSet<Identity> = (tombstones.iter())
            .take((tombstones.len() + taken).saturating_sub(room))
            .map(|record| record.identity.clone())
            .collect();
        let added: Vec<Follow> = pulled.into_iter().take(taken).cloned().collect();
        merged.retain(|record| !evicted.contains(&record.identity));
        merged.extend(added);

        let send = (merged.iter())
            .filter(|record| record.identity.kind.sent() && record.mark() == Some(HubMark::Pending))
            .filter(|record| !unsent.contains(&record.identity))
            .cloned()
            .collect();
        let changed = merged != self.records;
        self.records = merged;
        HubMerge {
            changed,
            send,
            counts,
        }
    }

    /// Takes in the Hub's reply to a POST of `sent`, in order, read item by
    /// item. The whole reply is checked before any of it is applied; one
    /// that does not answer what was sent is refused, changing nothing.
    ///
    /// For each item, against the record this device holds now of the
    /// sent identity:
    ///
    /// - the record is still what was sent, and the Hub stored exactly
    ///   that: held;
    /// - otherwise, the Hub stored a version it prefers to the record's,
    ///   kept by this build: that version, held;
    /// - otherwise, left as it is: an edit made while the POST was in
    ///   flight (its revision is above what was sent), or a row this build
    ///   cannot keep. The next round deals with it.
    /// - no record of that identity, or one no Hub was offered (it meets
    ///   the Hub only through the first offer in [`Self::merge_hub`]):
    ///   nothing, and nothing is added.
    pub fn acknowledge(
        &mut self,
        sent: &[Follow],
        stored: &[HubFollow],
    ) -> Result<HubAcknowledged, ReplyMismatch> {
        // The Hub answers item `i` with the row it stored for item `i`,
        // found by its own key, which is not on the wire: position is its
        // contract. A kept row must carry the sent identity. A row this
        // build cannot keep may derive another identity here from its
        // display text (a value from older limits), so it is taken in
        // place whatever identity it derives to, and leaves its record
        // untouched; but it must be of the sent record's kind, since a
        // legacy value can hide its key, never its kind (the Hub finds the
        // row by kind and key). Either way the Hub never stores a version
        // weaker than the one it was sent.
        let answers = sent.len() == stored.len()
            && sent.iter().zip(stored).all(|(sent, stored)| {
                let in_place = match stored.kind() {
                    HubFollowKind::Kept => stored.is_of(sent),
                    HubFollowKind::Unrepresentable => (stored.identity())
                        .is_some_and(|identity| identity.kind == sent.identity.kind),
                    HubFollowKind::Unreadable | HubFollowKind::Other => false,
                };
                in_place
                    && stored.version().is_none_or(|version| {
                        hub_order(version, sent.hub_version()) != Ordering::Less
                    })
            });
        if !answers {
            return Err(ReplyMismatch);
        }
        let mut acknowledged = HubAcknowledged {
            changed: false,
            unrepresentable: 0,
        };
        for (sent, stored) in sent.iter().zip(stored) {
            let Some(kept) = stored.kept() else {
                acknowledged.unrepresentable += 1;
                continue;
            };
            let Some(at) = self.find(&sent.identity) else {
                continue;
            };
            let current = &self.records[at];
            if current.offer.is_none() {
                continue;
            }
            let next = if current == sent
                && hub_order(kept.hub_version(), sent.hub_version()) == Ordering::Equal
            {
                current.marked(HubMark::Held)
            } else if hub_prefers(kept.hub_version(), current.hub_version()) {
                kept.clone()
            } else {
                continue;
            };
            acknowledged.changed |= next != *current;
            self.records[at] = next;
        }
        Ok(acknowledged)
    }
}

/// One team or title record against the Hub's kept version of it.
fn merge_one(local: &Follow, hub: &Follow) -> Follow {
    if local.offer.is_some() {
        return match hub_order(hub.hub_version(), local.hub_version()) {
            Ordering::Greater => hub.clone(),
            Ordering::Equal => local.marked(HubMark::Held),
            Ordering::Less => local.marked(HubMark::Pending),
        };
    }
    if hub.state() == FollowState::Active {
        return hub.clone();
    }
    // The one place a clock decides: a Follow no Hub was ever offered
    // against a removal on the Hub. With revisions only, a Follow made
    // today on a new device would be undone by a removal made months ago
    // elsewhere, since every Follow starts at revision 1. The later stamp
    // wins, at the Hub's revision + 1 so the Hub takes it; otherwise, or
    // at the revision ceiling, the Hub's tombstone is taken and kept. After
    // this one comparison the record has been offered, so only revisions
    // count.
    let later = local.updated_at.as_str() > hub.updated_at.as_str();
    match hub.revision().next().filter(|_| later) {
        Some(revision) => Follow::offered(
            local.target.clone(),
            Offer {
                state: FollowState::Active,
                revision,
                mark: HubMark::Pending,
            },
            local.updated_at.clone(),
        ),
        None => hub.clone(),
    }
}
