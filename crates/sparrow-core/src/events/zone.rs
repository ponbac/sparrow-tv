//! The few civil time zones an Event Channel name can imply, with the EU
//! daylight-saving rule computed exactly instead of read from a tz database.
//!
//! Since 1996 the EU, and the other European countries listed below, switch at
//! 01:00 UTC on the last Sunday of March and back at 01:00 UTC on the last
//! Sunday of October. That is the whole rule this module implements.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};

/// How a listed wall-clock time maps to UTC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Zone {
    /// A European civil zone: a standard offset in hours, with summer time
    /// one hour ahead of it under the EU rule.
    Civil { standard_hours: i8 },
    /// UTC itself, stated as `UTC` or `GMT`.
    Utc,
}

impl Zone {
    const WESTERN_EUROPEAN: Self = Self::Civil { standard_hours: 0 };
    const CENTRAL_EUROPEAN: Self = Self::Civil { standard_hours: 1 };
    const EASTERN_EUROPEAN: Self = Self::Civil { standard_hours: 2 };

    /// The zone of a listing tagged with a two-letter country code.
    ///
    /// This is an allowlist of countries whose whole European territory keeps
    /// one civil zone under the EU rule. Any other code, including those of
    /// countries split across zones such as Spain and Portugal, names no zone,
    /// and the listing is not an Event.
    pub(super) fn for_country(code: &str) -> Option<Self> {
        match code {
            "SE" | "NO" | "DK" | "DE" | "AT" | "CH" | "IT" | "NL" | "BE" | "PL" | "FR" => {
                Some(Self::CENTRAL_EUROPEAN)
            }
            "FI" | "EE" | "LV" | "LT" | "GR" | "RO" | "BG" => Some(Self::EASTERN_EUROPEAN),
            "UK" | "GB" | "IE" => Some(Self::WESTERN_EUROPEAN),
            _ => None,
        }
    }

    /// The zone a listing names by abbreviation.
    ///
    /// A European abbreviation names its civil zone, and the date decides
    /// whether summer time applies: providers write `CET` all year for local
    /// time. `UTC` and `GMT` are taken literally.
    ///
    /// This civil-zone reading is provisional: it has been checked against
    /// winter listings only. Check it against summer listings before relying
    /// on it, and change it here if they write `CET` for a fixed UTC+1.
    pub(super) fn for_abbreviation(abbreviation: &str) -> Option<Self> {
        match abbreviation {
            "UTC" | "GMT" => Some(Self::Utc),
            "WET" | "WEST" | "BST" => Some(Self::WESTERN_EUROPEAN),
            "CET" | "CEST" => Some(Self::CENTRAL_EUROPEAN),
            "EET" | "EEST" => Some(Self::EASTERN_EUROPEAN),
            _ => None,
        }
    }

    /// Converts a local wall-clock time to UTC.
    ///
    /// In the autumn hour that occurs twice the earlier (summer time) instant
    /// wins. A time inside the spring gap does not exist; it is read with the
    /// standard offset, which lands one hour later on the wall clock.
    pub(super) fn to_utc(self, local: NaiveDateTime) -> DateTime<Utc> {
        let standard_hours = match self {
            Self::Utc => return local.and_utc(),
            Self::Civil { standard_hours } => standard_hours,
        };
        let (summer_starts, summer_ends) = eu_summer_time(local.year());
        let as_summer = shift(local, standard_hours + 1);
        if (summer_starts..summer_ends).contains(&as_summer) {
            return as_summer;
        }
        shift(local, standard_hours)
    }
}

/// Picks the year that puts a day and month nearest `reference`, then
/// converts the local time to UTC. Listings name no year: a listing for
/// 1 January in a 31 December snapshot is next year's, and one for 29 February
/// is in the nearest leap year. A day no year has is `None`.
pub(super) fn nearest_instant(
    zone: Zone,
    day: u32,
    month: u32,
    time: NaiveTime,
    reference: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let year = reference.year();
    (year - 4..=year + 4)
        .filter_map(|year| NaiveDate::from_ymd_opt(year, month, day))
        .map(|date| zone.to_utc(date.and_time(time)))
        .min_by_key(|instant| (*instant - reference).abs())
}

fn shift(local: NaiveDateTime, hours: i8) -> DateTime<Utc> {
    (local - TimeDelta::hours(i64::from(hours))).and_utc()
}

/// The UTC interval of EU summer time in one year.
fn eu_summer_time(year: i32) -> (DateTime<Utc>, DateTime<Utc>) {
    let switch = |month| {
        last_sunday(year, month)
            .and_hms_opt(1, 0, 0)
            .expect("01:00 is a valid time")
            .and_utc()
    };
    (switch(3), switch(10))
}

fn last_sunday(year: i32, month: u32) -> NaiveDate {
    let last_day = NaiveDate::from_ymd_opt(year, month + 1, 1)
        .expect("March and October are followed by a valid month")
        - Duration::days(1);
    last_day - Duration::days(i64::from(last_day.weekday().num_days_from_sunday()))
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, NaiveDateTime, Utc};

    use super::Zone;

    fn local(value: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M").expect("fixture local time")
    }

    fn utc(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .expect("fixture instant")
            .with_timezone(&Utc)
    }

    #[test]
    fn central_european_time_switches_on_the_last_sundays_of_march_and_october() {
        let cet = Zone::for_country("SE").expect("Sweden has a zone");
        // 2026: summer time from 29 March to 25 October.
        for (wall, expected) in [
            ("2026-03-29 01:59", "2026-03-29T00:59:00Z"),
            ("2026-03-29 02:30", "2026-03-29T01:30:00Z"),
            ("2026-03-29 03:00", "2026-03-29T01:00:00Z"),
            ("2026-10-25 02:30", "2026-10-25T00:30:00Z"),
            ("2026-10-25 03:00", "2026-10-25T02:00:00Z"),
            ("2026-07-01 12:00", "2026-07-01T10:00:00Z"),
            ("2026-12-05 20:40", "2026-12-05T19:40:00Z"),
        ] {
            assert_eq!(cet.to_utc(local(wall)), utc(expected), "{wall}");
        }
    }

    #[test]
    fn eastern_european_time_switches_at_the_same_instants() {
        let eet = Zone::for_country("FI").expect("Finland has a zone");
        assert_eq!(
            eet.to_utc(local("2027-03-28 03:59")),
            utc("2027-03-28T01:59:00Z")
        );
        assert_eq!(
            eet.to_utc(local("2027-03-28 04:00")),
            utc("2027-03-28T01:00:00Z")
        );
        assert_eq!(
            eet.to_utc(local("2027-10-31 03:30")),
            utc("2027-10-31T00:30:00Z")
        );
        assert_eq!(
            eet.to_utc(local("2027-10-31 04:00")),
            utc("2027-10-31T02:00:00Z")
        );
    }
}
