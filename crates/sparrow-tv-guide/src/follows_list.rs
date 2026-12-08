//! The list of Follows: every active team and title Follow, where a press
//! removes one and a second press brings it back.
//!
//! The rows are a snapshot taken as the list opens. What each row says is
//! read from the Follows published when it is drawn, so a row keeps its
//! place, its spelling and its focus while the store changes under it.

use std::fmt::{self, Debug, Formatter};

use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};

use crate::{home::FollowPress, now_focus::Direction};

/// What a listed Follow follows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListedKind {
    Team,
    Title,
}

/// A row of the list: a team or title Follow as it was spelled when the
/// list opened. `Debug` shows its kind, never its text.
#[derive(Clone, Eq, PartialEq)]
pub struct ListedFollow {
    kind: ListedKind,
    text: FollowText,
}

impl Debug for ListedFollow {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "ListedFollow({:?})", self.kind)
    }
}

impl ListedFollow {
    /// A team or a phrase. A Sport or a Channel Follow is not listed.
    fn of(target: &FollowTarget) -> Option<Self> {
        let (kind, text) = match target {
            FollowTarget::Team(text) => (ListedKind::Team, text),
            FollowTarget::Phrase(text) => (ListedKind::Title, text),
            FollowTarget::Sport(_) | FollowTarget::Channel { .. } => return None,
        };
        Some(Self {
            kind,
            text: text.clone(),
        })
    }

    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    pub fn kind(&self) -> ListedKind {
        self.kind
    }

    fn target(&self) -> FollowTarget {
        match self.kind {
            ListedKind::Team => FollowTarget::Team(self.text.clone()),
            ListedKind::Title => FollowTarget::Phrase(self.text.clone()),
        }
    }

    /// Whether `follows` follows this row's target, by its identity.
    pub fn followed(&self, follows: &Follows) -> bool {
        follows.is_active(&self.target())
    }

    /// The press on this row: its own target, and the state opposite to
    /// the one `follows` holds. This is the one place a press's wanted
    /// state is derived. The caller passes the Follows the surface holds,
    /// where a change to any listed row's followed state asks for a frame,
    /// so the row reads what it shows or is about to show within the frame;
    /// never a newer publication the surface has not taken. If the store
    /// already holds what was asked for, the write changes nothing.
    fn press(&self, follows: &Follows) -> FollowPress {
        FollowPress {
            target: self.target(),
            want: if self.followed(follows) {
                FollowState::Removed
            } else {
                FollowState::Active
            },
        }
    }
}

/// Where the list's focus is: its close button or a row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowsListFocus {
    Close,
    Row(usize),
}

/// The list as it opened, with its focus.
#[derive(Debug)]
pub struct FollowsList {
    rows: Vec<ListedFollow>,
    focus: FollowsListFocus,
}

impl FollowsList {
    /// The active team Follows, then the active title Follows, each in the
    /// order `follows` keeps them. Only Follows that were read can be
    /// listed, so the list opens on nothing else. Focus starts on the first
    /// row, or on Close when there is none.
    pub fn new(follows: &Follows) -> Self {
        let active = |kind: ListedKind| {
            (follows.records().iter())
                .filter(|record| record.state() == FollowState::Active)
                .filter_map(|record| ListedFollow::of(record.target()))
                .filter(move |row| row.kind() == kind)
        };
        let rows: Vec<_> = active(ListedKind::Team)
            .chain(active(ListedKind::Title))
            .collect();
        let focus = if rows.is_empty() {
            FollowsListFocus::Close
        } else {
            FollowsListFocus::Row(0)
        };
        Self { rows, focus }
    }

    pub fn rows(&self) -> &[ListedFollow] {
        &self.rows
    }

    pub fn focus(&self) -> FollowsListFocus {
        self.focus
    }

    /// Focuses Close or a row the list has. Returns whether it did.
    pub fn set_focus(&mut self, focus: FollowsListFocus) -> bool {
        let exists = match focus {
            FollowsListFocus::Close => true,
            FollowsListFocus::Row(row) => row < self.rows.len(),
        };
        if exists {
            self.focus = focus;
        }
        exists
    }

    /// Close, then the rows top to bottom. Down stops at the last row, and
    /// Left and Right do nothing.
    pub fn arrow(&mut self, direction: Direction) {
        use FollowsListFocus::*;
        self.focus = match (self.focus, direction) {
            (Close, Direction::Down) if !self.rows.is_empty() => Row(0),
            (Row(0), Direction::Up) => Close,
            (Row(row), Direction::Up) => Row(row - 1),
            (Row(row), Direction::Down) if row + 1 < self.rows.len() => Row(row + 1),
            (focus, _) => focus,
        };
    }

    /// The press on the focused row, as `ListedFollow::press` derives it
    /// from `follows`.
    pub fn press(&self, follows: &Follows) -> Option<FollowPress> {
        match self.focus {
            FollowsListFocus::Row(row) => Some(self.rows.get(row)?.press(follows)),
            FollowsListFocus::Close => None,
        }
    }

    /// Whether every row reads the same under `before` and `after`, so the
    /// list draws nothing new.
    pub fn reads_alike(&self, before: &Follows, after: &Follows) -> bool {
        (self.rows.iter()).all(|row| row.followed(before) == row.followed(after))
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use sparrow_core::{Follow, FollowGroup, FollowStamp, HubMark, Offer, Revision, SportId};

    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-06T18:00:00Z".parse().unwrap()
    }

    fn team(text: &str) -> FollowTarget {
        FollowTarget::Team(FollowText::stored(text).unwrap())
    }

    fn phrase(text: &str) -> FollowTarget {
        FollowTarget::Phrase(FollowText::stored(text).unwrap())
    }

    fn follows(targets: &[FollowTarget]) -> Follows {
        let mut follows = Follows::default();
        for target in targets {
            assert_eq!(follows.set(target, FollowState::Active, now()), Ok(true));
        }
        follows
    }

    fn listed(list: &FollowsList) -> Vec<(&str, ListedKind)> {
        (list.rows().iter())
            .map(|row| (row.text(), row.kind()))
            .collect()
    }

    #[test]
    fn teams_come_first_then_titles_each_in_the_stores_order() {
        let list = FollowsList::new(&follows(&[
            phrase("Orbit Cup"),
            team("Beta FC"),
            phrase("Orbit Play"),
            team("Alpha FC"),
        ]));
        assert_eq!(
            listed(&list),
            [
                ("Beta FC", ListedKind::Team),
                ("Alpha FC", ListedKind::Team),
                ("Orbit Cup", ListedKind::Title),
                ("Orbit Play", ListedKind::Title),
            ]
        );
        assert_eq!(list.focus(), FollowsListFocus::Row(0));
    }

    /// The file's reader keeps Sport and Channel Follows and tombstones;
    /// none is listed.
    #[test]
    fn sport_channel_and_removed_follows_are_not_listed() {
        let stamp = FollowStamp::at(now()).unwrap();
        let offer = |state| Offer {
            state,
            revision: Revision::new(2).unwrap(),
            mark: HubMark::Held,
        };
        let follows = Follows::new(vec![
            Follow::never_offered(
                FollowTarget::Sport(SportId::new("orbitball").unwrap()),
                stamp.clone(),
            ),
            Follow::never_offered(
                FollowTarget::Channel {
                    group: FollowGroup::stored("XYZ SE").unwrap(),
                    name: FollowText::stored("Orbit Play").unwrap(),
                },
                stamp.clone(),
            ),
            Follow::offered(team("Beta FC"), offer(FollowState::Removed), stamp.clone()),
            Follow::offered(
                phrase("Orbit Cup"),
                offer(FollowState::Removed),
                stamp.clone(),
            ),
            Follow::offered(team("Alpha FC"), offer(FollowState::Active), stamp),
        ])
        .unwrap();
        let list = FollowsList::new(&follows);
        assert_eq!(listed(&list), [("Alpha FC", ListedKind::Team)]);
    }

    #[test]
    fn with_nothing_followed_focus_rests_on_close() {
        let mut list = FollowsList::new(&Follows::default());
        assert!(list.rows().is_empty());
        assert_eq!(list.focus(), FollowsListFocus::Close);
        for direction in [Direction::Down, Direction::Up, Direction::Right] {
            list.arrow(direction);
            assert_eq!(list.focus(), FollowsListFocus::Close);
        }
        assert!(!list.set_focus(FollowsListFocus::Row(0)));
        assert_eq!(list.press(&Follows::default()), None);
    }

    #[test]
    fn focus_moves_from_close_down_the_rows_and_stops_at_the_last() {
        let mut list = FollowsList::new(&follows(&[team("Alpha FC"), team("Beta FC")]));
        let mut moves = |direction| {
            list.arrow(direction);
            list.focus()
        };
        use FollowsListFocus::*;
        assert_eq!(moves(Direction::Up), Close);
        assert_eq!(moves(Direction::Up), Close);
        assert_eq!(moves(Direction::Down), Row(0));
        assert_eq!(moves(Direction::Left), Row(0));
        assert_eq!(moves(Direction::Right), Row(0));
        assert_eq!(moves(Direction::Down), Row(1));
        assert_eq!(moves(Direction::Down), Row(1));
        assert_eq!(moves(Direction::Up), Row(0));
        assert!(!list.set_focus(Row(2)));
        assert!(list.set_focus(Row(1)));
        assert_eq!(list.focus(), Row(1));
    }

    /// The rows are taken once: a Follow added, removed or followed again
    /// under another spelling afterwards leaves them as they are, and each
    /// row reads its own target's state by identity.
    #[test]
    fn the_rows_hold_while_follows_change_and_read_them_by_identity() {
        let opened = follows(&[team("Alpha FC"), phrase("Orbit Cup")]);
        let mut list = FollowsList::new(&opened);
        let rows = list.rows().to_vec();

        let mut later = opened.clone();
        assert_eq!(
            later.set(&team("Beta FC"), FollowState::Active, now()),
            Ok(true)
        );
        assert_eq!(
            later.set(&team("Alpha FC"), FollowState::Removed, now()),
            Ok(true)
        );
        assert_eq!(list.rows(), rows);
        assert!(!list.rows()[0].followed(&later));
        assert!(list.rows()[1].followed(&later));
        assert!(!list.reads_alike(&opened, &later));

        assert_eq!(
            later.set(&team("ALPHA fc"), FollowState::Active, now()),
            Ok(true)
        );
        assert!(
            list.rows()[0].followed(&later),
            "another spelling, one Follow"
        );
        assert_eq!(
            list.rows()[0].text(),
            "Alpha FC",
            "the spelling shown at open"
        );
        assert!(list.reads_alike(&opened, &later));

        // Each row presses its own target, opposite to what the store holds.
        let press = list.press(&opened).unwrap();
        assert_eq!(
            (press.target, press.want),
            (team("Alpha FC"), FollowState::Removed)
        );
        let mut removed = opened.clone();
        assert_eq!(
            removed.set(&team("Alpha FC"), FollowState::Removed, now()),
            Ok(true)
        );
        assert_eq!(list.press(&removed).unwrap().want, FollowState::Active);
        assert!(list.set_focus(FollowsListFocus::Row(1)));
        let press = list.press(&removed).unwrap();
        assert_eq!(
            (press.target, press.want),
            (phrase("Orbit Cup"), FollowState::Removed)
        );
        assert!(list.set_focus(FollowsListFocus::Close));
        assert_eq!(list.press(&removed), None);
    }

    /// One text followed as a team and as a title is two rows that act
    /// apart.
    #[test]
    fn a_team_and_a_title_of_one_text_are_two_rows() {
        let both = follows(&[team("Orbit Play"), phrase("Orbit Play")]);
        let mut list = FollowsList::new(&both);
        assert_eq!(
            listed(&list),
            [
                ("Orbit Play", ListedKind::Team),
                ("Orbit Play", ListedKind::Title)
            ]
        );
        let mut team_gone = both.clone();
        assert_eq!(
            team_gone.set(&team("Orbit Play"), FollowState::Removed, now()),
            Ok(true)
        );
        assert!(!list.rows()[0].followed(&team_gone));
        assert!(list.rows()[1].followed(&team_gone));
        assert!(list.set_focus(FollowsListFocus::Row(1)));
        assert_eq!(list.press(&team_gone).unwrap().want, FollowState::Removed);
    }

    #[test]
    fn debug_shows_no_text() {
        let list = FollowsList::new(&follows(&[team("Markerteam FC"), phrase("Markercup")]));
        let shown = format!("{list:?} {:?} {:?}", list.rows(), list.focus());
        assert!(!shown.to_lowercase().contains("marker"), "{shown}");
    }
}
