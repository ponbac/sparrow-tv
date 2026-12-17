//! What Watch History says about the owner's taste, and how Home's rows
//! choose and order their Events from it.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, TimeDelta, Utc};
use sparrow_core::{EventSummary, Sport, WatchedChannelKey, follow_text, watch_history_group};

use super::{
    HomeRow,
    entries::EventCard,
    policy::{
        FADE_HALF_LIFE, FOR_YOU_CAP, LATER_CAP, LATER_WITHIN, NEXT_UP_CAP, NEXT_UP_WITHIN,
        SIDE_MIN_EVENTS, STARTED_CAP, TITLE_MIN_EVENTS, VIEWING_CAP,
    },
};

/// The Event a viewing watched, as Watch History recorded it.
#[derive(Clone)]
pub struct ViewedSubject {
    pub title: String,
    pub sides: Option<(String, String)>,
    pub label: Option<String>,
    pub starts_at: DateTime<Utc>,
}

/// One Watch History record, reduced to what Home ranks with.
#[derive(Clone)]
pub struct Viewed {
    pub ended_at: DateTime<Utc>,
    pub watched_seconds: u32,
    /// The Channel Group as Watch History stores it, empty when the
    /// Channel had none.
    pub group: String,
    /// The Channel's base name as Watch History stores it, by which Watched
    /// before finds it again.
    pub name: String,
    pub subject: Option<ViewedSubject>,
}

impl Debug for Viewed {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Viewed")
            .field("watched_seconds", &self.watched_seconds)
            .field("subject", &self.subject.is_some())
            .finish_non_exhaustive()
    }
}

/// Watch History as Home sees it.
#[derive(Clone, Default)]
pub enum HomeHistory {
    /// Not read yet. Home does not wait for it.
    #[default]
    Loading,
    Ready(Arc<[Viewed]>),
    /// This build cannot read the history: For you stays empty.
    Off,
}

impl HomeHistory {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready(_) => "ready",
            Self::Off => "off",
        }
    }

    fn records(&self) -> &[Viewed] {
        match self {
            Self::Ready(records) => records,
            Self::Loading | Self::Off => &[],
        }
    }
}

/// Names the state only: even the number of records says something about
/// the owner's viewing.
impl Debug for HomeHistory {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// How much a counted side, title or service has been watched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Weight {
    pub(crate) score: f64,
    /// The end of the latest viewing that contributed.
    pub(crate) last: DateTime<Utc>,
}

impl Weight {
    fn add(&mut self, other: Self) {
        self.score += other.score;
        self.last = self.last.max(other.last);
    }
}

/// A viewing's weight: its minutes, capped, halved for every half-life it
/// ended before `newest`, the end of the latest viewing.
///
/// Fading from the latest viewing rather than from the clock scales every
/// weight by the same factor a clock reading would, so the order weights
/// and their sums give is the order at any clock, including one stepped
/// back past a viewing. Scores therefore stay valid between rebuilds as
/// the clock moves, and only a new history recomputes them.
fn weight(viewed: &Viewed, newest: DateTime<Utc>) -> f64 {
    let seconds = f64::from(viewed.watched_seconds).min(VIEWING_CAP.as_seconds_f64());
    let age = newest - viewed.ended_at;
    seconds / 60. * 0.5_f64.powf(age.as_seconds_f64() / FADE_HALF_LIFE.as_seconds_f64())
}

/// The text of a watched Event: its sides or title, normalized.
#[derive(Eq, Hash, PartialEq)]
enum Watched {
    Sides(String, String),
    Title(String),
}

/// How many Events the viewings of one text watched, from their recorded
/// starts. A match's recorded start is the Event's start when it was tuned,
/// which moves with its listings: a listing that appears between two
/// viewings, an update to how starts are taken, or another device's catalog
/// can record one match at two starts. Starts within the catalog's join
/// bound of the earliest are therefore one Event, taken as the catalog
/// joins listings.
fn events_watched(mut starts: Vec<DateTime<Utc>>) -> usize {
    starts.sort_unstable();
    let mut events = 0;
    let mut first = None;
    for start in starts {
        if first.is_none_or(|first| start - first > EventSummary::MAX_START_SPREAD) {
            events += 1;
            first = Some(start);
        }
    }
    events
}

/// The sides and titles the owner watches, the services they watch on, and
/// the ordinary Channels they watch.
#[derive(Default)]
pub(crate) struct Affinity {
    sides: HashMap<String, Weight>,
    titles: HashMap<String, Weight>,
    services: HashMap<(String, Option<String>), f64>,
    /// Most watched first.
    channels: Vec<WatchedChannelKey>,
}

impl Affinity {
    pub(crate) fn new(history: &HomeHistory) -> Self {
        Self {
            channels: watched_channels(history),
            ..Self::events(history)
        }
    }

    /// The watched Channels Watched before looks up, most watched first:
    /// every one outside a hidden group. A key's group is stored as Watch
    /// History stores text, so a hidden group hides every key it stores
    /// as, and one Watch History refuses to record hides none.
    pub(crate) fn watched_keys(&self, exclusions: &HashSet<String>) -> Vec<WatchedChannelKey> {
        let hidden: HashSet<String> = exclusions
            .iter()
            .filter_map(|group| watch_history_group(group))
            .collect();
        self.channels
            .iter()
            .filter(|key| !hidden.contains(key.group()))
            .cloned()
            .collect()
    }

    fn events(history: &HomeHistory) -> Self {
        #[derive(Default)]
        struct Tally {
            starts: HashMap<Watched, Vec<DateTime<Utc>>>,
            weight: Option<Weight>,
        }
        impl Tally {
            fn add(&mut self, event: Watched, starts_at: DateTime<Utc>, weight: Weight) {
                self.starts.entry(event).or_default().push(starts_at);
                match &mut self.weight {
                    Some(total) => total.add(weight),
                    None => self.weight = Some(weight),
                }
            }
        }
        let mut sides: HashMap<String, Tally> = HashMap::new();
        let mut titles: HashMap<String, Tally> = HashMap::new();
        let mut services = HashMap::new();
        let Some(newest) = history
            .records()
            .iter()
            .filter(|viewed| viewed.subject.is_some() && viewed.watched_seconds > 0)
            .map(|viewed| viewed.ended_at)
            .max()
        else {
            return Self::default();
        };
        for viewed in history.records() {
            let Some(subject) = &viewed.subject else {
                continue;
            };
            let record = Weight {
                score: weight(viewed, newest),
                last: viewed.ended_at,
            };
            // A viewing that weighs nothing was not watched: it neither
            // counts as a watched Event nor becomes the latest viewing.
            if !(record.score.is_finite() && record.score > 0.) {
                continue;
            }
            *services
                .entry((
                    viewed.group.clone(),
                    subject.label.as_deref().map(follow_text),
                ))
                .or_insert(0.) += record.score;
            match &subject.sides {
                Some((home, away)) => {
                    // The catalog leaves trailing competition words on the
                    // away side, so a team listed away may not match itself
                    // listed at home. It then needs its two Events on one
                    // side before it counts.
                    let (home, away) = (follow_text(home), follow_text(away));
                    let event = || Watched::Sides(home.clone(), away.clone());
                    let start = subject.starts_at;
                    sides
                        .entry(home.clone())
                        .or_default()
                        .add(event(), start, record);
                    if away != home {
                        sides
                            .entry(away.clone())
                            .or_default()
                            .add(event(), start, record);
                    }
                }
                None => {
                    let title = follow_text(&subject.title);
                    let event = Watched::Title(title.clone());
                    titles
                        .entry(title)
                        .or_default()
                        .add(event, subject.starts_at, record);
                }
            }
        }
        let counted = |tallies: HashMap<String, Tally>, minimum: usize| {
            tallies
                .into_iter()
                .filter_map(|(key, tally)| {
                    let events: usize = tally.starts.into_values().map(events_watched).sum();
                    if events < minimum {
                        return None;
                    }
                    Some((key, tally.weight?))
                })
                .collect()
        };
        Self {
            sides: counted(sides, SIDE_MIN_EVENTS),
            titles: counted(titles, TITLE_MIN_EVENTS),
            services,
            channels: Vec::new(),
        }
    }

    /// The summed weight of an Event's counted sides, or of its counted
    /// title when it has no sides. Sides never match titles.
    pub(crate) fn score(&self, sides: Option<(&str, &str)>, title: &str) -> Option<Weight> {
        match sides {
            Some((home, away)) => {
                let (home, away) = (follow_text(home), follow_text(away));
                let mut total: Option<Weight> = None;
                let away = (away != home).then_some(away);
                for side in std::iter::once(home).chain(away) {
                    if let Some(weight) = self.sides.get(&side) {
                        match &mut total {
                            Some(total) => total.add(*weight),
                            None => total = Some(*weight),
                        }
                    }
                }
                total
            }
            None => self.titles.get(&follow_text(title)).copied(),
        }
    }

    /// How much was watched on a service: a Channel Group, with its Service
    /// Label normalized by `follow_text` or none.
    pub(crate) fn service(&self, group: &str, label: Option<&str>) -> f64 {
        self.services
            .get(&(group.to_owned(), label.map(str::to_owned)))
            .copied()
            .unwrap_or(0.)
    }
}

/// The ordinary Channels viewed, keyed by group and base name exactly as
/// recorded: by summed weight, then the latest viewing, then group and
/// name. A record with a subject watched an Event, and is not looked up.
fn watched_channels(history: &HomeHistory) -> Vec<WatchedChannelKey> {
    let linear = || {
        history.records().iter().filter_map(|viewed| {
            (viewed.subject.is_none() && viewed.watched_seconds > 0)
                .then_some((viewed, viewed.name.as_str()))
        })
    };
    let Some(newest) = linear().map(|(viewed, _)| viewed.ended_at).max() else {
        return Vec::new();
    };
    let mut tallies: HashMap<(&str, &str), Weight> = HashMap::new();
    for (viewed, name) in linear() {
        let record = Weight {
            score: weight(viewed, newest),
            last: viewed.ended_at,
        };
        if !(record.score.is_finite() && record.score > 0.) {
            continue;
        }
        tallies
            .entry((viewed.group.as_str(), name))
            .and_modify(|total| total.add(record))
            .or_insert(record);
    }
    let mut ranked: Vec<_> = tallies.into_iter().collect();
    ranked.sort_by(|((a_group, a_name), a), ((b_group, b_name), b)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.last.cmp(&a.last))
            .then_with(|| a_group.cmp(b_group))
            .then_with(|| a_name.cmp(b_name))
    });
    ranked
        .into_iter()
        .map(|((group, name), _)| WatchedChannelKey::new(group, name))
        .collect()
}

/// How long an Event stays on Home after its start.
fn shown_for(card: &EventCard) -> TimeDelta {
    if card.sides().is_some() {
        super::policy::SIDED_SHOWN_FOR
    } else {
        super::policy::TITLED_SHOWN_FOR
    }
}

/// Chooses each row's Events and orders them for display. Returns, for
/// each non-empty row in drawing order, indices into `cards`. Only For you
/// reads a Sport: the time rows hold every Event whatever it is guessed to
/// be.
/// With `following` false nothing is followed, and For you is chosen as it
/// was before Follows.
pub(crate) fn rows(
    cards: &[EventCard],
    affinity: &Affinity,
    following: bool,
    now: DateTime<Utc>,
) -> Vec<(HomeRow, Vec<usize>)> {
    let mut rows = Vec::new();
    rows.push((HomeRow::ForYou, for_you(cards, affinity, following, now)));
    for (row, cap) in [
        (HomeRow::StartedRecently, STARTED_CAP),
        (HomeRow::NextUp, NEXT_UP_CAP),
        (HomeRow::Later, LATER_CAP),
    ] {
        let mut chosen: Vec<usize> = (0..cards.len())
            .filter(|&index| time_row(&cards[index], now) == Some(row))
            .collect();
        if chosen.len() > cap {
            chosen.sort_by(|&a, &b| keep_order(&cards[a], &cards[b], affinity, now));
            chosen.truncate(cap);
        }
        chosen.sort_by(|&a, &b| {
            let (a, b) = (&cards[a], &cards[b]);
            let by_start = a.starts_at().cmp(&b.starts_at());
            match row {
                HomeRow::StartedRecently => by_start.reverse(),
                _ => by_start,
            }
            .then_with(|| a.key().cmp(b.key()))
        });
        rows.push((row, chosen));
    }
    rows.retain(|(_, cards)| !cards.is_empty());
    rows
}

/// The time row an Event belongs to, by its start.
fn time_row(card: &EventCard, now: DateTime<Utc>) -> Option<HomeRow> {
    let start = card.starts_at();
    if start <= now {
        (now < start + shown_for(card)).then_some(HomeRow::StartedRecently)
    } else if start <= now + NEXT_UP_WITHIN {
        Some(HomeRow::NextUp)
    } else if start <= now + LATER_WITHIN {
        Some(HomeRow::Later)
    } else {
        None
    }
}

/// Whether For you may hold an Event: it has not been on Home past its
/// time, and it starts within the horizon.
pub(crate) fn in_for_you_window(card: &EventCard, now: DateTime<Utc>) -> bool {
    now < card.starts_at() + shown_for(card)
        && card.starts_at() < now + super::policy::EVENT_HORIZON
}

/// Why For you holds an Event, in the order its places are given.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Tier {
    /// The owner follows a side or the title.
    Followed,
    /// The owner watches a side or the title.
    Scored,
    /// The owner watches its Sport.
    Sport,
}

/// For you: followed Events, then Events with a score in the places those
/// leave, then Events of a Sport the owner watches in the places left, so
/// a guess never takes the place of an Event the owner chose or watched.
/// Each Event is admitted once, by its first tier. Then ordered: what can
/// be watched now first, then by tier, score, the latest contributing
/// viewing, start and key. Each Event For you could hold is scored once.
fn for_you(
    cards: &[EventCard],
    affinity: &Affinity,
    following: bool,
    now: DateTime<Utc>,
) -> Vec<usize> {
    // With no Hub no card has a Sport: then the Sport pass does not run.
    let mut labelled = false;
    let eligible: Vec<(usize, Option<Weight>)> = cards
        .iter()
        .enumerate()
        .filter(|(_, card)| in_for_you_window(card, now))
        .map(|(index, card)| {
            labelled |= card.sport().is_some();
            let score = affinity.score(card.sides(), card.title());
            (index, score.filter(|weight| weight.score > 0.))
        })
        .collect();
    let order = |a: &Ranked, b: &Ranked| {
        for_you_order((&cards[a.0], a.1, a.2), (&cards[b.0], b.1, b.2), now)
    };
    let mut chosen: Vec<Ranked> = Vec::new();
    let admit = |mut tier: Vec<Ranked>, chosen: &mut Vec<Ranked>| {
        tier.sort_by(order);
        tier.truncate(FOR_YOU_CAP - chosen.len());
        chosen.extend(tier);
    };
    let followed = |index: usize| following && cards[index].followed();
    if following {
        admit(
            eligible
                .iter()
                .filter(|&&(index, _)| followed(index))
                .map(|&(index, score)| (index, Tier::Followed, score))
                .collect(),
            &mut chosen,
        );
    }
    admit(
        eligible
            .iter()
            .filter(|&&(index, _)| !followed(index))
            .filter_map(|&(index, score)| Some((index, Tier::Scored, Some(score?))))
            .collect(),
        &mut chosen,
    );
    // With no place left there is nothing to fill.
    let guessing = chosen.len() < FOR_YOU_CAP && labelled;
    if guessing {
        let sports = sport_weights(cards, &eligible);
        admit(
            eligible
                .iter()
                .filter(|&&(index, score)| score.is_none() && !followed(index))
                .filter_map(|&(index, _)| {
                    let weight = sports.get(&cards[index].sport()?)?;
                    Some((index, Tier::Sport, Some(*weight)))
                })
                .collect(),
            &mut chosen,
        );
    }
    // One tier alone is in order already.
    if following || guessing {
        chosen.sort_by(order);
    }
    chosen.into_iter().map(|(index, ..)| index).collect()
}

/// A card For you holds: its index, its tier and its weight. Only a
/// followed Event can lack a weight.
type Ranked = (usize, Tier, Option<Weight>);

/// How much the owner watches each Sport: the Sports of the eligible
/// Events that score by side or title, each weighted by that score. A
/// sport with no team or title the owner comes back to weighs nothing, and
/// following adds nothing: this is a reading of history only.
fn sport_weights(
    cards: &[EventCard],
    eligible: &[(usize, Option<Weight>)],
) -> HashMap<Sport, Weight> {
    let mut weights: HashMap<Sport, Weight> = HashMap::new();
    for &(index, score) in eligible {
        if let (Some(sport), Some(score)) = (cards[index].sport(), score) {
            weights
                .entry(sport)
                .and_modify(|total| total.add(score))
                .or_insert(score);
        }
    }
    weights
}

/// The one comparator For you uses: what can be watched now first, then
/// tier, score (a followed Event without one after those with one), most
/// recent contributing viewing, start ascending, Event key. Text never
/// decides.
fn for_you_order(
    (a, a_tier, a_weight): (&EventCard, Tier, Option<Weight>),
    (b, b_tier, b_weight): (&EventCard, Tier, Option<Weight>),
    now: DateTime<Utc>,
) -> Ordering {
    let later = |card: &EventCard| card.starts_at() > now + NEXT_UP_WITHIN;
    let weights = || match (a_weight, b_weight) {
        (Some(a), Some(b)) => b
            .score
            .total_cmp(&a.score)
            .then_with(|| b.last.cmp(&a.last)),
        (a, b) => b.is_some().cmp(&a.is_some()),
    };
    later(a)
        .cmp(&later(b))
        .then_with(|| a_tier.cmp(&b_tier))
        .then_with(weights)
        .then_with(|| a.starts_at().cmp(&b.starts_at()))
        .then_with(|| a.key().cmp(b.key()))
}

/// Which Events a time row over its cap keeps: followed ones, the earliest
/// first, then one on a watched service, then more Carriers, then a start
/// closer to now, then the key.
fn keep_order(a: &EventCard, b: &EventCard, affinity: &Affinity, now: DateTime<Utc>) -> Ordering {
    match (a.followed(), b.followed()) {
        (true, true) => {
            return a
                .starts_at()
                .cmp(&b.starts_at())
                .then_with(|| a.key().cmp(b.key()));
        }
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        (false, false) => {}
    }
    let watched = |card: &EventCard| {
        card.entries()
            .iter()
            .any(|entry| affinity.service(entry.group(), entry.label_key()) > 0.)
    };
    let distance = |card: &EventCard| (card.starts_at() - now).abs();
    watched(b)
        .cmp(&watched(a))
        .then_with(|| b.carriers().cmp(&a.carriers()))
        .then_with(|| distance(a).cmp(&distance(b)))
        .then_with(|| a.key().cmp(b.key()))
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta, Utc};

    use super::{Affinity, HomeHistory, Viewed, ViewedSubject, weight};

    fn now() -> DateTime<Utc> {
        "2026-12-06T18:00:00Z".parse().unwrap()
    }

    fn viewed(minutes: u32, ended: TimeDelta, subject: Option<ViewedSubject>) -> Viewed {
        Viewed {
            ended_at: now() - ended,
            watched_seconds: minutes * 60,
            group: "Orbit Play XYZ SE".into(),
            name: "Orbit Play Event".into(),
            subject,
        }
    }

    fn match_of(home: &str, away: &str, days_ago: i64) -> Option<ViewedSubject> {
        Some(ViewedSubject {
            title: format!("{home} - {away}"),
            sides: Some((home.into(), away.into())),
            label: Some("Orbit Play".into()),
            starts_at: now() - TimeDelta::days(days_ago),
        })
    }

    fn affinity(records: Vec<Viewed>) -> Affinity {
        Affinity::new(&HomeHistory::Ready(records.into()))
    }

    #[test]
    fn a_viewing_counts_ninety_minutes_at_most_and_halves_each_thirty_days() {
        assert_eq!(weight(&viewed(120, TimeDelta::zero(), None), now()), 90.);
        assert_eq!(weight(&viewed(40, TimeDelta::zero(), None), now()), 40.);
        let faded = weight(&viewed(60, TimeDelta::days(30), None), now());
        assert!((faded - 30.).abs() < 1e-9, "{faded}");
        let twice = weight(&viewed(60, TimeDelta::days(60), None), now());
        assert!((twice - 15.).abs() < 1e-9, "{twice}");
    }

    #[test]
    fn a_side_counts_from_its_second_watched_event() {
        let once = affinity(vec![viewed(
            60,
            TimeDelta::days(1),
            match_of("Alpha FC", "Beta FC", 1),
        )]);
        assert_eq!(once.score(Some(("Alpha FC", "Gamma FC")), "x"), None);

        let twice = affinity(vec![
            viewed(60, TimeDelta::days(1), match_of("Alpha FC", "Beta FC", 1)),
            viewed(30, TimeDelta::days(2), match_of("Delta FC", "ALPHA fc", 2)),
        ]);
        let weight = twice.score(Some(("Alpha FC", "Gamma FC")), "x").unwrap();
        assert!(weight.score > 0.);
        assert_eq!(weight.last, now() - TimeDelta::days(1));
        // Beta and Delta each appear once.
        assert_eq!(twice.score(Some(("Beta FC", "Delta FC")), "x"), None);
    }

    /// One match's recorded start moves with its listings, so two
    /// viewings of it count once: one recorded at its earliest start, as
    /// earlier builds recorded it, and one at its latest, or one received
    /// from another device whose catalog listed it differently. The same sides a day apart, or past the join bound, are
    /// two matches.
    #[test]
    fn one_match_watched_twice_counts_once_though_its_recorded_start_moved() {
        let kickoff = now() - TimeDelta::days(1);
        let counts = |starts: &[(DateTime<Utc>, &str)]| {
            let records = starts.iter().map(|&(starts_at, group)| Viewed {
                group: group.into(),
                subject: Some(ViewedSubject {
                    starts_at,
                    ..match_of("Alpha FC", "Beta FC", 0).unwrap()
                }),
                ..viewed(60, TimeDelta::days(1), None)
            });
            affinity(records.collect())
                .score(Some(("Alpha FC", "Gamma FC")), "x")
                .is_some()
        };
        let minutes = TimeDelta::minutes;
        let local = "Orbit Play XYZ SE";
        let received = "Tidecast XYZ NO";
        assert!(!counts(&[(kickoff - minutes(55), local), (kickoff, local)]));
        assert!(!counts(&[
            (kickoff - minutes(50), received),
            (kickoff, local)
        ]));
        assert!(!counts(&[(kickoff - minutes(75), local), (kickoff, local)]));
        assert!(counts(&[(kickoff - minutes(76), local), (kickoff, local)]));
        assert!(counts(&[
            (kickoff - TimeDelta::days(1), local),
            (kickoff, local)
        ]));
    }

    #[test]
    fn a_viewing_that_weighs_nothing_neither_counts_nor_is_the_latest() {
        let empty = affinity(vec![
            viewed(60, TimeDelta::days(2), match_of("Alpha FC", "Beta FC", 2)),
            viewed(0, TimeDelta::days(1), match_of("Delta FC", "Alpha FC", 1)),
        ]);
        assert_eq!(empty.score(Some(("Alpha FC", "Gamma FC")), "x"), None);

        let later = affinity(vec![
            viewed(60, TimeDelta::days(3), match_of("Alpha FC", "Beta FC", 3)),
            viewed(60, TimeDelta::days(2), match_of("Delta FC", "Alpha FC", 2)),
            viewed(0, TimeDelta::days(1), match_of("Alpha FC", "Omega FC", 1)),
        ]);
        let weight = later.score(Some(("Alpha FC", "Gamma FC")), "x").unwrap();
        assert_eq!(weight.last, now() - TimeDelta::days(2));

        // Nor do the others fade from it: from a clock read a century
        // ahead, every real viewing would weigh nothing.
        let ahead = affinity(vec![
            viewed(60, TimeDelta::days(3), match_of("Alpha FC", "Beta FC", 3)),
            viewed(60, TimeDelta::days(2), match_of("Delta FC", "Alpha FC", 2)),
            viewed(
                0,
                -TimeDelta::days(36_500),
                match_of("Alpha FC", "Omega FC", 1),
            ),
        ]);
        assert!(ahead.score(Some(("Alpha FC", "Gamma FC")), "x").is_some());
    }

    #[test]
    fn several_records_of_one_broadcast_are_one_watched_event() {
        let restarted = affinity(vec![
            viewed(20, TimeDelta::hours(30), match_of("Alpha FC", "Beta FC", 1)),
            viewed(20, TimeDelta::hours(29), match_of("Alpha FC", "Beta FC", 1)),
            viewed(20, TimeDelta::hours(28), match_of("Alpha FC", "Beta FC", 1)),
        ]);
        assert_eq!(restarted.score(Some(("Alpha FC", "Gamma FC")), "x"), None);
    }

    #[test]
    fn a_title_counts_from_one_viewing_and_never_matches_sides() {
        let subject = ViewedSubject {
            title: "Grand Prix".into(),
            sides: None,
            label: None,
            starts_at: now() - TimeDelta::days(3),
        };
        let watched = affinity(vec![viewed(45, TimeDelta::days(3), Some(subject))]);
        assert!(watched.score(None, "GRAND  prix").is_some());
        assert_eq!(
            watched.score(Some(("Grand Prix", "Other")), "Grand Prix"),
            None
        );
    }

    #[test]
    fn service_affinity_is_keyed_by_group_and_label_even_without_one() {
        let mut unlabelled = match_of("Alpha FC", "Beta FC", 1);
        if let Some(subject) = &mut unlabelled {
            subject.label = None;
        }
        let watched = affinity(vec![
            viewed(60, TimeDelta::days(1), match_of("Alpha FC", "Beta FC", 1)),
            viewed(60, TimeDelta::days(1), unlabelled),
            // A linear viewing has no subject and says nothing of services.
            viewed(60, TimeDelta::days(1), None),
        ]);
        assert!(watched.service("Orbit Play XYZ SE", Some("orbit play")) > 0.);
        assert!(watched.service("Orbit Play XYZ SE", None) > 0.);
        assert_eq!(watched.service("Tidecast XYZ SE", Some("orbit play")), 0.);
    }

    fn tuned(group: &str, name: &str, minutes: u32, ended: TimeDelta) -> Viewed {
        Viewed {
            group: group.into(),
            name: name.into(),
            ..viewed(minutes, ended, None)
        }
    }

    fn keys(affinity: &Affinity, exclusions: &[&str]) -> Vec<(String, String)> {
        let exclusions = exclusions.iter().map(|group| (*group).to_owned()).collect();
        affinity
            .watched_keys(&exclusions)
            .iter()
            .map(|key| (key.group().to_owned(), key.name().to_owned()))
            .collect()
    }

    fn key(group: &str, name: &str) -> (String, String) {
        (group.to_owned(), name.to_owned())
    }

    #[test]
    fn watched_channels_rank_by_weight_then_latest_viewing_then_group_and_name() {
        let day = TimeDelta::days(1);
        let watched = affinity(vec![
            tuned("XYZ SE", "Tide News", 30, day),
            tuned("XYZ SE", "Tide News", 30, day * 2),
            tuned("XYZ SE", "Orbit One", 50, day),
            // Equal weights a month apart, 45 minutes against 90 faded by
            // half: the later viewing first, though its name sorts last.
            tuned("XYZ SE", "Zeta Late", 45, day),
            tuned("XYZ SE", "Alpha Early", 90, day * 31),
            // Equal weights on one day: group, then name.
            tuned("XYZ SE", "Delta Plus", 20, day * 3),
            tuned("XYZ SE", "Beta Plus", 20, day * 3),
            tuned("Alpha XYZ SE", "Zeta Plus", 20, day * 3),
            // An Event viewing, and one not watched.
            Viewed {
                name: "Event Channel".into(),
                ..viewed(90, day, match_of("Alpha FC", "Beta FC", 1))
            },
            tuned("XYZ SE", "Idle", 0, day),
        ]);
        assert_eq!(
            keys(&watched, &[]),
            [
                key("XYZ SE", "Tide News"),
                key("XYZ SE", "Orbit One"),
                key("XYZ SE", "Zeta Late"),
                key("XYZ SE", "Alpha Early"),
                key("Alpha XYZ SE", "Zeta Plus"),
                key("XYZ SE", "Beta Plus"),
                key("XYZ SE", "Delta Plus"),
            ]
        );
    }

    #[test]
    fn a_hidden_group_drops_its_keys() {
        let hour = TimeDelta::hours(1);
        let watched = affinity(vec![
            tuned("Hidden XYZ SE", "Orbit One", 60, hour),
            tuned("XYZ SE", "Tide News", 60, hour * 2),
        ]);
        assert_eq!(keys(&watched, &[]).len(), 2);
        assert_eq!(
            keys(&watched, &["Hidden XYZ SE"]),
            [key("XYZ SE", "Tide News")]
        );
    }

    #[test]
    fn debug_shows_no_text() {
        let record = viewed(60, TimeDelta::days(1), match_of("Marker FC", "Beta FC", 1));
        let linear = tuned("Orbit XYZ SE", "Marker One", 60, TimeDelta::days(1));
        let shown = format!(
            "{record:?} {linear:?} {:?}",
            HomeHistory::Ready(vec![record.clone(), linear.clone()].into())
        );
        assert!(!shown.contains("Marker"), "{shown}");
        assert!(!shown.contains("Orbit"), "{shown}");
    }
}
