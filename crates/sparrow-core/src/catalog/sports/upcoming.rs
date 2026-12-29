//! What the playlist does not list yet. It names the matches of one day only, so for the
//! hours after that day they come from the Programme Guide. Most entries there are
//! replays, and few of them say so. What tells them apart is that several broadcasters
//! start a live match together, and that more of them show it live than again.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, TimeDelta, Utc};

use crate::domain::SportsTeam;

use super::races::{Airing, network};

/// Broadcasts of one event start at most this far apart. The last one is the closest to
/// the kick-off.
const TOGETHER: TimeDelta = TimeDelta::minutes(30);
/// Highlights and previews are shorter than a match.
pub(super) const SHORTEST_MATCH: TimeDelta = TimeDelta::minutes(85);
/// How many broadcasters show a match live.
const MATCH_NETWORKS: usize = 2;
/// The same between clubs of two leagues. Several sports have a Champions League, and
/// clubs of one name in it.
const CUP_NETWORKS: usize = 3;
pub(super) const DARTS: &str = "World Darts Championship";
/// The replays of a day of darts are on up to three networks at the same time.
const DARTS_NETWORKS: usize = 4;
const SHORTEST_DARTS: TimeDelta = TimeDelta::hours(2);

/// One guide entry that names two teams.
pub(super) struct Showing {
    pub teams: [&'static SportsTeam; 2],
    pub starts_at: DateTime<Utc>,
    pub programme: u32,
    pub network: String,
}

#[derive(Debug)]
pub(super) struct Upcoming {
    pub teams: [&'static SportsTeam; 2],
    pub starts_at: DateTime<Utc>,
    pub programmes: Vec<u32>,
}

/// Each two teams once: at the start that the most broadcasters share, or the first one
/// of those. `showings` have to go back far enough to have what is only shown again.
pub(super) fn matches(showings: Vec<Showing>) -> Vec<Upcoming> {
    let mut by_teams = HashMap::<_, Vec<Showing>>::new();
    for showing in showings {
        let mut key = showing.teams.map(SportsTeam::name);
        key.sort_unstable();
        by_teams.entry(key).or_default().push(showing);
    }
    let mut matches: Vec<_> = by_teams
        .into_values()
        .filter_map(|mut showings| {
            showings.sort_by_key(|showing| (showing.starts_at, showing.programme));
            let mut best = (0, 0..0);
            for last in 0..showings.len() {
                let from = showings[last].starts_at - TOGETHER;
                let first = showings.partition_point(|showing| showing.starts_at < from);
                let together = &showings[first..=last];
                let networks: HashSet<_> = together.iter().map(|s| &s.network).collect();
                if networks.len() > best.0 {
                    best = (networks.len(), first..last + 1);
                }
            }
            let (networks, together) = best;
            let shown = &showings[together];
            let last = shown.last()?;
            let [a, b] = last.teams;
            let enough = if a.league == b.league {
                MATCH_NETWORKS
            } else {
                CUP_NETWORKS
            };
            (networks >= enough).then(|| Upcoming {
                teams: last.teams,
                starts_at: last.starts_at,
                programmes: shown.iter().map(|showing| showing.programme).collect(),
            })
        })
        .collect();
    matches.sort_by_key(|event| (event.starts_at, event.teams[0].name()));
    matches
}

/// The sessions of the World Championship, among all darts in the guide, sorted by start.
pub(super) fn darts<'a>(
    airings: Vec<Airing>,
    channel_name: impl Fn(usize) -> &'a str,
) -> Vec<Vec<Airing>> {
    let mut rest: Vec<_> = airings
        .into_iter()
        .filter(|airing| {
            // It ends in the first days of January.
            let day = (airing.starts_at.month(), airing.starts_at.day());
            let season = day >= (12, 10) || day <= (1, 5);
            season && airing.ends_at - airing.starts_at >= SHORTEST_DARTS
        })
        .collect();
    rest.sort_by_key(|airing| (airing.starts_at, airing.channel));
    let mut sessions = Vec::new();
    while let Some(first) = rest.first() {
        let until = first.starts_at + TOGETHER;
        let later = rest.split_off(rest.partition_point(|a| a.starts_at <= until));
        let networks: HashSet<_> = rest
            .iter()
            .map(|a| network(channel_name(a.channel)))
            .collect();
        if networks.len() >= DARTS_NETWORKS {
            sessions.push(rest);
        }
        rest = later;
    }
    sessions
}
