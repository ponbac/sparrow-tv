//! Following from an Event's sheet: the input that opens it on its Follow rows,
//! and a press on one, there or in the list of Follows, until its answer. What
//! is followed is the catalog's, and how Home ranks by it is `HomeScreen`'s.

use super::{Guide, Message, band::Said, follows_list::FollowsSection, source_flow::SourceFocus};
use crate::guide_view;
use rune::Tx;
use sparrow_core::{EventKey, FollowState};
use sparrow_guide_session::Shown;
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState};
use sparrow_tv_guide::home::{FollowPress, HomeFocus, HomeFollows};

/// The edit failed before the file was replaced.
pub(super) const NOT_SAVED: &str = "Couldn’t save that. Nothing changed.";
/// The file was replaced, but not made sure of on the disk.
pub(super) const UNCERTAIN: &str = "Changed for now. It may be lost after a restart.";
/// The edit would add a record past the bound.
pub(super) const FULL: &str = "This device’s Follows list is full.";
pub(crate) const FOLLOWS_OFF: &str =
    "Follows couldn’t be read, so they are off. Nothing was erased.";

/// Where a Follow press was made, which is the only sheet its words show in.
#[derive(Clone, Eq, PartialEq)]
pub(crate) enum FollowOrigin {
    /// This Event's sheet, also when it opens again.
    Event(EventKey),
    /// This opening of the list of Follows.
    List(u64),
}

/// What became of a Follow press.
pub(crate) struct FollowSaved {
    origin: FollowOrigin,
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
        self.layout.focus_visible = true;
        self.follow_sheet_opened(tx);
        true
    }

    /// A secondary press on an Event card of Home opens its sheet as the menu
    /// key does, also while the dock holds the keys.
    pub(crate) fn open_follow_sheet_at(&mut self, card: HomeFocus, tx: &mut Tx) {
        if self.activation.is_some() && self.home.open_follow_sheet_at(card) {
            self.playback.dock_focus = false;
            self.layout.focus_visible = false;
            self.follow_sheet_opened(tx);
        }
    }

    fn follow_sheet_opened(&mut self, tx: &mut Tx) {
        self.icons.navigate();
        guide_view::carrier_sheet::reveal(&self.home, tx);
        self.sync(tx.clock());
    }

    /// The Follow rows the view is about to draw, as [`Self::press_follow`]
    /// reads them.
    pub(crate) fn follow_rows(&self) -> Option<(FollowOrigin, FollowsState)> {
        let origin = match (self.open_list(), self.home.chooser()) {
            (Some(open), _) => FollowOrigin::List(open.opening),
            (None, Some((chooser, _))) => FollowOrigin::Event(chooser.event().clone()),
            (None, None) => return None,
        };
        Some((origin, self.follows.clone()))
    }

    /// Whether `press` does what its row in `origin` said it would. A change
    /// that reached the row after it was last drawn turns the press around: it
    /// would follow again, everywhere, what was just removed.
    fn means(&self, press: &FollowPress, origin: &FollowOrigin) -> bool {
        match self.follows_drawn.shown() {
            Some(Some((drawn, FollowsState::Ready(follows)))) => {
                let followed = follows.is_active(&press.target);
                drawn == origin && followed == (press.want == FollowState::Removed)
            }
            _ => false,
        }
    }

    /// Writes a Follow row's press. One is pending at a time, and a press on
    /// any Follow row meanwhile is ignored. The row changes once the catalog
    /// publishes the edit, never before. The press holds its own target, so it
    /// finishes as pressed whatever the sheet or the catalog do meanwhile.
    pub(super) fn press_follow(&mut self, press: FollowPress, origin: FollowOrigin, clock: f64) {
        if self.follow_pending || !self.means(&press, &origin) {
            return;
        }
        let Some(answer) = self.catalog.set_follow(press.target, press.want) else {
            return self.say_of_follow(NOT_SAVED, origin, clock);
        };
        // What an earlier press came to no longer describes the rows.
        if let Some((Said::Follow(..), _)) = self.band.feedback {
            self.band.feedback = None;
        }
        self.follow_pending = true;
        self.deliver(async move {
            let outcome = answer.await.ok();
            Some(Message::FollowSaved(FollowSaved { origin, outcome }))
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
        self.say_of_follow(line, saved.origin, clock);
        true
    }

    /// Takes the Follows last published. Returns whether that changed anything
    /// drawn. Home stands still under the open list: it would move its cards
    /// at each press, unseen. It takes the Follows once the list is gone.
    ///
    /// What only the Hub's writes changed came at a moment the viewer did not
    /// choose, so Home keeps it for its next rebuild and no card moves under
    /// them. An edit of the viewer's applies at once, with whatever the Hub
    /// wrote meanwhile, and so do Follows that were just read.
    pub(super) fn take_follows(&mut self, clock: f64) -> bool {
        let published = self.catalog.published_follows();
        let edited = published.edits != std::mem::replace(&mut self.follows_edits, published.edits);
        let before = std::mem::replace(&mut self.follows, published.state);
        let section = FollowsSection::of(&self.follows, &self.hub);
        if let Some(sheet) = &mut self.source.sheet
            && !section.opens()
        {
            sheet.follows = None;
            if sheet.focus == SourceFocus::SeeFollows {
                sheet.focus = SourceFocus::Ambient;
            }
        }
        if let Some(open) = self.open_list()
            && let (FollowsState::Ready(before), FollowsState::Ready(after)) =
                (&before, &self.follows)
        {
            return !open.list.reads_alike(before, after);
        }
        // The list of Follows showed what the Hub brought, so Home does too.
        let listed = self.follows_held;
        let pulled = !edited
            && !listed
            && matches!(
                (&before, &self.follows),
                (FollowsState::Ready(_), FollowsState::Ready(_))
            );
        let home = if pulled {
            self.home.stage_follows(home_follows(&self.follows))
        } else {
            self.rank_follows()
        };
        if home {
            self.sync(clock);
        }
        home && self.home_in_view()
            || self.source.sheet.is_some() && section != FollowsSection::of(&before, &self.hub)
    }

    /// Gives Home the Follows held here. Returns whether it changed.
    pub(super) fn rank_follows(&mut self) -> bool {
        self.follows_held = false;
        self.home.set_follows(home_follows(&self.follows))
    }
}

fn home_follows(follows: &FollowsState) -> HomeFollows {
    match follows {
        FollowsState::Loading => HomeFollows::Loading,
        FollowsState::Ready(follows) => HomeFollows::ready(follows),
        FollowsState::Off => HomeFollows::Off,
    }
}
