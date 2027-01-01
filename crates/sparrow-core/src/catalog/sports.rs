//! Sports events for Home. The playlist announces each one with a Channel per
//! service that shows it. This joins them, and asks the Programme Guide which
//! competition it is and which ordinary Channels carry it. World Cup races and
//! tennis also come from the guide alone, and so do the matches and the darts after
//! the last event that the playlist has.

mod listing;
mod races;
mod sport;
mod teams;
mod tennis;
mod text;
mod upcoming;

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use chrono::{DateTime, NaiveDate, TimeDelta, TimeZone, Utc};
use rustc_hash::FxHashMap;

use crate::domain::{ChannelQuality, Sport, SportsEvent, SportsSide, SportsTeam, SportsWay};

use self::{
    listing::{Listing, Service, Side, in_guide},
    races::{Airing, SAME_RACE, broadcaster, network},
    text::{fold, mentions, significant},
    upcoming::{Showing, Subject},
};
use super::{
    ChannelCatalog, MAX_PAGE_ITEMS,
    flat::{ABSENT_U32, decode_quality},
    variants::split,
};

/// Services start their broadcast of one match at most this far apart.
const SAME_EVENT: TimeDelta = TimeDelta::minutes(80);
/// The same when only one of them says that it is a youth match.
const SAME_YOUTH_MATCH: TimeDelta = TimeDelta::minutes(15);
/// The Programme that shows a match starts at most this long after kick-off.
const LATE_PROGRAMME: TimeDelta = TimeDelta::minutes(5);
/// How many more people a World Cup race draws than its broadcasters show.
const RACE_DRAW: u32 = 6;
/// It is still on this long after kick-off. A preview show is not.
const MATCH_UNDER_WAY: TimeDelta = TimeDelta::minutes(30);

/// Channels with a version for each region: "SVT1 Norrbotten", or "NRK1 Rogaland" next to
/// "NRK 1".
const REGIONAL: [&str; 8] = ["svt1", "svt2", "tv4", "nrk1", "tv2", "itv1", "bbc1", "bbc2"];

struct Competition {
    name: &'static str,
    /// How many more people it draws than its broadcasters show.
    draw: u32,
    /// How the Programme Guides of several countries write it, folded.
    mentions: &'static [&'static str],
}

const fn competition(
    name: &'static str,
    draw: u32,
    mentions: &'static [&'static str],
) -> Competition {
    Competition {
        name,
        draw,
        mentions,
    }
}

/// The first of these play with other squads than those in the team table.
const OTHER_SQUADS: usize = 4;

/// The first one that a Programme mentions counts, so the more specific come first.
#[rustfmt::skip]
const COMPETITIONS: [Competition; 25] = [
    competition("Women’s Super League", 0, &["wsl", "womens super league"]),
    competition("Damallsvenskan", 0, &["damallsvenskan"]),
    competition("Women", 0, &["women", "womens", "kvinner", "kvinder", "dam", "damer", "frauen", "feminine", "femenina"]),
    competition("Youth", 0, &["youth league", "u18", "u19", "u21", "u23", "j18", "j20"]),
    competition("Champions League", 8, &["champions league"]),
    competition("Europa League", 4, &["europa league"]),
    competition("Conference League", 2, &["conference league"]),
    competition("Nations League", 4, &["nations league"]),
    competition("FA Cup", 2, &["fa cup", "fa cupen"]),
    competition("League Cup", 2, &["carabao", "ligacupen", "efl cup"]),
    competition("Copa del Rey", 2, &["copa del rey"]),
    competition("DFB-Pokal", 2, &["dfb pokal"]),
    competition("Coppa Italia", 2, &["coppa italia"]),
    competition("2. Bundesliga", 0, &["2 bundesliga", "bundesliga 2", "2 liga"]),
    competition("Premier League", 6, &["premier league"]),
    competition("La Liga", 5, &["la liga", "laliga"]),
    competition("Bundesliga", 5, &["bundesliga"]),
    competition("Serie A", 5, &["serie a"]),
    competition("Ligue 1", 2, &["ligue 1"]),
    competition("Svenska cupen", 2, &["svenska cupen"]),
    competition("Allsvenskan", 4, &["allsvenskan"]),
    competition("Championship", 0, &["championship"]),
    competition("NHL", 0, &["nhl"]),
    competition("NFL", 0, &["nfl"]),
    competition("NBA", 0, &["nba"]),
];

/// Where clubs of several leagues meet.
const EUROPEAN: [&str; 3] = ["Champions League", "Europa League", "Conference League"];

/// The first two football clubs that a text names, whatever their leagues.
fn european_match(named: &[Vec<&'static SportsTeam>]) -> Option<[&'static SportsTeam; 2]> {
    let [home, away, ..] = named else {
        return None;
    };
    let club = |teams: &[&'static SportsTeam]| {
        let mut teams = teams.iter().copied();
        teams.find(|team| is_football(team) && !team.is_country())
    };
    let pair = [club(home)?, club(away)?];
    (pair[0] != pair[1]).then_some(pair)
}

/// The first competition that one of these folded texts mentions.
fn mentioned(texts: &[&str]) -> Option<usize> {
    COMPETITIONS.iter().position(|competition| {
        let mut needles = competition.mentions.iter();
        needles.any(|needle| texts.iter().any(|text| mentions(text, needle)))
    })
}

/// The age group in the name of a cup: "u16" in "u16 harbour cup", or "j20" in hockey.
fn age_group(cup: &str) -> Option<&str> {
    cup.split(' ').find(|word| {
        // "U14P" is for boys.
        let age = word
            .strip_prefix(['u', 'j'])
            .map(|age| age.trim_end_matches(['p', 'f']));
        age.is_some_and(|age| !age.is_empty() && age.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// What the cup or the label in a listing tells.
fn cup(name: &str) -> Option<usize> {
    if age_group(name).is_some() {
        COMPETITIONS.iter().position(|known| known.name == "Youth")
    } else {
        mentioned(&[name])
    }
}

/// One event while its listings are joined.
struct Draft {
    starts_at: DateTime<Utc>,
    /// When the last Programme that shows a broadcast without sides ends.
    ends_at: Option<DateTime<Utc>>,
    title: String,
    key: String,
    sides: Option<[Side; 2]>,
    /// What stood before the match in a listing, as written.
    label: Option<String>,
    /// The cup that a listing names, folded.
    cup: Option<String>,
    age_group: Option<String>,
    /// The sport, for a race and for tennis from the guide.
    race: Option<&'static str>,
    /// What the listings, their Channel Groups or the guide say that it is.
    sport: Option<Sport>,
    /// The league that the listings or their Channel Groups name.
    league: Option<&'static str>,
    /// The guide entries that show it, when it is known from them.
    airings: Vec<u32>,
    /// What to say for [`SportsEvent::appeal`] instead of counting who shows it.
    appeal: Option<u32>,
    /// The Channel Groups that list it.
    groups: HashSet<u32>,
    ways: Vec<Way>,
    /// The guide entries that show it on ordinary Channels.
    carriers: HashSet<u32>,
    votes: [u32; COMPETITIONS.len()],
    /// The guide entry in the language the viewer reads best, by `reads`.
    description: Option<(u8, u32)>,
}

fn same_sides([a, b]: &[Side; 2], [c, d]: &[Side; 2]) -> bool {
    a.is(c) && b.is(d) || a.is(d) && b.is(c)
}

#[derive(Clone)]
struct Way {
    channel: usize,
    /// Its service or its own name, with the country if the playlist tells it.
    label: String,
    /// What the service calls the event, or nothing for an ordinary Channel.
    title: String,
    /// How many events the service lists, or zero for an ordinary Channel.
    listings: u32,
    /// The guide entry that shows it on an ordinary Channel.
    programme: Option<u32>,
}

/// A Channel in [`REGIONAL`].
struct Regional<'a> {
    name: &'static str,
    /// It is the version for one region.
    is_part: bool,
    country: Option<&'a str>,
}

impl<'a> Regional<'a> {
    fn of(label: &'a str) -> Option<Self> {
        let country = listing::country(label);
        let name = country.map_or(label, |country| label.trim_end_matches(country));
        let name = fold(name);
        let words: Vec<_> = name.split(' ').collect();
        (1..=words.len().min(2)).find_map(|count| {
            let plain = words[..count].concat();
            Some(Self {
                name: REGIONAL.into_iter().find(|name| *name == plain)?,
                is_part: count < words.len(),
                country,
            })
        })
    }

    fn is_part_of(&self, whole: &Self) -> bool {
        let same_country = self.country.is_none() || self.country == whole.country;
        self.is_part && !whole.is_part && self.name == whole.name && same_country
    }
}

impl Draft {
    fn new(listing: Listing) -> Self {
        Self {
            starts_at: listing.starts_at,
            ends_at: None,
            race: listing.race,
            sport: None,
            league: None,
            airings: Vec::new(),
            appeal: None,
            age_group: listing.age_group,
            title: listing.title,
            key: listing.key,
            sides: listing.sides,
            label: listing.label,
            cup: listing.cup,
            groups: HashSet::new(),
            ways: Vec::new(),
            carriers: HashSet::new(),
            votes: [0; COMPETITIONS.len()],
            description: None,
        }
    }

    fn is(&self, listing: &Listing) -> bool {
        let apart = (self.starts_at - listing.starts_at).abs();
        // Each service has its own words for a race, but there is one at a time.
        if self.race.is_some() || listing.race.is_some() {
            return self.race == listing.race && apart <= SAME_RACE;
        }
        // Two clubs often let several age groups meet on one evening, and not every
        // service tells which one it shows.
        let near = match (&self.age_group, &listing.age_group) {
            (Some(group), Some(other)) if group != other => return false,
            (Some(_), None) | (None, Some(_)) => SAME_YOUTH_MATCH,
            _ => SAME_EVENT,
        };
        apart <= near
            && match (&self.sides, &listing.sides) {
                (Some(sides), Some(others)) => same_sides(sides, others),
                (None, None) => self.key == listing.key,
                _ => false,
            }
    }

    fn add_airings(&mut self, airings: &[Airing]) {
        self.airings = airings.iter().map(|airing| airing.programme).collect();
        self.airings.sort_unstable();
        self.airings.dedup();
        self.ends_at = airings.iter().map(|airing| airing.ends_at).max();
    }

    /// A second broadcast of one match, such as a replay, has the same sides.
    fn is_other_match(&self, other: &Self) -> bool {
        match (&self.sides, &other.sides) {
            (Some(sides), Some(others)) => !same_sides(sides, others),
            _ => false,
        }
    }

    /// Leaves out the teams of other sports, so "Ishockey: AIK ‧ Kalmar" is no match in
    /// the football league that both names have too.
    fn set_sport(&mut self, sport: Option<Sport>) {
        self.sport = sport;
        if let Some(sport) = sport {
            for side in self.sides.iter_mut().flatten() {
                side.teams
                    .retain(|team| team.sport().is_none_or(|other| other == sport));
            }
        }
    }

    /// The leagues that both sides have a team in are of several sports, and nothing
    /// says which one this is. American cities do this all the time, but what is listed
    /// here with their names alone is hockey.
    fn is_ambiguous(&self) -> bool {
        let Some([home, away]) = &self.sides else {
            return false;
        };
        let shared = home
            .teams
            .iter()
            .filter(|a| away.teams.iter().any(|b| a.league == b.league))
            .filter(|team| !matches!(team.league, "NHL" | "NFL" | "NBA" | "MLS"))
            .filter_map(|team| team.sport());
        let shared: HashSet<_> = shared.collect();
        shared.len() > 1
    }

    /// Two known teams that play in one league, or else the best guess for each side.
    fn teams(&self) -> [Option<&'static SportsTeam>; 2] {
        let Some([home, away]) = &self.sides else {
            return [None, None];
        };
        let mut shared = home.teams.iter().flat_map(|&a| {
            away.teams
                .iter()
                .filter(move |b| !a.league.is_empty() && a.league == b.league)
                .map(move |&b| (a, b))
        });
        // City names are shared between American leagues.
        let label = self.label.as_deref().map(fold);
        let said = |league: &str| {
            let league = fold(league);
            label.as_ref() == Some(&league)
                || COMPETITIONS
                    .iter()
                    .zip(self.votes)
                    .any(|(competition, votes)| votes > 0 && fold(competition.name) == league)
        };
        let pair = shared
            .clone()
            .find(|(a, _)| said(a.league))
            .or_else(|| shared.next());
        match pair {
            Some((a, b)) => [Some(a), Some(b)],
            // American teams only play in their own league, but European clubs share
            // their names: this Falcons plays handball.
            None => [home, away].map(|side| side.teams.iter().copied().find(is_football)),
        }
    }
}

/// The words of every spelling of both sides or of the title, numbered, to look for
/// in the guide.
struct Spellings {
    words: FxHashMap<String, usize>,
    /// By event and side: any one of the spellings, with all of its words. A title
    /// is like one side, and an event without any is not looked for.
    sides: Vec<Vec<Vec<Vec<usize>>>>,
}

impl Spellings {
    fn of(drafts: &[Draft]) -> Self {
        let mut words = FxHashMap::default();
        let mut number = |word: &str| {
            let next = words.len();
            *words.entry(word.to_owned()).or_insert(next)
        };
        type Number<'a> = &'a mut dyn FnMut(&str) -> usize;
        let spell = |number: Number, side: &Side, other: &Side| -> Vec<Vec<usize>> {
            if side.teams.is_empty() {
                // A guide shortens an unknown name in its own way. "Women" on both
                // sides tells nothing.
                return side
                    .words
                    .iter()
                    .filter(|word| word.len() >= 4 && !other.words.contains(word))
                    .map(|word| vec![number(word)])
                    .collect();
            }
            // "New York" alone can be any of its teams, or the news.
            let names = side.teams.iter().flat_map(|team| {
                let by_city = matches!(team.league, "NHL" | "NFL" | "NBA");
                let mut names = team.names.clone();
                names.retain(|name| !by_city || teams::named(name).len() == 1);
                names
            });
            names
                .map(|name| {
                    significant(&fold(name))
                        .into_iter()
                        .map(&mut *number)
                        .collect()
                })
                .collect()
        };
        let sides = drafts
            .iter()
            .map(|draft| match &draft.sides {
                Some([a, b]) => vec![spell(&mut number, a, b), spell(&mut number, b, a)],
                // `join_races` has found these.
                None if draft.race.is_some() => Vec::new(),
                // One word, such as "Studio", is no name.
                None if !draft.key.contains(' ') => Vec::new(),
                None => vec![vec![draft.key.split(' ').map(&mut number).collect()]],
            })
            .collect();
        Self { words, sides }
    }

    /// The numbers of the known words in a Programme's text.
    fn read(&self, text: &str, found: &mut Vec<usize>) {
        for word in text.split(|character: char| !character.is_alphanumeric()) {
            let number = if word.is_ascii() {
                self.words.get(word)
            } else {
                self.words.get(&fold(word))
            };
            found.extend(number);
        }
    }

    fn matches(&self, event: usize, found: &[usize]) -> bool {
        let sides = &self.sides[event];
        !sides.is_empty()
            && sides.iter().all(|spellings| {
                spellings
                    .iter()
                    .any(|words| words.iter().all(|word| found.contains(word)))
            })
    }
}

impl ChannelCatalog {
    /// Every event the playlist lists, by start. `now` tells which year and time
    /// zone the listings mean. The result stays valid for this generation.
    pub(crate) fn sports_events<Tz: TimeZone>(&self, now: &DateTime<Tz>) -> Vec<SportsEvent> {
        let mut drafts = self.join_listings(now);
        let listed_until = drafts.iter().map(|draft| draft.starts_at).max();
        let listed_until = listed_until.unwrap_or(now.to_utc());
        // The playlist puts the viewer's own country first.
        let first = drafts.iter().flat_map(|draft| &draft.groups).min();
        let home = first.and_then(|&group| listing::country(self.flat.group_name(group as usize)));
        let day = |at: DateTime<Utc>| at.with_timezone(&now.timezone()).date_naive();
        self.join_races(&mut drafts, home, day);
        self.add_tennis(&mut drafts, home);
        self.add_upcoming(&mut drafts, listed_until);
        drafts.sort_by_key(|draft| draft.starts_at);
        self.join_guide(&mut drafts, home);
        for draft in &mut drafts {
            self.tell_sport(draft);
        }
        // Basketball has a Barcelona and a Real Madrid too.
        drafts.retain(|draft| {
            let in_guide_only = draft.groups.is_empty() && draft.sides.is_some();
            !in_guide_only || draft.teams().iter().all(Option::is_some)
        });

        let mut played = HashMap::<_, Vec<&Draft>>::new();
        for draft in &drafts {
            let day = day(draft.starts_at);
            for team in draft.teams().into_iter().flatten().filter(is_football) {
                played.entry((team.name(), day)).or_default().push(draft);
            }
        }
        let twice: Vec<_> = drafts
            .iter()
            .map(|draft| {
                let day = day(draft.starts_at);
                let mut teams = draft.teams().into_iter().flatten();
                teams.any(|team| {
                    let matches = played.get(&(team.name(), day)).into_iter().flatten();
                    matches.into_iter().any(|other| draft.is_other_match(other))
                })
            })
            .collect();
        drafts
            .into_iter()
            .zip(twice)
            .map(|(draft, twice)| self.finish(draft, twice, home))
            .collect()
    }

    fn join_listings<Tz: TimeZone>(&self, now: &DateTime<Tz>) -> Vec<Draft> {
        let mut drafts: Vec<Draft> = Vec::new();
        for (group_index, group) in self.flat.groups().iter().enumerate() {
            let channels = group.channel_start.get() as usize..group.channel_end.get() as usize;
            let service = Service::new(self.flat.group_name(group_index));
            let listings: Vec<_> = channels
                .filter_map(|channel| {
                    let name = self.flat.channel_name(channel);
                    Some((channel, listing::parse(name, &service, now)?))
                })
                .collect();
            let count = listings.len() as u32;
            for (channel, listing) in listings {
                let way = Way {
                    channel,
                    label: listing.service.clone(),
                    title: listing.title.clone(),
                    listings: count,
                    programme: None,
                };
                let said = [listing.cup.clone(), listing.label.as_deref().map(fold)];
                // "[Premier League] U21:" is of the other squads, which come first.
                let cup = said
                    .into_iter()
                    .flatten()
                    .filter_map(|said| cup(&said))
                    .min();
                let index = drafts
                    .iter()
                    .position(|draft| draft.is(&listing))
                    .unwrap_or(drafts.len());
                if index == drafts.len() {
                    drafts.push(Draft::new(listing));
                } else {
                    let draft = &mut drafts[index];
                    draft.starts_at = draft.starts_at.max(listing.starts_at);
                    draft.label = draft.label.take().or(listing.label);
                    draft.cup = draft.cup.take().or(listing.cup);
                }
                drafts[index].groups.insert(group_index as u32);
                drafts[index].ways.push(way);
                if let Some(vote) = cup {
                    drafts[index].votes[vote] += 1;
                }
            }
        }
        drafts
    }

    /// The Programmes on every Channel that `sport` knows by their number and
    /// lowercase title.
    fn airings(&self, sport: impl Fn(usize, &str) -> Option<&'static str>) -> Vec<Airing> {
        let programmes = self.flat.matched_programmes_hot();
        let documents = self.flat.programme_search_spans();
        let arena = self.flat.programme_search_arena();
        // By Programme.
        let sports: Vec<_> = documents
            .iter()
            .enumerate()
            .map(|(programme, document)| {
                let start = document.primary_off.get() as usize;
                let title = &arena[start..start + document.primary_len.get() as usize];
                sport(programme, std::str::from_utf8(title).ok()?)
            })
            .collect();
        let at = |seconds| DateTime::from_timestamp(seconds, 0).unwrap_or_default();
        let airings = self.flat.schedule_entries().iter().filter_map(|entry| {
            let programme = entry.matched_prog_index.get();
            let times = &programmes[programme as usize];
            Some(Airing {
                sport: sports[programme as usize]?,
                starts_at: at(times.starts_at_secs.get()),
                ends_at: at(times.ends_at_secs.get()),
                channel: entry.channel_index.get() as usize,
                programme,
            })
        });
        airings.collect()
    }

    /// Adds the tennis that the guide has. What the playlist lists of the same tournaments
    /// joins it, so that each of them has one card at a time.
    fn add_tennis(&self, drafts: &mut Vec<Draft>, home: Option<&str>) {
        let airings = self.airings(|programme, title| {
            let description = || self.flat.matched_programme_description(programme);
            let starts_at = || self.flat.matched_programme_starts_at(programme);
            tennis::tournament_in(title, description, starts_at)
        });
        let sessions = tennis::live(
            &airings,
            |channel| self.flat.channel_name(channel),
            |channel| reads(home, channel).unwrap_or(u8::MAX),
        );
        let titled: Vec<_> = airings
            .iter()
            .map(|airing| {
                let title = self.flat.matched_programme_title(airing.programme as usize);
                (airing, fold(title))
            })
            .collect();
        let (mut feeds, mut listed) = (Vec::new(), Vec::new());
        drafts.retain_mut(|draft| {
            let Some(feed) = self.tennis_feed(draft, &titled, &sessions) else {
                return true;
            };
            for way in &mut draft.ways {
                // The card has the name of the tournament.
                way.title = tennis::without_tournament(&way.title, feed.tournament);
                if !way.title.is_empty() {
                    way.label = format!("{} · {}", way.title, way.label);
                }
            }
            feeds.push(feed);
            listed.push(std::mem::take(&mut draft.ways));
            false
        });
        let sessions = tennis::with_feeds(sessions, &feeds, &airings);
        drafts.extend(sessions.into_iter().map(|session| {
            let ways = session.feeds.iter().flat_map(|&feed| &listed[feed]);
            Draft {
                starts_at: session.starts_at,
                ends_at: Some(session.ends_at),
                ways: ways.cloned().collect(),
                airings: session.programmes,
                appeal: Some(session.appeal),
                race: Some(tennis::SPORT),
                ..Draft::new(in_guide(session.title, session.starts_at))
            }
        }));
    }

    /// What a listing shows of a tennis tournament, if it does.
    fn tennis_feed(
        &self,
        draft: &Draft,
        airings: &[(&Airing, String)],
        sessions: &[tennis::Session],
    ) -> Option<tennis::Feed> {
        let mut teams = draft.sides.iter().flatten().flat_map(|side| &side.teams);
        // AFC Wimbledon plays football, but countries play tennis too.
        if draft.race.is_some() || teams.clone().any(|team| !team.is_country()) {
            return None;
        }
        let said = [draft.cup.as_deref(), draft.label.as_deref()];
        let said = said.into_iter().flatten().chain([draft.title.as_str()]);
        let said: Vec<_> = said.collect();
        // Two countries alone can play anything.
        let is_telling = draft.key.contains(' ') && teams.next().is_none();
        tennis::feed(
            &said.join(" ").to_lowercase(),
            &draft.title,
            is_telling.then_some(&draft.key),
            draft.starts_at,
            airings,
            |airing| self.run(airing),
            sessions,
        )
    }

    /// A Programme and those with the same title that follow it on its Channel.
    fn run(&self, first: &Airing) -> Vec<Airing> {
        let title = self.flat.matched_programme_title(first.programme as usize);
        let mut run = vec![first.clone()];
        let schedule = self.flat.channel_schedule_range(first.channel);
        for entry in &self.flat.schedule_entries()[schedule] {
            let programme = entry.matched_prog_index.get();
            let starts_at = self.flat.matched_programme_starts_at(programme as usize);
            let ends_at = run[run.len() - 1].ends_at;
            if starts_at > first.starts_at
                && starts_at <= ends_at + tennis::BREAK
                && self.flat.matched_programme_title(programme as usize) == title
            {
                run.push(Airing {
                    starts_at,
                    ends_at: self.flat.matched_programme_ends_at(programme as usize),
                    programme,
                    ..first.clone()
                });
            }
        }
        run
    }

    /// Adds the matches and the darts after `listed_until`, when the playlist ends. A match
    /// that it lists is only shown again after that.
    fn add_upcoming(&self, drafts: &mut Vec<Draft>, listed_until: DateTime<Utc>) {
        for event in upcoming::live(self.showings()) {
            let is_new = event.starts_at > listed_until;
            let draft = match event.subject {
                Subject::Match(teams) => {
                    let [home, away] = teams.map(SportsTeam::name);
                    let sides = [Side::new(home), Side::new(away)];
                    let mut listed = drafts.iter().filter_map(|draft| draft.sides.as_ref());
                    if !is_new || listed.any(|listed| same_sides(&sides, listed)) {
                        continue;
                    }
                    Draft {
                        sides: Some(sides),
                        ..Draft::new(in_guide(&format!("{home} ‧ {away}"), event.starts_at))
                    }
                }
                Subject::Darts => {
                    let programmes = event.programmes.iter();
                    let ends = programmes.map(|&p| self.flat.matched_programme_ends_at(p as usize));
                    let ends_at = ends.max();
                    let same = |draft: &&mut Draft| {
                        (event.starts_at - draft.starts_at).abs() <= SAME_EVENT
                            && sport::mentioned(&draft.key) == Some(Sport::Darts)
                    };
                    if let Some(listed) = drafts.iter_mut().find(same) {
                        listed.airings.extend(event.programmes);
                        listed.ends_at = listed.ends_at.max(ends_at);
                        continue;
                    }
                    if !is_new {
                        continue;
                    }
                    Draft {
                        ends_at,
                        ..Draft::new(in_guide(upcoming::DARTS, event.starts_at))
                    }
                }
            };
            drafts.push(Draft {
                airings: event.programmes,
                ..draft
            });
        }
    }

    /// Every guide entry as long as a match that names two teams or darts.
    fn showings(&self) -> Vec<Showing> {
        let mut found = HashMap::new();
        for index in 0..self.flat.matched_programmes_hot().len() {
            let starts_at = self.flat.matched_programme_starts_at(index);
            let length = self.flat.matched_programme_ends_at(index) - starts_at;
            if length >= upcoming::SHORTEST
                && let Some(subject) = self.subject(index, starts_at, length)
            {
                found.insert(index as u32, (subject, starts_at));
            }
        }
        let entries = self.flat.schedule_entries().iter();
        let showings = entries.filter_map(|entry| {
            let programme = entry.matched_prog_index.get();
            // One guide for several Channels is one broadcaster, whatever their names.
            let (subject, starts_at) = found.remove(&programme)?;
            let network = network(self.flat.channel_name(entry.channel_index.get() as usize));
            Some(Showing {
                subject,
                starts_at,
                programme,
                network,
            })
        });
        showings.collect()
    }

    /// What a Programme is about, if Home can take it from the guide alone.
    fn subject(
        &self,
        programme: usize,
        starts_at: DateTime<Utc>,
        length: TimeDelta,
    ) -> Option<Subject> {
        const START_OF_DESCRIPTION: usize = 250;
        let document = &self.flat.programme_search_spans()[programme];
        let text = |offset: u32, length: u32| {
            let bytes = &self.flat.programme_search_arena()[offset as usize..][..length as usize];
            std::str::from_utf8(bytes).unwrap_or_default()
        };
        let title = text(document.primary_off.get(), document.primary_len.get());
        if title.contains("dart") && sport::mentioned(&fold(title)) == Some(Sport::Darts) {
            return upcoming::is_world_darts(starts_at, length).then_some(Subject::Darts);
        }
        let description = match document.secondary_off.get() {
            ABSENT_U32 => "",
            offset => text(offset, document.secondary_len.get()),
        };
        let description = &description[..description.floor_char_boundary(START_OF_DESCRIPTION)];
        let says = |league: &str| {
            let league = fold(league);
            [title, description]
                .iter()
                .any(|text| mentions(&fold(text), &league))
        };
        let is_about = |league: &str| {
            let sport = Sport::of_league(league);
            says(league) || sport.is_some() && sport::mentioned(&fold(title)) == sport
        };
        let in_title = teams::all_in(title);
        if let Some(teams) = teams::of_one_league(&in_title, is_about) {
            return Some(Subject::Match(teams));
        }
        let described = teams::all_in(description);
        let teams = teams::of_one_league(&described, is_about).or_else(|| {
            let teams = european_match(&in_title).or_else(|| european_match(&described))?;
            EUROPEAN.iter().any(|cup| says(cup)).then_some(teams)
        });
        teams.map(Subject::Match)
    }

    /// Finds who shows the races of the playlist, and the races that it leaves out.
    fn join_races(
        &self,
        drafts: &mut Vec<Draft>,
        home: Option<&str>,
        day: impl Fn(DateTime<Utc>) -> NaiveDate,
    ) {
        let airings = self.airings(|_, title| races::guide_sport(title));
        let mut airings = races::without_loops(airings);
        // Who lists a race at a time when no guide has one, by sport and day.
        let mut moved = HashMap::<_, u32>::new();
        for draft in drafts.iter_mut() {
            let Some(sport) = draft.race else {
                continue;
            };
            let shows = |airing: &mut Airing| {
                sport == airing.sport && (draft.starts_at - airing.starts_at).abs() <= SAME_RACE
            };
            let shown: Vec<_> = airings.extract_if(.., shows).collect();
            draft.add_airings(&shown);
            if shown.is_empty() {
                let ways = draft.ways.iter();
                let by: HashSet<_> = ways.filter_map(|way| broadcaster(&way.label)).collect();
                for (owner, country) in by {
                    let by = (owner, country.to_owned());
                    *moved.entry((sport, day(draft.starts_at), by)).or_default() += 1;
                }
            }
        }
        let name = |airing: &Airing| self.flat.channel_name(airing.channel);
        let races = races::live(&airings, |channel| self.flat.channel_name(channel));
        let on = |race: &[Airing]| {
            race.first()
                .map(|first| (first.sport, day(first.starts_at)))
        };
        let mut left = HashMap::<_, u32>::new();
        for race in &races {
            *left.entry(on(race)).or_default() += 1;
        }
        for race in races {
            let Some((sport, day)) = on(&race) else {
                continue;
            };
            // The guides keep the old times of races that are moved. They are only wrong for
            // sure when a broadcaster of this race lists others instead of all that are left.
            let is_moved = race.iter().filter_map(|a| broadcaster(name(a))).any(|by| {
                let by = (by.0, by.1.to_owned());
                let moved = moved.get(&(sport, day, by)).copied().unwrap_or_default();
                moved >= left[&Some((sport, day))]
            });
            if is_moved {
                continue;
            }
            let rank = |airing: &&Airing| reads(home, name(airing)).unwrap_or(u8::MAX);
            let (Some(named), Some(last)) = (race.iter().min_by_key(rank), race.last()) else {
                continue;
            };
            // Most broadcasters start with a studio, but those at home are on time.
            let is_home = home.is_some() && rank(&named) == 0;
            let start = if is_home { named } else { last };
            let title = self.flat.matched_programme_title(named.programme as usize);
            let mut draft = Draft {
                starts_at: start.starts_at,
                race: Some(sport),
                ..Draft::new(in_guide(title, start.starts_at))
            };
            draft.add_airings(&race);
            drafts.push(draft);
        }
    }

    /// `drafts` are sorted by start.
    fn join_guide(&self, drafts: &mut [Draft], home: Option<&str>) {
        let spellings = Spellings::of(drafts);
        let documents = self.flat.programme_search_spans();
        let arena = self.flat.programme_search_arena();
        let mut found = Vec::new();
        let mut shown = HashMap::<u32, Vec<usize>>::new();
        // The others only advertise the channel or the league.
        let mut descriptions = HashSet::new();
        for (event, draft) in drafts.iter().enumerate() {
            for &programme in &draft.airings {
                shown.entry(programme).or_default().push(event);
                descriptions.insert(programme);
            }
        }
        for (index, programme) in self.flat.matched_programmes_hot().iter().enumerate() {
            let at = |seconds| DateTime::from_timestamp(seconds, 0).unwrap_or_default();
            let starts_at = at(programme.starts_at_secs.get());
            let ends_at = at(programme.ends_at_secs.get());
            let first = drafts.partition_point(|d| d.starts_at < starts_at - LATE_PROGRAMME);
            let last = drafts.partition_point(|d| {
                d.starts_at <= starts_at + SAME_EVENT && d.starts_at + MATCH_UNDER_WAY <= ends_at
            });
            if first >= last {
                continue;
            }
            let document = &documents[index];
            let text = |offset: u32, length: u32| {
                let start = offset as usize;
                std::str::from_utf8(&arena[start..start + length as usize]).unwrap_or_default()
            };
            found.clear();
            spellings.read(
                text(document.primary_off.get(), document.primary_len.get()),
                &mut found,
            );
            if document.secondary_off.get() != ABSENT_U32 {
                spellings.read(
                    text(document.secondary_off.get(), document.secondary_len.get()),
                    &mut found,
                );
            }
            if found.len() < 2 {
                continue;
            }
            let described = document.secondary_off.get() != ABSENT_U32 && {
                let mut found = Vec::new();
                let (offset, length) = (document.secondary_off.get(), document.secondary_len.get());
                spellings.read(text(offset, length), &mut found);
                (first..last).any(|event| spellings.matches(event, &found))
            };
            if described {
                descriptions.insert(index as u32);
            }
            for event in (first..last).filter(|&event| spellings.matches(event, &found)) {
                let title = fold(self.flat.matched_programme_title(index));
                if drafts[event].sides.is_none() {
                    // Elsewhere the same words can be about anything.
                    if !mentions(&title, &drafts[event].key) {
                        continue;
                    }
                    drafts[event].ends_at = drafts[event].ends_at.max(Some(ends_at));
                }
                shown.entry(index as u32).or_default().push(event);
                let description = self.flat.matched_programme_description(index);
                let description = fold(description.unwrap_or_default());
                if description == drafts[event].key {
                    descriptions.remove(&(index as u32));
                }
                if let Some(vote) = mentioned(&[&title, &description]) {
                    drafts[event].votes[vote] += 1;
                }
            }
        }

        for entry in self.flat.schedule_entries() {
            let programme = entry.matched_prog_index.get();
            let Some(events) = shown.get(&programme) else {
                continue;
            };
            let channel = entry.channel_index.get() as usize;
            for &event in events {
                let draft = &mut drafts[event];
                draft.carriers.insert(programme);
                let family = self.flat.channel_family_range(channel);
                if !draft.ways.iter().any(|way| family.contains(&way.channel)) {
                    // The sharpest picture that every device can play.
                    let quality = |&channel: &usize| {
                        self.quality(channel)
                            .filter(|quality| *quality != ChannelQuality::Uhd)
                    };
                    let channel = family.max_by_key(quality).unwrap_or(channel);
                    let name = self.flat.channel_name(channel);
                    draft.ways.push(Way {
                        channel,
                        label: split(name).map_or_else(|| name.to_owned(), |(_, base)| base),
                        title: String::new(),
                        listings: 0,
                        programme: Some(programme),
                    });
                }
                if descriptions.contains(&programme)
                    && let Some(rank) = reads(home, self.flat.channel_name(channel))
                    && draft.description.is_none_or(|(best, _)| rank < best)
                {
                    draft.description = Some((rank, programme));
                }
            }
        }
    }

    fn tell_sport(&self, draft: &mut Draft) {
        let labels = [draft.label.as_deref().map(fold), draft.cup.clone()];
        let labels = labels.into_iter().flatten();
        // The name of a club in our table is about no sport: "AFC Wimbledon", "Le Mans".
        let clubs = draft.sides.iter().flatten().flat_map(|side| &side.teams);
        let clubs: Vec<_> = clubs
            .flat_map(|team| &team.names)
            .map(|name| format!(" {} ", fold(name)))
            .collect();
        let without_clubs = |title: &str| {
            let title = format!(" {} ", fold(title));
            let left = clubs
                .iter()
                .fold(title, |left, club| left.replace(club, " "));
            left.trim().to_owned()
        };
        let names: Vec<_> = match &draft.sides {
            Some(sides) => {
                let unknown = sides.iter().filter(|side| side.teams.is_empty());
                unknown.map(|side| fold(&side.name)).collect()
            }
            None => vec![draft.key.clone()],
        };
        let sorted = |found: &HashSet<u32>| {
            let mut found: Vec<_> = found.iter().map(|&index| index as usize).collect();
            found.sort_unstable();
            found
        };
        let groups = sorted(&draft.groups).into_iter();
        let groups = groups.map(|group| fold(self.flat.group_name(group)));
        let mut said: Vec<_> = if draft.sides.is_some() {
            labels.chain(groups).chain(names).collect()
        } else {
            names.into_iter().chain(labels).chain(groups).collect()
        };
        let league = said.iter().find_map(|text| sport::league(text));
        let carriers = sorted(&draft.carriers).into_iter();
        let carriers: Vec<_> = carriers
            .map(|index| self.flat.matched_programme_title(index))
            .collect();
        // "Namur (k)" alone says little, and the guide has "Cyklecross: Namur (k)".
        let is_vague = draft.sides.is_none() && draft.race.is_none();
        if is_vague && !said.iter().any(|text| sport::mentioned(text).is_some()) {
            let says_more = |title: &&&str| {
                let title = fold(title);
                title.ends_with(&draft.key) && sport::mentioned(&title).is_some()
            };
            if let Some(title) = carriers.iter().find(says_more) {
                draft.title = (*title).to_owned();
            }
        }
        said.extend(carriers.iter().map(|title| without_clubs(title)));
        let sport = said.iter().find_map(|text| sport::mentioned(text));
        // Finnish floorball has a league of that name too.
        let is_match = sport == Some(Sport::IceHockey) && draft.sides.is_some();
        draft.league = league.filter(|_| is_match);
        draft.set_sport(sport);
    }

    /// Leaves out a regional version when the whole country gets the same Programme.
    fn drop_regions(&self, ways: &mut Vec<Way>) {
        let regional: Vec<_> = ways
            .iter()
            .map(|way| {
                let programme = way.programme? as usize;
                let title = self.flat.matched_programme_title(programme);
                let shown = (title, self.flat.matched_programme_starts_at(programme));
                Some((shown, Regional::of(&way.label)?))
            })
            .collect();
        let is_part = |way: &Option<(_, Regional)>| {
            way.as_ref().is_some_and(|(shown, part)| {
                let mut others = regional.iter().flatten();
                others.any(|(other, whole)| other == shown && part.is_part_of(whole))
            })
        };
        let parts: Vec<_> = regional.iter().map(is_part).collect();
        let mut parts = parts.into_iter();
        ways.retain(|_| parts.next() != Some(true));
    }

    fn quality(&self, channel: usize) -> Option<ChannelQuality> {
        decode_quality(self.flat.channels_hot()[channel].quality).flatten()
    }

    fn is_uhd(&self, channel: usize) -> bool {
        self.quality(channel) == Some(ChannelQuality::Uhd)
    }

    /// `twice` says that a team of this event also meets someone else that day, so
    /// a second squad plays one of the matches.
    fn finish(&self, mut draft: Draft, twice: bool, home: Option<&str>) -> SportsEvent {
        let teams = draft.teams();
        let shared = match teams {
            [Some(a), Some(b)] if a.league == b.league && !draft.is_ambiguous() => Some(a.league),
            _ => None,
        };
        let known = teams.iter().flatten().count();
        let voted = (0..COMPETITIONS.len())
            .rev()
            .max_by_key(|&index| draft.votes[index])
            // Handball and hockey have a Bundesliga too, and clubs with the same names.
            .filter(|&index| draft.votes[index] > 0)
            // What tells another squad apart holds for every club.
            .filter(|&index| known > 0 || index < OTHER_SQUADS && draft.sides.is_some())
            // "World Championship" is not the English league.
            .filter(|&index| {
                let name = COMPETITIONS[index].name;
                let mut teams = teams.iter().flatten();
                !teams::is_league(name)
                    || known == 2 && teams.all(|team| team.sport() == Sport::of_league(name))
            });
        let competition = match voted {
            _ if draft.race.is_some() => draft.race,
            Some(index) => Some(COMPETITIONS[index].name),
            // Two clubs of one league also meet in cups, such as those of their youth teams.
            None => shared.filter(|league| {
                let other_cup = draft.cup.as_ref().is_some_and(|cup| *cup != fold(league));
                !league.is_empty() && !twice && !other_cup
            }),
        }
        .or(draft.league);
        let of_teams = match teams {
            // One of them alone can share its name with a club in another sport.
            [Some(a), Some(b)] if !draft.is_ambiguous() => {
                a.sport().filter(|sport| b.sport() == Some(*sport))
            }
            _ => None,
        };
        let sport = draft.sport.or_else(|| match draft.race {
            Some(race) => Sport::from_name(race),
            None => of_teams.or_else(|| Sport::of_league(COMPETITIONS[voted?].name)),
        });
        let draw = COMPETITIONS
            .iter()
            .find(|known| Some(known.name) == competition)
            .map_or(0, |competition| competition.draw);
        let draw = draft.race.map_or(draw, |_| RACE_DRAW);
        let minutes = match teams[0] {
            Some(team) if team.sport() == Some(Sport::AmericanFootball) => 200,
            Some(team) if is_football(&team) => 115,
            Some(_) => 160,
            None => 120,
        };
        let listed = draft.groups.len() as u32;
        let carried = draft.carriers.len() as u32;
        self.drop_regions(&mut draft.ways);
        draft.ways.sort_by_key(|way| {
            let foreign = reads(home, &way.label).unwrap_or(u8::MAX);
            (way.listings == 0, foreign, Reverse(way.listings))
        });
        if draft.race.is_some() {
            // One service can show several parts of a championship at the same time.
            let mut listed: Vec<_> = draft.ways.iter_mut().collect();
            listed.retain(|way| way.listings > 0);
            let feeds: Vec<_> = listed
                .iter()
                .map(|way| (way.label.clone(), way.title.clone()))
                .collect();
            for way in listed {
                let mut others = feeds.iter().filter(|(label, _)| *label == way.label);
                if others.any(|(_, title)| *title != way.title) {
                    way.label = format!("{} · {}", way.title, way.label);
                }
            }
        }
        let mut labels = HashSet::new();
        draft
            .ways
            .retain(|way| labels.insert((way.label.clone(), self.is_uhd(way.channel))));
        draft.ways.truncate(MAX_PAGE_ITEMS);
        let channels: Vec<_> = draft.ways.iter().map(|way| way.channel).collect();
        let ways = self
            .project_channels_indices(&channels)
            .iter()
            .zip(draft.ways)
            .map(|(channel, way)| SportsWay {
                channel: channel.clone(),
                label: way.label,
                uhd: self.is_uhd(way.channel),
                dedicated: way.listings > 0,
            })
            .collect();
        SportsEvent {
            starts_at: draft.starts_at,
            ends_at: draft
                .ends_at
                .unwrap_or(draft.starts_at + TimeDelta::minutes(minutes)),
            sides: draft.sides.map(|[home, away]| {
                [(home, teams[0]), (away, teams[1])].map(|(side, team)| SportsSide {
                    name: side.name,
                    team,
                })
            }),
            title: draft.title,
            competition,
            label: draft.label,
            sport,
            other_squad: voted.map_or(twice, |index| index < OTHER_SQUADS),
            description: draft.description.and_then(|(_, programme)| {
                let text = self.flat.matched_programme_description(programme as usize);
                text.map(str::to_owned)
            }),
            ways,
            appeal: draft.appeal.unwrap_or(2 * listed + carried + draw),
        }
    }
}

/// How well a viewer from `home` follows what has this name, best first.
fn reads(home: Option<&str>, name: &str) -> Option<u8> {
    const SCANDINAVIA: &[&str] = &["SE", "NO", "DK"];
    const ENGLISH: &[&str] = &["UK", "US", "USA", "IE", "CA", "AU"];
    let Some(home) = home else {
        return Some(0);
    };
    let has = |countries: &[&str]| {
        let mut words = name.split(|character: char| !character.is_alphanumeric());
        words.any(|word| countries.contains(&word))
    };
    if has(&[home]) {
        Some(0)
    } else if SCANDINAVIA.contains(&home) && has(SCANDINAVIA) {
        Some(1)
    } else {
        has(ENGLISH).then_some(2)
    }
}

/// A football team plays once a day at most. American games run past midnight.
fn is_football(team: &&'static SportsTeam) -> bool {
    team.sport().is_none_or(|sport| sport == Sport::Football)
}
