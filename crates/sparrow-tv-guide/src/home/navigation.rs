//! Keys, pointer focus and scrolling on Home.

use sparrow_core::{CatalogGeneration, ChannelId, EventKey};

use super::{
    CarrierChooser, CarrierFocus, ChipLines, Content, EventCard, FollowPress, HomeCard, HomeRow,
    HomeRowView, HomeScreen, HomeState,
};
use crate::{
    guide_screen::{ScreenKey, ToolbarControls, ToolbarFocus},
    now_focus::Direction,
    viewport::VerticalViewport,
};

/// Home's geometry, in the host's layout units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HomeMetrics {
    /// The height rows scroll in.
    pub height: f32,
    pub row_pitch: f32,
    /// The width cards scroll in.
    pub width: f32,
    pub card_width: f32,
    pub card_pitch: f32,
    /// The height after the last row that holds Open the guide, where the
    /// toolbar draws no Switch.
    pub footer: f32,
    /// How the Carrier sheet wraps an entry's chips.
    pub chips: ChipLines,
}

impl HomeMetrics {
    /// Cards fully visible in a row.
    fn capacity(self) -> usize {
        if self.card_pitch <= 0. {
            return 1;
        }
        (((self.width - self.card_width) / self.card_pitch).floor() as usize + 1).max(1)
    }

    /// The furthest a row of `len` cards scrolls, in cards.
    fn max_first(self, len: usize) -> f32 {
        if self.card_pitch <= 0. || len == 0 {
            return 0.;
        }
        let content = len as f32 * self.card_pitch - (self.card_pitch - self.card_width);
        ((content - self.width) / self.card_pitch).max(0.)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeFocus {
    None,
    Toolbar(ToolbarFocus),
    Card {
        row: HomeRow,
        index: usize,
    },
    /// A card's "+N" chip, which opens the Carrier sheet.
    More {
        row: HomeRow,
        index: usize,
    },
    /// Open the guide: the empty and failed states' button, and after the
    /// last row where the toolbar draws no Switch.
    OpenGuide,
}

/// A tune Home asks for, checked against the generation it was chosen in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeTune {
    pub generation: CatalogGeneration,
    pub channel: ChannelId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HomeAction {
    None,
    Tune(HomeTune),
    Unavailable,
    ShowGuide,
    /// The toolbar controls the host opens.
    Search,
    Update,
    Sources,
    /// Activate on a Follow row: write this edit. The sheet stays open.
    /// `event` is the Event whose sheet the press was made in, so what the
    /// write has to say can be shown there and nowhere else.
    Follow {
        press: FollowPress,
        event: EventKey,
    },
}

/// The keys that move focus further than an arrow does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeJump {
    /// The first card of the focused row.
    RowStart,
    /// The last card of the focused row, never its "+N" chip.
    RowEnd,
    /// A screen of rows up or down, keeping the on-screen slot.
    PageUp,
    PageDown,
}

impl HomeScreen {
    pub fn focus(&self) -> HomeFocus {
        if self.on_toolbar {
            return HomeFocus::Toolbar(self.toolbar);
        }
        match &self.content {
            Some(Content::Card {
                row, index, more, ..
            }) if *more => HomeFocus::More {
                row: *row,
                index: *index,
            },
            Some(Content::Card { row, index, .. }) => HomeFocus::Card {
                row: *row,
                index: *index,
            },
            Some(Content::OpenGuide) => HomeFocus::OpenGuide,
            None => HomeFocus::None,
        }
    }

    pub fn toolbar_focus(&self) -> Option<ToolbarFocus> {
        self.on_toolbar.then_some(self.toolbar)
    }

    /// The card focus is on, or was last on while the toolbar holds it.
    pub fn focused_card(&self) -> Option<&HomeCard> {
        match &self.content {
            Some(Content::Card { row, index, .. }) => self.card(*row, *index),
            _ => None,
        }
    }

    pub fn card(&self, row: HomeRow, index: usize) -> Option<&HomeCard> {
        self.rows
            .iter()
            .find(|view| view.kind == row)?
            .cards
            .get(index)
    }

    /// The toolbar controls the band draws over Home. Of them, Home itself
    /// draws only by the Switch, which decides whether Open the guide
    /// follows the rows: any other change, such as the Update pill coming
    /// or going, leaves Home and its scroll as they were.
    pub fn set_toolbar(&mut self, controls: &[ToolbarFocus]) {
        let controls = ToolbarControls::new(controls);
        if controls == self.toolbar_controls {
            return;
        }
        let offered = self.offers_open_guide();
        self.toolbar_controls = controls;
        if !self.toolbar_controls.contains(self.toolbar) {
            self.toolbar = self.toolbar_controls.replacement(self.toolbar);
        }
        if self.offers_open_guide() == offered {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        // The scroll is clamped to the new content height. Focus is followed
        // only when it had to leave Open the guide, so a viewer who
        // scrolled away from a focused card stays where they scrolled.
        let left = matches!(self.content, Some(Content::OpenGuide)) && !self.offers_open_guide();
        if left {
            self.content = self.first_content();
        }
        self.reveal(left && !self.on_toolbar);
    }

    pub fn toolbar(&self) -> &ToolbarControls {
        &self.toolbar_controls
    }

    /// Home's geometry. The scroll is clamped to the new content, and
    /// focus is followed only when it was in place before, where
    /// [`Self::reveal`] would leave it: a resize cannot push a focused card
    /// out of sight, nor pull back a viewer who scrolled away from it.
    ///
    /// A card the viewer pressed while only partly in view is not in place
    /// either, since a press does not scroll: a resize that then hides it
    /// only clamps, as it does for a viewer who scrolled away by wheel.
    pub fn set_metrics(&mut self, metrics: HomeMetrics) {
        if self.metrics == metrics {
            return;
        }
        let follow = !self.on_toolbar && self.focus_in_place();
        self.metrics = metrics;
        self.viewport.height = metrics.height;
        self.revision = self.revision.wrapping_add(1);
        self.reveal(follow);
    }

    /// Whether following focus would move nothing: the viewer has not
    /// scrolled away from it.
    fn focus_in_place(&self) -> bool {
        let (viewport, firsts) = self.revealed(true);
        viewport.offset == self.viewport.offset && self.rows.iter().map(|row| row.first).eq(firsts)
    }

    pub fn scroll_offset(&self) -> f32 {
        self.viewport.offset
    }

    /// Returns focus from the toolbar to the content and brings the
    /// focused card into view: when Home is shown again, so the next
    /// Activate does not act on the control that left it, and on Tab or
    /// Back from the toolbar.
    pub fn focus_content(&mut self) {
        self.on_toolbar = false;
        if self.content.is_none() {
            self.content = self.first_content();
        }
        self.reveal(true);
    }

    /// Moves focus by a [`HomeJump`]. Returns whether it moved.
    pub fn jump(&mut self, jump: HomeJump) -> bool {
        self.touched = true;
        if self.sheet.is_some() || self.on_toolbar {
            return false;
        }
        let Some(Content::Card {
            row, index, more, ..
        }) = self.content.clone()
        else {
            return false;
        };
        let Some(position) = self.row_position(row) else {
            return false;
        };
        let last = self.rows[position].cards.len() - 1;
        let pitch = self.metrics.row_pitch;
        let rows = if pitch > 0. {
            ((self.metrics.height / pitch).floor() as usize).max(1)
        } else {
            1
        };
        let target = match jump {
            HomeJump::RowStart => (position, 0, false),
            HomeJump::RowEnd => (position, last, false),
            HomeJump::PageUp => self.slot_target(position, index, position.saturating_sub(rows)),
            HomeJump::PageDown => {
                let to = (position + rows).min(self.rows.len() - 1);
                self.slot_target(position, index, to)
            }
        };
        if target == (position, index, more) {
            return false;
        }
        self.focus_card(target);
        true
    }

    pub fn press(&mut self, key: ScreenKey, playing: Option<&ChannelId>) -> HomeAction {
        self.touched = true;
        if self.sheet.is_some() {
            return self.chooser_press(key);
        }
        match key {
            ScreenKey::Arrow(direction) => {
                self.arrow(direction);
                HomeAction::None
            }
            ScreenKey::Activate => self.activate(playing),
        }
    }

    /// Closes the Carrier sheet, and ranks from any Follows held while it
    /// was open, in this same step. Returns whether it was open. Every way
    /// the sheet closes comes here, or to the rebuild or generation change
    /// that shuts it the same way.
    pub fn close_chooser(&mut self) -> bool {
        let shut = self.shut_sheet();
        if shut.owes_rebuild {
            self.rebuild();
        }
        shut.open
    }

    /// The focused Event card whose sheet `open_follow_sheet` opens: not
    /// on the toolbar, Open the guide or a Channel card, not under a sheet
    /// already open, and not from an older generation, where Activate is
    /// unavailable too.
    pub fn follow_card(&self) -> Option<&EventCard> {
        if self.sheet.is_some() || self.on_toolbar || self.stale() {
            return None;
        }
        self.focused_card()?.event()
    }

    /// Opens `follow_card`'s sheet on its first Follow row that takes
    /// focus, else on its close button. Returns whether it opened.
    pub fn open_follow_sheet(&mut self) -> bool {
        let Some(card) = self.follow_card().cloned() else {
            return false;
        };
        let sheet = self.follows_of(&card);
        self.touched = true;
        self.open_sheet(CarrierChooser::open_on_follow(&card, sheet.rows()));
        true
    }

    /// Opens the sheet of the Event card at `focus` on its Follow rows, as
    /// a secondary press there does: on a card, not its "+N" chip, the
    /// toolbar or Open the guide; an Event, not a Channel; with no sheet
    /// open and not from an older generation. Every check is made before
    /// focus moves, so a press it turns down changes nothing. Returns
    /// whether it opened.
    pub fn open_follow_sheet_at(&mut self, focus: HomeFocus) -> bool {
        let HomeFocus::Card { row, index } = focus else {
            return false;
        };
        if self.sheet.is_some()
            || self.stale()
            || !matches!(self.card(row, index), Some(HomeCard::Event(_)))
        {
            return false;
        }
        // Both hold on the card checked above.
        self.set_focus(focus) && self.open_follow_sheet()
    }

    /// Moves focus to a control under the pointer without scrolling.
    /// Returns false when it is not on Home.
    pub fn set_focus(&mut self, focus: HomeFocus) -> bool {
        if self.sheet.is_some() {
            return false;
        }
        let content = match focus {
            HomeFocus::None => return false,
            HomeFocus::Toolbar(control) => {
                if !self.toolbar_controls.contains(control) {
                    return false;
                }
                self.touched = true;
                self.on_toolbar = true;
                self.toolbar = control;
                return true;
            }
            HomeFocus::OpenGuide => {
                if !self.offers_open_guide() {
                    return false;
                }
                Content::OpenGuide
            }
            HomeFocus::Card { row, index } | HomeFocus::More { row, index } => {
                let more = matches!(focus, HomeFocus::More { .. });
                let Some(card) = self.card(row, index) else {
                    return false;
                };
                if more && card.more() == 0 {
                    return false;
                }
                Content::Card {
                    row,
                    key: card.key(),
                    index,
                    more,
                }
            }
        };
        self.touched = true;
        self.on_toolbar = false;
        self.content = Some(content);
        true
    }

    /// Focuses a Follow row, a member or Close in the open Carrier sheet.
    /// Returns whether the focus is one the sheet has and takes.
    pub fn set_chooser_focus(&mut self, focus: CarrierFocus) -> bool {
        let Some((_, card)) = self.chooser() else {
            return false;
        };
        let card = card.clone();
        let rows = self.follows_of(&card);
        (self.sheet.as_mut())
            .is_some_and(|sheet| sheet.chooser.set_focus(&card, rows.rows(), focus))
    }

    /// Scrolls the rows under the pointer. Returns whether they moved.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        self.touched = true;
        let before = self.viewport.offset;
        let limit = (self.content_height() - self.viewport.height).max(0.);
        self.viewport.offset = (before + delta).clamp(0., limit);
        self.viewport.offset != before
    }

    /// Scrolls one row's cards by `delta` layout units. Returns whether it
    /// moved.
    pub fn scroll_row_by(&mut self, row: HomeRow, delta: f32) -> bool {
        self.touched = true;
        let metrics = self.metrics;
        let Some(view) = self.rows.iter_mut().find(|view| view.kind == row) else {
            return false;
        };
        if metrics.card_pitch <= 0. {
            return false;
        }
        let before = view.first;
        view.first =
            (before + delta / metrics.card_pitch).clamp(0., metrics.max_first(view.cards.len()));
        view.first != before
    }

    /// Whether Home offers Open the guide: in place of rows that are empty
    /// or failed, and after the rows when the toolbar has no Switch to the
    /// Guide, since Back on Home leaves the app.
    pub fn offers_open_guide(&self) -> bool {
        match self.state() {
            HomeState::Empty | HomeState::ReadFailed => true,
            HomeState::Ready => !self.toolbar_controls.contains(ToolbarFocus::Switch),
            HomeState::Loading => false,
        }
    }

    /// Whether Open the guide follows the last row.
    fn trails_open_guide(&self) -> bool {
        !self.rows.is_empty() && self.offers_open_guide()
    }

    fn content_height(&self) -> f32 {
        let footer = if self.trails_open_guide() {
            self.metrics.footer
        } else {
            0.
        };
        self.rows.len() as f32 * self.metrics.row_pitch + footer
    }

    fn row_position(&self, row: HomeRow) -> Option<usize> {
        self.rows.iter().position(|view| view.kind == row)
    }

    fn activate(&mut self, playing: Option<&ChannelId>) -> HomeAction {
        if self.on_toolbar {
            return match self.toolbar {
                ToolbarFocus::Switch => HomeAction::ShowGuide,
                ToolbarFocus::Search => HomeAction::Search,
                ToolbarFocus::Update => HomeAction::Update,
                ToolbarFocus::Sources => HomeAction::Sources,
            };
        }
        let (row, index, more) = match &self.content {
            None => return HomeAction::None,
            Some(Content::OpenGuide) => return HomeAction::ShowGuide,
            Some(Content::Card {
                row, index, more, ..
            }) => (*row, *index, *more),
        };
        let card = match self.card(row, index) {
            None => return HomeAction::None,
            Some(HomeCard::Channel(card)) => {
                // A card from an older generation, kept until the new one's
                // read, cannot be tuned in this one.
                return match self.generation {
                    Some(generation) if generation == card.generation() => {
                        // The playing Channel wins, then the Quality Variant
                        // the Guide would tune for the family.
                        let channel = playing
                            .filter(|playing| card.holds(playing))
                            .unwrap_or_else(|| {
                                card.family()
                                    .preferred_variant(&self.preferences)
                                    .channel()
                                    .id()
                            })
                            .clone();
                        HomeAction::Tune(HomeTune {
                            generation,
                            channel,
                        })
                    }
                    _ => HomeAction::Unavailable,
                };
            }
            Some(HomeCard::Event(card)) => card,
        };
        if self.stale() {
            return HomeAction::Unavailable;
        }
        let channel = if more {
            None
        } else {
            // The playing Channel wins, then the default member.
            playing
                .filter(|playing| card.holds(playing))
                .or_else(|| card.default_member().map(|member| member.channel().id()))
                .cloned()
        };
        match (channel, self.generation) {
            (Some(channel), Some(generation)) => HomeAction::Tune(HomeTune {
                generation,
                channel,
            }),
            _ => {
                // Nothing has started or opens soon: choose a Carrier.
                self.open_sheet(CarrierChooser::open(card));
                HomeAction::None
            }
        }
    }

    fn chooser_press(&mut self, key: ScreenKey) -> HomeAction {
        let Some(sheet) = &self.sheet else {
            return HomeAction::None;
        };
        let chooser = &sheet.chooser;
        let Some(card) = self.card_for(chooser.event()).cloned() else {
            self.close_chooser();
            return HomeAction::None;
        };
        let rows = self.follows_of(&card);
        match key {
            ScreenKey::Arrow(direction) => {
                if let Some(sheet) = &mut self.sheet {
                    sheet
                        .chooser
                        .arrow(&card, rows.rows(), direction, self.metrics.chips);
                }
                HomeAction::None
            }
            ScreenKey::Activate => {
                let focus = chooser.focus().clone();
                if let CarrierFocus::Follow(slot) = focus {
                    return (rows.rows().get(slot)).and_then(|row| row.press()).map_or(
                        HomeAction::None,
                        |press| HomeAction::Follow {
                            press,
                            event: chooser.event().clone(),
                        },
                    );
                }
                self.close_chooser();
                match (focus, self.generation) {
                    (CarrierFocus::Member(_), _) if self.stale() => HomeAction::Unavailable,
                    (CarrierFocus::Member(channel), Some(generation)) => {
                        HomeAction::Tune(HomeTune {
                            generation,
                            channel,
                        })
                    }
                    _ => HomeAction::None,
                }
            }
        }
    }

    fn arrow(&mut self, direction: Direction) {
        if self.on_toolbar {
            self.toolbar_arrow(direction);
            return;
        }
        let Some(Content::Card {
            row, index, more, ..
        }) = self.content.clone()
        else {
            match (direction, self.rows.last()) {
                // From Open the guide after the rows, Up returns to the
                // last row's first card in view.
                (Direction::Up, Some(last)) => {
                    let index = (last.first.ceil() as usize).min(last.cards.len() - 1);
                    self.focus_card((self.rows.len() - 1, index, false));
                }
                (Direction::Up, None) => self.enter_toolbar(),
                _ => {}
            }
            return;
        };
        let Some(position) = self.row_position(row) else {
            return;
        };
        let len = self.rows[position].cards.len();
        let more_here = self.rows[position].cards[index].more() > 0;
        let target = match direction {
            Direction::Up if position == 0 => {
                self.enter_toolbar();
                return;
            }
            Direction::Up => self.slot_target(position, index, position - 1),
            Direction::Down if position + 1 < self.rows.len() => {
                self.slot_target(position, index, position + 1)
            }
            Direction::Down if self.trails_open_guide() => {
                self.content = Some(Content::OpenGuide);
                self.reveal(true);
                return;
            }
            Direction::Left if more => (position, index, false),
            Direction::Left if index > 0 => (position, index - 1, false),
            Direction::Right if !more && more_here => (position, index, true),
            Direction::Right if index + 1 < len => (position, index + 1, false),
            _ => return,
        };
        self.focus_card(target);
    }

    /// Up and Down keep the on-screen slot: the same distance from the
    /// first fully visible card.
    fn slot_target(&self, from: usize, index: usize, to: usize) -> (usize, usize, bool) {
        let slot = index as i64 - self.rows[from].first.ceil() as i64;
        let target = &self.rows[to];
        let index = (target.first.ceil() as i64 + slot).clamp(0, target.cards.len() as i64 - 1);
        (to, index as usize, false)
    }

    fn focus_card(&mut self, (position, index, more): (usize, usize, bool)) {
        let row = &self.rows[position];
        self.content = Some(Content::Card {
            row: row.kind,
            key: row.cards[index].key(),
            index,
            more,
        });
        self.reveal(true);
    }

    fn enter_toolbar(&mut self) {
        self.on_toolbar = true;
    }

    fn toolbar_arrow(&mut self, direction: Direction) {
        match direction {
            Direction::Left | Direction::Right => {
                if let Some(control) = self.toolbar_controls.step(self.toolbar, direction) {
                    self.toolbar = control;
                }
            }
            Direction::Down => {
                if self.content.is_none() {
                    self.content = self.first_content();
                }
                if self.content.is_some() {
                    self.on_toolbar = false;
                    self.reveal(true);
                }
            }
            Direction::Up => {}
        }
    }

    /// The first card, or the empty state's button.
    pub(super) fn first_content(&self) -> Option<Content> {
        match self.rows.first() {
            Some(row) => Some(Content::Card {
                row: row.kind,
                key: row.cards[0].key(),
                index: 0,
                more: false,
            }),
            None => self.offers_open_guide().then_some(Content::OpenGuide),
        }
    }

    /// Keeps the focused row, and the focused card within it, or Open the
    /// guide after the rows, in view.
    pub(super) fn reveal(&mut self, follow: bool) {
        let (viewport, firsts) = self.revealed(follow);
        self.viewport = viewport;
        for (row, first) in self.rows.iter_mut().zip(firsts) {
            row.first = first;
        }
    }

    /// The vertical scroll and each row's first card [`Self::reveal`] would
    /// leave.
    fn revealed(&self, follow: bool) -> (VerticalViewport, Vec<f32>) {
        let content_height = self.content_height();
        let focused = match &self.content {
            Some(Content::Card { row, index, .. }) if follow => {
                self.row_position(*row).map(|position| (position, *index))
            }
            _ => None,
        };
        let pitch = self.metrics.row_pitch;
        let footer = (follow
            && matches!(self.content, Some(Content::OpenGuide))
            && self.trails_open_guide())
        .then_some(self.rows.len() as f32 * pitch..content_height);
        let mut viewport = self.viewport;
        viewport.reveal(
            content_height,
            focused
                .map(|(position, _)| position as f32 * pitch..(position + 1) as f32 * pitch)
                .or(footer),
            0.,
            0.,
        );
        let metrics = self.metrics;
        let firsts = self
            .rows
            .iter()
            .enumerate()
            .map(|(position, row)| {
                let mut first = row.first;
                if let Some((_, index)) = focused.filter(|(focused, _)| *focused == position) {
                    let capacity = metrics.capacity();
                    first = first.clamp((index + 1).saturating_sub(capacity) as f32, index as f32);
                }
                // The row's end bounds it last, so the last card does not pull
                // the row past its end only for the next tick to pull it back.
                first.clamp(0., metrics.max_first(row.cards.len()))
            })
            .collect();
        (viewport, firsts)
    }

    /// Places focus again after the rows were rebuilt. Before the viewer
    /// touches anything it follows the first card. After, it stays on the
    /// same Event in the same row, else the same row at the clamped index,
    /// else the following row at the same slot.
    pub(super) fn replace_focus(&mut self, old: &[HomeRowView]) {
        if !self.touched {
            self.viewport.offset = 0.;
            for row in &mut self.rows {
                row.first = 0.;
            }
        }
        if !(self.touched && self.keep_focus(old)) {
            self.content = self.first_content();
        }
        self.reveal(false);
    }

    /// Finds the focused Event's place again. Returns false when focus was
    /// not on a card or no row is left to hold it.
    fn keep_focus(&mut self, old: &[HomeRowView]) -> bool {
        let (row, key, index, more) = match self.content.clone() {
            Some(Content::Card {
                row,
                key,
                index,
                more,
            }) => (row, key, index, more),
            Some(Content::OpenGuide) => return self.offers_open_guide(),
            None => return false,
        };
        let Some(old_position) = old.iter().position(|view| view.kind == row) else {
            return false;
        };
        let old_first = old[old_position].first;
        let metrics = self.metrics;
        if let Some(position) = self.row_position(row) {
            // Its row is still drawn: the card keeps its place on screen.
            // The row shifts by as many cards as the card moved along it,
            // and moves up or down with the rows above it.
            let view = &mut self.rows[position];
            let found = view.cards.iter().position(|card| key.finds(card));
            let new_index = found.unwrap_or(index.min(view.cards.len() - 1));
            view.first = (old_first + (new_index as f32 - index as f32))
                .clamp(0., metrics.max_first(view.cards.len()));
            let card = &view.cards[new_index];
            self.content = Some(Content::Card {
                row,
                key: card.key(),
                index: new_index,
                // "+N" belongs to the Event that had focus, not to the one
                // that takes its place.
                more: more && found.is_some() && card.more() > 0,
            });
            self.viewport.offset += (position as f32 - old_position as f32) * metrics.row_pitch;
            return true;
        }
        // Its row left: focus falls to the following row, or the last,
        // at the same slot. That row keeps its own scroll and shows the card.
        let Some(position) = self
            .rows
            .iter()
            .position(|view| view.kind > row)
            .or_else(|| self.rows.len().checked_sub(1))
        else {
            return false;
        };
        let slot = index as i64 - old_first.ceil() as i64;
        let target = &self.rows[position];
        let index = (target.first.ceil() as i64 + slot).clamp(0, target.cards.len() as i64 - 1);
        self.focus_card((position, index as usize, false));
        true
    }
}
