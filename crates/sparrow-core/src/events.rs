//! Events derived from Event Channel names when a Channel Catalog is built.
//!
//! Derivation is deterministic and needs nothing but the catalogued names,
//! their Channel Groups and the time the M3U Source Snapshot's bytes were
//! first acquired, so identical bytes acquired at the same time give
//! identical Events, offline or not, warm or raw, and whatever order the
//! playlist lists them in. The rules are recorded in ADR 0013.

use std::{cmp::Ordering, collections::BTreeMap, ops::Range};

use blake3::Hasher;
use chrono::{DateTime, Duration, NaiveDate, Utc};

use crate::{
    domain::{EventKey, SharedText},
    identity::normalize_identity_field,
};

mod listing;
mod zone;

pub(crate) use listing::Shape;
use listing::{Listing, strip_label_prefix};

const EVENT_KEY_DOMAIN: &[u8] = b"sparrow-event-key-v1\0";
/// The largest spread, latest start minus earliest, of the listings of one
/// Event with two sides: services open with studio pre-shows.
const SIDED_START_SPREAD: Duration = Duration::minutes(45);
/// A title alone is a weaker signal, so its starts must nearly agree.
const TITLE_START_SPREAD: Duration = Duration::minutes(10);
/// The day an Event key names starts at 04:00 UTC, the quietest hour of
/// Nordic sport listings, so pre-show differences rarely cross it.
const KEY_DAY_OFFSET: Duration = Duration::hours(4);
/// A trailing word run is a service label only when this many distinct
/// listings of a Channel Group end with it…
const MIN_LABEL_LISTINGS: usize = 2;
/// …and it is extended by one more word only when at least this many distinct
/// listings, and three quarters of those ending with the shorter run, share it.
const MIN_LABEL_EXTENSION_LISTINGS: usize = 2;

/// One catalogued Channel as derivation sees it: its name and Channel Group.
#[derive(Clone, Copy)]
pub(crate) struct ChannelName<'a> {
    pub(crate) name: &'a str,
    pub(crate) group: u32,
    pub(crate) group_name: &'a str,
}

/// The Events of one Channel Catalog, ordered by start instant then key.
#[derive(Default)]
pub(crate) struct EventIndex {
    events: Box<[EventRecord]>,
}

pub(crate) struct EventRecord {
    pub(crate) key: EventKey,
    pub(crate) title: SharedText,
    pub(crate) sides: Option<(SharedText, SharedText)>,
    pub(crate) starts_at: DateTime<Utc>,
    /// The Channels that carry the Event, in Channel Catalog order.
    pub(crate) carriers: Box<[CarrierRecord]>,
}

pub(crate) struct CarrierRecord {
    pub(crate) channel_index: usize,
    pub(crate) service: Option<SharedText>,
    pub(crate) starts_at: DateTime<Utc>,
}

/// Counts that show how much of a playlist became Events. Names are only
/// kept as Channel positions, for local debugging.
pub(crate) struct Derivation {
    pub(crate) index: EventIndex,
    pub(crate) shapes: Vec<Option<Shape>>,
    pub(crate) two_sided_listings: usize,
}

impl EventIndex {
    /// Derives the Events of catalogued Channels from an M3U Source Snapshot
    /// whose bytes were first acquired at `acquired_at`. Each listing takes
    /// the year that puts its day nearest that time.
    pub(crate) fn derive(channels: &[ChannelName<'_>], acquired_at: DateTime<Utc>) -> Self {
        Self::derive_with_report(channels, acquired_at).index
    }

    pub(crate) fn derive_with_report(
        channels: &[ChannelName<'_>],
        acquired_at: DateTime<Utc>,
    ) -> Derivation {
        let parsed: Vec<(usize, Listing<'_>)> = channels
            .iter()
            .enumerate()
            .filter_map(|(index, channel)| {
                Listing::parse(channel.name, channel.group_name).map(|listing| (index, listing))
            })
            .collect();
        let (listings, starts): (Vec<_>, Vec<_>) = parsed
            .into_iter()
            .filter_map(|(index, listing)| {
                let starts_at = listing.listed.resolve(acquired_at)?;
                Some(((index, listing), starts_at))
            })
            .unzip();
        let mut shapes = vec![None; channels.len()];
        for (index, listing) in &listings {
            shapes[*index] = Some(listing.shape);
        }
        let label_lengths = service_label_lengths(channels, &listings);
        let candidates: Vec<Candidate> = listings
            .iter()
            .zip(label_lengths)
            .zip(starts)
            .map(|(((index, listing), label_len), starts_at)| {
                Candidate::new(*index, listing, label_len, starts_at)
            })
            .collect();
        let two_sided_listings = candidates
            .iter()
            .filter(|candidate| candidate.sides.is_some())
            .count();
        let index = Self {
            events: assemble(&candidates).into_boxed_slice(),
        };
        Derivation {
            index,
            shapes,
            two_sided_listings,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }

    pub(crate) fn get(&self, index: usize) -> &EventRecord {
        &self.events[index]
    }

    /// The Events whose start falls in `[starts_at, ends_at)`.
    pub(crate) fn starting_within(
        &self,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> Range<usize> {
        let start = self
            .events
            .partition_point(|event| event.starts_at < starts_at);
        let end = self
            .events
            .partition_point(|event| event.starts_at < ends_at);
        start..end.max(start)
    }
}

/// One listing ready to merge: its display text, its matching keys and the
/// service label split off its end.
struct Candidate {
    channel_index: usize,
    starts_at: DateTime<Utc>,
    title: String,
    service: Option<String>,
    sides: Option<(String, String)>,
    /// The normalized words of each side, for matching; empty without sides.
    home_tokens: Vec<String>,
    away_tokens: Vec<String>,
    /// The normalized title, which listings without sides match on.
    title_key: String,
}

impl Candidate {
    fn new(
        channel_index: usize,
        listing: &Listing<'_>,
        label_len: usize,
        starts_at: DateTime<Utc>,
    ) -> Self {
        let body = listing.body;
        let tail_start = listing.sides.map_or(0, |(_, away_start)| away_start);
        let tail: Vec<&str> = body[tail_start..].split_whitespace().collect();
        let label_len = label_len.min(tail.len().saturating_sub(1));
        let (kept, label) = tail.split_at(tail.len() - label_len);
        let kept = kept.join(" ");
        let service = (!label.is_empty()).then(|| label.join(" "));
        let title = format!("{}{kept}", &body[..tail_start]);
        let sides = listing.sides.map(|(home_end, _)| {
            (
                strip_label_prefix(&body[..home_end]).to_owned(),
                kept.clone(),
            )
        });
        let tokens = |side: &str| -> Vec<String> {
            normalize_identity_field(without_trailing_notes(side))
                .split(' ')
                .map(str::to_owned)
                .collect()
        };
        let (home_tokens, away_tokens) = sides
            .as_ref()
            .map(|(home, away)| (tokens(home), tokens(away)))
            .unwrap_or_default();
        Self {
            channel_index,
            starts_at,
            title_key: normalize_identity_field(&title),
            title,
            service,
            sides,
            home_tokens,
            away_tokens,
        }
    }

    /// The listings that may merge with this one share this: the first word
    /// of the home side, or the whole title without sides.
    fn bucket(&self) -> (bool, &str) {
        match self.home_tokens.first() {
            Some(home) => (true, home),
            None => (false, &self.title_key),
        }
    }

    /// Whether two listings name one fixture: home and away sides that each
    /// name the same team (see [`compatible_names`]), or the same title.
    fn names_match(&self, other: &Self) -> bool {
        match (self.sides.is_some(), other.sides.is_some()) {
            (true, true) => {
                compatible_names(&self.home_tokens, &other.home_tokens)
                    && compatible_names(&self.away_tokens, &other.away_tokens)
            }
            (false, false) => self.title_key == other.title_key,
            _ => false,
        }
    }

    /// Whether `self` keeps an Event's spread, latest start minus earliest,
    /// within bounds when the Event's earliest listing is `earliest`. Starts
    /// are UTC instants, so listings in different zones compare correctly.
    fn within_spread_of(&self, earliest: &Self) -> bool {
        let spread = if self.sides.is_some() {
            SIDED_START_SPREAD
        } else {
            TITLE_START_SPREAD
        };
        (self.starts_at - earliest.starts_at).abs() <= spread
    }

    /// Orders listings by their content alone, never by their position in
    /// the playlist: start, then sides, title and service. Listings equal
    /// under this order are interchangeable for merging.
    fn content_order(&self, other: &Self) -> Ordering {
        (
            self.starts_at,
            &self.home_tokens,
            &self.away_tokens,
            &self.title,
            &self.service,
        )
            .cmp(&(
                other.starts_at,
                &other.home_tokens,
                &other.away_tokens,
                &other.title,
                &other.service,
            ))
    }

    /// What every listing of one Event shares: the first word of each side,
    /// or its title.
    fn key_seed(&self) -> String {
        match (self.home_tokens.first(), self.away_tokens.first()) {
            (Some(home), Some(away)) => format!("2\0{home}\0{away}"),
            _ => format!("1\0{}", self.title_key),
        }
    }
}

/// Drops trailing parenthesised notes such as a commentary language, `(ENG)`,
/// which tell two Channels of one fixture apart rather than two fixtures.
fn without_trailing_notes(side: &str) -> &str {
    let mut side = side.trim();
    while let Some(open) = side.strip_suffix(')').and_then(|inner| inner.rfind(" (")) {
        side = side[..open].trim_end();
    }
    side
}

/// Two spellings of a side name the same team when one is a word-prefix of
/// the other, as when one service writes a club's short name or keeps a
/// competition name after the away side, or when they agree on at least their
/// first two words, as when services spell a round differently.
fn compatible_names(left: &[String], right: &[String]) -> bool {
    let common = left
        .iter()
        .zip(right)
        .take_while(|(left, right)| left == right)
        .count();
    common == left.len().min(right.len()) || common >= 2
}

/// Finds each time-first listing's service label: the trailing word run that
/// recurs across the listings of its Channel Group. Other shapes have none.
///
/// Identical bodies count once, so the copies of one fixture a group lists
/// (a `4K:` copy beside the plain one) cannot make the away side's last word
/// look like part of the label.
fn service_label_lengths(
    channels: &[ChannelName<'_>],
    listings: &[(usize, Listing<'_>)],
) -> Vec<usize> {
    let mut by_group: BTreeMap<u32, BTreeMap<&str, Vec<usize>>> = BTreeMap::new();
    for (position, (index, listing)) in listings.iter().enumerate() {
        if listing.shape == Shape::TimeFirst {
            by_group
                .entry(channels[*index].group)
                .or_default()
                .entry(listing.body)
                .or_default()
                .push(position);
        }
    }
    let mut lengths = vec![0; listings.len()];
    for bodies in by_group.values() {
        let reversed: Vec<Vec<&str>> = bodies
            .keys()
            .map(|body| body.split_whitespace().rev().collect())
            .collect();
        let mut body_lengths = vec![0; reversed.len()];
        let mut by_last: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (body, words) in reversed.iter().enumerate() {
            if let Some(last) = words.first() {
                by_last.entry(last).or_default().push(body);
            }
        }
        for mut run in by_last.into_values() {
            if run.len() < MIN_LABEL_LISTINGS {
                continue;
            }
            let mut depth = 1;
            loop {
                for body in &run {
                    body_lengths[*body] = depth;
                }
                let mut next: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
                for body in &run {
                    if let Some(word) = reversed[*body].get(depth) {
                        next.entry(word).or_default().push(*body);
                    }
                }
                let Some(extension) = next.into_values().max_by_key(Vec::len).filter(|extension| {
                    extension.len() >= MIN_LABEL_EXTENSION_LISTINGS
                        && extension.len() * 4 >= run.len() * 3
                }) else {
                    break;
                };
                run = extension;
                depth += 1;
            }
        }
        for (positions, length) in bodies.values().zip(body_lengths) {
            for position in positions {
                lengths[*position] = length;
            }
        }
    }
    lengths
}

/// Merges listings into Events and gives each its key.
fn assemble(candidates: &[Candidate]) -> Vec<EventRecord> {
    let mut buckets: BTreeMap<(bool, &str), Vec<usize>> = BTreeMap::new();
    for (position, candidate) in candidates.iter().enumerate() {
        buckets
            .entry(candidate.bucket())
            .or_default()
            .push(position);
    }
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for mut members in buckets.into_values() {
        members.sort_by(|left, right| candidates[*left].content_order(&candidates[*right]));
        // Listings arrive in content order, so each Event's first listing is
        // its earliest. A listing joins the first Event it keeps within the
        // spread bound and whose every listing names the same fixture;
        // otherwise it starts a new one. So:
        // - an Event's latest start is never more than the bound after its
        //   earliest, and a chain of small differences cannot join fixtures;
        // - a listing that fits two Events joins the one created first: the
        //   earlier start, then the smaller sides in content order;
        // - since the order depends on content only, so does the result:
        //   reordering the playlist changes no Event.
        let first_cluster = clusters.len();
        for position in members {
            let candidate = &candidates[position];
            match clusters[first_cluster..].iter_mut().find(|cluster| {
                candidate.within_spread_of(&candidates[cluster[0]])
                    && cluster
                        .iter()
                        .all(|member| candidate.names_match(&candidates[*member]))
            }) {
                Some(cluster) => cluster.push(position),
                None => clusters.push(vec![position]),
            }
        }
    }

    let mut events: Vec<(String, NaiveDate, usize, PendingEvent)> = clusters
        .into_iter()
        .map(|mut cluster| {
            // The first listing in content order: the earliest.
            let first = cluster[0];
            let representative = cluster
                .iter()
                .map(|position| &candidates[*position])
                .min_by(|left, right| {
                    left.title
                        .chars()
                        .count()
                        .cmp(&right.title.chars().count())
                        .then_with(|| left.content_order(right))
                })
                .expect("a cluster has at least one listing");
            cluster.sort_by_key(|position| candidates[*position].channel_index);
            let starts_at = cluster
                .iter()
                .map(|position| candidates[*position].starts_at)
                .min()
                .expect("a cluster has at least one listing");
            let record = PendingEvent {
                title: SharedText::from_owned(representative.title.clone()),
                sides: representative.sides.as_ref().map(|(home, away)| {
                    (
                        SharedText::from_owned(home.clone()),
                        SharedText::from_owned(away.clone()),
                    )
                }),
                starts_at,
                carriers: cluster
                    .iter()
                    .map(|position| {
                        let candidate = &candidates[*position];
                        CarrierRecord {
                            channel_index: candidate.channel_index,
                            service: candidate.service.clone().map(SharedText::from_owned),
                            starts_at: candidate.starts_at,
                        }
                    })
                    .collect(),
            };
            let day = (starts_at - KEY_DAY_OFFSET).date_naive();
            (representative.key_seed(), day, first, record)
        })
        .collect();

    // Two Events with one seed on one day (heats, double headers) are told
    // apart by the content order of their earliest listings. No two Events
    // share an earliest listing's content: a listing equal to one already in
    // an Event is compatible with all of it and would have joined it.
    events.sort_by(|left, right| {
        (&left.0, left.1)
            .cmp(&(&right.0, right.1))
            .then_with(|| candidates[left.2].content_order(&candidates[right.2]))
    });
    let mut records = Vec::with_capacity(events.len());
    let mut previous: Option<(String, NaiveDate)> = None;
    let mut occurrence = 0_u32;
    for (seed, day, _, pending) in events {
        occurrence = match &previous {
            Some((previous_seed, previous_day))
                if *previous_seed == seed && *previous_day == day =>
            {
                occurrence + 1
            }
            _ => 0,
        };
        records.push(pending.finish(event_key(&seed, day, occurrence)));
        previous = Some((seed, day));
    }
    records.sort_by(|left, right| (left.starts_at, &left.key).cmp(&(right.starts_at, &right.key)));
    records
}

/// An Event before its key is known.
struct PendingEvent {
    title: SharedText,
    sides: Option<(SharedText, SharedText)>,
    starts_at: DateTime<Utc>,
    carriers: Box<[CarrierRecord]>,
}

impl PendingEvent {
    fn finish(self, key: EventKey) -> EventRecord {
        EventRecord {
            key,
            title: self.title,
            sides: self.sides,
            starts_at: self.starts_at,
            carriers: self.carriers,
        }
    }
}

/// An Event key hashes what all its listings share (the first word of each
/// side, or the title), its day and its occurrence among Events sharing both, so
/// it survives refreshes that keep those listings. It is not scoped to a
/// Source Configuration and is promised only within one device's catalog.
fn event_key(seed: &str, day: NaiveDate, occurrence: u32) -> EventKey {
    let mut hasher = Hasher::new();
    hasher.update(EVENT_KEY_DOMAIN);
    hasher.update(&(seed.len() as u64).to_le_bytes());
    hasher.update(seed.as_bytes());
    hasher.update(day.format("%Y-%m-%d").to_string().as_bytes());
    hasher.update(&occurrence.to_le_bytes());
    EventKey::from_digest(hasher.finalize().as_bytes())
}
