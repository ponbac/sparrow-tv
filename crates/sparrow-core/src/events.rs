//! Events derived from Event Channel names when a Channel Catalog is built.
//!
//! Derivation is deterministic and needs nothing but the catalogued names,
//! their Channel Groups and the time the M3U Source Snapshot's bytes were
//! first acquired, so identical bytes acquired at the same time give
//! identical Events, offline or not, warm or raw, and whatever order the
//! playlist lists them in. The rules are recorded in ADR 0013.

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

const EVENT_KEY_DOMAIN: &[u8] = b"sparrow-event-key-v3\0";
/// How far after an Event's earliest start a listing with two sides may
/// start and still join it: services open with studio pre-shows.
const SIDED_START_SPREAD: Duration = Duration::minutes(45);
/// A title alone is a weaker signal, so its starts must nearly agree.
const TITLE_START_SPREAD: Duration = Duration::minutes(10);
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
        let listings = channels.iter().enumerate().filter_map(|(index, channel)| {
            Listing::parse(channel.name, channel.group_name, acquired_at)
                .map(|listing| (index, listing))
        });
        let candidates: Vec<Candidate> = listings
            .filter_map(|(index, listing)| {
                Candidate::new(index, &listing, channels[index].group_name)
            })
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

/// One listing ready to merge: what it is matched on, and what it shows.
struct Candidate {
    channel_index: usize,
    shape: Shape,
    starts_at: DateTime<Utc>,
    /// Everything two listings must share, exactly, to be one Event: the
    /// normalized sides, or the normalized title. It depends on this listing
    /// and its own Channel Group's name only.
    match_text: String,
    title: String,
    sides: Option<(String, String)>,
    service: Option<String>,
}

impl Candidate {
    /// Splits the Service Label off the listing and builds its match text.
    /// A listing whose subject is a placeholder, or normalizes to nothing,
    /// is not an Event.
    fn new(channel_index: usize, listing: &Listing<'_>, group_name: &str) -> Option<Self> {
        let words: Vec<&str> = listing.body.split_whitespace().collect();
        let subject_len = match listing.sides {
            Some((_, away)) => away.split_whitespace().count(),
            None => words.len(),
        };
        let label_len = service_label_len(&words[words.len() - subject_len..], group_name);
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
                (format!("2\0{home_key}\0{away_key}"), Some((home, away)))
            }
            None => {
                let key = normalize_identity_field(&title);
                if key.is_empty() || is_placeholder_title(&key) {
                    return None;
                }
                (format!("1\0{key}"), None)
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

    /// How far after an Event's earliest start this listing may start.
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
fn service_label_len(subject: &[&str], group_name: &str) -> usize {
    let mut name: Vec<String> = Vec::new();
    let mut heads: Vec<usize> = Vec::new();
    for segment in group_name.split('|') {
        let words: Vec<String> = segment
            .split_whitespace()
            .map(normalize_identity_field)
            .collect();
        if !words.is_empty() {
            heads.push(name.len());
            name.extend(words);
        }
    }
    let subject: Vec<String> = subject
        .iter()
        .map(|word| normalize_identity_field(word))
        .collect();
    let without_country = group_name
        .split_whitespace()
        .next_back()
        .filter(|last| name.len() > 1 && zone::Zone::for_country(last).is_some())
        .map(|_| &name[..name.len() - 1]);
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
            heads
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

/// A title made only of placeholders, alone or as a pair around a
/// separator (`TBD`, `TBD - TBA`).
fn is_placeholder_title(title: &str) -> bool {
    let mut words = title
        .split(' ')
        .filter(|word| !matches!(*word, "vs" | "at") && word.chars().any(char::is_alphanumeric))
        .peekable();
    words.peek().is_some() && words.all(is_placeholder_word)
}

/// Merges listings into Events and gives each its key.
///
/// Listings with the same match text are taken in start order. Each joins
/// the current Event while it starts within the bound of that Event's
/// earliest start, and opens a new one otherwise. Equal match text is an
/// equivalence, so a listing can fit only one Event, and the result depends
/// on content alone, never on playlist order or on other match texts.
fn assemble(candidates: &[Candidate]) -> Vec<EventRecord> {
    let mut by_text: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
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

/// Builds one Event from its listings, the earliest first. Its start is the
/// earliest. It shows the title and sides of the listing with the shortest
/// title, which never feed matching or the key.
fn event_record(candidates: &[Candidate], cluster: &[usize]) -> EventRecord {
    let earliest = &candidates[cluster[0]];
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
        starts_at: earliest.starts_at,
        carriers: carriers.into_boxed_slice(),
    }
}

/// An Event key hashes the Event's match text and earliest start, and
/// nothing about any other Event. Two Events never share both. It is not
/// scoped to a Source Configuration and is promised only within one device's
/// catalog.
fn event_key(starts_at: DateTime<Utc>, match_text: &str) -> EventKey {
    let mut hasher = Hasher::new();
    hasher.update(EVENT_KEY_DOMAIN);
    hasher.update(&starts_at.timestamp().to_le_bytes());
    hasher.update(&(match_text.len() as u64).to_le_bytes());
    hasher.update(match_text.as_bytes());
    EventKey::from_digest(hasher.finalize().as_bytes())
}
