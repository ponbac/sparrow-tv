//! A viewing the owner's other devices sent to the Hub, as this device
//! receives it.

use std::fmt::{self, Debug, Formatter};

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Number;

use super::{
    CHANNEL_NAME_BYTES, GROUP_BYTES, LABEL_BYTES, SIDE_BYTES, Screened, TITLE_BYTES, UtcStamp,
    lowercase_uuid, outbound,
};

/// A viewing one of the owner's other devices recorded and sent to the
/// Hub, as this device received it on a page of the Hub's Watch History.
/// Only parsing a page, or reading back what this device kept of one,
/// makes one: every text in it was within the Hub's limits as received
/// and passed the outbound screen unchanged, so it holds nothing the
/// device would refuse to send. Its id is the Hub's, by which the device
/// keeps each once. `Debug` shows its shape, never its id or text.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedViewing {
    id: String,
    #[serde(serialize_with = "stamp")]
    started_at: DateTime<Utc>,
    #[serde(serialize_with = "stamp")]
    ended_at: DateTime<Utc>,
    watched_seconds: u32,
    channel_name: Screened,
    group: Screened,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<ReceivedSubject>,
}

/// The Event a received viewing watched. Each side is kept on its own, as
/// the Hub takes them: a sender other than Sparrow may send one alone.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedSubject {
    title: Screened,
    #[serde(skip_serializing_if = "Option::is_none")]
    home: Option<Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    away: Option<Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<Screened>,
    #[serde(
        serialize_with = "maybe_stamp",
        skip_serializing_if = "Option::is_none"
    )]
    starts_at: Option<DateTime<Utc>>,
}

/// One record as the Hub's schema reads it (`hub/src/history.ts`): a field
/// it does not name, such as `subject.sport` or one a later Hub adds, is
/// passed over, never refused.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    id: String,
    #[serde(default)]
    device_id: Option<String>,
    started_at: String,
    ended_at: String,
    watched_seconds: Number,
    channel_name: String,
    group: String,
    #[serde(default)]
    subject: Option<WireSubject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSubject {
    title: String,
    #[serde(default)]
    home: Option<String>,
    #[serde(default)]
    away: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    starts_at: Option<String>,
}

/// JavaScript's `Number.MAX_SAFE_INTEGER`, the most `watchedSeconds` the
/// Hub takes, and the highest revision of a Follow.
pub(super) const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

impl ReceivedViewing {
    /// One record of a page, kept only when it parses as the Hub's schema
    /// would, which is wider than what Sparrow sends: the id is any UUID,
    /// stored lowercase; the device id is any of the Hub's alphabet; a
    /// subject's sides, label and start are each optional on their own;
    /// and the confirmed playing fits the span rounded up to a second. It
    /// is also refused when any text is not exactly what the outbound
    /// screen makes of it, which keeps it within the Hub's limits: the
    /// screen never repairs here, so a text the Hub should never have
    /// returned is not kept in a form it was not sent in. And it is
    /// refused when it is this device's own, by `own_device`. Playing
    /// beyond what a `u32` holds is taken at that. `record` is the
    /// record's JSON text, read on its own, so a record the device
    /// refuses refuses only itself.
    pub fn from_page(record: &str, own_device: &str) -> Option<Self> {
        let wire: Wire = serde_json::from_str(record).ok()?;
        let device = wire.device_id.as_deref()?;
        if !device_id(device) || device == own_device {
            return None;
        }
        Self::parse(wire)
    }

    /// One viewing as this device kept it, in the form [`Serialize`]
    /// writes, as JSON text, checked as a page's record is. `None` for
    /// anything else.
    pub fn from_kept(record: &str) -> Option<Self> {
        Self::parse(serde_json::from_str(record).ok()?)
    }

    fn parse(wire: Wire) -> Option<Self> {
        let id = wire.id.to_lowercase();
        let started_at = hub_instant(&wire.started_at)?;
        let ended_at = hub_instant(&wire.ended_at)?;
        let span = ended_at.timestamp_millis() - started_at.timestamp_millis();
        let watched = whole_number(&wire.watched_seconds)?;
        // The span rounded up, as the Hub checks it.
        let fits = u64::try_from(span).ok()?.div_ceil(1_000);
        if !lowercase_uuid(&id) || watched > fits {
            return None;
        }
        let subject = match wire.subject {
            Some(subject) => Some(ReceivedSubject {
                title: received(&subject.title, TITLE_BYTES)?,
                home: optional(subject.home.as_deref(), SIDE_BYTES)?,
                away: optional(subject.away.as_deref(), SIDE_BYTES)?,
                label: optional(subject.label.as_deref(), LABEL_BYTES)?,
                starts_at: match subject.starts_at {
                    Some(starts_at) => Some(hub_instant(&starts_at)?),
                    None => None,
                },
            }),
            None => None,
        };
        Some(Self {
            id,
            started_at,
            ended_at,
            watched_seconds: u32::try_from(watched).unwrap_or(u32::MAX),
            channel_name: received(&wire.channel_name, CHANNEL_NAME_BYTES)?,
            group: received_group(&wire.group)?,
            subject,
        })
    }

    /// The record's id on the Hub: a lowercase UUID.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub const fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub const fn ended_at(&self) -> DateTime<Utc> {
        self.ended_at
    }

    /// Whole seconds of confirmed playing, at most what a `u32` holds.
    pub const fn watched_seconds(&self) -> u32 {
        self.watched_seconds
    }

    /// The Channel's base name, as the sending device's Watch History
    /// stored it.
    pub const fn channel_name(&self) -> &Screened {
        &self.channel_name
    }

    /// The Channel Group as stored, empty for a Channel without one.
    pub const fn group(&self) -> &Screened {
        &self.group
    }

    pub const fn subject(&self) -> Option<&ReceivedSubject> {
        self.subject.as_ref()
    }
}

impl ReceivedSubject {
    pub const fn title(&self) -> &Screened {
        &self.title
    }

    /// The two sides, only when both were received.
    pub fn sides(&self) -> Option<(&Screened, &Screened)> {
        self.home.as_ref().zip(self.away.as_ref())
    }

    pub const fn label(&self) -> Option<&Screened> {
        self.label.as_ref()
    }

    /// The Event's start, when the sender gave one.
    pub const fn starts_at(&self) -> Option<DateTime<Utc>> {
        self.starts_at
    }
}

impl Debug for ReceivedViewing {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReceivedViewing")
            .field("watched_seconds", &self.watched_seconds)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

impl Debug for ReceivedSubject {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReceivedSubject")
            .field("sides", &self.sides().is_some())
            .field("label", &self.label.is_some())
            .field("starts_at", &self.starts_at.is_some())
            .finish_non_exhaustive()
    }
}

/// A device id in the Hub's alphabet: 1 to 64 of `A-Z a-z 0-9 . _ : -`.
fn device_id(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

/// A whole number from 0 to `Number.MAX_SAFE_INTEGER`, as the Hub's
/// `z.number().int()` takes it, `60.0` included.
pub(super) fn whole_number(number: &Number) -> Option<u64> {
    let whole = match number.as_u64() {
        Some(whole) => whole,
        None => {
            let float = number.as_f64()?;
            if !(float.is_finite() && float.fract() == 0. && float >= 0.) {
                return None;
            }
            // Within the safe range, the cast below is exact.
            if float > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a whole, non-negative number within the safe range"
            )]
            let whole = float as u64;
            whole
        }
    };
    (whole <= MAX_SAFE_INTEGER).then_some(whole)
}

/// An instant as the Hub's `utcTimestamp` takes one: `YYYY-MM-DDTHH:MM:SS`
/// with up to nine fractional digits and `Z`, naming a real date and time
/// (no 30 February, no 24:00, no leap second). Like JavaScript's `Date`, it
/// keeps milliseconds and drops finer digits.
pub(super) fn hub_instant(text: &str) -> Option<DateTime<Utc>> {
    let bytes = text.as_bytes();
    let rest = text.strip_suffix('Z')?;
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (rest, None),
    };
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = whole.get(range)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    if whole.len() != 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(digits(0..4)?).ok()?,
        digits(5..7)?,
        digits(8..10)?,
    )?;
    let millis = match fraction {
        Some(fraction) => {
            if !(1..=9).contains(&fraction.len()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let first: String = fraction.chars().chain("00".chars()).take(3).collect();
            first.parse().ok()?
        }
        None => 0,
    };
    // Three digits at most, so never the 1,000 ms or more by which chrono
    // writes a leap second; and a 60th second is refused.
    let time =
        NaiveTime::from_hms_milli_opt(digits(11..13)?, digits(14..16)?, digits(17..19)?, millis)?;
    Some(date.and_time(time).and_utc())
}

/// A text the Hub requires, kept only when the outbound screen makes
/// nothing else of it.
fn received(text: &str, max_bytes: usize) -> Option<Screened> {
    screened_as_is(text, max_bytes).filter(|screened| !screened.as_str().is_empty())
}

/// A Channel Group, which may be empty.
fn received_group(text: &str) -> Option<Screened> {
    screened_as_is(text, GROUP_BYTES)
}

/// An optional text, which when present must be one the Hub requires:
/// the outer `None` refuses the record.
fn optional(text: Option<&str>, max_bytes: usize) -> Option<Option<Screened>> {
    match text {
        Some(text) => received(text, max_bytes).map(Some),
        None => Some(None),
    }
}

/// The screened text, only when it is `text` unchanged. The screen cuts
/// to `max_bytes`, trims, removes control and format characters and
/// refuses `://`, so what it keeps unchanged is within the limits the
/// Hub's `plainText` sets (the tests hold it to that).
fn screened_as_is(text: &str, max_bytes: usize) -> Option<Screened> {
    outbound(text, max_bytes).filter(|screened| screened.as_str() == text)
}

fn stamp<S: Serializer>(instant: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    match UtcStamp::new(*instant) {
        Some(stamp) => stamp.serialize(serializer),
        None => Err(serde::ser::Error::custom("an instant the Hub cannot read")),
    }
}

#[expect(
    clippy::ref_option,
    reason = "serde hands an optional field over by reference"
)]
fn maybe_stamp<S: Serializer>(
    instant: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match instant {
        Some(instant) => stamp(instant, serializer),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
mod tests;
