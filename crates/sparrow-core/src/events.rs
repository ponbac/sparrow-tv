//! Events derived from Event Channel names when a Channel Catalog is built.
//!
//! Derivation is deterministic and needs nothing but the catalogued names,
//! their Channel Groups and the time the M3U Source Snapshot's bytes were
//! first acquired, so identical bytes acquired at the same time give
//! identical Events, offline or not, warm or raw, and whatever order the
//! playlist lists them in.
//!
//! Event Channel names are the only schedule for this content: the EPG
//! Source rarely covers part-time Channels, and a catalog without one still
//! has Events. Deriving them once here, in the core every adapter shares,
//! keeps every adapter's reads identical.
//!
//! Two different Contests must never become one Event: a missed merge is
//! acceptable, a false one is not. Merging is therefore exact, and what
//! provider text cannot tell apart stays apart. Merging what is written
//! differently, for example from schedule data an optional hub supplies, is
//! later enrichment, not a looser rule here.

use std::{collections::BTreeMap, ops::Range};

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

const EVENT_KEY_DOMAIN: &[u8] = b"sparrow-event-key-v4\0";
/// How far after an Event's earliest listing a listing with two sides may
/// start and still join it. Services open a match's Event Channel with a
/// studio pre-show of up to about an hour and list the pre-show's start,
/// while others list a few minutes before kickoff or kickoff itself, so one
/// match spans an hour. Listings of the same two sides that are different
/// Contests, such as a youth fixture of the same clubs or another leg, are
/// hours or days apart. Seventy-five minutes takes an hour's pre-show with a
/// quarter of an hour to spare and stays far below those gaps. Accepted: the
/// same two sides meeting twice within it, as in a short-format
/// doubleheader, become one Event. Holding apart listings on one service was
/// considered and rejected, since one service lists both a pre-show and the
/// kickoff of one match.
pub(crate) const SIDED_START_SPREAD: Duration = Duration::minutes(75);
/// A title alone is a weaker signal, so its starts must nearly agree.
const TITLE_START_SPREAD: Duration = Duration::minutes(10);
const _: () = assert!(
    TITLE_START_SPREAD.num_seconds() <= SIDED_START_SPREAD.num_seconds(),
    "EventSummary::MAX_START_SPREAD is the sided bound, so it must be the wider"
);
/// First words of a side, or every word of a title, that a provider lists
/// before the contestants are known.
const PLACEHOLDER_WORDS: [&str; 5] = ["unknown", "x", "tba", "tbd", "tbc"];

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
    /// The latest start among its Carriers.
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
        let mut groups: BTreeMap<u32, GroupName<'_>> = BTreeMap::new();
        let mut candidates: Vec<Candidate> = Vec::new();
        for (index, channel) in channels.iter().enumerate() {
            let group = groups
                .entry(channel.group)
                .or_insert_with(|| GroupName::new(channel.group_name));
            if let Some(candidate) = Listing::parse(channel.name, group, acquired_at)
                .and_then(|listing| Candidate::new(index, &listing, group))
            {
                candidates.push(candidate);
            }
        }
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

    /// The Event the Channel at `channel_index` carries, with its Carrier.
    /// A scan: it runs once per viewing start, not per page.
    pub(crate) fn carried_by(
        &self,
        channel_index: usize,
    ) -> Option<(&EventRecord, &CarrierRecord)> {
        self.events.iter().find_map(|event| {
            event
                .carriers
                .iter()
                .find(|carrier| carrier.channel_index == channel_index)
                .map(|carrier| (event, carrier))
        })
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

/// One listing ready to merge: what it is matched on, and what it shows.
struct Candidate {
    channel_index: usize,
    shape: Shape,
    starts_at: DateTime<Utc>,
    match_text: MatchText,
    title: String,
    sides: Option<(String, String)>,
    service: Option<String>,
}

/// Everything two listings must share, exactly, to be one Event: the
/// normalized sides, or the normalized title. It depends on the listing and
/// its own Channel Group's name only. The sides are a pair of fields, never
/// one joined text, so no text can imitate the boundary between them, and a
/// title never equals a pair.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum MatchText {
    Title(String),
    Sides(String, String),
}

/// A Channel Group's name read once as words, in segments separated by `|`
/// with or without spaces around it. Both the Service Label and a
/// slot-suffixed listing's zone read the name through it.
struct GroupName<'a> {
    words: Vec<&'a str>,
    normalized: Vec<String>,
    /// The index of the first word of each segment.
    heads: Vec<usize>,
}

impl<'a> GroupName<'a> {
    fn new(name: &'a str) -> Self {
        let mut words = Vec::new();
        let mut heads = Vec::new();
        for segment in name.split('|') {
            let start = words.len();
            words.extend(segment.split_whitespace());
            if words.len() > start {
                heads.push(start);
            }
        }
        let normalized = words
            .iter()
            .map(|word| normalize_identity_field(word))
            .collect();
        Self {
            words,
            normalized,
            heads,
        }
    }

    /// The zone of the country code that ends the name, when it has one.
    fn trailing_zone(&self) -> Option<zone::Zone> {
        self.words
            .last()
            .filter(|word| word.len() == 2)
            .and_then(|word| zone::Zone::for_country(word))
    }
}

impl Candidate {
    /// Splits the Service Label off the listing and builds its match text.
    /// A listing whose subject is a placeholder, or normalizes to nothing,
    /// is not an Event.
    fn new(channel_index: usize, listing: &Listing<'_>, group: &GroupName<'_>) -> Option<Self> {
        let words: Vec<&str> = listing.body.split_whitespace().collect();
        let subject_len = match listing.sides {
            Some((_, away)) => away.split_whitespace().count(),
            None => words.len(),
        };
        let label_len = service_label_len(&words[words.len() - subject_len..], group);
        let (kept, label) = words.split_at(words.len() - label_len);
        let title = kept.join(" ");
        let service = (!label.is_empty()).then(|| label.join(" "));
        let (match_text, sides) = match listing.sides {
            Some((home, away)) => {
                let home = home.to_owned();
                let away_words: Vec<&str> = away.split_whitespace().collect();
                let away = away_words[..away_words.len() - label_len].join(" ");
                let (home_key, away_key) = (
                    normalize_identity_field(&home),
                    normalize_identity_field(&away),
                );
                if [&home_key, &away_key]
                    .iter()
                    .any(|side| side.is_empty() || starts_with_placeholder(side))
                {
                    return None;
                }
                (MatchText::Sides(home_key, away_key), Some((home, away)))
            }
            None => {
                let key = normalize_identity_field(&title);
                if key.is_empty() || is_placeholder_title(&key) {
                    return None;
                }
                (MatchText::Title(key), None)
            }
        };
        Some(Self {
            channel_index,
            shape: listing.shape,
            starts_at: listing.starts_at,
            match_text,
            title,
            sides,
            service,
        })
    }

    /// How far after an Event's earliest listing this listing may start.
    fn spread(&self) -> Duration {
        if self.sides.is_some() {
            SIDED_START_SPREAD
        } else {
            TITLE_START_SPREAD
        }
    }
}

/// The number of trailing words of `subject` that are its Service Label: the
/// longest trailing run whose words appear in its Channel Group's name in the
/// same order, compared normalized, and that is anchored at an edge of that
/// name. Words of the name may be skipped between the label's words, as a
/// brand token often is, but none is reordered or used twice; a `|` in the
/// name separates segments and is not a word. The label never takes the whole
/// subject.
///
/// A group name is `<service name> <brand> <country>`, sometimes with
/// several service names separated by `|`. So a label either starts at the
/// head of the name or of one of its segments (the service name, said with or
/// without the country), or ends at its tail: the final word, or, when that
/// word is a country code with a known zone, the word before it.
///
/// Accepted: a word at such an edge is never part of a Contest's identity,
/// so two groups whose names differ only there can merge same-named Contests
/// at the same start (`Relay Women Stream SE` in `XYZ Women Stream SE` and
/// `Relay Men Arena NO` in `XYZ Men Arena NO` both reduce to `Relay`).
fn service_label_len(subject: &[&str], group: &GroupName<'_>) -> usize {
    let name = &group.normalized;
    let subject: Vec<String> = subject
        .iter()
        .map(|word| normalize_identity_field(word))
        .collect();
    let without_country =
        (name.len() > 1 && group.trailing_zone().is_some()).then(|| &name[..name.len() - 1]);
    let at_tail = [Some(&name[..]), without_country]
        .into_iter()
        .flatten()
        .map(|name| run_ending_name(&subject, name))
        .max()
        .unwrap_or(0);
    let at_head = (1..subject.len())
        .rev()
        .find(|&len| {
            let (first, rest) = subject[subject.len() - len..]
                .split_first()
                .expect("a run has a word");
            group
                .heads
                .iter()
                .any(|&head| name[head] == *first && is_in_order(rest, &name[head + 1..]))
        })
        .unwrap_or(0);
    at_tail.max(at_head)
}

/// The longest trailing run of `subject`, short of all of it, whose last word
/// is `name`'s last word and whose words appear in `name` in order. Every
/// trailing part of such a run is one too, so the run grows a word at a time,
/// matching each word as late in `name` as it can, until it no longer is.
fn run_ending_name(subject: &[String], name: &[String]) -> usize {
    let mut unused = name.len();
    let mut len = 0;
    for word in subject.iter().rev().take(subject.len().saturating_sub(1)) {
        let found = if len == 0 {
            (name.last() == Some(word)).then(|| name.len() - 1)
        } else {
            name[..unused]
                .iter()
                .rposition(|candidate| candidate == word)
        };
        let Some(position) = found else {
            break;
        };
        unused = position;
        len += 1;
    }
    len
}

/// Whether `words` appear in `name` in the same order.
fn is_in_order(words: &[String], name: &[String]) -> bool {
    let mut name = name.iter();
    words
        .iter()
        .all(|word| name.any(|candidate| candidate == word))
}

fn is_placeholder_word(word: &str) -> bool {
    PLACEHOLDER_WORDS.contains(&word)
}

fn starts_with_placeholder(side: &str) -> bool {
    side.split(' ').next().is_some_and(is_placeholder_word)
}

/// A title made only of placeholders (`TBD`, `TBD TBA`), or of placeholders
/// joined by connectors (`TBD - TBA`, `TBD VS TBA`). A connector is `vs`,
/// `at` or a word without letters or digits, and only between two
/// placeholders: `At X` is a title.
fn is_placeholder_title(title: &str) -> bool {
    let mut after_placeholder = false;
    let mut after_connector = false;
    for word in title.split(' ') {
        if is_placeholder_word(word) {
            after_placeholder = true;
            after_connector = false;
        } else if after_placeholder
            && !after_connector
            && (matches!(word, "vs" | "at") || !word.chars().any(char::is_alphanumeric))
        {
            after_connector = true;
        } else {
            return false;
        }
    }
    after_placeholder && !after_connector
}

/// Merges listings into Events and gives each its key.
///
/// Listings with the same match text are taken in start order. Each joins
/// the current Event while it starts within the bound of that Event's
/// earliest listing, and opens a new one otherwise. Equal match text is an
/// equivalence, so a listing can fit only one Event, and the result depends
/// on content alone, never on playlist order or on other match texts.
fn assemble(candidates: &[Candidate]) -> Vec<EventRecord> {
    let mut by_text: BTreeMap<&MatchText, Vec<usize>> = BTreeMap::new();
    for (position, candidate) in candidates.iter().enumerate() {
        by_text
            .entry(&candidate.match_text)
            .or_default()
            .push(position);
    }
    let mut records = Vec::new();
    for mut members in by_text.into_values() {
        members.sort_by_key(|position| candidates[*position].starts_at);
        let mut cluster: Vec<usize> = Vec::new();
        for position in members {
            let candidate = &candidates[position];
            if let Some(&first) = cluster.first()
                && candidate.starts_at - candidates[first].starts_at > candidate.spread()
            {
                records.push(event_record(candidates, &cluster));
                cluster.clear();
            }
            cluster.push(position);
        }
        records.push(event_record(candidates, &cluster));
    }
    records.sort_by(|left, right| (left.starts_at, &left.key).cmp(&(right.starts_at, &right.key)));
    records
}

/// Builds one Event from its listings, in start order. Its start is the
/// latest, the best estimate of when the Contest starts: a listing with two
/// sides joins only within a bound that exists for pre-shows, so its
/// earlier starts are pre-shows, and a title's listings differ by minutes
/// at most, as clocks that disagree do. Its key takes the earliest, the
/// start the bound is measured from. It shows the title and sides of the
/// listing with the shortest title, which never feed matching or the key.
fn event_record(candidates: &[Candidate], cluster: &[usize]) -> EventRecord {
    let earliest = &candidates[cluster[0]];
    let latest = &candidates[cluster[cluster.len() - 1]];
    let shown = cluster
        .iter()
        .map(|position| &candidates[*position])
        .min_by(|left, right| {
            (
                left.title.chars().count(),
                left.starts_at,
                &left.title,
                &left.service,
            )
                .cmp(&(
                    right.title.chars().count(),
                    right.starts_at,
                    &right.title,
                    &right.service,
                ))
        })
        .expect("an Event has at least one listing");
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
        key: event_key(earliest.starts_at, &earliest.match_text),
        title: SharedText::from_owned(shown.title.clone()),
        sides: shown.sides.as_ref().map(|(home, away)| {
            EventSides::new(
                SharedText::from_owned(home.clone()),
                SharedText::from_owned(away.clone()),
            )
        }),
        starts_at: latest.starts_at,
        carriers: carriers.into_boxed_slice(),
    }
}

/// An Event key is a function of the Event's match text and earliest listed
/// start, and of nothing else, so no other Event can move it. Two Events
/// never share both. The match text is hashed as its kind and each field
/// length-prefixed, so no text can imitate a boundary. It is not scoped to a
/// Source Configuration and is promised only within one device's catalog.
fn event_key(starts_at: DateTime<Utc>, match_text: &MatchText) -> EventKey {
    let mut hasher = Hasher::new();
    hasher.update(EVENT_KEY_DOMAIN);
    hasher.update(&starts_at.timestamp().to_le_bytes());
    let fields: &[&String] = match match_text {
        MatchText::Title(title) => {
            hasher.update(&[1]);
            &[title]
        }
        MatchText::Sides(home, away) => {
            hasher.update(&[2]);
            &[home, away]
        }
    };
    for field in fields {
        hasher.update(&(field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    EventKey::from_digest(hasher.finalize().as_bytes())
}
