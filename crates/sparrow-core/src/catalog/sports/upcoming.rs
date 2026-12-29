//! What the playlist does not list yet. It names the matches of one day only, so for the
//! hours after that day they come from the Programme Guide. Most entries there are
//! replays, and few of them say so. What tells them apart is that several broadcasters
//! start a live match together, and that more of them show it live than again.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use chrono::{DateTime, Datelike, TimeDelta, Utc};

use crate::domain::SportsTeam;

/// Broadcasts of one event start at most this far apart.
const TOGETHER: TimeDelta = TimeDelta::minutes(30);
/// Highlights and previews are shorter than a match.
pub(super) const SHORTEST: TimeDelta = TimeDelta::minutes(85);
/// How many broadcasters show a match live.
const MATCH_NETWORKS: usize = 2;
/// The same between clubs of two leagues. Several sports have a Champions League, and
/// clubs of one name in it.
const CUP_NETWORKS: usize = 3;
pub(super) const DARTS: &str = "World Darts Championship";
/// The replays of a day of darts are on up to three networks at the same time.
const DARTS_NETWORKS: usize = 4;
const SHORTEST_DARTS: TimeDelta = TimeDelta::hours(2);
/// The sessions of one day are further apart.
const DARTS_SESSION: TimeDelta = TimeDelta::hours(3);

#[derive(Clone, Copy, Debug)]
pub(super) enum Subject {
    Match([&'static SportsTeam; 2]),
    Darts,
}

/// One guide entry about it.
pub(super) struct Showing {
    pub subject: Subject,
    pub starts_at: DateTime<Utc>,
    pub programme: u32,
    pub network: String,
}

pub(super) struct Upcoming {
    pub subject: Subject,
    pub starts_at: DateTime<Utc>,
    pub programmes: Vec<u32>,
}

/// Whether a broadcast of darts can be the World Championship, which ends in the first
/// days of January.
pub(super) fn is_world_darts(starts_at: DateTime<Utc>, length: TimeDelta) -> bool {
    let day = (starts_at.month(), starts_at.day());
    (day >= (12, 10) || day <= (1, 5)) && length >= SHORTEST_DARTS
}

/// Each two teams once, and every session of darts. `showings` have to go back far enough
/// to have what is only shown again.
pub(super) fn live(showings: Vec<Showing>) -> Vec<Upcoming> {
    let mut by_subject = HashMap::<_, Vec<Showing>>::new();
    for showing in showings {
        let mut key = match showing.subject {
            Subject::Match(teams) => teams.map(SportsTeam::name),
            Subject::Darts => [DARTS; 2],
        };
        key.sort_unstable();
        by_subject.entry(key).or_default().push(showing);
    }
    let mut events = Vec::new();
    for mut showings in by_subject.into_values() {
        showings.sort_by_key(|showing| (showing.starts_at, showing.programme));
        while let Some((networks, together)) = busiest(&showings) {
            let shown = &showings[together];
            let subject = as_most_name_it(shown);
            let (enough, starts_at) = match subject {
                Subject::Match([a, b]) => {
                    let enough = match a.league == b.league && !a.league.is_empty() {
                        true => MATCH_NETWORKS,
                        false => CUP_NETWORKS,
                    };
                    // Some start with a studio, so the last one is the closest to the kick-off.
                    (enough, shown[shown.len() - 1].starts_at)
                }
                // Some join late too.
                Subject::Darts => (DARTS_NETWORKS, shown[shown.len() / 2].starts_at),
            };
            if networks < enough {
                break;
            }
            events.push(Upcoming {
                subject,
                starts_at,
                programmes: shown.iter().map(|showing| showing.programme).collect(),
            });
            match subject {
                Subject::Match(_) => break,
                Subject::Darts => {
                    showings.retain(|showing| (showing.starts_at - starts_at).abs() > DARTS_SESSION)
                }
            }
        }
    }
    events.sort_by_key(|event| (event.starts_at, event.programmes[0]));
    events
}

/// Few broadcasters name the away team first.
fn as_most_name_it(shown: &[Showing]) -> Subject {
    let Subject::Match([a, b]) = shown[0].subject else {
        return Subject::Darts;
    };
    let swapped = |showing: &&Showing| matches!(showing.subject, Subject::Match([home, _]) if home.name() == b.name());
    match shown.iter().filter(swapped).count() * 2 > shown.len() {
        true => Subject::Match([b, a]),
        false => Subject::Match([a, b]),
    }
}

/// The most broadcasters that start together, the first ones of those, and how many they
/// are. `showings` are sorted by start.
fn busiest(showings: &[Showing]) -> Option<(usize, Range<usize>)> {
    let mut best = None;
    for (last, showing) in showings.iter().enumerate() {
        let next = showings.get(last + 1);
        if next.is_some_and(|next| next.starts_at == showing.starts_at) {
            continue;
        }
        let from = showing.starts_at - TOGETHER;
        let first = showings.partition_point(|showing| showing.starts_at < from);
        let together = showings[first..=last].iter();
        let networks: HashSet<_> = together.map(|showing| &showing.network).collect();
        if best.as_ref().is_none_or(|(most, _)| networks.len() > *most) {
            best = Some((networks.len(), first..last + 1));
        }
    }
    best
}
