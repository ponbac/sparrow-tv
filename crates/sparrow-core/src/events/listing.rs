//! Reads one Event Channel name. Only the three name shapes below are
//! listings; every other name, including headers and idle slots, is not.
//!
//! 1. Time-first: `HH:MM <body> D/M <TAG>`, where `<TAG>` is one token whose
//!    last two letters are a country code. The body ends with a service label
//!    that only the other listings of its Channel Group can separate.
//! 2. Status-first: `STATUS | A VS B | Sat 05 Dec 12:25 CET (SE) | …`.
//! 3. Slot-suffixed: `HH:MM <title> DD/MM - <slot label>`.
//!
//! A name that contains a URL-like value is never a listing, so no Event can
//! carry one.

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};

use super::zone::{Zone, nearest_instant};

/// Separators between two sides, strongest first. Only one kind is used per
/// name, and it must occur exactly once.
const SIDE_SEPARATORS: [&str; 4] = [" \u{2027} ", " vs ", " VS ", " at "];
const STATUSES: [&str; 3] = ["LIVE", "NEXT", "ENDED"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
/// Side names a status-first slot uses before its fixture is known.
const PLACEHOLDER_SIDES: [&str; 5] = ["unknown", "x", "tba", "tbd", "tbc"];
const QUALITY_PREFIXES: [&str; 5] = ["4K", "UHD", "FHD", "HD", "SD"];
/// A leap year, so 29 February is a date some year can have.
const ANY_LEAP_YEAR: i32 = 2000;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Shape {
    TimeFirst,
    StatusFirst,
    SlotSuffixed,
}

/// A listed wall-clock start without its year, which no shape states.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ListedTime {
    pub(super) zone: Zone,
    pub(super) day: u32,
    pub(super) month: u32,
    pub(super) time: NaiveTime,
}

impl ListedTime {
    fn new(zone: Zone, day: u32, month: u32, time: NaiveTime) -> Option<Self> {
        NaiveDate::from_ymd_opt(ANY_LEAP_YEAR, month, day)?;
        Some(Self {
            zone,
            day,
            month,
            time,
        })
    }

    /// The start instant in the year that puts it nearest `reference`.
    pub(super) fn resolve(self, reference: DateTime<Utc>) -> Option<DateTime<Utc>> {
        nearest_instant(self.zone, self.day, self.month, self.time, reference)
    }
}

/// One Event Channel name, read but not yet split from its service label.
#[derive(Debug)]
pub(super) struct Listing<'a> {
    pub(super) shape: Shape,
    pub(super) listed: ListedTime,
    /// The words between the time and the date for a time-first listing, the
    /// sides field of a status-first listing, or the title of a slot-suffixed
    /// one. A leading quality marker such as `4K:` is already removed.
    pub(super) body: &'a str,
    /// Where the home side ends and the away side starts in `body`, when the
    /// name states two sides.
    pub(super) sides: Option<(usize, usize)>,
}

impl<'a> Listing<'a> {
    /// Reads a Channel name. `group` is its Channel Group, whose trailing
    /// country code gives a slot-suffixed listing its zone.
    pub(super) fn parse(name: &'a str, group: &str) -> Option<Self> {
        let name = name.trim();
        if name.contains("://") {
            return None;
        }
        match name.as_bytes().first()? {
            b'0'..=b'9' => parse_time_first_or_slot(name, group),
            _ => parse_status_first(name),
        }
    }

    /// The home and away sides as written, without any `Label:` prefix on the
    /// home side. A time-first away side still ends with its service label.
    #[cfg(test)]
    fn split_sides(&self) -> Option<(&'a str, &'a str)> {
        let (home_end, away_start) = self.sides?;
        Some((
            strip_label_prefix(&self.body[..home_end]),
            &self.body[away_start..],
        ))
    }
}

fn parse_time_first_or_slot<'a>(name: &'a str, group: &str) -> Option<Listing<'a>> {
    let (time, rest) = split_clock(name)?;
    if let Some(listing) = parse_slot_suffixed(time, rest, group) {
        return Some(listing);
    }
    let (rest, tag) = rest.rsplit_once(' ')?;
    let zone = Zone::for_country(country_suffix(tag)?)?;
    let (body, date) = rest.rsplit_once(' ')?;
    let (day, month) = parse_day_month(date)?;
    Listing::with_body(
        Shape::TimeFirst,
        ListedTime::new(zone, day, month, time)?,
        body,
    )
}

/// `<title> DD/MM - <slot label>`. The shape has no tag, so its zone is the
/// country that ends its Channel Group name, or else the country that ends
/// the slot label's first word. A ` - ` inside the title is never read as two
/// sides.
fn parse_slot_suffixed<'a>(time: NaiveTime, rest: &'a str, group: &str) -> Option<Listing<'a>> {
    let (before_slot, slot) = rest.rsplit_once(" - ")?;
    let (title, date) = before_slot.rsplit_once(' ')?;
    let (day, month) = parse_day_month(date)?;
    let group_country = group
        .split_whitespace()
        .next_back()
        .filter(|token| token.len() == 2)
        .and_then(Zone::for_country);
    let slot_country = slot
        .split_whitespace()
        .next()
        .and_then(country_suffix)
        .and_then(Zone::for_country);
    let zone = group_country.or(slot_country)?;
    let title = strip_quality_prefix(title);
    (!title.is_empty()).then_some(Listing {
        shape: Shape::SlotSuffixed,
        listed: ListedTime::new(zone, day, month, time)?,
        body: title,
        sides: None,
    })
}

/// The status word is true only when the snapshot was taken, so it is read
/// to recognise the shape and then dropped.
fn parse_status_first(name: &str) -> Option<Listing<'_>> {
    let mut fields = name.split(" | ");
    let status = fields.next()?;
    if !STATUSES
        .iter()
        .any(|known| status.eq_ignore_ascii_case(known))
    {
        return None;
    }
    let body = fields.next()?.trim();
    let when = fields.next()?;
    let sides = find_sides(body, &[" VS ", " vs ", " Vs "])?;
    let (home, away) = (&body[..sides.0], &body[sides.1..]);
    if [home, away].iter().any(|side| {
        let side = side.trim();
        PLACEHOLDER_SIDES
            .iter()
            .any(|placeholder| side.eq_ignore_ascii_case(placeholder))
    }) {
        return None;
    }
    Some(Listing {
        shape: Shape::StatusFirst,
        listed: parse_stated_time(when)?,
        body,
        sides: Some(sides),
    })
}

/// `Sat 05 Dec 12:25 CET (SE)`: weekday, day, English month, time, zone
/// abbreviation and an optional country in parentheses. The weekday is not
/// checked; the year is inferred like every other listing's.
fn parse_stated_time(when: &str) -> Option<ListedTime> {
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
    let abbreviation = tokens.next();
    let country = tokens
        .next()
        .and_then(|token| token.strip_prefix('(')?.strip_suffix(')'));
    let zone = abbreviation
        .and_then(Zone::for_abbreviation)
        .or_else(|| country.and_then(Zone::for_country))?;
    ListedTime::new(zone, day, u32::try_from(month).ok()? + 1, time)
}

impl<'a> Listing<'a> {
    fn with_body(shape: Shape, listed: ListedTime, body: &'a str) -> Option<Self> {
        let body = strip_quality_prefix(body);
        if body.is_empty() {
            return None;
        }
        let sides = SIDE_SEPARATORS
            .iter()
            .find_map(|separator| find_sides(body, &[separator]));
        Some(Self {
            shape,
            listed,
            body,
            sides,
        })
    }
}

/// Finds the one occurrence of a separator with text on both sides.
fn find_sides(body: &str, separators: &[&str]) -> Option<(usize, usize)> {
    let mut found = separators
        .iter()
        .flat_map(|separator| {
            body.match_indices(separator)
                .map(move |(index, _)| (index, index + separator.len()))
        })
        .filter(|(home_end, away_start)| {
            !body[..*home_end].trim().is_empty() && !body[*away_start..].trim().is_empty()
        });
    let sides = found.next()?;
    found.next().is_none().then_some(sides)
}

/// Splits `HH:MM ` (or a bare `HH:MM`) off the front of a name.
fn split_clock(value: &str) -> Option<(NaiveTime, &str)> {
    let (clock, rest) = match value.split_once(' ') {
        Some((clock, rest)) => (clock, rest),
        None => (value, ""),
    };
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
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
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
pub(super) fn strip_label_prefix(home: &str) -> &str {
    match home.rsplit_once(": ") {
        Some((_, side)) if !side.trim().is_empty() => side.trim(),
        _ => home.trim(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::{Listing, Shape};

    const GROUP: &str = "Streaming XYZ SE";

    fn reference() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-05T08:00:00Z")
            .expect("fixture instant")
            .with_timezone(&Utc)
    }

    /// Shape, resolved start, body and sides of one parsed listing.
    type Read = (Shape, String, String, Option<(String, String)>);

    fn read_in(name: &str, group: &str) -> Option<Read> {
        Listing::parse(name, group).map(|listing| {
            (
                listing.shape,
                listing
                    .listed
                    .resolve(reference())
                    .expect("a fixture date resolves")
                    .to_rfc3339(),
                listing.body.to_owned(),
                listing
                    .split_sides()
                    .map(|(home, away)| (home.to_owned(), away.to_owned())),
            )
        })
    }

    fn read(name: &str) -> Option<Read> {
        read_in(name, GROUP)
    }

    fn sides(home: &str, away: &str) -> Option<(String, String)> {
        Some((home.to_owned(), away.to_owned()))
    }

    #[test]
    fn time_first_names_state_a_time_a_body_a_date_and_a_country() {
        assert_eq!(
            read("20:40 Bayside FC \u{2027} Le Moulin Nordstream SE 5/12 XYZSE "),
            Some((
                Shape::TimeFirst,
                "2026-12-05T19:40:00+00:00".to_owned(),
                "Bayside FC \u{2027} Le Moulin Nordstream SE".to_owned(),
                sides("Bayside FC", "Le Moulin Nordstream SE"),
            ))
        );
        assert_eq!(
            read("20:55 4K: Brookford \u{2027} Mill City Picks 5/12 XYZSE").map(|r| r.2),
            Some("Brookford \u{2027} Mill City Picks".to_owned())
        );
        assert_eq!(
            read("14:30 Hockeydag: Norråsen AIK \u{2027} Söderhamn HC Kanal 4 Play 5/12 XYZSE")
                .and_then(|r| r.3),
            sides("Norråsen AIK", "Söderhamn HC Kanal 4 Play")
        );
        assert_eq!(
            read("01:00 Prairie St. at Hilltop Hall Grand East Basketball MEGA 5/12 XYZFI")
                .map(|r| (r.1, r.3)),
            Some((
                "2026-12-04T23:00:00+00:00".to_owned(),
                sides("Prairie St.", "Hilltop Hall Grand East Basketball MEGA")
            ))
        );
        assert_eq!(
            read("09:00 Tokyo Nordstream SE 5/12 XYZSE").and_then(|r| r.3),
            None
        );
    }

    #[test]
    fn status_first_names_state_their_zone() {
        assert_eq!(
            read(
                "ENDED | NORDLIGA IF VS SÖDRA HC | Sat 05 Dec 12:25 CET (SE) | 8K EXCLUSIVE | SE: XYZ HOCKEY PPV 61"
            ),
            Some((
                Shape::StatusFirst,
                "2026-12-05T11:25:00+00:00".to_owned(),
                "NORDLIGA IF VS SÖDRA HC".to_owned(),
                sides("NORDLIGA IF", "SÖDRA HC"),
            ))
        );
        assert_eq!(
            read(
                "LIVE | UNKNOWN VS X | Sat 05 Dec 08:25 CET (SE) | 8K EXCLUSIVE | SE: XYZ HOCKEY PPV 2"
            ),
            None
        );
    }

    #[test]
    fn slot_suffixed_names_take_their_zone_from_the_channel_group() {
        assert_eq!(
            read_in(
                "08:55 NM styrkeløft 2026 - Lag 05/12 - SDNO 1",
                "Sportdirekte XYZ FI"
            ),
            Some((
                Shape::SlotSuffixed,
                "2026-12-05T06:55:00+00:00".to_owned(),
                "NM styrkeløft 2026 - Lag".to_owned(),
                None,
            ))
        );
        assert_eq!(
            read_in("08:55 Cup 05/12 - SDNO 1", "Sportdirekte").map(|r| r.1),
            Some("2026-12-05T07:55:00+00:00".to_owned())
        );
        assert_eq!(read_in("08:55 Cup 05/12 - Slot 1", "Sportdirekte"), None);
    }

    #[test]
    fn headers_idle_slots_and_linear_channels_are_not_listings() {
        for name in [
            "\u{2027} Update your playlist frequently \u{2027}",
            "↓ 5/12 Nordstream SE XYZ",
            "↓ 5/12 00:00 Streaming Sverige XYZ",
            "XYZ HOCKEY LIVE",
            "SE: FLOORBALL LIVE PPV 8",
            "Sportdirekte NO 46",
            "LIVE EVENT 01",
            "Fjord+ 4 SE (Live Events Only)",
            "LEAGUE | 10",
            "Nordsport 1 FHD SE",
            "Kanal Ett FHD (B)",
            "24/7 Classics",
            "08:45 Morgonklubben -",
            "25:00 Late Show Nordstream SE 5/12 XYZSE",
            "20:00 Match 31/2 XYZSE",
            "20:00 Match Nordstream 5/12 XYZUS",
            "20:00 5/12 XYZSE",
            "20:00 Home \u{2027} https://media.example/away Nordstream SE 5/12 XYZSE",
        ] {
            assert_eq!(read(name), None, "{name}");
        }
    }
}
