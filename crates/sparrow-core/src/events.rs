//! Events derived from Event Channel names when a Channel Catalog is built.
//!
//! Derivation is deterministic and needs nothing but the catalogued names,
//! their Channel Groups and the time the M3U Source Snapshot's bytes were
//! first acquired, so identical bytes acquired at the same time give
//! identical Events, offline or not, warm or raw, and whatever order the
//! playlist lists them in. The rules are recorded in ADR 0013.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use blake3::Hasher;
use chrono::{DateTime, Duration, Utc};

use crate::{
    domain::{EventKey, EventSides, SharedText},
    identity::normalize_identity_field,
};

mod listing;
mod zone;

use listing::Listing;
pub(crate) use listing::Shape;

const EVENT_KEY_DOMAIN: &[u8] = b"sparrow-event-key-v2\0";
/// The largest spread, latest start minus earliest, of the listings of one
/// Event with two sides: services open with studio pre-shows.
const SIDED_START_SPREAD: Duration = Duration::minutes(45);
/// A title alone is a weaker signal, so its starts must nearly agree.
const TITLE_START_SPREAD: Duration = Duration::minutes(10);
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
    pub(crate) sides: Option<EventSides>,
    pub(crate) starts_at: DateTime<Utc>,
    /// The Channels that carry the Event, in Channel Catalog order.
    pub(crate) carriers: Box<[CarrierRecord]>,
}

pub(crate) struct CarrierRecord {
    pub(crate) channel_index: usize,
    pub(crate) shape: Shape,
    pub(crate) service: Option<SharedText>,
    pub(crate) starts_at: DateTime<Utc>,
}

impl EventIndex {
    /// Derives the Events of catalogued Channels from an M3U Source Snapshot
    /// whose bytes were first acquired at `acquired_at`. Each listing takes
    /// the year that puts its day nearest that time.
    pub(crate) fn derive(channels: &[ChannelName<'_>], acquired_at: DateTime<Utc>) -> Self {
        let listings: Vec<(usize, Listing<'_>)> = channels
            .iter()
            .enumerate()
            .filter_map(|(index, channel)| {
                Listing::parse(channel.name, channel.group_name, acquired_at)
                    .map(|listing| (index, listing))
            })
            .collect();
        let candidates: Vec<Candidate> = listings
            .iter()
            .zip(service_label_lengths(channels, &listings))
            .filter_map(|((index, listing), label_len)| Candidate::new(*index, listing, label_len))
            .collect();
        Self {
            events: assemble(&candidates).into_boxed_slice(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }

    pub(crate) fn get(&self, index: usize) -> &EventRecord {
        &self.events[index]
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &EventRecord> {
        self.events.iter()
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

/// One listing ready to merge: its display text, what it is matched on, and
/// the service label split off its end.
struct Candidate {
    channel_index: usize,
    shape: Shape,
    starts_at: DateTime<Utc>,
    title: String,
    service: Option<String>,
    naming: Naming,
}

/// What a listing names, which is what it is matched on.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Naming {
    Sides {
        home: Side,
        away: Side,
    },
    /// The normalized title of a listing without sides.
    Title {
        key: String,
    },
}

/// One side as displayed, and its normalized words for matching, without
/// trailing notes such as a commentary language, `(ENG)`. Never empty.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Side {
    words: Vec<String>,
    text: String,
}

impl Side {
    fn new(text: &str) -> Option<Self> {
        let words: Vec<String> = normalize_identity_field(without_trailing_notes(text))
            .split(' ')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect();
        (!words.is_empty()).then(|| Self {
            words,
            text: text.to_owned(),
        })
    }

    /// Two spellings of a side name the same team only when one is a
    /// word-prefix of the other: one service writes a club's short name, or
    /// keeps a competition name after the away side. Words that differ, such
    /// as `U17` and `U19`, always mean another team.
    fn same_team(&self, other: &Self) -> bool {
        self.words.starts_with(&other.words) || other.words.starts_with(&self.words)
    }
}

impl Candidate {
    /// `label_len` is the number of words of the service label that ends the
    /// listing; the label never takes a whole away side or title. A listing
    /// whose sides or title normalize to nothing is not an Event.
    fn new(channel_index: usize, listing: &Listing<'_>, label_len: usize) -> Option<Self> {
        let tail = listing.sides.map_or(listing.body, |(_, away)| away);
        let tail_words: Vec<&str> = tail.split_whitespace().collect();
        let label_len = label_len.min(tail_words.len().saturating_sub(1));
        let (kept_tail, label) = tail_words.split_at(tail_words.len() - label_len);
        let service = (!label.is_empty()).then(|| label.join(" "));
        let body_words: Vec<&str> = listing.body.split_whitespace().collect();
        let title = body_words[..body_words.len() - label_len].join(" ");
        let naming = match listing.sides {
            Some((home, _)) => Naming::Sides {
                home: Side::new(&home.split_whitespace().collect::<Vec<_>>().join(" "))?,
                away: Side::new(&kept_tail.join(" "))?,
            },
            None => Naming::Title {
                key: Some(normalize_identity_field(&title)).filter(|key| !key.is_empty())?,
            },
        };
        Some(Self {
            channel_index,
            shape: listing.shape,
            starts_at: listing.starts_at,
            title,
            service,
            naming,
        })
    }

    /// The listings that may merge with this one share this: the first word
    /// of the home side, or the whole title without sides.
    fn bucket(&self) -> (bool, &str) {
        match &self.naming {
            Naming::Sides { home, .. } => (true, &home.words[0]),
            Naming::Title { key } => (false, key),
        }
    }

    /// Whether two listings name one Contest: home and away sides that each
    /// name the same team, or the same title.
    fn names_match(&self, other: &Self) -> bool {
        match (&self.naming, &other.naming) {
            (
                Naming::Sides { home, away },
                Naming::Sides {
                    home: other_home,
                    away: other_away,
                },
            ) => home.same_team(other_home) && away.same_team(other_away),
            (Naming::Title { key }, Naming::Title { key: other_key }) => key == other_key,
            _ => false,
        }
    }

    /// The largest spread of an Event this listing belongs to. Every listing
    /// of one bucket has the same.
    fn spread(&self) -> Duration {
        match self.naming {
            Naming::Sides { .. } => SIDED_START_SPREAD,
            Naming::Title { .. } => TITLE_START_SPREAD,
        }
    }

    /// Orders listings by their content alone, never by their position in
    /// the playlist: start, then home side, away side, title and service.
    /// Listings equal under this order are interchangeable for merging.
    fn content_order(&self, other: &Self) -> Ordering {
        (self.starts_at, &self.naming, &self.title, &self.service).cmp(&(
            other.starts_at,
            &other.naming,
            &other.title,
            &other.service,
        ))
    }

    /// The text an Event key hashes: the normalized sides, or the title.
    fn key_text(&self) -> String {
        match &self.naming {
            Naming::Sides { home, away } => {
                format!("2\0{}\0{}", home.words.join(" "), away.words.join(" "))
            }
            Naming::Title { key } => format!("1\0{key}"),
        }
    }
}

/// Drops trailing parenthesised notes such as a commentary language, `(ENG)`,
/// which tell two Channels of one Contest apart rather than two Contests.
fn without_trailing_notes(side: &str) -> &str {
    let mut side = side.trim();
    while let Some(open) = side.strip_suffix(')').and_then(|inner| inner.rfind(" (")) {
        side = side[..open].trim_end();
    }
    side
}

/// Finds each time-first listing's service label. Other shapes have none.
///
/// A candidate label is the trailing word run that recurs across the
/// listings of a Channel Group. Identical bodies count once, so the copies
/// of one Contest a group lists (a `4K:` copy beside the plain one) cannot
/// make the away side's last word look like part of the label. Only the part
/// of that run the Channel Group's own name confirms is a label: when every
/// listing of a group ends `Women Stream SE` and the group is `Stream XYZ SE`,
/// the label is `Stream SE` and `Women` stays in the text the listing is
/// matched on.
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
        let first_position = bodies
            .values()
            .next()
            .and_then(|positions| positions.first());
        let Some(&first_position) = first_position else {
            continue;
        };
        let group_words: Vec<String> = channels[listings[first_position].0]
            .group_name
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        for ((positions, length), words) in bodies.values().zip(body_lengths).zip(&reversed) {
            let confirmed = words[..length]
                .iter()
                .take_while(|word| group_words.contains(&word.to_lowercase()))
                .count();
            for position in positions {
                lengths[*position] = confirmed;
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
        clusters.extend(cluster_bucket(candidates, &members));
    }

    // Each Event's key hashes its own start and text, so another Event can
    // never take it over. Events that share both are told apart by the
    // content order of their earliest listings.
    let mut keyed: Vec<(DateTime<Utc>, String, Vec<usize>)> = clusters
        .into_iter()
        .map(|cluster| {
            let first = &candidates[cluster[0]];
            let text = candidates[representative(candidates, &cluster)].key_text();
            (first.starts_at, text, cluster)
        })
        .collect();
    keyed.sort_by(|left, right| {
        (left.0, &left.1)
            .cmp(&(right.0, &right.1))
            .then_with(|| candidates[left.2[0]].content_order(&candidates[right.2[0]]))
    });
    let mut records = Vec::with_capacity(keyed.len());
    let mut occurrence = 0_u32;
    for index in 0..keyed.len() {
        let (starts_at, text, _) = &keyed[index];
        occurrence = match index.checked_sub(1).map(|previous| &keyed[previous]) {
            Some((previous_start, previous_text, _))
                if previous_start == starts_at && previous_text == text =>
            {
                occurrence + 1
            }
            _ => 0,
        };
        let key = event_key(*starts_at, text, occurrence);
        records.push(event_record(candidates, &keyed[index].2, key));
    }
    records.sort_by(|left, right| (left.starts_at, &left.key).cmp(&(right.starts_at, &right.key)));
    records
}

/// Merges the listings of one bucket, given in content order, into Events,
/// each a list of listings in content order, so its first is its earliest.
///
/// A listing joins the first Event it keeps within the spread bound and whose
/// every listing names the same Contest; otherwise it starts a new one. So an
/// Event's latest start is never more than the bound after its earliest, and
/// a chain of small differences cannot join Contests. Events are created in
/// start order, so those whose earliest start is already beyond the bound are
/// skipped.
///
/// A listing that would also fit another Event, as `North Harbor` fits both
/// `North Harbor U17` and `North Harbor U19`, could be either; it is taken out
/// of its Event and stands apart, with any listings identical to it. Since
/// every step depends on content only, so does the result: reordering the
/// playlist changes no Event.
fn cluster_bucket(candidates: &[Candidate], members: &[usize]) -> Vec<Vec<usize>> {
    let Some(&first) = members.first() else {
        return Vec::new();
    };
    let spread = candidates[first].spread();
    let earliest = |cluster: &Vec<usize>| candidates[cluster[0]].starts_at;
    let fits = |position: usize, cluster: &Vec<usize>| {
        let candidate = &candidates[position];
        let latest = cluster
            .last()
            .map_or(candidate.starts_at, |last| candidates[*last].starts_at);
        candidate.starts_at.max(latest) - candidate.starts_at.min(earliest(cluster)) <= spread
            && cluster
                .iter()
                .all(|member| candidate.names_match(&candidates[*member]))
    };

    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut open = 0;
    for &position in members {
        let starts_at = candidates[position].starts_at;
        while open < clusters.len() && starts_at - earliest(&clusters[open]) > spread {
            open += 1;
        }
        match clusters[open..]
            .iter_mut()
            .find(|cluster| fits(position, cluster))
        {
            Some(cluster) => cluster.push(position),
            None => clusters.push(vec![position]),
        }
    }

    let mut ambiguous: BTreeSet<usize> = BTreeSet::new();
    for (own, cluster) in clusters.iter().enumerate() {
        if cluster.len() < 2 {
            continue;
        }
        for &position in cluster {
            let starts_at = candidates[position].starts_at;
            let from = clusters.partition_point(|other| earliest(other) < starts_at - spread);
            let to = clusters.partition_point(|other| earliest(other) <= starts_at + spread);
            if (from..to).any(|other| other != own && fits(position, &clusters[other])) {
                ambiguous.insert(position);
            }
        }
    }
    if ambiguous.is_empty() {
        return clusters;
    }
    for cluster in &mut clusters {
        cluster.retain(|position| !ambiguous.contains(position));
    }
    clusters.retain(|cluster| !cluster.is_empty());
    let mut ambiguous: Vec<usize> = ambiguous.into_iter().collect();
    ambiguous.sort_by(|left, right| candidates[*left].content_order(&candidates[*right]));
    let mut apart: Vec<Vec<usize>> = Vec::new();
    for position in ambiguous {
        let candidate = &candidates[position];
        match apart.last_mut() {
            Some(group)
                if candidates[group[0]].starts_at == candidate.starts_at
                    && candidates[group[0]].naming == candidate.naming =>
            {
                group.push(position);
            }
            _ => apart.push(vec![position]),
        }
    }
    clusters.extend(apart);
    clusters
}

/// The listing an Event shows: the one with the shortest title.
fn representative(candidates: &[Candidate], cluster: &[usize]) -> usize {
    *cluster
        .iter()
        .min_by(|left, right| {
            let (left, right) = (&candidates[**left], &candidates[**right]);
            left.title
                .chars()
                .count()
                .cmp(&right.title.chars().count())
                .then_with(|| left.content_order(right))
        })
        .expect("a cluster has at least one listing")
}

/// Builds one Event from its listings, the earliest first. Its start is the
/// earliest; its title and sides are those of its representative listing.
fn event_record(candidates: &[Candidate], cluster: &[usize], key: EventKey) -> EventRecord {
    let representative = &candidates[representative(candidates, cluster)];
    let sides = match &representative.naming {
        Naming::Sides { home, away } => Some(EventSides::new(
            SharedText::from_owned(home.text.clone()),
            SharedText::from_owned(away.text.clone()),
        )),
        Naming::Title { .. } => None,
    };
    let mut carriers: Vec<CarrierRecord> = cluster
        .iter()
        .map(|position| {
            let candidate = &candidates[*position];
            CarrierRecord {
                channel_index: candidate.channel_index,
                shape: candidate.shape,
                service: candidate.service.clone().map(SharedText::from_owned),
                starts_at: candidate.starts_at,
            }
        })
        .collect();
    carriers.sort_by_key(|carrier| carrier.channel_index);
    EventRecord {
        key,
        title: SharedText::from_owned(representative.title.clone()),
        sides,
        starts_at: candidates[cluster[0]].starts_at,
        carriers: carriers.into_boxed_slice(),
    }
}

/// An Event key hashes the Event's own start and text (its normalized sides,
/// or its title), and an occurrence only among Events equal in both. Other
/// Events coming and going never move it. It is not scoped to a Source
/// Configuration and is promised only within one device's catalog.
fn event_key(starts_at: DateTime<Utc>, text: &str, occurrence: u32) -> EventKey {
    let mut hasher = Hasher::new();
    hasher.update(EVENT_KEY_DOMAIN);
    hasher.update(&starts_at.timestamp().to_le_bytes());
    hasher.update(&(text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
    hasher.update(&occurrence.to_le_bytes());
    EventKey::from_digest(hasher.finalize().as_bytes())
}
