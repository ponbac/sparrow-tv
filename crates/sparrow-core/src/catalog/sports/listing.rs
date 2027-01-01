//! Reads one Channel name such as "20:55 Barcelona ‧ Real Sociedad Arena SE 19/12".

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, TimeZone, Timelike, Utc};

use crate::domain::SportsTeam;

use super::{
    age_group, races, teams,
    text::{fold, is_generic, mentions, significant},
};

const VERSUS: [&str; 6] = [" ‧ ", " – ", " - ", " vs ", " vs. ", " v "];
/// How many words at the end of a name can belong to the service.
const MAX_SERVICE_WORDS: usize = 4;

/// The Channel Group that a listing is in, which names its service.
pub(super) struct Service {
    name: String,
    folded: String,
    pub country: Option<String>,
}

impl Service {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            folded: fold(name),
            country: country(name).map(str::to_owned),
        }
    }

    /// Whether the last word of a listing belongs to the service and not to
    /// what it shows.
    fn owns(&self, word: &str) -> bool {
        let folded = fold(word);
        if is_generic(&folded) {
            return false;
        }
        is_country(word)
            || folded == "play"
            // Such as the initials of a newspaper.
            || word.len() > 2 && word.ends_with("TV") && word == word.to_uppercase()
            || (folded.len() >= 3 && self.folded.contains(&folded))
            || self.folded.split(' ').any(|name| {
                folded == name
                    || name.len() >= 2 && folded.starts_with(name) && folded.len() <= name.len() + 2
            })
    }

    fn label(&self, words: &[&str]) -> String {
        let mut label = words.join(" ");
        if label.is_empty() {
            return self.name.clone();
        }
        if let Some(country) = &self.country
            && !words.contains(&country.as_str())
        {
            label.push(' ');
            label.push_str(country);
        }
        label
    }
}

/// The country code that ends the name of a Channel or a Channel Group.
pub(super) fn country(name: &str) -> Option<&str> {
    let last = name.split_whitespace().last()?;
    is_country(last).then_some(last)
}

/// The country code anywhere in a name: "SE" in "Arena SE (ENG)" and "DE" in "DE: Arena HD".
pub(super) fn country_in(name: &str) -> Option<&str> {
    let mut words = name.split(|character: char| !character.is_alphanumeric());
    words.rfind(|word| is_country(word) && !["SD", "HD", "TV"].contains(word))
}

fn is_country(word: &str) -> bool {
    word.len() == 2 && word.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// "(ENG)", which tells apart two broadcasts of one event.
fn is_language(word: &str) -> bool {
    let code = word
        .strip_prefix('(')
        .and_then(|word| word.strip_suffix(')'));
    code.is_some_and(|code| code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_uppercase()))
}

#[derive(Clone)]
pub(super) struct Side {
    pub name: String,
    pub words: Vec<String>,
    pub teams: Vec<&'static SportsTeam>,
}

impl Side {
    pub fn new(name: &str) -> Self {
        let name = name.trim();
        Self {
            words: significant(&fold(name))
                .into_iter()
                .map(str::to_owned)
                .collect(),
            teams: teams::named(name),
            name: name.to_owned(),
        }
    }

    /// Two services mean the same side, however each of them spells it.
    pub fn is(&self, other: &Self) -> bool {
        if !self.teams.is_empty() && !other.teams.is_empty() {
            return self.teams.iter().any(|team| other.teams.contains(team));
        }
        let alike = |a: &String, b: &String| {
            a == b
                || a.len() >= 4 && b.starts_with(a.as_str())
                || b.len() >= 4 && a.starts_with(b.as_str())
        };
        // One can leave words out, but "Arsenal Women" are not "Everton Women".
        let within = |a: &Self, b: &Self| {
            let mut words = a.words.iter();
            words.all(|word| b.words.iter().any(|other| alike(word, other)))
        };
        within(self, other) || within(other, self)
    }
}

pub(super) struct Listing {
    pub starts_at: DateTime<Utc>,
    pub title: String,
    /// The folded title.
    pub key: String,
    pub sides: Option<[Side; 2]>,
    /// The sport, for a race.
    pub race: Option<&'static str>,
    /// What stood before the match, such as "NHL".
    pub label: Option<String>,
    /// What stood in brackets before it, folded, such as "u16 harbour cup".
    pub cup: Option<String>,
    /// The age group in the cup, such as "u16".
    pub age_group: Option<String>,
    pub service: String,
}

impl Listing {
    /// All that it says, folded.
    pub fn said(&self) -> String {
        let around = [self.cup.as_deref(), self.label.as_deref()];
        let said = around.into_iter().flatten().chain([self.title.as_str()]);
        fold(&said.collect::<Vec<_>>().join(" "))
    }
}

/// An event that only the Programme Guide has, without its sides.
pub(super) fn in_guide(title: &str, starts_at: DateTime<Utc>) -> Listing {
    Listing {
        starts_at: kick_off(starts_at),
        title: title.to_owned(),
        key: fold(title),
        sides: None,
        race: None,
        label: None,
        cup: None,
        age_group: None,
        service: String::new(),
    }
}

/// `now` picks the year, which no listing states, and the time zone of the clock.
pub(super) fn parse<Tz: TimeZone>(
    name: &str,
    service: &Service,
    now: &DateTime<Tz>,
) -> Option<Listing> {
    let mut words = name.split_whitespace();
    let (hour, minute) = clock(words.next()?)?;
    let words: Vec<_> = words.collect();
    // The title comes first, and can have "1/2" in it.
    let dated = words.iter().rposition(|word| date(word).is_some())?;
    let (day, month) = date(words[dated])?;
    let words = match &words[..dated] {
        [words @ .., "-"] => words,
        words => words,
    };
    let mut end = words.len();
    while end > 1 && words.len() - end < MAX_SERVICE_WORDS && service.owns(words[end - 1]) {
        end -= 1;
    }
    let shown = words.get(..end).filter(|shown| !shown.is_empty())?;
    let (shown, commentary) = match shown {
        [shown @ .., last] if !shown.is_empty() && is_language(last) => (shown, Some(*last)),
        shown => (shown, None),
    };
    let starts_at = (-1..=1)
        .filter_map(|years| {
            NaiveDate::from_ymd_opt(now.year() + years, month, day)?
                .and_hms_opt(hour, minute, 0)?
                .and_local_timezone(now.timezone())
                .earliest()
        })
        .map(|at| at.to_utc())
        .min_by_key(|at| (*at - now.to_utc()).abs())?;

    let mut title = shown.join(" ");
    if let Some(rest) = title.strip_prefix("4K:") {
        title = rest.trim().to_owned();
    }
    let mut cup = None;
    if let Some((name, rest)) = title.strip_prefix('[').and_then(|t| t.split_once(']')) {
        cup = Some(fold(name));
        title = rest.trim().to_owned();
    }
    // "Diamond League - Stockholm" has no two sides.
    let race = races::sport(&fold(&title));
    let versus = |title: &str| versus(title).filter(|_| race.is_none());
    // "NHL: Oilers ‧ Kings". A colon in any other title belongs to it.
    let labelled = title
        .split_once(": ")
        .filter(|(_, rest)| versus(rest).is_some())
        .map(|(label, rest)| (label.to_owned(), rest.to_owned()));
    let label = labelled.map(|(label, rest)| {
        title = rest;
        label
    });
    let mut sides = versus(&title);
    if let Some([_, away]) = &mut sides
        && let Some(shorter) = without_league(away)
    {
        title.truncate(title.len() - (away.name.len() - shorter.name.len()));
        *away = shorter;
    }
    if let (Some(label), Some(sides)) = (&label, &mut sides) {
        // "NHL" tells which of the teams from Boston this is.
        let label = fold(label);
        for side in sides {
            let in_league = |team: &&SportsTeam| fold(team.league) == label;
            if side.teams.iter().copied().any(|team| in_league(&team)) {
                side.teams.retain(|team| in_league(team));
            }
        }
    }
    if let Some(first) = title.chars().next().filter(|first| first.is_lowercase()) {
        title.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    let mut service = service.label(&words[end..]);
    if let Some(language) = commentary {
        service = format!("{service} {language}");
    }
    let key = fold(&title);
    Some(Listing {
        starts_at: kick_off(starts_at),
        race,
        key,
        title,
        sides,
        label,
        age_group: cup.as_deref().and_then(age_group).map(str::to_owned),
        cup,
        service,
    })
}

fn clock(word: &str) -> Option<(u32, u32)> {
    let (hour, minute) = word.split_once(':')?;
    let number = |part: &str| (part.len() == 2).then(|| part.parse().ok()).flatten();
    Some((number(hour)?, number(minute)?))
}

/// The day and the month of "31/12" or "1/1".
fn date(word: &str) -> Option<(u32, u32)> {
    let (day, month) = word.split_once('/')?;
    let number = |part: &str, most: u32| {
        let digits = part.len() <= 2 && part.bytes().all(|byte| byte.is_ascii_digit());
        let number = digits.then(|| part.parse().ok()).flatten()?;
        (1..=most).contains(&number).then_some(number)
    };
    Some((number(day, 31)?, number(month, 12)?))
}

fn versus(title: &str) -> Option<[Side; 2]> {
    let split = |separator: &str| {
        let (home, away) = title.split_once(separator)?;
        (!away.contains(separator)).then(|| [Side::new(home), Side::new(away)])
    };
    if let Some(sides) = VERSUS.iter().find_map(|separator| split(separator)) {
        return Some(sides);
    }
    // Clubs have hyphens too, so a bare one only counts between known teams.
    split("-").filter(|sides| sides.iter().all(|side| !side.teams.is_empty()))
}

/// "Houston Rockets NBA Regular Season" is a team and its league.
fn without_league(side: &Side) -> Option<Side> {
    if !side.teams.is_empty() {
        return None;
    }
    side.name.rmatch_indices(' ').find_map(|(end, _)| {
        let shorter = Side::new(&side.name[..end]);
        let rest = fold(&side.name[end..]);
        let mut teams = shorter.teams.iter();
        teams
            .any(|team| !team.league.is_empty() && mentions(&rest, &fold(team.league)))
            .then_some(shorter)
    })
}

/// Services list when their broadcast starts, a few minutes before the match.
fn kick_off(listed: DateTime<Utc>) -> DateTime<Utc> {
    let minute = i64::from(listed.minute());
    let to_half_hour = (30 - minute % 30) % 30;
    let to_quarter = (15 - minute % 15) % 15;
    let wait = if to_half_hour <= 10 {
        to_half_hour
    } else if to_quarter <= 5 {
        to_quarter
    } else {
        0
    };
    listed + TimeDelta::minutes(wait)
}
