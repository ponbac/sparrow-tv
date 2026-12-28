//! The Interests page over Home: its keys, and how its choices are saved.

use super::*;
use crate::guide_view::interests::{LIST, row_key, stacked};
use rune::{Key, KeyEvent};
use sparrow_tv_guide::{
    home::{HomeFocus, HomeTab},
    interests::{InterestChange, InterestPlace, Interests},
    now_focus::Direction,
};
use tokio::sync::oneshot;

impl Guide {
    pub(crate) fn interests(&self) -> Option<&Interests> {
        self.home.interests.as_ref().filter(|_| self.home_open())
    }

    /// From the tab to the page, or on the page from the tabs to its rows.
    pub(super) fn open_interests(&mut self, tx: &mut Tx) {
        let home = &self.home.state;
        let page = self
            .home
            .interests
            .get_or_insert_with(|| Interests::new(home));
        page.set_on_tabs(false);
        self.hover = None;
        tx.instant();
    }

    pub(super) fn close_interests(&mut self, tx: &mut Tx) {
        if self.home.interests.take().is_some() {
            tx.instant();
            self.reveal_home(tx);
        }
    }

    pub(super) fn interests_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = &event.mods;
        if mods.cmd || mods.ctrl || mods.alt || mods.logo || self.interests().is_none() {
            return false;
        }
        let direction = match event.key {
            Key::Escape if !tx.key_repeat() => {
                self.layout.focus_visible = true;
                self.close_interests(tx);
                self.sync(tx.clock());
                return true;
            }
            Key::Enter if !tx.key_repeat() => None,
            Key::Down => Some(Direction::Down),
            Key::Up => Some(Direction::Up),
            Key::Left => Some(Direction::Left),
            Key::Right => Some(Direction::Right),
            _ => return false,
        };
        let stacked = stacked(self.layout);
        let Some(page) = &mut self.home.interests else {
            return false;
        };
        self.layout.focus_visible = true;
        self.hover = None;
        match direction {
            None if page.on_tabs() => self.activate_home(tx),
            None => self.choose_interest(),
            Some(Direction::Down) if page.on_tabs() => page.set_on_tabs(false),
            Some(direction) if page.on_tabs() => {
                self.home.state.move_focus(direction);
            }
            Some(direction) => {
                if !page.move_focus(direction, stacked) && direction == Direction::Up {
                    page.set_on_tabs(true);
                    self.home
                        .state
                        .set_focus(HomeFocus::Tab(HomeTab::Interests));
                }
                match page.place() {
                    // With the heading above it.
                    (_, 0) if !stacked => tx.scroll_to_y(LIST, 0.),
                    place => tx.scroll_into_view(row_key(place)),
                }
            }
        }
        self.sync(tx.clock());
        true
    }

    pub(crate) fn press_interest(&mut self, place: InterestPlace, tx: &mut Tx) {
        self.layout.focus_visible = false;
        if let Some(page) = &mut self.home.interests {
            page.set_place(place);
            self.choose_interest();
        }
        self.sync(tx.clock());
    }

    /// Home and the page show the choice at once, before it is saved.
    fn choose_interest(&mut self) {
        let Some(page) = &self.home.interests else {
            return;
        };
        let mut taste = self.home.state.taste().clone();
        let change = page.activate(&taste);
        change.apply(&mut taste);
        self.home.state.prefer(taste);
        let save = match change {
            InterestChange::Team { name, follow } => self.catalog.follow_team(&name, follow),
            InterestChange::Topic { key, interest } => self.catalog.set_interest(key, interest),
        };
        self.await_choice(save);
    }

    /// Until every choice is saved, the saved ones are older than what Home shows.
    pub(super) fn await_choice(&mut self, save: Option<oneshot::Receiver<bool>>) {
        if let Some(saved) = save {
            self.home.unsaved += 1;
            self.deliver(async move {
                saved.await.ok();
                Some(Message::ChoiceSaved)
            });
        } else {
            self.read_taste();
        }
    }

    pub(super) fn choice_saved(&mut self) -> bool {
        self.home.unsaved -= 1;
        self.taste_saved()
    }

    /// Takes what is saved. After a choice that could not be saved, that is the one
    /// before it.
    pub(super) fn read_taste(&mut self) {
        if self.home.unsaved == 0 {
            self.home.state.set_taste(self.catalog.taste());
        }
    }
}
