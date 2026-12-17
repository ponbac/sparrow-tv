//! Following from an Event's sheet: the keys that open it on its Follow rows,
//! and a press there until its answer. What is followed is the catalog's, and
//! how Home ranks by it is `HomeScreen`'s.

use super::{Guide, Message, band::Said};
use crate::guide_view;
use rune::Tx;
use sparrow_core::EventKey;
use sparrow_guide_session::Shown;
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState};
use sparrow_tv_guide::home::{FollowPress, HomeFollows};

/// The edit failed before the file was replaced.
pub(super) const NOT_SAVED: &str = "Couldn’t save that. Nothing changed.";
/// The file was replaced, but not made sure of on the disk.
pub(super) const UNCERTAIN: &str = "Changed for now. It may be lost after a restart.";
/// The edit would add a record past the bound.
pub(super) const FULL: &str = "This device’s Follows list is full.";

/// What became of a Follow press.
pub(crate) struct FollowSaved {
    /// The Event in whose sheet the press was made.
    event: EventKey,
    /// `None`: the catalog worker stopped and dropped the edit.
    outcome: Option<Result<Durability, FollowsError>>,
}

impl Guide {
    /// Opens the focused Event card's sheet on its first Follow row, without
    /// tuning. Only over Home itself: not while something covers it, and not
    /// while the dock holds the keys.
    pub(super) fn open_follow_sheet(&mut self, tx: &mut Tx) -> bool {
        let covered = self.fullscreen() || self.playback.menu.is_some() || self.watching();
        if self.shown != Shown::Home
            || covered
            || self.playback.dock_focus
            || !self.home.open_follow_sheet()
        {
            return false;
        }
        self.icons.navigate();
        self.layout.focus_visible = true;
        guide_view::carrier_sheet::reveal(&self.home, tx);
        self.sync(tx.clock());
        true
    }

    /// Writes a Follow row's press. One is pending at a time, and a press on
    /// any Follow row meanwhile is ignored. The row changes once the catalog
    /// publishes the edit, never before. The press holds its own target, so it
    /// finishes as pressed whatever the sheet or the catalog do meanwhile.
    pub(super) fn press_follow(&mut self, press: FollowPress, clock: f64) {
        let Some((chooser, _)) = self.home.chooser().filter(|_| !self.follow_pending) else {
            return;
        };
        let event = chooser.event().clone();
        let Some(answer) = self.catalog.set_follow(press.target, press.want) else {
            return self.say_of_follow(NOT_SAVED, event, clock);
        };
        // What an earlier press came to no longer describes the rows.
        if let Some((Said::Follow(..), _)) = self.band.feedback {
            self.band.feedback = None;
        }
        self.follow_pending = true;
        self.deliver(async move {
            let outcome = answer.await.ok();
            Some(Message::FollowSaved(FollowSaved { event, outcome }))
        });
    }

    /// Ends the pending press. The catalog publishes an edit before it answers,
    /// so the Follows read here hold it even when their own message is still on
    /// its way. Returns whether anything shown changed.
    pub(super) fn follow_saved(&mut self, saved: FollowSaved, clock: f64) -> bool {
        self.follow_pending = false;
        let changed = self.take_follows(clock);
        let line = match saved.outcome {
            // The row says the rest.
            None | Some(Ok(Durability::Durable)) => return changed,
            Some(Ok(Durability::Uncertain)) => UNCERTAIN,
            Some(Err(FollowsError::Full)) => FULL,
            Some(Err(_)) => NOT_SAVED,
        };
        self.say_of_follow(line, saved.event, clock);
        true
    }

    /// Gives Home the Follows last published. Returns whether that changed
    /// anything shown.
    pub(super) fn take_follows(&mut self, clock: f64) -> bool {
        let follows = match self.catalog.current_follows() {
            FollowsState::Loading => HomeFollows::Loading,
            FollowsState::Ready(follows) => HomeFollows::ready(&follows),
            FollowsState::Off => HomeFollows::Off,
        };
        if !self.home.set_follows(follows) {
            return false;
        }
        self.sync(clock);
        self.home_in_view()
    }
}
