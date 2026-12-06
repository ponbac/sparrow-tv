//! Reads one Event Channel name. Only the three name shapes below are
//! listings; every other name, including headers and idle slots, is not.
//!
//! 1. Time-first: `HH:MM <body> D/M <TAG>`, where `<TAG>` is one token whose
//!    last two letters are a country code. The body ends with a service label
//!    that only the other listings of its Channel Group can separate.
//! 2. Status-first: `STATUS | A VS B | Sat 05 Dec 12:25 CET (SE) | …`.
//! 3. Slot-suffixed: `HH:MM <title> DD/MM - <slot label>`, in a Channel Group
//!    whose name ends with a country code.
//!
//! Names arrive as the M3U parser catalogues them, with runs of whitespace
//! collapsed. A name that contains a URL-like value is never a listing, so no
//! Event can carry one. Neither is a name whose sides are placeholders, or whose date no
//! year has.

use chrono::{DateTime, NaiveTime, Utc};

use super::zone::{Zone, nearest_instant};

/// The separators that may split a name into two sides, by kind, strongest
/// kind first. The strongest kind a name contains decides, and it must occur
/// exactly once; otherwise the name states no sides.
const TIME_FIRST_SEPARATORS: [&[&str]; 3] = [&[" \u{2027} "], VERSUS, &[" at "]];
/// A slot title uses ` - ` inside its own words, so only explicit separators
/// split it.
const SLOT_SEPARATORS: [&[&str]; 2] = [&[" \u{2027} "], VERSUS];
const VERSUS: &[&str] = &[" VS ", " vs ", " Vs "];
const STATUSES: [&str; 3] = ["LIVE", "NEXT", "ENDED"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
/// First words of the sides a provider lists before the contestants are
/// known.
const PLACEHOLDER_WORDS: [&str; 5] = ["unknown", "x", "tba", "tbd", "tbc"];
const QUALITY_PREFIXES: [&str; 5] = ["4K", "UHD", "FHD", "HD", "SD"];

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Shape {
    TimeFirst,
    StatusFirst,
    SlotSuffixed,
}

/// One Event Channel name, read but not yet split from its service label.
#[derive(Debug)]
pub(super) struct Listing<'a> {
    pub(super) shape: Shape,
    pub(super) starts_at: DateTime<Utc>,
    /// The words between the time and the date for a time-first listing, the
    /// sides field of a status-first listing, or the title of a slot-suffixed
    /// one, without a leading quality marker such as `4K:`. A time-first body
    /// still ends with its service label.
    pub(super) body: &'a str,
    /// The home side without a programme label such as `Hockeydag:`, and the
    /// away side, which ends the body.
    pub(super) sides: Option<(&'a str, &'a str)>,
}

impl<'a> Listing<'a> {
    /// Reads a Channel name. `group` is its Channel Group, whose trailing
    /// country code gives a slot-suffixed listing its zone. A listing takes
    /// the year that puts its day nearest `acquired_at`.
    pub(super) fn parse(name: &'a str, group: &str, acquired_at: DateTime<Utc>) -> Option<Self> {
        let name = name.trim();
        if name.contains("://") {
            return None;
        }
        if name.starts_with(|first: char| first.is_ascii_digit()) {
            let (time, rest) = split_clock(name)?;
            parse_slot_suffixed(time, rest, group, acquired_at)
                .or_else(|| parse_time_first(time, rest, acquired_at))
        } else {
            parse_status_first(name, acquired_at)
        }
    }

    fn new(
        shape: Shape,
        starts_at: DateTime<Utc>,
        body: &'a str,
        separators: &[&[&str]],
    ) -> Option<Self> {
        let body = strip_quality_prefix(body);
        if body.is_empty() {
            return None;
        }
        let sides = find_sides(body, separators);
        if sides.is_some_and(|(home, away)| is_placeholder(home) || is_placeholder(away)) {
            return None;
        }
        Some(Self {
            shape,
            starts_at,
            body,
            sides,
        })
    }
}

fn parse_time_first<'a>(
    time: NaiveTime,
    rest: &'a str,
    acquired_at: DateTime<Utc>,
) -> Option<Listing<'a>> {
    let (rest, tag) = rest.rsplit_once(' ')?;
    let zone = Zone::for_country(country_suffix(tag)?)?;
    let (body, date) = rest.rsplit_once(' ')?;
    let (day, month) = parse_day_month(date)?;
    Listing::new(
        Shape::TimeFirst,
        nearest_instant(zone, day, month, time, acquired_at)?,
        body,
        &TIME_FIRST_SEPARATORS,
    )
}

/// `<title> DD/MM - <slot label>`. The shape has no tag, so its zone is the
/// country code that ends its Channel Group's name; without one it is not a
/// listing. The slot label is never read for a zone.
fn parse_slot_suffixed<'a>(
    time: NaiveTime,
    rest: &'a str,
    group: &str,
    acquired_at: DateTime<Utc>,
) -> Option<Listing<'a>> {
    let (before_slot, _slot) = rest.rsplit_once(" - ")?;
    let (title, date) = before_slot.rsplit_once(' ')?;
    let (day, month) = parse_day_month(date)?;
    let zone = group
        .split_whitespace()
        .next_back()
        .filter(|token| token.len() == 2)
        .and_then(Zone::for_country)?;
    Listing::new(
        Shape::SlotSuffixed,
        nearest_instant(zone, day, month, time, acquired_at)?,
        title,
        &SLOT_SEPARATORS,
    )
}

/// The status word is true only when the snapshot was taken, so it is read
/// to recognise the shape and then dropped. The shape always states sides.
fn parse_status_first(name: &str, acquired_at: DateTime<Utc>) -> Option<Listing<'_>> {
    let mut fields = name.split(" | ");
    let status = fields.next()?;
    if !STATUSES
        .iter()
        .any(|known| status.eq_ignore_ascii_case(known))
    {
        return None;
    }
    let body = fields.next()?;
    let starts_at = parse_stated_time(fields.next()?, acquired_at)?;
    Listing::new(Shape::StatusFirst, starts_at, body, &[VERSUS])
        .filter(|listing| listing.sides.is_some())
}

/// `Sat 05 Dec 12:25 CET (SE)`: weekday, day, English month, time, then
/// either a zone abbreviation or a country in parentheses. A stated
/// abbreviation is read as one, and an unknown one names no zone; a country
/// after it is not consulted. The weekday is not checked.
fn parse_stated_time(when: &str, acquired_at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let mut tokens = when.split_whitespace();
    let _weekday = tokens.next()?;
    let day = parse_digits(tokens.next()?)?;
    let month_token = tokens.next()?;
    let month = MONTHS
        .iter()
        .position(|month| month_token.eq_ignore_ascii_case(month))?;
    let (time, after_clock) = split_clock(tokens.next()?)?;
    if !after_clock.is_empty() {
        return None;
    }
    let zone_token = tokens.next()?;
    let zone = match zone_token
        .strip_prefix('(')
        .and_then(|token| token.strip_suffix(')'))
    {
        Some(country) => Zone::for_country(country)?,
        None => Zone::for_abbreviation(zone_token)?,
    };
    nearest_instant(zone, day, u32::try_from(month).ok()? + 1, time, acquired_at)
}

/// Finds the home and away sides around the one separator of the strongest
/// kind the body contains.
fn find_sides<'a>(body: &'a str, separators: &[&[&str]]) -> Option<(&'a str, &'a str)> {
    for kind in separators {
        let mut found = kind.iter().flat_map(|separator| {
            body.match_indices(separator)
                .map(move |(index, _)| (index, index + separator.len()))
        });
        let Some((home_end, away_start)) = found.next() else {
            continue;
        };
        if found.next().is_some() {
            return None;
        }
        let home = strip_label_prefix(&body[..home_end]);
        let away = body[away_start..].trim();
        return (!home.is_empty() && !away.is_empty()).then_some((home, away));
    }
    None
}

fn is_placeholder(side: &str) -> bool {
    side.split_whitespace().next().is_some_and(|first| {
        PLACEHOLDER_WORDS
            .iter()
            .any(|placeholder| first.eq_ignore_ascii_case(placeholder))
    })
}

/// Splits `HH:MM ` (or a bare `HH:MM`) off the front of a name.
fn split_clock(value: &str) -> Option<(NaiveTime, &str)> {
    let (clock, rest) = value.split_once(' ').unwrap_or((value, ""));
    let (hour, minute) = clock.split_once(':')?;
    if !(1..=2).contains(&hour.len()) || minute.len() != 2 {
        return None;
    }
    let hour = parse_digits(hour)?;
    let minute = parse_digits(minute)?;
    Some((NaiveTime::from_hms_opt(hour, minute, 0)?, rest))
}

/// `D/M` or `DD/MM`.
fn parse_day_month(value: &str) -> Option<(u32, u32)> {
    let (day, month) = value.split_once('/')?;
    if !(1..=2).contains(&day.len()) || !(1..=2).contains(&month.len()) {
        return None;
    }
    Some((parse_digits(day)?, parse_digits(month)?))
}

fn parse_digits(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// The last two letters of a tag such as `XYZSE`, when they are uppercase ASCII.
fn country_suffix(tag: &str) -> Option<&str> {
    let suffix = tag.get(tag.len().checked_sub(2)?..)?;
    suffix
        .bytes()
        .all(|byte| byte.is_ascii_uppercase())
        .then_some(suffix)
}

/// Removes a leading picture-quality marker such as `4K:`. The listing is the
/// same Event as its plain copy.
fn strip_quality_prefix(body: &str) -> &str {
    let body = body.trim();
    QUALITY_PREFIXES
        .iter()
        .find_map(|quality| {
            let rest = body.get(quality.len()..)?;
            (body[..quality.len()].eq_ignore_ascii_case(quality))
                .then(|| rest.strip_prefix(':'))
                .flatten()
        })
        .map_or(body, str::trim_start)
}

/// Removes a programme label such as `Hockeydag:` from a home side.
fn strip_label_prefix(home: &str) -> &str {
    match home.rsplit_once(": ") {
        Some((_, side)) if !side.trim().is_empty() => side.trim(),
        _ => home.trim(),
    }
}
