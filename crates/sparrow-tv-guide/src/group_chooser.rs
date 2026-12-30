//! Channel Group chooser navigation and filtering, independent of the host editor.

use std::collections::HashSet;

use sparrow_core::{ChannelGroupFilter, ChannelGroupView};

use crate::{names::UNGROUPED, now_focus::Direction};

/// One place earlier or later among the shown groups.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroupChooserFocus {
    Close,
    ResetOrder,
    Filter,
    ShowAll,
    /// The button on the All row, where the other rows have Hide.
    HideAll,
    /// A filtered row, with row 0 reserved for All.
    Pick(usize),
    /// An arrow of a shown group's row.
    Move(Step, usize),
    /// The Show or Hide button of a filtered group row.
    Toggle(usize),
}

impl GroupChooserFocus {
    pub fn row(self) -> Option<usize> {
        match self {
            Self::Pick(row) | Self::Move(_, row) | Self::Toggle(row) => Some(row),
            Self::HideAll => Some(0),
            _ => None,
        }
    }

    fn at(self, row: usize) -> Self {
        match self {
            Self::Pick(_) => Self::Pick(row),
            Self::Move(step, _) => Self::Move(step, row),
            Self::Toggle(_) => Self::Toggle(row),
            control => control,
        }
    }
}

pub enum GroupChooserIntent {
    Filter(String),
    Activate(GroupChooserFocus),
    Close,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupRosterCounts {
    pub shown: usize,
    pub hidden: usize,
}

/// The buttons that act on every group. Each is there only while it would change something.
#[derive(Clone, Copy)]
pub(crate) struct BulkActions {
    pub show_all: bool,
    pub hide_all: bool,
    pub reset_order: bool,
}

pub struct GroupChooser {
    filter: String,
    matches: Vec<usize>,
    shown: usize,
    focus: GroupChooserFocus,
}

impl GroupChooser {
    pub(crate) fn new(
        groups: &[ChannelGroupView],
        exclusions: &HashSet<String>,
        selected: Option<&ChannelGroupFilter>,
    ) -> Self {
        let mut chooser = Self {
            filter: String::new(),
            matches: Vec::new(),
            shown: 0,
            focus: GroupChooserFocus::Pick(0),
        };
        chooser.rebuild_matches(groups, exclusions);
        chooser.focus_selected(groups, selected);
        chooser
    }

    pub fn focus(&self) -> GroupChooserFocus {
        self.focus
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn is_filtered(&self) -> bool {
        !self.filter.trim().is_empty()
    }

    /// Indices into the full roster, shown groups first. The renderer places the All row
    /// before these matches.
    pub fn matches(&self) -> &[usize] {
        &self.matches
    }

    /// How many matches are shown groups. The rows after them are hidden groups.
    pub fn shown(&self) -> usize {
        self.shown
    }

    pub(crate) fn group_index(&self, row: usize) -> Option<usize> {
        self.matches.get(row.checked_sub(1)?).copied()
    }

    /// Whether the row has arrows. A filtered list does not show a group's neighbours in
    /// the guide, so a move there would seem to do nothing.
    pub fn has_arrows(&self, row: usize) -> bool {
        !self.is_filtered() && (1..=self.shown).contains(&row)
    }

    /// The row this arrow trades places with, if the group is not already at that end.
    pub fn neighbour(&self, step: Step, row: usize) -> Option<usize> {
        let other = match step {
            Step::Up => row.checked_sub(1)?,
            Step::Down => row + 1,
        };
        (self.has_arrows(row) && self.has_arrows(other)).then_some(other)
    }

    fn rebuild_matches(&mut self, groups: &[ChannelGroupView], exclusions: &HashSet<String>) {
        let needle = self.filter.trim().to_lowercase();
        let (shown, hidden): (Vec<_>, Vec<_>) = groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                let found = |label: &str| label.to_lowercase().contains(&needle);
                if group.name().is_empty() {
                    UNGROUPED.all().into_iter().any(found)
                } else {
                    found(group.name())
                }
            })
            .map(|(index, _)| index)
            .partition(|index| !exclusions.contains(groups[*index].name()));
        self.shown = shown.len();
        self.matches = shown;
        self.matches.extend(hidden);
    }

    /// Lists a changed roster, keeping focus on the group it was on.
    pub(crate) fn update(
        &mut self,
        groups: &[ChannelGroupView],
        exclusions: &HashSet<String>,
        focused: Option<&str>,
        bulk: BulkActions,
    ) {
        self.rebuild_matches(groups, exclusions);
        if self.focus.row().is_some_and(|row| row > 0) {
            self.focus = self
                .matches
                .iter()
                .position(|index| Some(groups[*index].name()) == focused)
                .map_or(GroupChooserFocus::Pick(0), |index| self.focus.at(index + 1));
        }
        self.focus = match self.focus {
            GroupChooserFocus::ShowAll if !bulk.show_all => GroupChooserFocus::Filter,
            GroupChooserFocus::ResetOrder if !bulk.reset_order => GroupChooserFocus::Filter,
            GroupChooserFocus::HideAll if !bulk.hide_all => GroupChooserFocus::Pick(0),
            GroupChooserFocus::Move(_, row) if !self.has_arrows(row) => {
                GroupChooserFocus::Toggle(row)
            }
            focus => focus,
        };
    }

    pub(crate) fn change_filter(
        &mut self,
        filter: String,
        groups: &[ChannelGroupView],
        exclusions: &HashSet<String>,
    ) {
        self.filter = filter;
        self.focus = GroupChooserFocus::Filter;
        self.rebuild_matches(groups, exclusions);
    }

    pub(crate) fn focus_selected(
        &mut self,
        groups: &[ChannelGroupView],
        selected: Option<&ChannelGroupFilter>,
    ) {
        self.focus = GroupChooserFocus::Pick(
            selected
                .and_then(|selected| {
                    self.matches
                        .iter()
                        .position(|index| groups[*index].name() == selected.as_str())
                })
                .map_or(0, |index| index + 1),
        );
    }

    /// After Hide all, starts at the first Show button. Repeated presses work down from it.
    pub(crate) fn focus_first_toggle(&mut self) {
        self.focus = GroupChooserFocus::Toggle(1);
    }

    /// After Hide or Show sent the group on `row` to the other section, moves focus to the
    /// next group of the one it left, so repeated presses work through a section.
    pub(crate) fn focus_after_toggle(&mut self, row: usize, hidden: bool) {
        let row = if hidden {
            row.min(self.shown).max(1)
        } else {
            (row + 1).min(self.matches.len())
        };
        self.focus = GroupChooserFocus::Toggle(row);
    }

    pub(crate) fn focus_control(&mut self, target: GroupChooserFocus, bulk: BulkActions) -> bool {
        let available = match target {
            GroupChooserFocus::ShowAll => bulk.show_all,
            GroupChooserFocus::HideAll => bulk.hide_all,
            GroupChooserFocus::ResetOrder => bulk.reset_order,
            GroupChooserFocus::Pick(row) => row <= self.matches.len(),
            GroupChooserFocus::Move(_, row) => self.has_arrows(row),
            GroupChooserFocus::Toggle(row) => self.group_index(row).is_some(),
            GroupChooserFocus::Close | GroupChooserFocus::Filter => true,
        };
        if available {
            self.focus = target;
        }
        available
    }

    pub(crate) fn arrow(&mut self, direction: Direction, bulk: BulkActions) {
        use GroupChooserFocus::*;
        let last = self.matches.len();
        self.focus = match (self.focus, direction) {
            (Close, Direction::Left) if bulk.reset_order => ResetOrder,
            (ResetOrder, Direction::Right) => Close,
            (Close | ResetOrder, Direction::Down) => Filter,
            (Filter | ShowAll, Direction::Up) => Close,
            (ShowAll, Direction::Down) if bulk.hide_all => HideAll,
            (Filter | ShowAll, Direction::Down) => Pick(0),
            (Filter, Direction::Right) if bulk.show_all => ShowAll,
            (ShowAll, Direction::Left) => Filter,
            (Pick(0), Direction::Up) => Filter,
            (Pick(0), Direction::Right) if bulk.hide_all => HideAll,
            (HideAll, Direction::Left) => Pick(0),
            (HideAll, Direction::Down) => Toggle(1),
            (Pick(row), Direction::Up) => Pick(row - 1),
            (Pick(row), Direction::Down) if row < last => Pick(row + 1),
            (Pick(row), Direction::Right) if self.has_arrows(row) => Move(Step::Up, row),
            (Pick(row), Direction::Right) if row != 0 => Toggle(row),
            (Move(Step::Up, row), Direction::Left) => Pick(row),
            (Move(Step::Up, row), Direction::Right) => Move(Step::Down, row),
            (Move(Step::Down, row), Direction::Left) => Move(Step::Up, row),
            (Move(Step::Down, row), Direction::Right) => Toggle(row),
            (Move(_, 1), Direction::Up) => Pick(0),
            (Move(step, row), Direction::Up) => Move(step, row - 1),
            (Move(step, row), Direction::Down) if self.has_arrows(row + 1) => Move(step, row + 1),
            // Hidden groups have no arrows. Their name fills that space.
            (Move(_, row), Direction::Down) if row < last => Pick(row + 1),
            (Toggle(row), Direction::Left) if self.has_arrows(row) => Move(Step::Down, row),
            (Toggle(row), Direction::Left) => Pick(row),
            (Toggle(1), Direction::Up) if bulk.hide_all => HideAll,
            (HideAll | Toggle(1), Direction::Up) if bulk.show_all => ShowAll,
            (HideAll | Toggle(1), Direction::Up) => Filter,
            (Toggle(row), Direction::Up) => Toggle(row - 1),
            (Toggle(row), Direction::Down) if row < last => Toggle(row + 1),
            _ => self.focus,
        };
    }
}
