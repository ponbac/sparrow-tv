//! Follows: what the owner said outright to be shown, a team, a title, a
//! Sport or a Channel, kept in the form the optional Hub stores, so the
//! same list can be sent to one later without a second shape.

use std::fmt::{self, Debug, Formatter};

use chrono::{DateTime, Utc};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{
    GROUP_BYTES, RAW_BYTES, Screened, UtcStamp, outbound,
    received::{MAX_SAFE_INTEGER, hub_instant},
};

mod merge;
mod sync;

pub use merge::{HubAcknowledged, HubCounts, HubMerge, ReplyMismatch};
pub use sync::{HubFollow, HubFollowKind};

/// Normalizes a side, title or Service Label for comparison: the Hub's
/// `normalizeText`, so a Follow made here has the identity the Hub computes
/// from the value it is sent.
///
/// In order: compatibility decomposition (NFKD), combining marks removed,
/// the whole string lowercased (so a word-final capital sigma becomes `ς`, as
/// in JavaScript), every run of characters that are not letters or digits
/// replaced by one space, and the ends trimmed. Text with no letter or digit
/// is only lowercased.
pub fn follow_text(text: &str) -> String {
    let stripped: String = text.nfkd().filter(|c| !is_combining_mark(*c)).collect();
    let mut normalized = String::with_capacity(stripped.len());
    let mut gap = false;
    for character in stripped.to_lowercase().chars() {
        if letter_or_digit(character) {
            if gap && !normalized.is_empty() {
                normalized.push(' ');
            }
            gap = false;
            normalized.push(character);
        } else {
            gap = true;
        }
    }
    if normalized.is_empty() {
        text.to_lowercase()
    } else {
        normalized
    }
}

/// Unicode categories L and N. After decomposition and mark removal,
/// `char::is_alphanumeric` also accepts the negative circled and squared
/// Latin letters, which are symbols (So) with the Alphabetic property.
fn letter_or_digit(character: char) -> bool {
    character.is_alphanumeric()
        && !matches!(character, '\u{1F150}'..='\u{1F169}' | '\u{1F170}'..='\u{1F189}')
}

/// The Hub's limit for a Follow's value, in UTF-8 bytes.
const VALUE_BYTES: usize = 300;
/// The longest Sport id kept. The Hub's ids are far shorter; this bounds
/// one this build does not know.
const SPORT_ID_BYTES: usize = 64;

/// A side or a title as Home compares it with Follows: the text the
/// outbound screen makes of it, never empty, and its key, [`follow_text`]
/// of that text. A side or title the screen refuses, or leaves empty, has
/// none and matches nothing. `Debug` shows its length, never its text.
#[derive(Clone)]
pub struct FollowSubject {
    text: Screened,
    key: String,
}

impl FollowSubject {
    pub fn screen(raw: &str) -> Option<Self> {
        let text = outbound(raw, RAW_BYTES).filter(|text| !text.as_str().is_empty())?;
        let key = follow_text(text.as_str());
        Some(Self { text, key })
    }

    /// What it is compared on.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value a Follow of it holds: `None` when the screened text is
    /// longer than the Hub keeps. A value cut to fit would no longer match
    /// its own side or title, so such a side or title cannot be followed at
    /// all, and no Follow exists that could not be sent later.
    pub fn followable(&self) -> Option<FollowText> {
        (self.text.as_str().len() <= VALUE_BYTES).then(|| FollowText(self.text.clone()))
    }
}

impl Debug for FollowSubject {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "FollowSubject({} bytes)",
            self.text.as_str().len()
        )
    }
}

/// A Follow's value: a team's or a phrase's text, or a Channel's base name.
/// It is exactly what the outbound screen makes of the side or title it
/// was taken from, never empty and at most 300 bytes, so the Hub takes it
/// as it is. `Debug` shows its length, never its text.
#[derive(Clone, Eq, PartialEq)]
pub struct FollowText(Screened);

impl FollowText {
    /// A value as it was kept: only when the screen makes nothing else of
    /// it. A change to the screen that refuses or alters a kept value turns
    /// Follows off on every start; the installed catalog's `kept-v1.json`
    /// fixture holds the spellings kept so far, and its test fails first.
    pub fn stored(text: &str) -> Option<Self> {
        FollowSubject::screen(text)?
            .followable()
            .filter(|value| value.as_str() == text)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Debug for FollowText {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "FollowText({} bytes)", self.as_str().len())
    }
}

/// A Channel Follow's exact Channel Group, empty for a Channel without one:
/// exactly what the outbound screen makes of it, at most 150 bytes. `Debug`
/// shows its length, never its text.
#[derive(Clone, Eq, PartialEq)]
pub struct FollowGroup(Screened);

impl FollowGroup {
    /// A group as it was kept, held to the screen as
    /// [`FollowText::stored`] is.
    pub fn stored(text: &str) -> Option<Self> {
        outbound(text, GROUP_BYTES)
            .filter(|group| group.as_str() == text)
            .map(Self)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Debug for FollowGroup {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "FollowGroup({} bytes)", self.as_str().len())
    }
}

/// A Sport's id as the Hub names it: lowercase ASCII letters, digits and
/// `_`, at most 64 bytes. Its grammar is checked, never this build's set of
/// Sports, so an id a later Hub adds is kept as it is.
/// `Debug` shows that it is one, never which.
#[derive(Clone, Eq, PartialEq)]
pub struct SportId(String);

impl Debug for SportId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("SportId(..)")
    }
}

impl SportId {
    pub fn new(id: &str) -> Option<Self> {
        (!id.is_empty()
            && id.len() <= SPORT_ID_BYTES
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
        .then(|| Self(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a Follow follows. Each kind holds only what it has.
#[derive(Clone, Eq, PartialEq)]
pub enum FollowTarget {
    /// An Event side: an Event is followed when either side's key is this
    /// Follow's.
    Team(FollowText),
    /// A title: an Event without sides is followed when this Follow's key
    /// is a whole-word run of its title's key.
    Phrase(FollowText),
    /// Held as it came; this build matches no Event on it.
    Sport(SportId),
    /// A Channel by its exact Channel Group and base name. Held as it came;
    /// this build matches no Event on it.
    Channel {
        group: FollowGroup,
        name: FollowText,
    },
}

impl FollowTarget {
    /// The identity the Hub gives it: the kind, the Channel Group or empty,
    /// and [`follow_text`] of the value, a Sport by its id as it is. Two
    /// Follows with one identity are one Follow.
    fn identity(&self) -> Identity {
        let (kind, group, key) = match self {
            Self::Team(text) => (Kind::Team, "", follow_text(text.as_str())),
            Self::Phrase(text) => (Kind::Phrase, "", follow_text(text.as_str())),
            Self::Sport(id) => (Kind::Sport, "", id.as_str().to_owned()),
            Self::Channel { group, name } => {
                (Kind::Channel, group.as_str(), follow_text(name.as_str()))
            }
        };
        Identity {
            kind,
            group: group.to_owned(),
            key,
        }
    }
}

impl Debug for FollowTarget {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Team(_) => "Team",
            Self::Phrase(_) => "Phrase",
            Self::Sport(_) => "Sport",
            Self::Channel { .. } => "Channel",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Kind {
    Team,
    Phrase,
    Sport,
    Channel,
}

impl Kind {
    /// Whether this build sends Follows of this kind to a Hub and takes
    /// them from one: teams and titles.
    const fn sent(self) -> bool {
        matches!(self, Self::Team | Self::Phrase)
    }
}

#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Identity {
    kind: Kind,
    group: String,
    key: String,
}

/// Whether a Follow is followed, or a tombstone that says it was removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowState {
    Active,
    Removed,
}

/// What a Hub may hold of a Follow that was offered to one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubMark {
    /// A Hub may hold some version of it, not this one.
    Pending,
    /// A Hub's last answer held exactly this version.
    Held,
}

/// A Follow some Hub was offered, or may be: only such a Follow has a
/// state and a revision of its own. One no Hub was ever offered is active
/// at revision 1, since unfollowing it deletes it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer {
    pub state: FollowState,
    pub revision: Revision,
    pub mark: HubMark,
}

/// A Follow's revision, by which the Hub orders edits from several devices
/// without trusting their clocks: at most JavaScript's
/// `Number.MAX_SAFE_INTEGER`, the most the Hub takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Revision(u64);

impl Revision {
    pub const FIRST: Self = Self(1);

    pub fn new(value: u64) -> Option<Self> {
        (value <= MAX_SAFE_INTEGER).then_some(Self(value))
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// The next revision, or `None` at the ceiling: an edit that cannot
    /// advance its revision is refused, never wrapped.
    fn next(self) -> Option<Self> {
        Self::new(self.0 + 1)
    }
}

/// When a Follow was last edited, in the one form the Hub stores
/// (`2026-12-06T18:00:00.000Z`), so text order is time order as the Hub
/// compares it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FollowStamp(String);

impl FollowStamp {
    /// `None` for an instant the Hub cannot read.
    pub fn at(instant: DateTime<Utc>) -> Option<Self> {
        UtcStamp::new(instant).map(|stamp| Self(stamp.0))
    }

    /// A stamp as it was kept: only in the canonical form.
    pub fn stored(text: &str) -> Option<Self> {
        Self::at(hub_instant(text)?).filter(|stamp| stamp.0 == text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One Follow, with what orders its edits and what a Hub holds of it.
/// `Debug` shows its kind and state, never its text.
#[derive(Clone, Eq, PartialEq)]
pub struct Follow {
    target: FollowTarget,
    identity: Identity,
    updated_at: FollowStamp,
    /// `None` while no Hub was ever offered it.
    offer: Option<Offer>,
}

impl Follow {
    /// A Follow no Hub was ever offered: active, at revision 1.
    pub fn never_offered(target: FollowTarget, updated_at: FollowStamp) -> Self {
        Self::with(target, updated_at, None)
    }

    /// A Follow a Hub was offered, or may be.
    pub fn offered(target: FollowTarget, offer: Offer, updated_at: FollowStamp) -> Self {
        Self::with(target, updated_at, Some(offer))
    }

    fn with(target: FollowTarget, updated_at: FollowStamp, offer: Option<Offer>) -> Self {
        Self {
            identity: target.identity(),
            target,
            updated_at,
            offer,
        }
    }

    pub fn target(&self) -> &FollowTarget {
        &self.target
    }

    pub fn state(&self) -> FollowState {
        self.offer.map_or(FollowState::Active, |offer| offer.state)
    }

    pub fn revision(&self) -> Revision {
        self.offer.map_or(Revision::FIRST, |offer| offer.revision)
    }

    pub const fn updated_at(&self) -> &FollowStamp {
        &self.updated_at
    }

    /// What a Hub may hold of it; `None` while none was ever offered it.
    pub const fn offer(&self) -> Option<Offer> {
        self.offer
    }
}

impl Debug for Follow {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Follow")
            .field("target", &self.target)
            .field("state", &self.state())
            .field("revision", &self.revision().0)
            .field("mark", &self.offer.map(|offer| offer.mark))
            .finish_non_exhaustive()
    }
}

/// Why an edit changed nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowEditError {
    /// The edit would add a record past [`Follows::MAX`].
    Full,
    /// The revision is at its ceiling, or the clock reads an instant the
    /// Hub cannot store.
    CannotAdvance,
}

/// Every Follow this device keeps, tombstones included, at most
/// [`Follows::MAX`], each identity once. `Debug` shows counts only.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Follows {
    records: Vec<Follow>,
}

impl Follows {
    /// The most records kept, whatever their kind or state: as many as one
    /// request to the Hub takes. A new Follow at the bound takes the place
    /// of the oldest removal a Hub already holds, never of one no Hub has
    /// been told.
    pub const MAX: usize = 500;

    /// `None` past [`Self::MAX`] or with two records of one identity.
    pub fn new(records: Vec<Follow>) -> Option<Self> {
        if records.len() > Self::MAX {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        records
            .iter()
            .all(|record| seen.insert(&record.identity))
            .then_some(Self { records })
    }

    pub fn records(&self) -> &[Follow] {
        &self.records
    }

    /// The keys of the active team Follows.
    pub fn active_teams(&self) -> impl Iterator<Item = &str> {
        self.active_keys(Kind::Team)
    }

    /// The keys of the active phrase Follows.
    pub fn active_phrases(&self) -> impl Iterator<Item = &str> {
        self.active_keys(Kind::Phrase)
    }

    /// The team and title records a Hub has yet to hold as they are: never
    /// offered, or pending.
    pub fn waiting(&self) -> usize {
        (self.records.iter())
            .filter(|record| {
                record.identity.kind.sent()
                    && record
                        .offer
                        .is_none_or(|offer| offer.mark == HubMark::Pending)
            })
            .count()
    }

    /// Whether the Follow with `target`'s identity is followed: a target
    /// with no record, or with a tombstone, is not.
    pub fn is_active(&self, target: &FollowTarget) -> bool {
        self.find(&target.identity())
            .is_some_and(|at| self.records[at].state() == FollowState::Active)
    }

    fn active_keys(&self, kind: Kind) -> impl Iterator<Item = &str> {
        self.records
            .iter()
            .filter(move |record| {
                record.identity.kind == kind && record.state() == FollowState::Active
            })
            .map(|record| record.identity.key.as_str())
    }

    /// Makes the Follow with `target`'s identity `want`, as of `now`.
    /// Returns whether anything changed. The caller says what it wants,
    /// never "toggle", so a command delivered twice changes nothing the
    /// second time.
    ///
    /// - Following what has no record adds it, never offered to a Hub. At
    ///   [`Self::MAX`] it takes the place of the team or title tombstone a
    ///   Hub holds with the oldest stamp, then the first by identity; with
    ///   none that is [`FollowEditError::Full`]. A pending tombstone is a
    ///   removal no Hub has been told, and is never given up.
    /// - Unfollowing what no Hub was offered deletes it: nothing has to be
    ///   told.
    /// - Any other edit moves the record to its next revision, stamped
    ///   `now` and marked [`HubMark::Pending`]: unfollowing leaves a
    ///   tombstone a Hub can be told of, and following a tombstone makes it
    ///   active again.
    /// - Asking for the state a record has, or unfollowing what has none,
    ///   changes nothing.
    ///
    /// A record keeps the value it was made with. Unfollowing never adds a
    /// record, so it works at the bound.
    pub fn set(
        &mut self,
        target: &FollowTarget,
        want: FollowState,
        now: DateTime<Utc>,
    ) -> Result<bool, FollowEditError> {
        let identity = target.identity();
        let Some(at) = self.find(&identity) else {
            if want == FollowState::Removed {
                return Ok(false);
            }
            let stamp = FollowStamp::at(now).ok_or(FollowEditError::CannotAdvance)?;
            if self.records.len() >= Self::MAX {
                let oldest = (self.records.iter().enumerate())
                    .filter(|(_, record)| record.gives_way())
                    .min_by(|(_, a), (_, b)| a.gives_way_before(b))
                    .ok_or(FollowEditError::Full)?;
                self.records.remove(oldest.0);
            }
            self.records
                .push(Follow::never_offered(target.clone(), stamp));
            return Ok(true);
        };
        let record = &self.records[at];
        if record.state() == want {
            return Ok(false);
        }
        // Never offered, so active: the edit unfollows it.
        if record.offer.is_none() {
            self.records.remove(at);
            return Ok(true);
        }
        let revision = (record.revision().next()).ok_or(FollowEditError::CannotAdvance)?;
        let stamp = FollowStamp::at(now).ok_or(FollowEditError::CannotAdvance)?;
        let record = &mut self.records[at];
        record.updated_at = stamp;
        record.offer = Some(Offer {
            state: want,
            revision,
            mark: HubMark::Pending,
        });
        Ok(true)
    }

    fn find(&self, identity: &Identity) -> Option<usize> {
        self.records
            .iter()
            .position(|record| &record.identity == identity)
    }
}

impl Debug for Follows {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Follows")
            .field("records", &self.records.len())
            .finish()
    }
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "the merge's own tests run it on Follows directly, without a store"
)]
mod tests;
