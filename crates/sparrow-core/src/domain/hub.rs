//! What Sparrow asks its owner's Hub about an Event, and the answer.

use std::{
    fmt::{self, Debug, Formatter},
    time::Duration,
};

use chrono::{DateTime, Datelike, SecondsFormat, Timelike, Utc};
use serde::{Serialize, Serializer};
use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

mod follows;
mod received;

pub use follows::{
    Follow, FollowEditError, FollowGroup, FollowStamp, FollowState, FollowSubject, FollowTarget,
    FollowText, Follows, HubAcknowledged, HubCounts, HubFollow, HubFollowKind, HubMark, HubMerge,
    Offer, ReplyMismatch, Revision, SportId, follow_text,
};
pub use received::{ReceivedSubject, ReceivedViewing};

/// A Sport: the kind of sport a Hub's model guessed an Event to be. It is a
/// guess, never a fact, so it is only ever shown as one ("likely
/// football"). The variants are the Hub's ids; an id this version does not
/// know reads as [`Sport::OtherSport`], as the Hub promises clients.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Sport {
    Football,
    IceHockey,
    Handball,
    Basketball,
    Floorball,
    Bandy,
    Tennis,
    Motorsport,
    Winter,
    Combat,
    Golf,
    CueDarts,
    Equestrian,
    American,
    Volleyball,
    Athletics,
    Esports,
    /// A sport the Hub has no id for, or an id this version does not know.
    OtherSport,
    /// Not a sports broadcast.
    NotSport,
}

/// Each Sport with its Hub id and the words a card names it by.
const SPORTS: [(Sport, &str, Option<&str>); 19] = [
    (Sport::Football, "football", Some("football")),
    (Sport::IceHockey, "ice_hockey", Some("ice hockey")),
    (Sport::Handball, "handball", Some("handball")),
    (Sport::Basketball, "basketball", Some("basketball")),
    (Sport::Floorball, "floorball", Some("floorball")),
    (Sport::Bandy, "bandy", Some("bandy")),
    (Sport::Tennis, "tennis", Some("tennis")),
    (Sport::Motorsport, "motorsport", Some("motorsport")),
    (Sport::Winter, "winter", Some("winter sports")),
    (Sport::Combat, "combat", Some("combat sports")),
    (Sport::Golf, "golf", Some("golf")),
    (Sport::CueDarts, "cue_darts", Some("cue sports or darts")),
    (Sport::Equestrian, "equestrian", Some("equestrian sports")),
    (Sport::American, "american", Some("american football")),
    (Sport::Volleyball, "volleyball", Some("volleyball")),
    (Sport::Athletics, "athletics", Some("athletics")),
    (Sport::Esports, "esports", Some("esports")),
    (Sport::OtherSport, "other_sport", None),
    (Sport::NotSport, "not_sport", None),
];

impl Sport {
    /// The Sport a Hub id names.
    pub fn from_wire(id: &str) -> Self {
        SPORTS
            .iter()
            .find(|(_, wire, _)| *wire == id)
            .map_or(Self::OtherSport, |(sport, ..)| *sport)
    }

    /// What a card calls the Sport, in lower case. None for a sport with no
    /// name of its own and for what is not a sport: such an Event shows no
    /// label.
    pub fn label(self) -> Option<&'static str> {
        SPORTS
            .iter()
            .find(|(sport, ..)| *sport == self)
            .and_then(|(.., label)| *label)
    }
}

/// What a Hub answered about one [`EventText`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SportAnswer {
    /// The Hub's model is sure enough of this Sport.
    Ready(Sport),
    /// The model was not sure. The Hub asks it again after a day at most.
    Unknown,
    /// Not decided yet: ask again after `retry_after`.
    Pending { retry_after: Duration },
    /// The Hub refused the text.
    Rejected,
}

/// A request for [`SportAnswer`]s that settled none of its Events: the Hub
/// could not be reached, refused, or answered in a way this version does
/// not take. `wait` is how long the Hub asked the device to wait before it
/// asks again, when it said.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SportsFailure {
    pub wait: Option<Duration>,
}

impl SportsFailure {
    /// A failure with no wait stated: the asker backs off by its own rule.
    pub const UNSTATED: Self = Self { wait: None };
}

/// What one request for [`SportAnswer`]s found: an answer under the text
/// of each Event it settled, or why it settled none.
pub type SportsOutcome = Result<Vec<(EventText, SportAnswer)>, SportsFailure>;

/// How long a request to a Hub waits after one that settled nothing: twice
/// the last wait, within `shortest` and `longest`. A wait the Hub stated is
/// believed within the same bounds, and never shortens the doubling, so a
/// Hub that keeps asking for a short wait is still asked less and less.
#[derive(Clone, Copy, Debug)]
pub struct HubBackoff {
    pub shortest: Duration,
    pub longest: Duration,
}

impl HubBackoff {
    /// Twice `last`, within the bounds.
    pub fn doubled(self, last: Duration) -> Duration {
        last.saturating_mul(2).clamp(self.shortest, self.longest)
    }

    /// The wait after a request that failed, the last wait having been
    /// `last`, when the Hub `stated` one or not.
    pub fn failed(self, last: Duration, stated: Option<Duration>) -> Duration {
        let doubled = self.doubled(last);
        stated.map_or(doubled, |stated| {
            stated.clamp(self.shortest, self.longest).max(doubled)
        })
    }
}

/// Text that passed the outbound screen ([`outbound`]): the only text a
/// body bound for a Hub holds. Only the screen makes one, so a plain
/// `String` cannot take its place. `Debug` shows its length, never its
/// text.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Screened(String);

impl Screened {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for Screened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl Debug for Screened {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "Screened({} bytes)", self.0.len())
    }
}

/// The text of one Event as Sparrow asks its Hub about it: the Event's
/// title, its two sides when it has them, and the Service Label and
/// Channel Group of the Carrier it is asked for. It is made only through
/// the outbound screen, so it holds only what may leave the device, within
/// the Hub's limits. `Debug` shows which fields are present, never their
/// text.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct EventText {
    title: Screened,
    sides: Option<(Screened, Screened)>,
    label: Option<Screened>,
    group: Screened,
}

/// The Hub's limits for an Event's fields, in UTF-8 bytes.
const TITLE_BYTES: usize = 300;
const SIDE_BYTES: usize = 150;
const LABEL_BYTES: usize = 150;
const GROUP_BYTES: usize = 150;

impl EventText {
    /// The Event's text through the outbound screen. `None` when any field
    /// is refused, the title is left empty, or a side is: such an Event is
    /// never sent. A label left empty is left out; a group may be empty.
    pub fn screen(
        title: &str,
        sides: Option<(&str, &str)>,
        label: Option<&str>,
        group: &str,
    ) -> Option<Self> {
        let (title, sides, label) = screen_subject(title, sides, label)?;
        let group = outbound(group, GROUP_BYTES)?;
        Some(Self {
            title,
            sides,
            label,
            group,
        })
    }

    pub const fn title(&self) -> &Screened {
        &self.title
    }

    pub fn sides(&self) -> Option<(&Screened, &Screened)> {
        self.sides.as_ref().map(|(home, away)| (home, away))
    }

    pub const fn label(&self) -> Option<&Screened> {
        self.label.as_ref()
    }

    /// The Channel Group, empty for a Channel without one.
    pub const fn group(&self) -> &Screened {
        &self.group
    }
}

impl Debug for EventText {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventText")
            .field("sides", &self.sides.is_some())
            .field("label", &self.label.is_some())
            .finish_non_exhaustive()
    }
}

/// One Watch History record as Sparrow shares it with its Hub, in the
/// Hub's wire form but for the device's id, which the sender adds. Every
/// text in it passed the outbound screen, its instants are in the one form
/// the Hub reads (`2026-12-06T18:00:00.000Z`), and its confirmed playing
/// fits in its span, so the Hub has no reason to refuse it. `subject.sport`
/// is never sent: a Sport is the Hub's guess, not the device's record.
/// `Debug` shows its shape, never its id or text.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedViewing {
    id: String,
    started_at: UtcStamp,
    ended_at: UtcStamp,
    watched_seconds: u32,
    channel_name: Screened,
    group: Screened,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<SharedSubject>,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SharedSubject {
    title: Screened,
    #[serde(skip_serializing_if = "Option::is_none")]
    home: Option<Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    away: Option<Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<Screened>,
    starts_at: UtcStamp,
}

/// A viewing's fields as Watch History holds them, before the screen.
#[derive(Clone, Copy)]
pub struct ViewingFields<'a> {
    /// The record's id: a lowercase UUID.
    pub id: &'a str,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub watched_seconds: u32,
    pub channel_name: &'a str,
    pub group: &'a str,
    pub subject: Option<SubjectText<'a>>,
}

/// The Event text of a viewing on an Event Channel, as Watch History takes
/// it and holds it, before the outbound screen.
#[derive(Clone, Copy)]
pub struct SubjectText<'a> {
    pub title: &'a str,
    pub sides: Option<(&'a str, &'a str)>,
    pub label: Option<&'a str>,
    pub starts_at: DateTime<Utc>,
}

/// The Hub's limit for a viewing's Channel name, in UTF-8 bytes. Its other
/// text has an Event's limits.
const CHANNEL_NAME_BYTES: usize = 300;

impl SharedViewing {
    /// The viewing as it may be sent, or `None` when the device itself
    /// refuses to send it: the screen refuses any of its texts, the Channel
    /// name or the Event's title or a side is left empty, the id is not a
    /// lowercase UUID, an instant has no four-digit year or is a leap
    /// second, it ends before it starts, or more was watched than its span
    /// holds. The span is judged on the milliseconds written, as the Hub
    /// reads them. A refused viewing is never sent, in part or in whole. A
    /// Service Label left empty is left out, and a Channel Group may be
    /// empty.
    pub fn screen(fields: ViewingFields<'_>) -> Option<Self> {
        let span = fields.ended_at.timestamp_millis() - fields.started_at.timestamp_millis();
        if !lowercase_uuid(fields.id)
            || span < 0
            || span < i64::from(fields.watched_seconds) * 1_000
        {
            return None;
        }
        let subject = match fields.subject {
            Some(subject) => {
                let (title, sides, label) =
                    screen_subject(subject.title, subject.sides, subject.label)?;
                let (home, away) = sides.unzip();
                Some(SharedSubject {
                    title,
                    home,
                    away,
                    label,
                    starts_at: UtcStamp::new(subject.starts_at)?,
                })
            }
            None => None,
        };
        Some(Self {
            id: fields.id.to_owned(),
            started_at: UtcStamp::new(fields.started_at)?,
            ended_at: UtcStamp::new(fields.ended_at)?,
            watched_seconds: fields.watched_seconds,
            channel_name: outbound(fields.channel_name, CHANNEL_NAME_BYTES)
                .filter(|name| !name.as_str().is_empty())?,
            group: outbound(fields.group, GROUP_BYTES)?,
            subject,
        })
    }

    /// The record's id, which the Hub names in its answer.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Debug for SharedViewing {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedViewing")
            .field("watched_seconds", &self.watched_seconds)
            .field("subject", &self.subject.is_some())
            .finish_non_exhaustive()
    }
}

/// `8-4-4-4-12` lowercase hex digits, as the Hub stores an id.
fn lowercase_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// An instant as the Hub reads one: RFC 3339 in UTC with milliseconds and a
/// four-digit year, and never a leap second (`:60`), which the Hub refuses.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(transparent)]
struct UtcStamp(String);

impl UtcStamp {
    fn new(instant: DateTime<Utc>) -> Option<Self> {
        ((0..=9_999).contains(&instant.year()) && instant.nanosecond() < 1_000_000_000)
            .then(|| Self(instant.to_rfc3339_opts(SecondsFormat::Millis, true)))
    }
}

/// A subject's title, its sides and its label, screened.
type ScreenedSubject = (Screened, Option<(Screened, Screened)>, Option<Screened>);

/// The one screen of a subject, for an Event's text and a shared viewing
/// alike: `None` when any field is refused, the title is left empty, or a
/// side is. A label left empty is left out.
fn screen_subject(
    title: &str,
    sides: Option<(&str, &str)>,
    label: Option<&str>,
) -> Option<ScreenedSubject> {
    let filled = |text, max_bytes| {
        outbound(text, max_bytes).filter(|screened: &Screened| !screened.as_str().is_empty())
    };
    let title = filled(title, TITLE_BYTES)?;
    let sides = match sides {
        Some((home, away)) => Some((filled(home, SIDE_BYTES)?, filled(away, SIDE_BYTES)?)),
        None => None,
    };
    let label = match label {
        Some(label) => {
            Some(outbound(label, LABEL_BYTES)?).filter(|label| !label.as_str().is_empty())
        }
        None => None,
    };
    Some((title, sides, label))
}

/// The outbound screen, which every text sent to a Hub passes through.
///
/// It is a second layer. Event text comes from a playlist's name fields
/// (a Channel's name and its Channel Group), never from its address
/// fields, so a location reaches it only where a provider wrote one into a
/// name. And a refused text costs only its label: the Event is not asked
/// about and its card goes unlabelled; nothing else about it changes.
///
/// It builds the one string it judges and sends. A field longer than
/// [`RAW_BYTES`] is refused unread, which bounds what normalizing costs.
/// Every whitespace character, tab and newline included, and the Hangul
/// fillers, which fonts draw as a blank, become a plain space: a gap a
/// reader sees stays a gap between words. Other control, format and
/// default-ignorable characters are removed (they are drawn as nothing,
/// and one inside a host would hide it), then the text is put in NFKC (the
/// Hub composes what it receives before its model reads it, and NFKC folds
/// full-width letters and punctuation to the plain ones a reader takes
/// them for), with the dots IDNA reads as a dot folded to `.`.
///
/// That string is refused if it holds `//` anywhere, or if any word in it
/// (split at whitespace, a spacing accent's mark joining what is around it)
/// has one of these shapes:
/// - a backslash (`\\box\share`);
/// - a slash with a dot or a colon in the same word (`a.b/c`, `box:8080/x`);
/// - a dot, and a colon directly followed by a digit: a host and its port
///   (`tv.example:8080`, `tv.example.:8080`);
/// - four groups of digits joined by dots, with an optional final dot, as a
///   whole run of digits and dots anywhere in the word, where an empty
///   group ends a run (`10.0.0.1`, `(10.0.0.1)`, `ip=10.0.0.1`,
///   `10.0.0.1..`, `5..10.0.0.1`);
/// - a run of hex digits, colons and dots between non-alphanumeric
///   characters or the word's ends, with a hex digit and either `::` or
///   three colons: an IPv6 address, bare or bracketed (`fe80::1`,
///   `[::1]:8080`, `[fe80::a%br-lan]`);
/// - `www.` and more, at the word's start or after any character that is
///   not alphanumeric;
/// - `@` between two characters, whatever they are (`user@host`, and
///   `(@Club)` too);
/// - a percent escape: `%` and two hex digits (`%2F`);
/// - a query assignment: `?` or `&`, then `=` (`?user=`).
///
/// Otherwise the string is trimmed as the Hub trims, cut on a character
/// boundary to `max_bytes`, trimmed again, and judged once more, since a
/// cut can leave an address at the end that the whole word did not have
/// (`1.2.3.4.5` cut to `1.2.3.4`).
///
/// The rules are about shape, never about which names are real hosts, so
/// the next spelling of a host or a path is refused too, and so are some
/// ordinary spellings (the tests list them). A false refusal costs one
/// missing label; a location sent would reach the Hub's model. Each scan of
/// the words is linear in the text's length, and the raw bound caps what
/// normalizing costs.
fn outbound(text: &str, max_bytes: usize) -> Option<Screened> {
    if text.len() > RAW_BYTES {
        return None;
    }
    let sent: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_whitespace() || BLANK_FILLERS.contains(&c) => Some(' '),
            c if hidden(c) => None,
            c => Some(c),
        })
        .nfkc()
        .map(|c| {
            if matches!(c, '\u{3002}' | '\u{ff0e}' | '\u{ff61}') {
                '.'
            } else {
                c
            }
        })
        .collect();
    if locates(&sent) {
        return None;
    }
    let trimmed = sent.trim_matches(trimmed_by_hub);
    let mut end = trimmed.len().min(max_bytes);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let cut = trimmed[..end].trim_end_matches(trimmed_by_hub);
    (!locates(cut)).then(|| Screened(cut.to_owned()))
}

/// The longest field the screen reads, in UTF-8 bytes: far beyond any
/// listing's name (the Hub keeps at most 300), and short enough that
/// normalizing it is cheap on the thread that draws.
const RAW_BYTES: usize = 4_096;

/// Default-ignorable Hangul fillers that fonts draw as a blank as wide as
/// a letter, so a reader sees a gap where one stands: the choseong filler,
/// the filler, and its half-width form.
const BLANK_FILLERS: [char; 3] = ['\u{115f}', '\u{3164}', '\u{ffa0}'];

/// A control, format or default-ignorable character, which the screen
/// removes unless it is a gap.
fn hidden(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control | GeneralCategory::Format
    ) || DEFAULT_IGNORABLE
        .binary_search_by(|&(first, last)| {
            if c < first {
                std::cmp::Ordering::Greater
            } else if c > last {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Unicode 16.0's `Default_Ignorable_Code_Point` ranges, from
/// `DerivedCoreProperties.txt`: characters drawn as nothing, such as the
/// variation selectors, the combining grapheme joiner, the Mongolian
/// selectors and the Hangul fillers. `unicode-properties` has no such
/// property. Sorted, for the search above.
const DEFAULT_IGNORABLE: [(char, char); 17] = [
    ('\u{ad}', '\u{ad}'),
    ('\u{34f}', '\u{34f}'),
    ('\u{61c}', '\u{61c}'),
    ('\u{115f}', '\u{1160}'),
    ('\u{17b4}', '\u{17b5}'),
    ('\u{180b}', '\u{180f}'),
    ('\u{200b}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{206f}'),
    ('\u{3164}', '\u{3164}'),
    ('\u{fe00}', '\u{fe0f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{ffa0}', '\u{ffa0}'),
    ('\u{fff0}', '\u{fff8}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0000}', '\u{e0fff}'),
];

/// What JavaScript's `trim()` removes, as the Hub checks it, of what can
/// reach it: whitespace. (It trims the byte order mark too, which the
/// screen has already removed as a format character.)
fn trimmed_by_hub(c: char) -> bool {
    c.is_whitespace()
}

/// Whether `text` reads as a location, by the shapes [`outbound`] lists.
///
/// Words are split at whitespace, except whitespace that carries a
/// combining mark: NFKC writes a spacing accent (`´`, `¨`) as a space and a
/// mark, and the accent joins what is around it as it did before.
fn locates(text: &str) -> bool {
    if text.contains("//") {
        return true;
    }
    let mut chars = text.chars().peekable();
    let mut token = Token::default();
    while let Some(c) = chars.next() {
        let joined = chars
            .peek()
            .is_some_and(|next| next.general_category_group() == GeneralCategoryGroup::Mark);
        if c.is_whitespace() && !joined {
            if std::mem::take(&mut token).locates() {
                return true;
            }
        } else {
            token.push(c);
        }
    }
    token.locates()
}

/// What one pass over a word has seen of the shapes [`outbound`] lists.
#[derive(Default)]
struct Token {
    /// The last two characters, for `@`, `%` escapes, ports and bounds.
    before: [Option<char>; 2],
    backslash: bool,
    slash: bool,
    dot: bool,
    colon: bool,
    port: bool,
    at: bool,
    /// An `@` with a character before it, waiting for one after it.
    at_open: bool,
    escape: bool,
    query: bool,
    /// A `?` or `&` seen, so a later `=` makes a query assignment.
    query_open: bool,
    /// The run of digits and dots in progress.
    dotted: Option<Dotted>,
    /// The run of hex digits, colons and dots in progress.
    hexed: Option<Hexed>,
    /// How much of `www.` has been seen from a bound: 4 once all of it.
    www: u8,
    /// A run or `www.` that reads as an address.
    address: bool,
}

/// A run of digits and dots, from its first digit, as IPv4 reads it.
#[derive(Clone, Copy, Default)]
struct Dotted {
    /// Groups of digits ended by a dot.
    groups: usize,
    /// Whether the group in progress has a digit.
    digits: bool,
}

impl Dotted {
    /// Four groups, the last ended by the run or by a final dot.
    fn ipv4(self) -> bool {
        self.groups + usize::from(self.digits) == 4
    }
}

/// A run of hex digits, colons and dots, as IPv6 reads it.
#[derive(Clone, Copy, Default)]
struct Hexed {
    /// Whether nothing alphanumeric comes right before it.
    bounded: bool,
    hex: bool,
    colons: usize,
    /// Whether it holds `::`.
    double: bool,
}

impl Hexed {
    fn ipv6(self) -> bool {
        self.bounded && self.hex && (self.double || self.colons >= 3)
    }
}

impl Token {
    fn push(&mut self, c: char) {
        let previous = self.before[1];
        // At the word's start or after punctuation.
        let bound = previous.is_none_or(|previous| !previous.is_alphanumeric());
        if self.at_open {
            self.at = true;
        }
        self.at_open = c == '@' && previous.is_some();
        if let [Some('%'), Some(high)] = self.before {
            self.escape |= high.is_ascii_hexdigit() && c.is_ascii_hexdigit();
        }
        match c {
            '\\' => self.backslash = true,
            '/' => self.slash = true,
            '.' => self.dot = true,
            ':' => self.colon = true,
            '?' | '&' => self.query_open = true,
            '=' => self.query |= self.query_open,
            _ => {}
        }
        if c.is_ascii_digit() && previous == Some(':') {
            self.port = true;
        }
        self.dotted = match (self.dotted, c) {
            (run, '0'..='9') => Some(Dotted {
                digits: true,
                ..run.unwrap_or_default()
            }),
            (Some(run), '.') if run.digits => Some(Dotted {
                groups: run.groups + 1,
                digits: false,
            }),
            // An empty group, or anything else, ends the run; a dot can
            // start none.
            (run, _) => {
                self.address |= run.is_some_and(Dotted::ipv4);
                None
            }
        };
        self.hexed = match (self.hexed, c) {
            (run, c) if c.is_ascii_hexdigit() || c == ':' || c == '.' => {
                let run = run.unwrap_or(Hexed {
                    bounded: bound,
                    ..Hexed::default()
                });
                Some(Hexed {
                    hex: run.hex || c.is_ascii_hexdigit(),
                    colons: run.colons + usize::from(c == ':'),
                    double: run.double || (c == ':' && previous == Some(':')),
                    ..run
                })
            }
            // A run ends at a bound, or is part of a longer word.
            (run, c) => {
                self.address |= !c.is_alphanumeric() && run.is_some_and(Hexed::ipv6);
                None
            }
        };
        self.www = match (self.www, c.to_ascii_lowercase()) {
            (4, _) => {
                self.address = true;
                4
            }
            (seen @ 0..=2, 'w') if seen > 0 || bound => seen + 1,
            (3, '.') => 4,
            _ => 0,
        };
        self.before = [previous, Some(c)];
    }

    fn locates(self) -> bool {
        self.backslash
            || (self.slash && (self.dot || self.colon))
            || (self.dot && self.port)
            || self.address
            || self.dotted.is_some_and(Dotted::ipv4)
            || self.hexed.is_some_and(Hexed::ipv6)
            || self.at
            || self.escape
            || self.query
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{DateTime, TimeDelta, Utc};
    use serde_json::json;

    use super::{
        EventText, HubBackoff, Screened, SharedViewing, Sport, SubjectText, ViewingFields, outbound,
    };

    const ID: &str = "0b9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    /// A viewing of a match with every field, as Watch History holds it.
    fn fields() -> ViewingFields<'static> {
        ViewingFields {
            id: ID,
            started_at: at("2026-12-06T18:00:00.250Z"),
            ended_at: at("2026-12-06T19:30:00Z"),
            watched_seconds: 5_399,
            channel_name: "Orbit Play 1",
            group: "XYZ SE",
            subject: Some(SubjectText {
                title: "Alpha FC - Beta FC",
                sides: Some(("Alpha FC", "Beta FC")),
                label: Some("Coral Sound"),
                starts_at: at("2026-12-06T18:00:00Z"),
            }),
        }
    }

    #[test]
    fn a_shared_viewing_is_the_hubs_wire_form() {
        let shared = SharedViewing::screen(fields()).unwrap();
        assert_eq!(shared.id(), ID);
        assert_eq!(
            serde_json::to_value(&shared).unwrap(),
            json!({
                "id": ID,
                "startedAt": "2026-12-06T18:00:00.250Z",
                "endedAt": "2026-12-06T19:30:00.000Z",
                "watchedSeconds": 5_399,
                "channelName": "Orbit Play 1",
                "group": "XYZ SE",
                "subject": {
                    "title": "Alpha FC - Beta FC",
                    "home": "Alpha FC",
                    "away": "Beta FC",
                    "label": "Coral Sound",
                    "startsAt": "2026-12-06T18:00:00.000Z",
                },
            })
        );

        // What may be left out is; text is sent as the screen makes it.
        let bare = SharedViewing::screen(ViewingFields {
            channel_name: "ＯＲＢＩＴ\u{200b} Play",
            group: "",
            subject: Some(SubjectText {
                sides: None,
                label: Some(" "),
                ..fields().subject.unwrap()
            }),
            ..fields()
        })
        .unwrap();
        let wire = serde_json::to_value(&bare).unwrap();
        assert_eq!(wire["channelName"], "ORBIT Play");
        assert_eq!(wire["group"], "");
        assert_eq!(
            wire["subject"],
            json!({"title": "Alpha FC - Beta FC", "startsAt": "2026-12-06T18:00:00.000Z"})
        );
        let none = SharedViewing::screen(ViewingFields {
            subject: None,
            ..fields()
        })
        .unwrap();
        assert!(
            serde_json::to_value(&none)
                .unwrap()
                .get("subject")
                .is_none()
        );
    }

    /// One refused text refuses the whole viewing: none of it is sent.
    #[test]
    fn a_viewing_with_any_text_the_screen_refuses_is_not_shared() {
        let subject = fields().subject.unwrap();
        for located in ["orbit.invalid/live", "10.0.0.1", "viewer@orbit.invalid"] {
            let refused = [
                ViewingFields {
                    channel_name: located,
                    ..fields()
                },
                ViewingFields {
                    group: located,
                    ..fields()
                },
                ViewingFields {
                    subject: Some(SubjectText {
                        title: located,
                        ..subject
                    }),
                    ..fields()
                },
                ViewingFields {
                    subject: Some(SubjectText {
                        sides: Some((located, "Beta FC")),
                        ..subject
                    }),
                    ..fields()
                },
                ViewingFields {
                    subject: Some(SubjectText {
                        sides: Some(("Alpha FC", located)),
                        ..subject
                    }),
                    ..fields()
                },
                ViewingFields {
                    subject: Some(SubjectText {
                        label: Some(located),
                        ..subject
                    }),
                    ..fields()
                },
            ];
            for (field, viewing) in refused.into_iter().enumerate() {
                assert!(
                    SharedViewing::screen(viewing).is_none(),
                    "{field}: {located}"
                );
            }
        }
        // The Hub takes no empty name, title or side.
        for empty in [
            ViewingFields {
                channel_name: " ",
                ..fields()
            },
            ViewingFields {
                subject: Some(SubjectText {
                    title: "\u{feff}",
                    ..subject
                }),
                ..fields()
            },
            ViewingFields {
                subject: Some(SubjectText {
                    sides: Some(("Alpha FC", "")),
                    ..subject
                }),
                ..fields()
            },
        ] {
            assert!(SharedViewing::screen(empty).is_none());
        }
    }

    /// What the Hub would refuse, with a 400 for the whole batch, is never
    /// sent.
    #[test]
    fn a_viewing_the_hub_would_refuse_is_not_shared() {
        let start = fields().started_at;
        let span = TimeDelta::seconds(100);
        let fits = |watched: u32| ViewingFields {
            ended_at: start + span,
            watched_seconds: watched,
            ..fields()
        };
        assert!(SharedViewing::screen(fits(100)).is_some());
        assert!(SharedViewing::screen(fits(101)).is_none());
        for ended_at in [
            start - TimeDelta::milliseconds(1),
            // Less than a millisecond early: the span written is -1 ms.
            start - TimeDelta::microseconds(1),
        ] {
            assert!(
                SharedViewing::screen(ViewingFields {
                    ended_at,
                    watched_seconds: 0,
                    ..fields()
                })
                .is_none()
            );
        }
        // A leap second, which would be written as `:60.000Z`.
        let day = chrono::NaiveDate::from_ymd_opt(2016, 12, 31).unwrap();
        let before = day.and_hms_opt(23, 59, 50).unwrap().and_utc();
        let leap = day.and_hms_milli_opt(23, 59, 59, 1_000).unwrap().and_utc();
        let ordinary = day.and_hms_milli_opt(23, 59, 59, 999).unwrap().and_utc();
        let ending = |ended_at| ViewingFields {
            started_at: before,
            ended_at,
            watched_seconds: 0,
            ..fields()
        };
        assert!(SharedViewing::screen(ending(ordinary)).is_some());
        assert!(SharedViewing::screen(ending(leap)).is_none());
        for id in [
            "0B9D2C4E-6F1A-4C3B-9A8D-2E7F5B1C3D4A",
            "0b9d2c4e6f1a4c3b9a8d2e7f5b1c3d4a",
            "0b9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4",
            "",
        ] {
            assert!(
                SharedViewing::screen(ViewingFields { id, ..fields() }).is_none(),
                "{id}"
            );
        }
        let far = chrono::NaiveDate::from_ymd_opt(10_000, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        assert!(
            SharedViewing::screen(ViewingFields {
                ended_at: far,
                ..fields()
            })
            .is_none()
        );
        assert!(
            SharedViewing::screen(ViewingFields {
                subject: Some(SubjectText {
                    starts_at: far,
                    ..fields().subject.unwrap()
                }),
                ..fields()
            })
            .is_none()
        );
    }

    #[test]
    fn a_shared_viewing_prints_neither_its_id_nor_its_text() {
        let shared = SharedViewing::screen(fields()).unwrap();
        let text = EventText::screen("Alpha FC", None, None, "XYZ SE").unwrap();
        let shown = format!("{shared:?} {:?} {:?}", text.title(), text.group());
        for private in [ID, "Orbit", "XYZ", "Alpha", "Beta", "Coral"] {
            assert!(!shown.contains(private), "{shown}");
        }
    }

    #[test]
    fn a_failed_request_waits_twice_as_long_and_believes_a_stated_wait_within_bounds() {
        let seconds = Duration::from_secs;
        let backoff = HubBackoff {
            shortest: seconds(30),
            longest: seconds(1_800),
        };
        let mut wait = Duration::ZERO;
        let mut waits = Vec::new();
        for _ in 0..8 {
            wait = backoff.failed(wait, None);
            waits.push(wait.as_secs());
        }
        assert_eq!(waits, [30, 60, 120, 240, 480, 960, 1_800, 1_800]);
        assert_eq!(
            backoff.failed(seconds(30), Some(seconds(300))),
            seconds(300)
        );
        assert_eq!(backoff.failed(seconds(30), Some(seconds(1))), seconds(60));
        assert_eq!(
            backoff.failed(seconds(30), Some(seconds(86_400))),
            seconds(1_800)
        );
        assert_eq!(backoff.doubled(seconds(10)), seconds(30));
    }

    #[test]
    fn every_hub_id_maps_to_its_sport_and_an_unknown_id_to_other_sport() {
        // The Hub's ids, as its contract lists them.
        let ids = [
            ("football", Sport::Football),
            ("ice_hockey", Sport::IceHockey),
            ("handball", Sport::Handball),
            ("basketball", Sport::Basketball),
            ("floorball", Sport::Floorball),
            ("bandy", Sport::Bandy),
            ("tennis", Sport::Tennis),
            ("motorsport", Sport::Motorsport),
            ("winter", Sport::Winter),
            ("combat", Sport::Combat),
            ("golf", Sport::Golf),
            ("cue_darts", Sport::CueDarts),
            ("equestrian", Sport::Equestrian),
            ("american", Sport::American),
            ("volleyball", Sport::Volleyball),
            ("athletics", Sport::Athletics),
            ("esports", Sport::Esports),
            ("other_sport", Sport::OtherSport),
            ("not_sport", Sport::NotSport),
        ];
        for (id, sport) in ids {
            assert_eq!(Sport::from_wire(id), sport, "{id}");
        }
        assert_eq!(Sport::from_wire("curling"), Sport::OtherSport);
        assert_eq!(Sport::from_wire("Football"), Sport::OtherSport);
    }

    #[test]
    fn only_a_named_sport_has_a_label() {
        assert_eq!(Sport::Football.label(), Some("football"));
        assert_eq!(Sport::IceHockey.label(), Some("ice hockey"));
        assert_eq!(Sport::Equestrian.label(), Some("equestrian sports"));
        assert_eq!(Sport::CueDarts.label(), Some("cue sports or darts"));
        assert_eq!(Sport::OtherSport.label(), None);
        assert_eq!(Sport::NotSport.label(), None);
    }

    #[test]
    fn the_screen_removes_control_characters_before_it_looks() {
        // A control character cannot hide a location from the check.
        assert_eq!(outbound("http:\u{0}//x", 300), None);
        assert_eq!(
            outbound("Alpha\u{7}FC", 300).as_ref().map(Screened::as_str),
            Some("AlphaFC")
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum Field {
        Title,
        Home,
        Away,
        Label,
        Group,
    }

    const FIELDS: [Field; 5] = [
        Field::Title,
        Field::Home,
        Field::Away,
        Field::Label,
        Field::Group,
    ];

    /// An Event with `text` in `field` and plain text elsewhere, through
    /// the screen.
    fn screened(field: Field, text: &str) -> Option<EventText> {
        let (mut title, mut home, mut away, mut label, mut group) = (
            "Alpha FC - Beta FC",
            "Alpha FC",
            "Beta FC",
            "Orbit Play",
            "XYZ SE",
        );
        match field {
            Field::Title => title = text,
            Field::Home => home = text,
            Field::Away => away = text,
            Field::Label => label = text,
            Field::Group => group = text,
        }
        EventText::screen(title, Some((home, away)), Some(label), group)
    }

    #[test]
    fn the_screen_refuses_what_reads_as_a_location_in_any_field() {
        for located in [
            "watch at https://stream.invalid/x",
            "rtmp://10.0.0.1",
            "see //cdn.invalid/live",
            "orbit.invalid/live",
            "Alpha FC on tv.example.invalid:8080",
            "10.0.0.1:80",
            "192.168.1.20/stream",
            "list?user=a&pass=b",
            "feed&TOKEN=abc",
            // `//` anywhere, whatever follows it: decorative `//` is
            // refused too, a cost accepted.
            "Orbit XYZ //[::1]/feed",
            "//bücher",
            "Alpha FC // Beta FC",
            // Any query assignment: compact `A&B=C` is refused too.
            "Alpha FC?access_token=example",
            "Beta&x=1",
            "a?b&c=",
            // A host of any letters, before a path or a port.
            "bücher.example/live",
            "tv.bücher:8080",
            "сайт.рф/путь",
            "tv.xn--80asehdb:8080",
            // A share, a dotless host with a port and a path, a host
            // ending in a dot.
            "\\\\box\\share",
            "box:8080/feed",
            "localhost:8080/live",
            "orbit.example./live",
            // A host written in decomposed or full-width characters, as the
            // Hub's model reads it once composed.
            "bu\u{308}cher.example/live",
            "ｔｖ．ｅｘａｍｐｌｅ／ｌｉｖｅ",
            "ｂｏｘ：８０８０／ｆｅｅｄ",
            // Credentials, and percent-encoded separators.
            "viewer@orbit.example",
            "Alpha FC user@host",
            "orbit%2Fexample",
            "a%3a8080",
            // A spacing accent, which NFKC writes as a space and a mark,
            // still joins the host to its path.
            "tv.example\u{b4}/live",
            "tv.example\u{a8}/live",
            // Invisible characters inside a host and port: format
            // characters, and default-ignorable ones of other categories
            // (a variation selector, the combining grapheme joiner, a
            // Hangul filler, a Mongolian selector, a tag).
            "tv\u{200b}.example:8080",
            "tv.example\u{200b}:8080",
            "tv.example\u{ad}:8080",
            "tv.example:\u{fe0f}8080",
            "tv.example:\u{34f}8080",
            "/\u{34f}/server/share",
            "orbit%\u{fe0f}2Fexample",
            // Whitespace a reader sees as a gap, a tab, a newline or a
            // Hangul filler, keeps two words apart.
            "Sport\twww.example.tv",
            "Sport\tfe80::1",
            "Live\n10.0.0.1",
            "Sport\u{3164}www.example.tv",
            "tv.example:\u{180b}8080",
            "tv.example:\u{e0020}8080",
            // A host and a port, whatever the name: a root dot, an
            // ASCII-compatible name in capitals, an ideographic full stop.
            "tv.example.:8080",
            "tv.XN--80ASEHDB:8080",
            "tv\u{3002}example:8080",
            // An IPv4 address, alone or with anything around it.
            "Live on 192.168.1.20",
            "10.0.0.1",
            "10.0.0.1.",
            "Live on 192.168.1.20, now",
            "Live (192.168.1.20)",
            "at 10.0.0.1!",
            "[192.168.1.20]",
            "ip=10.0.0.1",
            "10.0.0.1\u{b4}",
            "Alpha\n192.168.1.20",
            "5..10.0.0.1",
            "10.0.0.1..",
            // An IPv6 address, bare or bracketed, with any zone.
            "2001:db8::1",
            "fe80::1",
            "::1",
            "2001:0db8:0000:0000:0000:ff00:0042:8329",
            "[::1]",
            "[::1]:8080",
            "[::1]/feed",
            "Live on [2001:db8::1]",
            "[fe80::1%eth0]",
            "[fe80::a%br-lan]",
            "[fe80::a%wg_0]",
            // A `www.` name, in any case or width, or after punctuation.
            "www.example.tv",
            "Watch WWW.EXAMPLE.TV",
            "ｗｗｗ．example",
            "(www.example.tv)",
        ] {
            for field in FIELDS {
                assert!(screened(field, located).is_none(), "{field:?}: {located}");
            }
        }
    }

    #[test]
    fn the_screen_keeps_ordinary_event_text_in_any_field() {
        for plain in [
            "2:1",
            "20:45",
            "18:00:00",
            "Team A/Team B",
            "12/07",
            "Alpha FC @ Beta FC",
            "50% off",
            "Q&A = Live",
            "@Handle",
            "Alpha FC beat Beta FC.",
            "LIVE:18:00",
            "Part:1",
            "Alpha FC – Beta FC",
            "Grand Prix: Qualifying",
            "Final 2026: 18:00",
            "1/8 final",
            "A.F.C. Beta / Gamma",
            "Alpha FC v Beta FC (1-0)",
            "What? Yes & no = maybe",
            "Score 3.5 / 10",
            "Café 1.0 / Beta",
            "a = b ? c",
            "[Live] Alpha FC",
            "[18:00]",
            "[18:00:00]",
            "[1:0]",
            "[UK:HD]",
            "UK [LIVE:1] SPORTS",
            // Hex digits and colons that run into a longer word on either
            // side.
            "Alpha::Beta",
            "Stage::1",
            "FC::Alpha",
            "Alpha :: Beta",
            "1.2.3",
            "Matchday 1.2.3.4.5",
            // A bare dotted name: no shape tells a site from an
            // abbreviation without a scheme, port, path or `www.`.
            "example.tv",
            "St.Pauli",
            "www",
            "Glowww.Night",
            "@Club",
        ] {
            for field in FIELDS {
                assert!(screened(field, plain).is_some(), "{field:?}: {plain}");
            }
            assert_eq!(
                outbound(plain, 300).as_ref().map(Screened::as_str),
                Some(plain),
                "sent as it is"
            );
        }
        // Format characters go, so a byte order mark hides nothing.
        assert_eq!(
            outbound("\u{feff}@Handle", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("@Handle")
        );
        // Whitespace is sent as a space, and a gap stays a gap.
        assert_eq!(
            outbound("Alpha\tFC", 300).as_ref().map(Screened::as_str),
            Some("Alpha FC")
        );
        assert_eq!(
            outbound("Alpha\u{3164}FC", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("Alpha FC")
        );
        assert!(screened(Field::Home, "Alpha\tFC").is_some());
        // Refused on purpose, each a label lost: a slash with a colon
        // (`19:00/20:00`) or a dot (`U.S./UK`); a dot and a colon with a
        // digit (`kl.20:45`, `Ch.1:20:00`); `@` between two characters
        // (`AAA@BBB`, `(@Club)`); a percent sign before two hex letters
        // (`100%FC`); four groups of digits and dots in a longer word
        // (`v1.2.3.4`); three colons or `::` among hex digits between
        // bounds (`12:30:45:10`, `A::B`).
        // Telling a time, a version or a name from an address would need a
        // judgement of what an address looks like, which the shape rules
        // do not make.
        for refused in [
            "19:00/20:00",
            "12/07:20:00",
            "U.S./UK",
            "St.Pauli/HSV",
            "1.FC/HSV",
            "Score 3.5/10",
            "AAA@BBB",
            "kl.20:45",
            "Ch.1:20:00",
            "100%FC",
            "v1.2.3.4",
            "Build 1.2.3.4",
            "12:30:45:10",
            "A::B",
            "100m (@Club)",
        ] {
            assert_eq!(outbound(refused, 300), None, "{refused}");
        }
    }

    /// What is judged is what is sent, and the key Home files the answer
    /// under.
    #[test]
    fn the_screen_sends_the_text_it_judged() {
        assert_eq!(
            outbound("ＡＬＰＨＡ　ＦＣ", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("ALPHA FC")
        );
        assert_eq!(
            outbound("Al\u{200b}pha\u{ad} FC", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("Alpha FC")
        );
        assert_eq!(
            outbound("Bu\u{308}cher", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("Bücher")
        );
        // Removed before NFKC, a format character parts no letter from
        // its mark.
        assert_eq!(
            outbound("Bu\u{200b}\u{308}cher", 300)
                .as_ref()
                .map(Screened::as_str),
            Some("Bücher")
        );
        let text = EventText::screen("ｔｉｔｌｅ", None, None, "").unwrap();
        assert_eq!(text.title().as_str(), "title");
    }

    #[test]
    fn the_screen_looks_before_and_after_it_cuts_and_trims_as_the_hub_does() {
        // A location past the limit is still refused.
        let long = format!("{} orbit.invalid/x", "a".repeat(300));
        assert_eq!(outbound(&long, 150), None);
        // A cut that leaves an address at the end is refused, in every
        // field: five groups pass whole, and the cut leaves four.
        for (limit, field) in [(300, Field::Title), (150, Field::Home), (150, Field::Away)]
            .into_iter()
            .chain([(150, Field::Label), (150, Field::Group)])
        {
            let whole = format!("{} 1.2.3.4.5", "a".repeat(limit - 8));
            assert!(outbound(&whole, limit + 2).is_some(), "{field:?}");
            assert!(screened(field, &whole).is_none(), "{field:?}");
        }
        // The cut keeps whole characters and trims what it exposes.
        let cut = outbound(&format!("{}é rest", "a".repeat(149)), 150).unwrap();
        assert_eq!(cut.as_str(), "a".repeat(149));
        let spaced = outbound(&format!("{} b", "a".repeat(149)), 150).unwrap();
        assert_eq!(spaced.as_str(), "a".repeat(149));
        assert_eq!(
            outbound("\u{feff}\u{a0} Alpha FC \u{2003}", 150)
                .as_ref()
                .map(Screened::as_str),
            Some("Alpha FC")
        );
    }

    /// A field far longer than any listing's name is refused unread, so
    /// normalizing never runs on more than a bounded text.
    #[test]
    fn the_screen_refuses_a_field_too_long_to_read() {
        let longest = "a ".repeat(2_048);
        assert_eq!(longest.len(), 4_096);
        assert!(outbound(&longest, 300).is_some());
        assert_eq!(outbound(&format!("{longest}a"), 300), None);
        for field in FIELDS {
            assert!(
                screened(field, &format!("{longest}a")).is_none(),
                "{field:?}"
            );
        }
    }

    #[test]
    fn an_event_text_holds_only_what_may_be_sent() {
        let text = EventText::screen(
            "  Alpha FC - Beta FC ",
            Some(("Alpha FC", "Beta FC")),
            Some(" "),
            "XYZ SE",
        )
        .unwrap();
        assert_eq!(text.title().as_str(), "Alpha FC - Beta FC");
        assert_eq!(
            text.sides()
                .map(|(home, away)| (home.as_str(), away.as_str())),
            Some(("Alpha FC", "Beta FC"))
        );
        assert_eq!(text.label(), None, "an empty label is left out");
        assert_eq!(text.group().as_str(), "XYZ SE");
        assert!(EventText::screen("", None, None, "").is_none());
        assert!(EventText::screen("x", Some(("Alpha FC", " ")), None, "").is_none());
        assert!(EventText::screen("x", None, Some("orbit.invalid/a"), "").is_none());
        assert!(EventText::screen("x", None, None, "https://x.invalid").is_none());
        assert!(EventText::screen("x", None, None, "").is_some());
    }

    #[test]
    fn debug_shows_no_text() {
        let text = EventText::screen(
            "Marker FC - Beta FC",
            Some(("Marker FC", "Beta FC")),
            Some("Marker Play"),
            "Marker XYZ SE",
        )
        .unwrap();
        let shown = format!("{text:?}");
        assert!(!shown.contains("Marker"), "{shown}");
        assert!(!shown.contains("Beta"), "{shown}");
    }
}
