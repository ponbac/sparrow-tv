//! The Interests page over Home: its keys, and how its choices are saved.

use super::*;
use crate::guide_view::interests::{row_key, stacked};
use rune::{Key, KeyEvent};
use sparrow_tv_guide::{
    home::{HomeFocus, HomeTab},
    interests::{InterestChange, InterestPlace, Interests},
    now_focus::Direction,
};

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
            .get_or_insert_with(|| Interests::new(home, self.layout.language));
        page.set_on_tabs(false);
        if self.layout.focus_visible {
            tx.scroll_into_view(row_key(page.place()));
        }
        self.hover = None;
        tx.instant();
    }

    pub(super) fn close_interests(&mut self, tx: &mut Tx) {
        if self.home.interests.take().is_some() {
            self.home.state.set_focus(HomeFocus::ShowInterests);
            tx.instant();
            self.reveal_home(tx);
        }
    }

    pub(super) fn interests_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = &event.mods;
        if mods.cmd || mods.ctrl || mods.alt || mods.logo {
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
        // Home can go back to its best event while the page is over it.
        if page.on_tabs() && !matches!(self.home.state.focus(), HomeFocus::Tab(_)) {
            self.home
                .state
                .set_focus(HomeFocus::Tab(HomeTab::Interests));
        }
        match direction {
            None if page.on_tabs() => self.activate_home(tx),
            None => self.choose_interest(),
            Some(Direction::Down) if page.on_tabs() => self.open_interests(tx),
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
                tx.scroll_into_view(row_key(page.place()));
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
        self.save_choice(change);
    }

    pub(super) fn save_choice(&mut self, change: InterestChange) {
        let save = match change {
            InterestChange::Team { name, follow } => self.catalog.follow_team(&name, follow),
            InterestChange::Topic { topic, interest } => {
                self.catalog.set_interest(&topic, interest)
            }
        };
        self.await_taste(save);
    }
}
