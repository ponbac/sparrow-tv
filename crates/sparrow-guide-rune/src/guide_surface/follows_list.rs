//! The list of Follows, opened from the Sources sheet's See Follows and drawn
//! in that sheet's place. It is kept in the sheet, so it goes with it.

use super::{
    Guide,
    drawn::Viewport,
    follows::{FOLLOWS_OFF, FollowOrigin},
    source_flow::SourceFocus,
};
use crate::guide_view;
use rune::{Key, ScrollPos, Tx};
use sparrow_hub_client::{FollowsLine, HubState};
use sparrow_installed_catalog::FollowsState;
use sparrow_tv_guide::{
    follows_list::{FollowsList, FollowsListFocus},
    now_focus::Direction,
};

/// What the Sources sheet's Follows section shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FollowsSection {
    /// Still being read: See Follows is dimmed and takes no focus.
    Loading,
    Ready {
        teams: usize,
        titles: usize,
        /// How they stand with the saved Hub; `None` without one, when the
        /// line is as if there were no Hub at all.
        hub: Option<FollowsLine>,
    },
    /// Couldn't be read: no button.
    Off,
}

impl FollowsSection {
    pub(crate) fn of(follows: &FollowsState, hub: &HubState) -> Self {
        match follows {
            FollowsState::Loading => Self::Loading,
            FollowsState::Ready(follows) => Self::Ready {
                teams: follows.active_teams().count(),
                titles: follows.active_phrases().count(),
                hub: (hub.follows_sync()).map(|sync| sync.line(follows.waiting())),
            },
            FollowsState::Off => Self::Off,
        }
    }

    /// Whether See Follows opens the list, and so takes focus and presses.
    pub(crate) const fn opens(self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub(crate) fn line(self) -> String {
        let (teams, titles, hub) = match self {
            Self::Loading => return "Reading Follows…".to_owned(),
            Self::Off => return FOLLOWS_OFF.to_owned(),
            Self::Ready { teams, titles, hub } => (teams, titles, hub),
        };
        let counted = |count: usize, name: &str| match count {
            0 => None,
            1 => Some(format!("1 {name}")),
            _ => Some(format!("{count} {name}s")),
        };
        let followed = match (counted(teams, "team"), counted(titles, "title")) {
            (None, None) => "Nothing followed yet.".to_owned(),
            (Some(teams), Some(titles)) => format!("{teams} and {titles} followed."),
            (Some(one), None) | (None, Some(one)) => format!("{one} followed."),
        };
        match hub {
            Some(hub) => format!("{followed} {}", sentence(hub)),
            None => followed,
        }
    }
}

/// What the line adds once a Hub is saved.
const fn sentence(line: FollowsLine) -> &'static str {
    match line {
        FollowsLine::Storage => "This device couldn’t save Follows safely, so they aren’t synced.",
        FollowsLine::Unread => "This device couldn’t read all Follows from your Hub.",
        // Either more than this device keeps, or an answer too long to read,
        // which says nothing of how many it holds.
        FollowsLine::Over => "This device couldn’t take in all Follows from your Hub.",
        FollowsLine::Failed => "Couldn’t sync with your Hub. This device will try again.",
        FollowsLine::Synced => "Synced with your Hub.",
        FollowsLine::Waiting => "Waiting to sync with your Hub.",
    }
}

pub(crate) struct OpenFollows {
    pub list: FollowsList,
    /// The press that opened it. What became of a press in the list is said in
    /// this opening of it and in no later one.
    pub opening: u64,
    view: Viewport,
}

impl OpenFollows {
    /// Follows the list's scroll.
    pub(crate) fn scrolled(&self) -> impl Fn(ScrollPos) + 'static {
        let view = self.view.clone();
        move |at| {
            view.scrolled(at);
        }
    }
}

impl Guide {
    pub(crate) fn open_list(&self) -> Option<&OpenFollows> {
        self.source.sheet.as_ref()?.follows.as_ref()
    }

    fn open_list_mut(&mut self) -> Option<&mut OpenFollows> {
        self.source.sheet.as_mut()?.follows.as_mut()
    }

    /// Opens the list. Its rows are the Follows of this moment, so it first
    /// takes one the catalog published that is still on its way here.
    pub(super) fn open_follows(&mut self, opening: u64, clock: f64) {
        self.take_follows(clock);
        if let FollowsState::Ready(follows) = &self.follows
            && let Some(sheet) = &mut self.source.sheet
        {
            let list = FollowsList::new(follows);
            sheet.follows = Some(OpenFollows {
                list,
                opening,
                view: Viewport::default(),
            });
            // Also what the Hub brought and Home was keeping for the minute:
            // the list has shown it.
            self.follows_held = true;
        }
    }

    /// Back to the Sources sheet on See Follows, wherever a reply moved its
    /// focus meanwhile.
    pub(crate) fn close_follows(&mut self, tx: &mut Tx) {
        let Some(sheet) = &mut self.source.sheet else {
            return;
        };
        if sheet.follows.take().is_some() {
            sheet.focus = SourceFocus::SeeFollows;
            self.reveal_focused_source(tx);
            self.sync(tx.clock());
        }
    }

    pub(super) fn follows_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        let layout = self.layout;
        let Some(open) = self.open_list_mut() else {
            return false;
        };
        let direction = match key {
            Key::Enter if !tx.key_repeat() => {
                let focus = open.list.focus();
                if let FollowsListFocus::Row(row) = focus
                    && !open
                        .view
                        .holds(guide_view::follows_sheet::row_at(layout, row))
                {
                    self.reveal_listed(tx);
                } else {
                    self.press_listed(focus, tx);
                }
                return true;
            }
            Key::Escape if !tx.key_repeat() => {
                self.close_follows(tx);
                return true;
            }
            Key::Up => Direction::Up,
            Key::Down => Direction::Down,
            _ => return false,
        };
        open.list.arrow(direction);
        self.reveal_listed(tx);
        self.publish_focus();
        true
    }

    fn reveal_listed(&self, tx: &mut Tx) {
        if let FollowsState::Ready(follows) = &self.follows
            && let Some(open) = self.open_list()
        {
            guide_view::follows_sheet::reveal(open, follows, tx);
        }
    }

    /// A press on Close or a row, by key or by pointer. The list stays where it
    /// is drawn.
    pub(crate) fn press_listed(&mut self, focus: FollowsListFocus, tx: &mut Tx) {
        let FollowsState::Ready(follows) = self.follows.clone() else {
            return;
        };
        let Some(open) = self.open_list_mut() else {
            return;
        };
        if !open.list.set_focus(focus) {
            return;
        }
        let origin = FollowOrigin::List(open.opening);
        match open.list.press(&follows) {
            Some(press) => self.press_follow(press, origin, tx.clock()),
            None => self.close_follows(tx),
        }
        self.publish_focus();
    }
}
