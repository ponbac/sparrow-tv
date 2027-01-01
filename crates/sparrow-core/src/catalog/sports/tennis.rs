//! Live tennis from the Programme Guide. No entry there says "live", and tennis
//! channels fill whole days with old matches. So a broadcast counts only while its
//! tournament is played, at an hour when people play there, and on two networks. What
//! the playlist lists counts by itself, unless it says that it is old.

use std::ops::RangeInclusive;

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Timelike, Utc};

use super::{
    races::{Airing, network},
    text::{fold, mentions},
};

pub(super) const SPORT: &str = "Tennis";
/// Broadcasts of one day at a tournament that are this close are one. It is also how
/// much sooner or later another Channel can start and end.
pub(super) const BREAK: TimeDelta = TimeDelta::minutes(10);
/// Highlights are shorter.
const SHORTEST: TimeDelta = TimeDelta::minutes(90);
/// What is left of a day when the best Channel for it changes.
const SHORTEST_PART: TimeDelta = TimeDelta::minutes(30);
/// When broadcasts of live matches start, on the clock of the tournament.
const PLAY: std::ops::Range<u32> = 10..21;
/// A Programme that shows the same match as a listing starts this close to it.
const SAME_MATCH: TimeDelta = TimeDelta::minutes(20);
/// How long a match lasts at most, as a rule, when the guide does not tell.
const MATCH: TimeDelta = TimeDelta::hours(3);
/// The last days of a tournament count for more.
const LATE_ROUNDS: i64 = 3;
const LATE_ROUNDS_DRAW: u32 = 2;

struct Tournament {
    name: &'static str,
    /// As titles write it, folded.
    names: &'static [&'static str],
    /// It is played in the week of the first Monday from this month and day on. The
    /// tours keep to such weeks, so no year needs new dates. One that moves is left out
    /// until its line here is changed.
    monday: (u32, u32),
    /// The first and last day, counted from that Monday.
    days: RangeInclusive<i64>,
    /// How many hours its clock is ahead of UTC, give or take the hour of summer time.
    clock: i64,
    /// How many people care, next to `SportsEvent::appeal` of other sports.
    draw: u32,
}

const fn tournament(
    name: &'static str,
    draw: u32,
    clock: i64,
    monday: (u32, u32),
    days: RangeInclusive<i64>,
    names: &'static [&'static str],
) -> Tournament {
    Tournament {
        name,
        names,
        monday,
        days,
        clock,
        draw,
    }
}

const SLAM: u32 = 6;
const BIG: u32 = 4;
/// Home leaves out what has less.
const SMALL: u32 = 3;

/// The tournaments worth a place on Home. The days are those of 2027.
#[rustfmt::skip]
const TOURNAMENTS: [Tournament; 38] = [
    tournament("United Cup", BIG, 10, (12, 27), 4..=13, &["united cup"]),
    tournament("Brisbane International", SMALL, 10, (12, 30), -1..=6, &["brisbane"]),
    tournament("Adelaide International", SMALL, 10, (1, 6), 0..=5, &["adelaide"]),
    tournament("Australian Open", SLAM, 11, (1, 13), -1..=13, &["australian open"]),
    tournament("Rotterdam Open", SMALL, 1, (2, 3), 0..=6, &["rotterdam", "abn amro open"]),
    tournament("Dallas Open", SMALL, -6, (2, 3), 0..=6, &["dallas"]),
    tournament("Qatar Open", BIG, 3, (2, 8), -1..=12, &["qatar", "doha"]),
    tournament("Rio Open", SMALL, -3, (2, 15), 0..=6, &["rio open", "rio de janeiro"]),
    tournament("Dubai Championships", BIG, 4, (2, 15), -1..=12, &["dubai"]),
    tournament("Mexican Open", SMALL, -6, (2, 22), 0..=5, &["mexican open", "abierto mexicano", "acapulco"]),
    tournament("Indian Wells", BIG, -7, (3, 1), 2..=13, &["indian wells", "bnp paribas open"]),
    tournament("Miami Open", BIG, -4, (3, 15), 1..=13, &["miami"]),
    tournament("Monte-Carlo Masters", BIG, 2, (4, 3), -1..=6, &["monte carlo"]),
    tournament("Barcelona Open", SMALL, 2, (4, 10), 0..=6, &["barcelona"]),
    tournament("Munich Open", SMALL, 2, (4, 10), 0..=6, &["munich", "munchen", "bmw open"]),
    tournament("Madrid Open", BIG, 2, (4, 17), 1..=13, &["madrid"]),
    tournament("Italian Open", BIG, 2, (5, 1), 1..=13, &["italian open", "internazionali", "rome", "rom", "roma"]),
    tournament("Hamburg Open", SMALL, 2, (5, 15), -1..=5, &["hamburg"]),
    tournament("Roland Garros", SLAM, 2, (5, 22), -1..=13, &["roland garros", "french open"]),
    tournament("Queen’s Club Championships", SMALL, 1, (6, 6), 0..=13, &["queens", "hsbc championships"]),
    tournament("Halle Open", SMALL, 2, (6, 13), 0..=6, &["halle", "terra wortmann open"]),
    tournament("Wimbledon", SLAM, 1, (6, 27), 0..=13, &["wimbledon"]),
    tournament("Swedish Open", SMALL, 2, (7, 11), 0..=6, &["swedish open", "nordea open", "bastad"]),
    tournament("Washington Open", SMALL, -4, (7, 21), 0..=6, &["washington", "dc open"]),
    tournament("Canadian Open", BIG, -4, (7, 28), -1..=10, &["canadian open", "national bank open", "toronto", "montreal"]),
    tournament("Cincinnati Open", BIG, -4, (8, 4), 3..=13, &["cincinnati"]),
    tournament("US Open", SLAM, -4, (8, 25), -1..=13, &["us open", "u s open"]),
    tournament("China Open", BIG, 8, (9, 22), 2..=13, &["china open", "beijing", "peking"]),
    tournament("Japan Open", SMALL, 9, (9, 22), 2..=8, &["japan open", "tokyo"]),
    tournament("Shanghai Masters", BIG, 8, (9, 29), 2..=13, &["shanghai"]),
    tournament("Wuhan Open", BIG, 8, (10, 6), 0..=6, &["wuhan"]),
    tournament("Stockholm Open", SMALL, 2, (10, 13), 0..=6, &["stockholm", "nordic open"]),
    tournament("Swiss Indoors", SMALL, 1, (10, 20), 0..=6, &["swiss indoors", "basel"]),
    tournament("Vienna Open", SMALL, 1, (10, 20), 0..=6, &["vienna", "wien", "erste bank open"]),
    tournament("Paris Masters", BIG, 1, (10, 27), 0..=6, &["paris"]),
    tournament("WTA Finals", BIG, -5, (11, 3), 2..=6, &["wta finals"]),
    tournament("ATP Finals", BIG, 1, (11, 10), -1..=6, &["atp finals"]),
    tournament("Davis Cup", BIG, 1, (11, 17), 0..=6, &["davis cup"]),
];

/// One of these is in the title, because other sports play in Miami too.
const TENNIS: [&str; 13] = [
    "tennis",
    "tenis",
    "atp",
    "wta",
    "australian open",
    "roland garros",
    "french open",
    "wimbledon",
    "us open",
    "u s open",
    "united cup",
    "davis cup",
    "indian wells",
];
const OTHER_SPORTS: [&str; 6] = ["table", "mesa", "stolowy", "beach", "padel", "golf"];
/// How the words begin that tell an old match, in a title or a description.
const REPLAY: [&str; 8] = [
    "replay",
    "repris",
    "revisit",
    "highlight",
    "hojdpunkt",
    "hoydepunkt",
    "hojdepunkt",
    "hoogtepunt",
];
/// The same for what is not a match, in a title.
const SHOW: [&str; 9] = [
    "encore", "resum", "best", "classic", "magas", "magaz", "studio", "review", "preview",
];

impl Tournament {
    fn at(&self, at: DateTime<Utc>) -> DateTime<Utc> {
        at + TimeDelta::hours(self.clock)
    }

    /// How many days are left after this one, if it is played on this day.
    fn days_left(&self, day: NaiveDate) -> Option<i64> {
        let (month, first) = self.monday;
        // The first tournament of a season can start in December.
        [day.year() - 1, day.year()].into_iter().find_map(|year| {
            let first = NaiveDate::from_ymd_opt(year, month, first)?;
            let wait = (7 - i64::from(first.weekday().num_days_from_monday())) % 7;
            let today = (day - first).num_days() - wait;
            let days = &self.days;
            days.contains(&today).then(|| days.end() - today)
        })
    }

    fn appeal(&self, starts_at: DateTime<Utc>) -> u32 {
        let left = self.days_left(self.at(starts_at).date_naive());
        let late = left.is_some_and(|left| left < LATE_ROUNDS);
        self.draw + if late { LATE_ROUNDS_DRAW } else { 0 }
    }

    fn is_played(&self, starts_at: DateTime<Utc>) -> bool {
        self.days_left(self.at(starts_at).date_naive()).is_some()
    }
}

/// Hardly any title is about tennis, and folding them all is slow.
fn may_be_tennis(title: &str) -> bool {
    // A part of every name in `TENNIS`, before folding.
    let part = |bytes: &[u8]| {
        matches!(
            bytes,
            b"tenn"
                | b"teni"
                | [b'a', b't', b'p', _]
                | [_, b'a', b't', b'p']
                | [b'w', b't', b'a', _]
                | [_, b'w', b't', b'a']
                | b"open"
                | b"garr"
                | b"wimb"
                | b" cup"
                | b"well"
        )
    };
    title.as_bytes().windows(4).any(part)
}

/// The tournament that a Programme shows live, as far as it can tell by itself.
/// `title` is in lowercase.
pub(super) fn tournament_in<'a>(
    title: &str,
    description: impl Fn() -> Option<&'a str>,
    starts_at: impl Fn() -> DateTime<Utc>,
) -> Option<&'static str> {
    if !may_be_tennis(title) {
        return None;
    }
    let title = fold(title);
    let starts_at = starts_at();
    let tournament = named(&title, starts_at)?;
    let is_live = PLAY.contains(&tournament.at(starts_at).hour())
        && !is_old(
            tournament.name,
            &title,
            description().unwrap_or_default(),
            starts_at,
        );
    is_live.then_some(tournament.name)
}

/// The tournaments that a folded title can mean.
fn all_named(title: &str) -> impl Iterator<Item = &'static Tournament> {
    let is_other = || title.split(' ').any(|word| OTHER_SPORTS.contains(&word));
    let is_tennis = TENNIS.iter().any(|name| mentions(title, name)) && !is_other();
    let tournaments = TOURNAMENTS.iter().filter(move |_| is_tennis);
    tournaments.filter(move |known| known.names.iter().any(|name| mentions(title, name)))
}

/// The tournament in a folded title, if it is played that day.
fn named(title: &str, starts_at: DateTime<Utc>) -> Option<&'static Tournament> {
    all_named(title).find(|tournament| tournament.is_played(starts_at))
}

/// Whether a listing says that it is old tennis, or no match at all. `said` is folded.
pub(super) fn is_old_listing(said: &str, starts_at: DateTime<Utc>) -> bool {
    all_named(said).any(|tournament| is_old(tournament.name, said, "", starts_at))
}

/// Whether a Programme says that it is an old match, or no match at all. `title` is folded.
pub(super) fn is_old(
    tournament: &str,
    title: &str,
    description: &str,
    starts_at: DateTime<Utc>,
) -> bool {
    let begins = |word: &str, with: &[&str]| with.iter().any(|with| word.starts_with(with));
    // It is the new year in Australia first.
    let known = TOURNAMENTS.iter().find(|known| known.name == tournament);
    let year = known.map_or(starts_at, |known| known.at(starts_at)).year();
    let year = year.to_string();
    let is_year =
        |word: &&str| word.len() == 4 && (word.starts_with("19") || word.starts_with("20"));
    let old = title
        .split(' ')
        .any(|word| is_year(&word) && word != year || begins(word, &REPLAY) || begins(word, &SHOW));
    let description = fold(description);
    let words = || description.split(' ');
    // What is live can tell who won last year, but then it tells this year too.
    old || words().any(|word| begins(word, &REPLAY))
        || words().any(|word| is_year(&word)) && !words().any(|word| word == year)
}

/// What one Channel shows of one day at a tournament.
struct Block<'a> {
    channel: usize,
    network: String,
    rank: u8,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    airings: Vec<&'a Airing>,
}

impl Block<'_> {
    /// Another network shows it too. Two Channels with one guide are no proof.
    fn confirms(&self, other: &Self) -> bool {
        let shares = |airing: &&Airing| {
            let mut others = other.airings.iter();
            others.any(|other| other.programme == airing.programme)
        };
        self.network != other.network && !self.airings.iter().any(shares)
    }
}

/// One day at a tournament, or the part of it that one Channel shows.
pub(super) struct Session {
    pub title: &'static str,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub appeal: u32,
    /// The guide entries of the Channels that show all of it.
    pub programmes: Vec<u32>,
    /// What the playlist made Channels for, by index.
    pub feeds: Vec<usize>,
}

/// What the playlist made Channels for at a tournament: one match, one court or all of it.
pub(super) struct Feed {
    pub tournament: &'static str,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    /// The guide entries that have the same title.
    airings: Vec<Airing>,
    /// When each of their Channels starts with it and goes over to something else.
    turns: Vec<DateTime<Utc>>,
}

/// Finds the tournament of a listing and how long its Channels show it. `said` is all that it
/// says, folded. `key` is its folded title, if the guide can tell what that is.
/// `airings` have their folded titles, and `run` adds the entries after one that go on with it.
pub(super) fn feed(
    said: &str,
    title: &str,
    key: Option<&str>,
    starts_at: DateTime<Utc>,
    airings: &[(&Airing, String)],
    run: impl Fn(&Airing) -> Vec<Airing>,
    sessions: &[Session],
) -> Option<Feed> {
    let mut tournament = named(said, starts_at).map(|known| known.name);
    let (mut shown, mut turns) = (Vec::new(), Vec::new());
    for (airing, airing_title) in airings {
        if (airing.starts_at - starts_at).abs() <= SAME_MATCH
            && tournament.is_none_or(|tournament| tournament == airing.sport)
            && key.is_some_and(|key| mentions(airing_title, key))
        {
            tournament = Some(airing.sport);
            let run = run(airing);
            turns.push(airing.starts_at);
            turns.extend(run.iter().map(|airing| airing.ends_at).max());
            shown.extend(run);
        }
    }
    let tournament = tournament?;
    let ends_at = shown.iter().map(|airing| airing.ends_at).max();
    let ends_at = ends_at.unwrap_or_else(|| {
        let least = starts_at + MATCH;
        if is_match(&without_tournament(title, tournament)) {
            return least;
        }
        // A court is in use for as long as the tournament is on.
        let play = sessions
            .iter()
            .filter(|session| session.title == tournament);
        let end = play.fold(starts_at, |end, session| {
            if session.starts_at <= end + BREAK {
                end.max(session.ends_at)
            } else {
                end
            }
        });
        end.max(least)
    });
    Some(Feed {
        tournament,
        starts_at,
        ends_at,
        airings: shown,
        turns,
    })
}

/// "Polen-Schweiz" and not "Court 3".
fn is_match(name: &str) -> bool {
    name.contains(['-', '–', '‧']) || name.contains(" v ") || name.contains(" vs")
}

/// "Polen-Schweiz" in "United Cup Polen-Schweiz".
pub(super) fn without_tournament(title: &str, tournament: &str) -> String {
    let names = TOURNAMENTS.iter().find(|known| known.name == tournament);
    let names = names.map_or(&[][..], |known| known.names);
    let words: Vec<_> = title.split_whitespace().collect();
    let is_name =
        |from: usize, to: usize| names.contains(&fold(&words[from..to].join(" ")).as_str());
    let found = (0..words.len())
        .flat_map(|from| (from + 1..=words.len()).map(move |to| (from, to)))
        .find(|&(from, to)| is_name(from, to));
    let left = match found {
        Some((from, to)) => [&words[..from], &words[to..]].concat().join(" "),
        None => title.to_owned(),
    };
    let separator = |character: char| !character.is_alphanumeric() && !"()".contains(character);
    left.trim_matches(separator).to_owned()
}

/// Adds `feeds` to the sessions of their tournaments, cut where what is on changes, so that
/// there is one at a time and its Channels work for all of it. What only a feed covers is a
/// session too.
pub(super) fn with_feeds(sessions: &[Session], feeds: &[Feed], airings: &[Airing]) -> Vec<Session> {
    let mut parts: Vec<Session> = Vec::new();
    for tournament in &TOURNAMENTS {
        let sessions = sessions.iter().filter(|s| s.title == tournament.name);
        let feeds = feeds.iter().enumerate();
        let feeds = feeds.filter(|(_, feed)| feed.tournament == tournament.name);
        let mut times: Vec<_> = sessions
            .clone()
            .flat_map(|s| [s.starts_at, s.ends_at])
            .collect();
        for (_, feed) in feeds.clone() {
            times.extend([feed.starts_at, feed.ends_at]);
            times.extend(&feed.turns);
        }
        times.sort_unstable();
        times.dedup();
        for time in times.windows(2) {
            let (from, to) = (time[0], time[1]);
            let session = sessions
                .clone()
                .find(|s| s.starts_at <= from && to <= s.ends_at);
            let on = feeds
                .clone()
                .filter(|(_, f)| f.starts_at <= from && to <= f.ends_at);
            let mut on: Vec<_> = on.collect();
            // The last one to start is the least likely to be over.
            on.sort_by_key(|(_, feed)| std::cmp::Reverse(feed.starts_at));
            if session.is_none() && on.is_empty() {
                continue;
            }
            let of_session = session.map_or(&[][..], |session| &session.programmes);
            let shown = airings.iter().filter(|a| of_session.contains(&a.programme));
            let shown = shown.chain(on.iter().flat_map(|(_, feed)| &feed.airings));
            let shown = shown.filter(|airing| airing.starts_at < to && from < airing.ends_at);
            let mut programmes: Vec<_> = shown.map(|airing| airing.programme).collect();
            if programmes.is_empty() {
                // All of its Channels can have the same short break.
                programmes.extend(of_session);
            }
            programmes.sort_unstable();
            programmes.dedup();
            parts.push(Session {
                title: tournament.name,
                starts_at: from,
                ends_at: to,
                appeal: tournament.appeal(from),
                programmes,
                feeds: on.into_iter().map(|(index, _)| index).collect(),
            });
        }
    }
    parts
}

/// What two networks show at the same time, for as long as they do. `airings` have the
/// tournament as their sport. `rank` is how well the viewer follows a Channel, best first.
pub(super) fn live<'a>(
    airings: &[Airing],
    channel_name: impl Fn(usize) -> &'a str,
    rank: impl Fn(&str) -> u8,
) -> Vec<Session> {
    let mut sessions = Vec::new();
    for tournament in &TOURNAMENTS {
        let mut shown: Vec<_> = airings
            .iter()
            .filter(|airing| airing.sport == tournament.name)
            .collect();
        shown.sort_by_key(|airing| (airing.channel, airing.starts_at));
        let mut blocks: Vec<Block> = Vec::new();
        for airing in shown {
            match blocks.last_mut() {
                Some(block)
                    if block.channel == airing.channel
                        && airing.starts_at <= block.ends_at + BREAK =>
                {
                    block.ends_at = block.ends_at.max(airing.ends_at);
                    block.airings.push(airing);
                }
                _ => {
                    let name = channel_name(airing.channel);
                    blocks.push(Block {
                        channel: airing.channel,
                        network: network(name),
                        rank: rank(name),
                        starts_at: airing.starts_at,
                        ends_at: airing.ends_at,
                        airings: vec![airing],
                    });
                }
            }
        }
        blocks.retain(|block| block.ends_at - block.starts_at >= SHORTEST);
        for (starts_at, ends_at) in parts(&blocks) {
            let whole = blocks.iter().filter(|block| {
                block.starts_at <= starts_at + BREAK && block.ends_at >= ends_at - BREAK
            });
            let airings = whole.flat_map(|block| &block.airings);
            let mut programmes: Vec<_> = airings
                .filter(|airing| airing.starts_at < ends_at && starts_at < airing.ends_at)
                .map(|airing| airing.programme)
                .collect();
            programmes.sort_unstable();
            programmes.dedup();
            sessions.push(Session {
                title: tournament.name,
                starts_at,
                ends_at,
                appeal: tournament.appeal(starts_at),
                programmes,
                feeds: Vec::new(),
            });
        }
    }
    sessions
}

/// The times that two networks share, cut where the best Channel changes.
fn parts(blocks: &[Block<'_>]) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut times: Vec<_> = blocks
        .iter()
        .flat_map(|block| [block.starts_at, block.ends_at])
        .collect();
    times.sort_unstable();
    times.dedup();
    let mut parts: Vec<(DateTime<Utc>, DateTime<Utc>, usize)> = Vec::new();
    for time in times.windows(2) {
        let (from, to) = (time[0], time[1]);
        let on = blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block.starts_at <= from && to <= block.ends_at);
        let last = parts.last_mut().filter(|(_, ends_at, _)| *ends_at == from);
        let current = last.as_ref().map(|(_, _, best)| *best);
        let best = on
            .clone()
            .filter(|(_, block)| on.clone().any(|(_, other)| block.confirms(other)))
            .min_by_key(|&(index, block)| (block.rank, Some(index) != current));
        let Some((best, _)) = best else { continue };
        match last {
            Some(last) if last.2 == best => last.1 = to,
            _ => parts.push((from, to, best)),
        }
    }
    let parts = parts.into_iter().map(|(from, to, _)| (from, to));
    parts
        .filter(|(from, to)| *to - *from >= SHORTEST_PART)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str) -> DateTime<Utc> {
        time.parse().unwrap()
    }

    #[test]
    fn a_tournament_is_known_by_its_title_dates_and_hours() {
        let shown = |title: &str, description, time: &str| {
            tournament_in(&title.to_lowercase(), || Some(description), || at(time))
        };
        // The first and last days of 2026 and 2027.
        for (title, time, tournament) in [
            ("Australian Open", "2026-01-18T00:00:00Z", "Australian Open"),
            (
                "Australian Open 2027",
                "2027-01-17T00:00:00Z",
                "Australian Open",
            ),
            (
                "Tennis: Australian Open",
                "2027-01-31T08:30:00Z",
                "Australian Open",
            ),
            ("United Cup", "2027-01-01T01:00:00Z", "United Cup"),
            ("ATP: Miami", "2027-03-16T15:00:00Z", "Miami Open"),
            (
                "Tennis: Roland-Garros",
                "2027-05-23T09:00:00Z",
                "Roland Garros",
            ),
            (
                "Tennis: Nordea Open",
                "2027-07-18T12:00:00Z",
                "Swedish Open",
            ),
            ("Toronto-WTA", "2027-08-12T22:00:00Z", "Canadian Open"),
            ("ATP Finals", "2027-11-21T17:00:00Z", "ATP Finals"),
        ] {
            assert_eq!(shown(title, "", time), Some(tournament), "{title} {time}");
        }
        for (title, time) in [
            ("United Cup", "2026-12-31T01:00:00Z"),
            ("Tennis: Australian Open", "2027-02-01T08:30:00Z"),
            ("Toronto-WTA", "2027-08-13T22:00:00Z"),
            // A night in Melbourne and a morning in Miami.
            ("Australian Open", "2027-01-20T17:00:00Z"),
            ("Tennis: Miami Open 2027", "2027-03-20T08:00:00Z"),
            ("Tennis: Miami Open 2026", "2027-03-20T17:00:00Z"),
            ("Miami Open, padel", "2027-03-20T17:00:00Z"),
            ("Sevärt i Miami", "2027-03-20T17:00:00Z"),
            ("Tennis: Höjdpunkter Miami", "2027-03-20T17:00:00Z"),
            ("Tennis", "2027-03-20T17:00:00Z"),
        ] {
            assert_eq!(shown(title, "", time), None, "{title} {time}");
        }
        for old in ["Repris från igår.", "Höjdpunkter 2027", "Final 2024"] {
            assert_eq!(shown("Wimbledon", old, "2027-07-01T12:00:00Z"), None);
        }
        let live = "Vinnaren 2026 är tillbaka i Wimbledon 2027.";
        let title = shown("Wimbledon", live, "2027-07-01T12:00:00Z");
        assert_eq!(title, Some("Wimbledon"));
        assert!(
            TENNIS
                .iter()
                .all(|name| may_be_tennis(&format!("{name} 2027")))
        );
    }

    /// Sessions at Wimbledon from the start and end hour of what each Channel shows.
    fn wimbledon(shown: &[(&str, u32, f32, f32)]) -> Vec<(f32, f32, Vec<u32>)> {
        let midnight = at("2027-07-01T00:00:00Z");
        let hour = |hour: f32| midnight + TimeDelta::minutes((hour * 60.) as i64);
        let channel = |name| shown.iter().position(|(other, ..)| *other == name).unwrap();
        let airings: Vec<_> = shown
            .iter()
            .map(|&(name, programme, from, to)| Airing {
                sport: "Wimbledon",
                starts_at: hour(from),
                ends_at: hour(to),
                channel: channel(name),
                programme,
            })
            .collect();
        let rank = |name: &str| if name.ends_with("SE") { 0 } else { 1 };
        let since = |time: DateTime<Utc>| (time - midnight).num_minutes() as f32 / 60.;
        live(&airings, |channel| shown[channel].0, rank)
            .into_iter()
            .map(|s| (since(s.starts_at), since(s.ends_at), s.programmes))
            .collect()
    }

    #[test]
    fn a_session_lasts_as_long_as_two_networks_show_it() {
        // The best Channel for each hour, and never two at a time.
        let day = [
            ("Arena UK", 1, 11., 16.),
            ("Arena UK", 2, 16., 23.),
            ("Racket SE", 3, 12., 18.),
            ("Kanal DE", 4, 11., 23.),
        ];
        assert_eq!(
            wimbledon(&day),
            [
                (11., 12., vec![1, 4]),
                (12., 18., vec![1, 2, 3, 4]),
                (18., 23., vec![2, 4]),
            ]
        );
        // One of them shows it for longer than anyone confirms.
        let evening = [("Racket SE", 1, 11., 23.), ("Kanal DE", 2, 17., 19.)];
        assert_eq!(wimbledon(&evening), [(17., 19., vec![1, 2])]);
    }

    #[test]
    fn one_network_proves_nothing() {
        for shown in [
            &[("Racket SE", 1, 11., 20.)][..],
            // Its other Channel, and another name for the same one.
            &[("Racket 1 SE", 1, 11., 20.), ("Racket 2 SE", 2, 11., 20.)],
            &[("Racket SE", 1, 11., 20.), ("Mirror SE", 1, 11., 20.)],
            &[("Racket SE", 1, 11., 14.), ("Kanal DE", 2, 13.9, 17.)],
            // An hour of highlights.
            &[("Racket SE", 1, 11., 20.), ("Kanal DE", 2, 13., 14.)],
        ] {
            assert_eq!(wimbledon(shown), [], "{shown:?}");
        }
    }
}
