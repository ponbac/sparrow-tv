//! An Event's visible Carriers, folded into the entries a card and the
//! Carrier sheet show, and the member Activate tunes.

use std::{
    collections::HashSet,
    fmt::{self, Debug, Formatter},
};

use chrono::{DateTime, Utc};
use sparrow_core::{
    ChannelId, ChannelQuality, ChannelSummary, EventKey, EventSummary, EventText, Sport,
    follow_text,
};

use super::{
    follows::{FollowRow, HomeFollows},
    policy::EARLY_OPEN,
    ranking::Affinity,
};
use crate::now_focus::Direction;

/// One visible Carrier, a Channel that lists the Event: its Channel, the
/// Service Label and the start its own Listing states.
#[derive(Clone)]
pub struct Member {
    channel: ChannelSummary,
    label: Option<String>,
    starts_at: DateTime<Utc>,
}

impl Member {
    pub fn channel(&self) -> &ChannelSummary {
        &self.channel
    }

    pub fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    pub fn quality(&self) -> Option<ChannelQuality> {
        self.channel.variant().map(|variant| variant.quality())
    }

    /// The member's label among the chips of its entry: its quality as the
    /// Guide and the player name it, or "Standard" for a Channel without one.
    pub fn chip(&self) -> &'static str {
        self.quality().map_or("Standard", ChannelQuality::label)
    }
}

impl Debug for Member {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Member")
            .field("number", &self.channel.number())
            .field("quality", &self.quality())
            .finish_non_exhaustive()
    }
}

/// Members of one service on one Channel Group, one per quality.
#[derive(Clone)]
pub struct Entry {
    members: Vec<Member>,
    label_key: Option<String>,
    /// Another entry has the same group and label, so this one names the
    /// Channel Number of its first member.
    numbered: bool,
}

impl Entry {
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The Service Label of the first member. Without one the group is shown.
    pub fn label(&self) -> Option<&str> {
        self.members[0].label.as_deref()
    }

    pub fn group(&self) -> &str {
        self.members[0].channel.group()
    }

    /// What a card and the Carrier sheet call the entry: its Service Label,
    /// else its Channel Group, else "Ungrouped" as the Guide's group sheet
    /// and Search say.
    pub fn name(&self) -> &str {
        self.label().unwrap_or(match self.group() {
            "" => "Ungrouped",
            group => group,
        })
    }

    /// The Channel Number that tells this entry from another with the same
    /// group and label.
    pub fn number(&self) -> Option<u32> {
        self.numbered.then(|| self.members[0].channel.number())
    }

    /// The start every member shares, or none when their own starts
    /// differ: an entry whose 4K feed opens later than its HD one has not
    /// started as a whole when the HD one has.
    pub fn common_start(&self) -> Option<DateTime<Utc>> {
        let first = self.members[0].starts_at;
        (self.members.iter())
            .all(|member| member.starts_at == first)
            .then_some(first)
    }

    /// Whether the members' own starts differ, so each chip names its own.
    pub fn mixed_starts(&self) -> bool {
        self.common_start().is_none()
    }

    pub(crate) fn label_key(&self) -> Option<&str> {
        self.label_key.as_deref()
    }

    fn holds(&self, channel: &ChannelId) -> bool {
        self.members
            .iter()
            .any(|member| member.channel.id() == channel)
    }
}

impl Debug for Entry {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Entry")
            .field("members", &self.members)
            .field("labelled", &self.label_key.is_some())
            .finish_non_exhaustive()
    }
}

/// An entry and a member within it.
type Place = (usize, usize);

/// One Event on Home: its text, its start, and its visible Carriers folded
/// into entries.
#[derive(Clone)]
pub struct EventCard {
    event: EventSummary,
    entries: Vec<Entry>,
    default: Option<Place>,
    shown: Place,
    sport: Option<Sport>,
    followed: bool,
}

impl EventCard {
    /// Folds an Event's visible Carriers. Without a visible Carrier the
    /// Event is not shown.
    pub(crate) fn fold(
        event: &EventSummary,
        exclusions: &HashSet<String>,
        affinity: &Affinity,
        follows: &HomeFollows,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let mut entries: Vec<Entry> = Vec::new();
        for carrier in event
            .carriers()
            .iter()
            .filter(|carrier| !exclusions.contains(carrier.channel().group()))
        {
            let member = Member {
                channel: carrier.channel().clone(),
                label: carrier.service().map(str::to_owned),
                starts_at: carrier.starts_at(),
            };
            let label_key = carrier.service().map(follow_text);
            // A member joins the first entry of its service, the same
            // Channel Group and Service Label, that lacks its quality, so one
            // entry offers each quality of one feed once. A second feed of a
            // quality the entry has is a backup feed and opens its own entry,
            // numbered when its group and label match another's.
            match entries.iter_mut().find(|entry| {
                entry.group() == member.channel.group()
                    && entry.label_key == label_key
                    && entry
                        .members
                        .iter()
                        .all(|other| other.quality() != member.quality())
            }) {
                Some(entry) => entry.members.push(member),
                None => entries.push(Entry {
                    members: vec![member],
                    label_key,
                    numbered: false,
                }),
            }
        }
        for index in 0..entries.len() {
            entries[index].numbered = entries.iter().enumerate().any(|(other, entry)| {
                other != index
                    && entry.group() == entries[index].group()
                    && entry.label_key == entries[index].label_key
            });
        }
        if entries.is_empty() {
            return None;
        }
        let default = choose(&entries, affinity, Some(now));
        let shown = default
            .or_else(|| choose(&entries, affinity, None))
            .unwrap_or((0, 0));
        let sides = event.sides().map(|sides| (sides.home(), sides.away()));
        Some(Self {
            event: event.clone(),
            entries,
            default,
            shown,
            sport: None,
            followed: follows.follows_event(event.title(), sides),
        })
    }

    /// Whether the owner follows a side of the Event, or its title, as of
    /// the Follows Home ranks from: the card is drawn with the mark.
    pub fn followed(&self) -> bool {
        self.followed
    }

    /// The Sport the owner's Hub guessed the Event to be, when it names
    /// one. A guess, shown as one; nothing chooses where the card is drawn
    /// by it but For you's last tier.
    pub fn sport(&self) -> Option<Sport> {
        self.sport
    }

    pub(crate) fn set_sport(&mut self, sport: Option<Sport>) {
        self.sport = sport;
    }

    /// What Home asks the Hub about: the title and sides, with the first
    /// entry's Service Label and Channel Group, which the clock does not
    /// move as it moves the shown entry. `None` when the outbound screen
    /// refuses it.
    pub(crate) fn text(&self) -> Option<EventText> {
        let entry = &self.entries[0];
        EventText::screen(self.title(), self.sides(), entry.label(), entry.group())
    }

    pub fn key(&self) -> &EventKey {
        self.event.key()
    }

    pub fn title(&self) -> &str {
        self.event.title()
    }

    pub fn sides(&self) -> Option<(&str, &str)> {
        self.event.sides().map(|sides| (sides.home(), sides.away()))
    }

    /// The Event's start, its kickoff as best every listing tells it,
    /// hidden or not: a hidden listing is still evidence of when the match
    /// starts. What can be tuned, and from when, is each member's own start.
    pub fn starts_at(&self) -> DateTime<Utc> {
        self.event.starts_at()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn members(&self) -> impl Iterator<Item = &Member> {
        self.entries.iter().flat_map(|entry| entry.members.iter())
    }

    /// The number of visible Carriers.
    pub fn carriers(&self) -> usize {
        self.members().count()
    }

    /// The member Activate tunes, unless a member is playing: none while
    /// every member starts more than [`EARLY_OPEN`] from now.
    pub fn default_member(&self) -> Option<&Member> {
        self.default.map(|place| self.member(place))
    }

    /// The member whose service and icon the card shows: the default, or
    /// the one the same rules pick without the start rule.
    pub fn shown_member(&self) -> &Member {
        self.member(self.shown)
    }

    /// The entry of [`Self::shown_member`].
    pub fn shown_entry(&self) -> &Entry {
        &self.entries[self.shown.0]
    }

    /// Every entry but [`Self::shown_entry`], in order.
    pub fn other_entries(&self) -> impl Iterator<Item = &Entry> {
        let shown = self.shown.0;
        self.entries
            .iter()
            .enumerate()
            .filter(move |(index, _)| *index != shown)
            .map(|(_, entry)| entry)
    }

    /// The other members, reached through the "+N" chip.
    pub fn more(&self) -> usize {
        self.carriers() - 1
    }

    pub fn holds(&self, channel: &ChannelId) -> bool {
        self.entries.iter().any(|entry| entry.holds(channel))
    }

    fn member(&self, (entry, member): Place) -> &Member {
        &self.entries[entry].members[member]
    }

    fn place(&self, channel: &ChannelId) -> Option<Place> {
        self.entries.iter().enumerate().find_map(|(index, entry)| {
            entry
                .members
                .iter()
                .position(|member| member.channel.id() == channel)
                .map(|member| (index, member))
        })
    }
}

impl Debug for EventCard {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventCard")
            .field("entries", &self.entries)
            .field("sides", &self.event.sides().is_some())
            .finish_non_exhaustive()
    }
}

/// The default member. With `now`, only members already started count, or
/// else those within [`EARLY_OPEN`]; without it every member does. The
/// entry on the most watched service wins, then the highest quality, a
/// member without one lowest; ties go to catalog order. A started feed is
/// known to play and one about to open may still refuse, so a running
/// pre-show wins over the most watched service opening for kickoff, though
/// the card shows the later start.
fn choose(entries: &[Entry], affinity: &Affinity, now: Option<DateTime<Utc>>) -> Option<Place> {
    let within = |limit: Option<DateTime<Utc>>| {
        entries
            .iter()
            .enumerate()
            .flat_map(|(index, entry)| {
                entry
                    .members
                    .iter()
                    .enumerate()
                    .map(move |(member, value)| ((index, member), value))
            })
            .filter(|(_, member)| limit.is_none_or(|limit| member.starts_at <= limit))
            .map(|(place, _)| place)
            .collect::<Vec<_>>()
    };
    let candidates = match now {
        None => within(None),
        Some(now) => {
            let started = within(Some(now));
            if started.is_empty() {
                within(Some(now + EARLY_OPEN))
            } else {
                started
            }
        }
    };
    let mut best: Option<(Place, f64)> = None;
    for &(entry, _) in &candidates {
        let score = affinity.service(entries[entry].group(), entries[entry].label_key());
        if best.is_none_or(|(_, best)| score.total_cmp(&best) == std::cmp::Ordering::Greater) {
            best = Some(((entry, 0), score));
        }
    }
    let ((entry, _), _) = best?;
    let mut chosen: Option<Place> = None;
    for &place in candidates.iter().filter(|(index, _)| *index == entry) {
        let quality = |(entry, member): Place| entries[entry].members[member].quality();
        if chosen.is_none_or(|chosen| quality(place) > quality(chosen)) {
            chosen = Some(place);
        }
    }
    chosen
}

/// How many chips one line of a Carrier sheet entry holds, by whether the
/// entry's members start at different times. The host's geometry decides
/// the counts; [`ChipLines::place`] is the one rule that places chips by
/// them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChipLines {
    pub same_start: usize,
    pub mixed_starts: usize,
}

impl ChipLines {
    /// Every entry's chips on one line.
    pub const ONE_LINE: Self = Self {
        same_start: usize::MAX,
        mixed_starts: usize::MAX,
    };

    /// The line and column of `entry`'s member at `member`: chips fill a
    /// line left to right, then wrap onto the next. The Carrier sheet draws,
    /// hits and reveals chips at this place, and Up and Down move by it.
    pub fn place(self, entry: &Entry, member: usize) -> (usize, usize) {
        let per_line = if entry.mixed_starts() {
            self.mixed_starts
        } else {
            self.same_start
        }
        .max(1);
        (member / per_line, member % per_line)
    }
}

impl Default for ChipLines {
    fn default() -> Self {
        Self::ONE_LINE
    }
}

/// What the Carrier sheet focuses: its close button, a Follow row by its
/// slot, or one member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CarrierFocus {
    Close,
    Follow(usize),
    Member(ChannelId),
}

/// The open Carrier sheet of one Event. Focus on a member is held by
/// identity, so a rebuild cannot move it onto another feed; focus on a
/// Follow row is held by its slot, which names the same side or the title
/// while the row is there.
#[derive(Clone)]
pub struct CarrierChooser {
    event: EventKey,
    focus: CarrierFocus,
    /// The members of the focused entry, to find it again if its focused
    /// member leaves.
    entry: Vec<ChannelId>,
}

impl CarrierChooser {
    /// Focuses the default member, else the first member of the first entry.
    pub(crate) fn open(card: &EventCard) -> Self {
        let place = card.default.unwrap_or((0, 0));
        let mut chooser = Self {
            event: card.key().clone(),
            focus: CarrierFocus::Close,
            entry: Vec::new(),
        };
        chooser.focus_place(card, place);
        chooser
    }

    /// Focuses the first Follow row that takes focus, else the close
    /// button: a key that opens the sheet to follow never lands on a
    /// member another press of it would tune.
    pub(crate) fn open_on_follow(card: &EventCard, rows: &[FollowRow]) -> Self {
        Self {
            event: card.key().clone(),
            focus: first_follow(rows, 0..rows.len())
                .map_or(CarrierFocus::Close, CarrierFocus::Follow),
            entry: Vec::new(),
        }
    }

    pub fn event(&self) -> &EventKey {
        &self.event
    }

    pub fn focus(&self) -> &CarrierFocus {
        &self.focus
    }

    /// The focused entry and member, or none on the close button or a
    /// Follow row.
    pub fn position(&self, card: &EventCard) -> Option<(usize, usize)> {
        match &self.focus {
            CarrierFocus::Close | CarrierFocus::Follow(_) => None,
            CarrierFocus::Member(channel) => card.place(channel),
        }
    }

    /// Places focus again after a rebuild or new Follows: a Follow row's
    /// slot while it still takes focus, else the close button; the same
    /// member, else the first member of its entry, else the first member
    /// overall.
    pub(crate) fn resolve(&mut self, card: &EventCard, rows: &[FollowRow]) {
        let channel = match &self.focus {
            CarrierFocus::Close => return,
            CarrierFocus::Follow(slot) => {
                if !rows.get(*slot).is_some_and(FollowRow::focusable) {
                    self.focus = CarrierFocus::Close;
                }
                return;
            }
            CarrierFocus::Member(channel) => channel,
        };
        if let Some(place) = card.place(channel) {
            self.focus_place(card, place);
            return;
        }
        let entry = card
            .entries
            .iter()
            .position(|entry| self.entry.iter().any(|channel| entry.holds(channel)))
            .unwrap_or(0);
        self.focus_place(card, (entry, 0));
    }

    pub(crate) fn set_focus(
        &mut self,
        card: &EventCard,
        rows: &[FollowRow],
        focus: CarrierFocus,
    ) -> bool {
        match focus {
            CarrierFocus::Close => self.focus = CarrierFocus::Close,
            CarrierFocus::Follow(slot) => {
                if !rows.get(slot).is_some_and(FollowRow::focusable) {
                    return false;
                }
                self.focus = CarrierFocus::Follow(slot);
            }
            CarrierFocus::Member(channel) => {
                let Some(place) = card.place(&channel) else {
                    return false;
                };
                self.focus_place(card, place);
            }
        }
        true
    }

    /// The order is the close button, the Follow rows that take focus top
    /// to bottom, then the entries. Up and Down move by drawn line, as
    /// `lines` places the chips: to the same column on the next line of the
    /// entry, and past its first or last line to the nearest line of the
    /// next entry, clamped to that line's last chip. Left and Right move
    /// along an entry's chips, and do nothing on a Follow row. Up from the
    /// first entry's first line reaches the last Follow row, else the close
    /// button.
    pub(crate) fn arrow(
        &mut self,
        card: &EventCard,
        rows: &[FollowRow],
        direction: Direction,
        lines: ChipLines,
    ) {
        let above = |slot: usize| match last_follow(rows, 0..slot) {
            Some(slot) => CarrierFocus::Follow(slot),
            None => CarrierFocus::Close,
        };
        let below = |slot: usize| first_follow(rows, slot..rows.len());
        let Some((entry, member)) = self.position(card) else {
            let slot = match self.focus {
                CarrierFocus::Follow(slot) => slot,
                _ => 0,
            };
            match (direction, &self.focus) {
                (Direction::Up, CarrierFocus::Follow(_)) => self.focus = above(slot),
                (Direction::Down, CarrierFocus::Close) => match below(0) {
                    Some(slot) => self.focus = CarrierFocus::Follow(slot),
                    None => self.focus_place(card, (0, 0)),
                },
                (Direction::Down, CarrierFocus::Follow(_)) => match below(slot + 1) {
                    Some(slot) => self.focus = CarrierFocus::Follow(slot),
                    None => self.focus_place(card, (0, 0)),
                },
                // A member no longer on the card.
                (Direction::Down, CarrierFocus::Member(_)) => self.focus_place(card, (0, 0)),
                _ => {}
            }
            return;
        };
        let place = |entry: usize, member: usize| lines.place(&card.entries[entry], member);
        let last_line = |entry: usize| place(entry, card.entries[entry].members.len() - 1).0;
        // The member at `column` of `line`, or the line's last.
        let at = |entry: usize, line: usize, column: usize| {
            let mut found = 0;
            for member in 0..card.entries[entry].members.len() {
                let (on, at) = place(entry, member);
                if on == line && at <= column {
                    found = member;
                }
            }
            (entry, found)
        };
        let (line, column) = place(entry, member);
        let target = match direction {
            Direction::Up if line > 0 => at(entry, line - 1, column),
            Direction::Up if entry == 0 => {
                self.focus = above(rows.len());
                return;
            }
            Direction::Up => at(entry - 1, last_line(entry - 1), column),
            Direction::Down if line < last_line(entry) => at(entry, line + 1, column),
            Direction::Down if entry + 1 < card.entries.len() => at(entry + 1, 0, column),
            Direction::Left if member > 0 => (entry, member - 1),
            Direction::Right if member + 1 < card.entries[entry].members.len() => {
                (entry, member + 1)
            }
            _ => return,
        };
        self.focus_place(card, target);
    }

    fn focus_place(&mut self, card: &EventCard, (entry, member): Place) {
        let entry = &card.entries[entry.min(card.entries.len() - 1)];
        let member = &entry.members[member.min(entry.members.len() - 1)];
        self.focus = CarrierFocus::Member(member.channel.id().clone());
        self.entry = entry
            .members
            .iter()
            .map(|member| member.channel.id().clone())
            .collect();
    }
}

/// The first Follow row in `slots` that takes focus.
fn first_follow(rows: &[FollowRow], mut slots: std::ops::Range<usize>) -> Option<usize> {
    slots.find(|&slot| rows[slot].focusable())
}

/// The last Follow row in `slots` that takes focus.
fn last_follow(rows: &[FollowRow], mut slots: std::ops::Range<usize>) -> Option<usize> {
    slots.rfind(|&slot| rows[slot].focusable())
}

impl Debug for CarrierChooser {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CarrierChooser")
            .field("close", &(self.focus == CarrierFocus::Close))
            .finish_non_exhaustive()
    }
}
