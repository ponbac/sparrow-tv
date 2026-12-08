//! The list of Follows: a sheet of its own, opened from the Sources sheet's
//! See Follows and drawn in its place. It is a child of that Sources
//! session, which stays open under it with its drafts untouched.

use gpui::{Context, Div, Window};
use sparrow_installed_catalog::FollowsState;
use sparrow_tv_guide::{
    follows_list::{FollowsList, FollowsListFocus},
    guide_screen::ScreenKey,
};

use super::{FollowOrigin, GuideSurface};
use crate::guide_view::{self, SourceFocus};

/// Where a Sources session keeps the list open over it. Only
/// [`GuideSurface::open_follows`] fills it and only
/// [`GuideSurface::close_follows`] empties it.
#[derive(Default)]
pub(super) struct FollowsSlot(Option<OpenFollows>);

/// The open list and which opening of it this is.
struct OpenFollows {
    list: FollowsList,
    opening: u64,
}

impl FollowsSlot {
    pub(super) fn get(&self) -> Option<&FollowsList> {
        self.0.as_ref().map(|open| &open.list)
    }
}

impl GuideSurface {
    /// The list, while it is open over the Sources sheet.
    pub(super) fn follows_list(&self) -> Option<&FollowsList> {
        self.source.as_ref()?.follows.get()
    }

    /// Which opening of the list is open.
    pub(super) fn follows_opening(&self) -> Option<u64> {
        Some(self.source.as_ref()?.follows.0.as_ref()?.opening)
    }

    fn follows_list_mut(&mut self) -> Option<&mut FollowsList> {
        Some(&mut self.source.as_mut()?.follows.0.as_mut()?.list)
    }

    /// See Follows: opens the list on the Follows read, an empty list
    /// included, over a Sources session presented as a sheet, never over
    /// Setup. While they are still being read or are off, nothing opens,
    /// and nothing opens under the fullscreen picture, which closes the
    /// list as it arrives and would hide one opened after it.
    pub(super) fn open_follows(&mut self, cx: &mut Context<Self>) {
        if self.playback.fullscreen() || !self.sources_sheet_open() {
            return;
        }
        // The newest Follows first, by the path every reader takes, so a
        // publication whose notification has not run is in the list, and
        // Home and Sources move with it.
        self.take_follows(cx);
        let FollowsState::Ready(follows) = &self.follows else {
            return;
        };
        let list = FollowsList::new(follows);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        self.follows_openings += 1;
        source.follows.0 = Some(OpenFollows {
            list,
            opening: self.follows_openings,
        });
        cx.notify();
    }

    /// Closes the list, the one way out by every path: Back, Escape, Close,
    /// the scrim, and whatever closes or restarts the Sources session or
    /// covers it with the fullscreen picture. The Sources sheet comes back
    /// on See Follows, in view, and Home takes the Follows it was held
    /// from, including any whose notification has not run yet. The next
    /// opening starts at the top of the list.
    pub(super) fn close_follows(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if source.follows.0.take().is_none() {
            return;
        }
        self.follows_viewport = guide_view::SheetViewport::default();
        // A press on See Follows half scrolled out of view left the sheet
        // where it was; it comes back revealing it.
        source.scroll = None;
        self.take_follows(cx);
        // Focus comes back to See Follows, wherever a Hub reply moved it
        // while the list was over the sheet, unless the Follows read stopped.
        self.focus_source(SourceFocus::SeeFollows);
        self.retire_closed_follows_focus();
        cx.notify();
    }

    /// Hands focus on See Follows to Ambient once Follows are no longer
    /// read, and See Follows no longer opens anything.
    pub(super) fn retire_closed_follows_focus(&mut self) {
        if self.source_focus() == Some(SourceFocus::SeeFollows)
            && !guide_view::FollowsSection::of(&self.follows, &self.hub).opens()
        {
            self.focus_source(SourceFocus::Ambient);
        }
    }

    /// Keys in the open list: arrows move focus, Activate presses Close or
    /// the focused row. A row's press is the same write an Event sheet's
    /// Follow row makes, ignored while one is pending.
    pub(super) fn follows_key(&mut self, key: ScreenKey, cx: &mut Context<Self>) {
        let (Some(open), FollowsState::Ready(follows)) = (
            self.source
                .as_mut()
                .and_then(|source| source.follows.0.as_mut()),
            &self.follows,
        ) else {
            return;
        };
        match key {
            ScreenKey::Arrow(direction) => open.list.arrow(direction),
            ScreenKey::Activate => match open.list.focus() {
                FollowsListFocus::Close => {
                    self.close_follows(cx);
                }
                FollowsListFocus::Row(_) => {
                    let origin = FollowOrigin::List(open.opening);
                    if let Some(press) = open.list.press(follows) {
                        self.follow(press, origin, cx);
                    }
                }
            },
        }
        cx.notify();
    }

    /// A pointer or touch press in the list: it acts on what is drawn
    /// where it landed, and the list stays where it is drawn.
    pub(super) fn press_follows(&mut self, hit: FollowsListFocus, cx: &mut Context<Self>) {
        let focused = self
            .follows_list_mut()
            .is_some_and(|list| list.set_focus(hit));
        if focused {
            self.follows_viewport.hold();
            self.follows_key(ScreenKey::Activate, cx);
        }
    }

    /// The open list as drawn in the sheet region, in place of the Sources
    /// sheet.
    pub(super) fn follows_sheet(&mut self, window: &Window) -> Option<Div> {
        let layout = self.sheet_layout(window);
        // Field by field, not through `follows_list`, so the viewport can
        // be borrowed beside the list.
        let (Some(list), FollowsState::Ready(follows)) = (
            self.source.as_ref().and_then(|source| source.follows.get()),
            &self.follows,
        ) else {
            return None;
        };
        let open = guide_view::FollowsSheet {
            list,
            follows,
            words: self.follows_words(),
        };
        Some(guide_view::follows_sheet(
            layout,
            open,
            &mut self.follows_viewport,
        ))
    }
}
