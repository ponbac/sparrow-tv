//! Home beside the Guide: which screen is shown, Home's keys, pointer and
//! actions, its reads, and Watch History as it ranks it.

use std::{collections::HashSet, sync::Arc};

use chrono::{DateTime, TimeDelta, Utc};
use gpui::{Context, MouseDownEvent, Window};
use sparrow_core::{CatalogAccess, ReceivedViewing, SportsFailure};
use sparrow_hub_client::{Enriched, HubReceivedViewings, HubState};
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState, WatchHistoryState};
use sparrow_tv_guide::{
    guide_screen::{ScreenKey, ToolbarFocus},
    home::{
        FollowPress, HomeAction, HomeFocus, HomeFollows, HomeHistory, HomeJump, HomeRead,
        HomeScreen, SportsRead, Viewed, ViewedSubject,
    },
};

use super::{FollowOrigin, GuideSurface, Layer, Said, pointer_ui::HitTarget};
use crate::guide_view::{self, CarrierHit};

/// The screen under the band's toolbar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Shown {
    Home,
    Guide,
}

impl Shown {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Guide => "guide",
        }
    }
}

/// The screen the surface opens on, and that Back returns to.
pub(super) const START: Shown = Shown::Home;

/// The toolbar controls the keyboard steps along on `shown`, left to right:
/// those its toolbar draws on `layout` that take keys. The compact Pocket
/// toolbar draws Search and then its tools; a wider band draws the Switch
/// first where it fits, and the update pill when it shows.
pub(super) fn toolbar_controls(
    layout: guide_view::Layout,
    docked: bool,
    update_pill: bool,
    shown: Shown,
) -> Vec<ToolbarFocus> {
    if layout.compact_pocket() {
        let tools = guide_view::pocket_tools(shown == Shown::Home);
        return std::iter::once(ToolbarFocus::Search)
            .chain(tools.into_iter().filter_map(guide_view::PocketTool::keyed))
            .collect();
    }
    let switch = guide_view::band::fits_switch(layout, docked).then_some(ToolbarFocus::Switch);
    let update = update_pill.then_some(ToolbarFocus::Update);
    [
        switch,
        Some(ToolbarFocus::Search),
        update,
        Some(ToolbarFocus::Sources),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The words for a Follow edit that failed before the file was replaced.
pub(super) const FOLLOW_NOT_SAVED: &str = "Couldn’t save that. Nothing changed.";
/// The file was replaced but its directory sync failed.
pub(super) const FOLLOW_UNCERTAIN: &str = "Changed for now. It may be lost after a restart.";
/// The edit would add a record past the bound.
pub(super) const FOLLOWS_FULL: &str = "This device’s Follows list is full.";

/// Follows as Home reads them.
pub(super) fn home_follows(state: &FollowsState) -> HomeFollows {
    match state {
        FollowsState::Loading => HomeFollows::Loading,
        FollowsState::Ready(follows) => HomeFollows::ready(follows),
        FollowsState::Off => HomeFollows::Off,
    }
}

/// How long after this device's clock a received viewing may have ended
/// and still count. A device whose clock runs ahead would otherwise send
/// what looks like the newest viewing, and every other one would fade
/// beside it.
const RECEIVED_AHEAD: TimeDelta = TimeDelta::hours(24);

/// Watch History as Home ranks it: this device's own, and while that is
/// read, the viewings received from the owner's other devices that ended
/// no later than [`RECEIVED_AHEAD`] after `clock`, but for any whose id
/// this device's own history holds: one it recorded that the Hub gave
/// back. A device that cannot read its own history ranks from nothing, as
/// with no Hub, and what it received waits. Ranking weighs each viewing
/// alone, so two devices that recorded one Event at the same time count
/// it twice; that is accepted for now. Also returns when the earliest
/// received viewing held back would count. The text stays in memory only.
pub(super) fn home_history(
    local: &WatchHistoryState,
    received: &[ReceivedViewing],
    clock: DateTime<Utc>,
) -> (HomeHistory, Option<DateTime<Utc>>) {
    let history = match local {
        WatchHistoryState::Loading => return (HomeHistory::Loading, None),
        WatchHistoryState::Off => return (HomeHistory::Off, None),
        WatchHistoryState::Ready(history) => history,
    };
    let mut viewed: Vec<Viewed> = history
        .records()
        .iter()
        .map(|record| {
            let channel = record.channel();
            Viewed {
                ended_at: record.ended_at(),
                watched_seconds: record.watched_seconds(),
                group: channel.group().to_owned(),
                name: channel.name().to_owned(),
                subject: channel.subject().map(|subject| ViewedSubject {
                    title: subject.title().to_owned(),
                    sides: subject
                        .home()
                        .zip(subject.away())
                        .map(|(home, away)| (home.to_owned(), away.to_owned())),
                    label: subject.label().map(str::to_owned),
                    starts_at: subject.starts_at(),
                }),
            }
        })
        .collect();
    // With nothing received, as with sharing off or no Hub, this device's
    // own history costs what it did before anything was received.
    if received.is_empty() {
        return (HomeHistory::Ready(viewed.into()), None);
    }
    let here: HashSet<&str> = (history.records().iter())
        .map(|record| record.id().as_str())
        .collect();
    let mut held_until = None::<DateTime<Utc>>;
    for viewing in received
        .iter()
        .filter(|viewing| !here.contains(viewing.id()))
    {
        let counts_from = viewing.ended_at() - RECEIVED_AHEAD;
        if counts_from > clock {
            held_until = Some(held_until.map_or(counts_from, |held| held.min(counts_from)));
        } else {
            viewed.push(received_viewed(viewing));
        }
    }
    (HomeHistory::Ready(viewed.into()), held_until)
}

/// A received viewing as Home ranks it. Its Channel is found on this
/// device, if it has it, by name and group, as one of its own; a subject
/// without a start, which only a sender other than Sparrow sends, takes
/// the viewing's.
///
/// The name is the one the sender uploaded, which the outbound screen made
/// of its Watch History's: Watched before finds a Channel only when that
/// equals this device's Watch History name for it. The catalog folds
/// compatibility forms as the screen does, but keeps the format
/// characters the screen removes (a soft hyphen, a zero-width joiner), so
/// a Channel whose name holds one is not found there, though For you
/// still counts the viewing. Accepted for now (see tv-guide's Home tests).
fn received_viewed(viewing: &ReceivedViewing) -> Viewed {
    Viewed {
        ended_at: viewing.ended_at(),
        watched_seconds: viewing.watched_seconds(),
        group: viewing.group().as_str().to_owned(),
        name: viewing.channel_name().as_str().to_owned(),
        subject: viewing.subject().map(|subject| ViewedSubject {
            title: subject.title().as_str().to_owned(),
            sides: subject
                .sides()
                .map(|(home, away)| (home.as_str().to_owned(), away.as_str().to_owned())),
            label: subject.label().map(|label| label.as_str().to_owned()),
            starts_at: subject.starts_at().unwrap_or_else(|| viewing.started_at()),
        }),
    }
}

/// The viewings received from the owner's other devices, none while
/// sharing is off.
pub(super) fn viewings(hub: &HubState) -> &[ReceivedViewing] {
    hub.received().map_or(&[], HubReceivedViewings::viewings)
}

/// What Home does when the viewings received change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReceivedChange {
    /// Nothing it ranks from changed: none were received before or after.
    Keep,
    /// Some arrived, from a read or from what an earlier run kept, and
    /// none was taken away: they wait for Home's next rebuild, so an
    /// arrival never moves a card under the viewer.
    Stage,
    /// A Clear, Off or a consent that changed took some away: Home ranks
    /// without them at once.
    Rank,
}

pub(super) fn received_change(
    before: Option<&HubReceivedViewings>,
    after: Option<&HubReceivedViewings>,
) -> ReceivedChange {
    let held = |received: Option<&HubReceivedViewings>| {
        received.is_some_and(|received| !received.viewings().is_empty())
    };
    match (before, after) {
        (before, after) if before == after => ReceivedChange::Keep,
        (Some(before), after)
            if held(Some(before)) && after.is_none_or(|after| after.forgets_since(before)) =>
        {
            ReceivedChange::Rank
        }
        (_, after) if held(after) => ReceivedChange::Stage,
        _ => ReceivedChange::Keep,
    }
}

/// The clock the merge of [`home_history`] reads, which never steps back,
/// so a clock set backwards takes nothing away that already counts; and
/// when a received viewing held back would next count. It has no `Debug`:
/// that moment is a received viewing's.
#[derive(Clone, Copy)]
pub(super) struct HistoryClock {
    clock: DateTime<Utc>,
    held_until: Option<DateTime<Utc>>,
}

impl HistoryClock {
    pub(super) const fn new(clock: DateTime<Utc>) -> Self {
        Self {
            clock,
            held_until: None,
        }
    }

    /// [`home_history`] at this clock, remembering what it held back.
    pub(super) fn merge(
        &mut self,
        local: &WatchHistoryState,
        received: &[ReceivedViewing],
    ) -> HomeHistory {
        let (history, held_until) = home_history(local, received, self.clock);
        self.held_until = held_until;
        history
    }

    /// Takes a clock update. Whether a viewing held back counts now, so
    /// the history is to be merged again.
    pub(super) fn advance(&mut self, clock: DateTime<Utc>) -> bool {
        self.clock = self.clock.max(clock);
        self.held_until.is_some_and(|held| held <= self.clock)
    }
}

impl GuideSurface {
    /// This device's history and what was received, as Home ranks them.
    fn merged_history(&mut self) -> HomeHistory {
        (self.history_clock).merge(&self.watch_history, viewings(&self.hub))
    }

    /// Ranks Home at once from this device's history and what was received.
    pub(super) fn rank_history(&mut self) {
        let history = self.merged_history();
        self.home.set_history(history);
    }

    /// Ranks Home from them at its next rebuild.
    pub(super) fn stage_history(&mut self) {
        let history = self.merged_history();
        self.home.stage_history(history);
    }

    /// Follows what was received when the Hub's state changed from one
    /// that held `before`.
    pub(super) fn follow_received(&mut self, before: Option<&HubReceivedViewings>) {
        match received_change(before, self.hub.received()) {
            ReceivedChange::Keep => {}
            ReceivedChange::Stage => self.stage_history(),
            ReceivedChange::Rank => self.rank_history(),
        }
    }

    /// Shows `shown`. The dock gives up focus, so the next key acts on
    /// the screen in view.
    pub(super) fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.pointer.hover = None;
        self.clear_dock_focus();
        if shown == Shown::Home {
            self.home.focus_content();
        }
        self.sync_view(cx);
        // `sync_view` repaints only an activated surface, and Open the guide
        // works before activation.
        cx.notify();
    }

    /// Home's geometry, and the toolbar controls each screen steps along on
    /// this layout.
    pub(super) fn sync_home_layout(&mut self, layout: guide_view::Layout, update_pill: bool) {
        let mut metrics = guide_view::home::metrics(layout.region(layout.m.guide));
        metrics.chips = guide_view::carrier_chip_lines(layout.region(layout.m.sheet));
        self.home.set_metrics(metrics);
        let docked = self.playback.docked();
        self.home
            .set_toolbar(&toolbar_controls(layout, docked, update_pill, Shown::Home));
        self.screen
            .set_toolbar(&toolbar_controls(layout, docked, update_pill, Shown::Guide));
    }

    /// Whether a window point lies in Home's region. Beside or under it, as
    /// in a short landscape phone's picture column, the gap under the
    /// toolbar or a bottom inset, nothing of Home is drawn, so a drag or
    /// wheel travel there does not scroll it.
    pub(super) fn over_home(&self, window: &Window, position: gpui::Point<gpui::Pixels>) -> bool {
        let layout = self.layout(window);
        let guide = layout.region(layout.m.guide);
        let point = guide.local([
            f32::from(position.x) / layout.unit,
            f32::from(position.y) / layout.unit,
        ]);
        guide_view::home::in_region(guide, point)
    }

    /// Whether Home shows and focuses Open the guide, the one control that
    /// works before activation.
    pub(super) fn offers_unactivated_guide(&self) -> bool {
        self.shown == Shown::Home
            && self.top_layer() == Layer::Screen
            && self.home.focus() == HomeFocus::OpenGuide
    }

    /// Keys on Home and on its Carrier sheet.
    pub(super) fn home_key(&mut self, key: ScreenKey, window: &mut Window, cx: &mut Context<Self>) {
        let playing = self.home_playing();
        let action = self.home.press(key, playing.as_ref());
        self.home_action(action, window, cx);
    }

    /// The remote's menu key and the desktop's `I`: opens the focused Event
    /// card's sheet on its first Follow row. Only on Home's own screen with
    /// nothing over it; elsewhere the key does nothing. Returns whether a
    /// sheet opened. Its callers, `host_event`, `shortcut` and the centre
    /// button's hold, return before a surface that is not activated gets
    /// here.
    pub(super) fn open_follow_sheet(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.keys_on_home() || !self.home.open_follow_sheet() {
            return false;
        }
        self.follow_sheet_opened(cx);
        true
    }

    /// Whether keys reach Home's own screen: shown, with no sheet, editor
    /// or focused dock over it.
    pub(super) fn keys_on_home(&self) -> bool {
        !self.editor_holds_keys()
            && self.top_layer() == Layer::Screen
            && self.shown == Shown::Home
            && !self.playback.dock_focused()
    }

    /// A secondary press on the desktop: on an Event card on Home it opens
    /// that card's sheet on its first Follow row, as the menu key does on a
    /// focused card, also with the dock focused. It never tunes.
    ///
    /// Every guard is checked before anything moves, so a press turned
    /// down changes nothing. All of them follow from the hit test, which is
    /// the primary press's and answers for the layer the pointer is on: it
    /// finds a Home card only on Home's own screen, with no sheet, search,
    /// editor or fullscreen picture over it. The card's own guards are
    /// `HomeScreen::open_follow_sheet_at`'s.
    pub(super) fn secondary_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(HitTarget::Home(focus)) = self.hit_test(window, event.position) else {
            return;
        };
        if self.home.open_follow_sheet_at(focus) {
            self.clear_dock_focus();
            self.follow_sheet_opened(cx);
        }
    }

    fn follow_sheet_opened(&mut self, cx: &mut Context<Self>) {
        self.carrier_viewport.follow_focus();
        self.sync_view(cx);
        cx.notify();
    }

    fn home_action(&mut self, action: HomeAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            HomeAction::None => {}
            HomeAction::Tune(tune) => self.home_tune(tune, cx),
            HomeAction::Unavailable => {
                self.show_feedback(Some("This action is unavailable."), cx);
            }
            HomeAction::ShowGuide => self.show(Shown::Guide, cx),
            HomeAction::Search => self.open_inline_search(false, window, cx),
            HomeAction::Update => self.open_sources_on_update(cx),
            HomeAction::Sources => self.open_sources(cx),
            HomeAction::Follow { press, event } => {
                self.follow(press, FollowOrigin::Event(event), cx);
            }
        }
        self.sync_view(cx);
    }

    /// Writes a Follow row's press: one edit pending at a time, and a press
    /// on any Follow row while it is pending is ignored. The press holds
    /// its target and the state wanted, so it finishes as pressed whatever
    /// the sheet or the catalog do meanwhile. The catalog publishes the
    /// outcome before it replies, so whichever of the two the surface sees
    /// first, the reply ends the pending edit with the outcome on screen.
    /// Its words name `about`, the sheet the press was made in, which each
    /// caller passes, so they show in that sheet and in no other.
    pub(super) fn follow(
        &mut self,
        press: FollowPress,
        about: FollowOrigin,
        cx: &mut Context<Self>,
    ) {
        if self.follow_edit.is_some() {
            return;
        }
        let Some(reply) = self.catalog.set_follow(press.target, press.want) else {
            self.say(Some(Said::Follow(FOLLOW_NOT_SAVED, about)), cx);
            return;
        };
        // An earlier edit's words no longer describe the row; other words
        // stay.
        if matches!(self.feedback, Some(Said::Follow(..))) {
            self.say(None, cx);
        }
        self.follow_edit = Some(cx.spawn(async move |view, cx| {
            let outcome = reply.await;
            let _ = view.update(cx, |view, cx| {
                view.follow_edit = None;
                view.take_published_follows(cx);
                let words = match outcome {
                    // A landed edit says nothing: its press cleared any
                    // earlier words.
                    Ok(Ok(Durability::Durable)) => None,
                    Ok(Ok(Durability::Uncertain)) => Some(FOLLOW_UNCERTAIN),
                    Ok(Err(FollowsError::Full)) => Some(FOLLOWS_FULL),
                    Ok(Err(_)) => Some(FOLLOW_NOT_SAVED),
                    // The catalog worker stopped and dropped the edit: it
                    // says nothing, and the row shows what the store holds.
                    Err(_) => None,
                };
                // A reply with nothing to say draws nothing: the row was
                // drawn when its Follows were taken.
                if let Some(words) = words {
                    view.say(Some(Said::Follow(words, about)), cx);
                    cx.notify();
                }
            });
        }));
    }

    /// Takes the Follows the catalog now publishes, as a publication or an
    /// edit's reply wakes the surface. Follows that only the Hub's writes
    /// changed since the surface last took them, ready before and after,
    /// changed at a moment the viewer did not choose: Home stages them for
    /// its next rebuild (see [`HomeScreen::stage_follows`]) so no card
    /// moves under the viewer. Leaving loading, and any edit of the
    /// viewer's, made on this surface or another holding the same catalog,
    /// apply at once, as [`Self::take_follows`] does.
    pub(super) fn take_published_follows(&mut self, cx: &mut Context<Self>) {
        self.take_follows_as(Taken::Published, cx);
    }

    /// Takes the Follows the catalog now publishes, as the list of Follows
    /// opens or closes. Home ranks from them at once, or holds them under
    /// an open sheet, and the Sources sheet's Follows section reads them.
    /// Follows that change nothing either shows, such as a reply's after
    /// its publication, cost no redraw.
    ///
    /// While the list of Follows is open, Home is held with the Follows it
    /// had, so nothing moves behind the list as its rows are pressed; the
    /// list's close gives them to Home. Only the list redraws, and only
    /// when a row reads otherwise.
    pub(super) fn take_follows(&mut self, cx: &mut Context<Self>) {
        self.take_follows_as(Taken::AtOnce, cx);
    }

    fn take_follows_as(&mut self, taken: Taken, cx: &mut Context<Self>) {
        // The Follows and what made them, read together. A press and a
        // change of the Hub's published before the surface woke apply
        // together, at once: Home changes under the viewer's own press.
        let published = self.catalog.published_follows();
        let pulled = published.edits == std::mem::replace(&mut self.follows_edits, published.edits);
        let before = std::mem::replace(&mut self.follows, published.state);
        if let Some(list) = self.follows_list() {
            match (&before, &self.follows) {
                // The same publication again reads alike without a look.
                (FollowsState::Ready(before), FollowsState::Ready(after))
                    if Arc::ptr_eq(before, after) || list.reads_alike(before, after) => {}
                (_, FollowsState::Ready(_)) => cx.notify(),
                // A ready list never goes back to loading or off; were it
                // to, the list has nothing to read and closes.
                _ => self.close_follows(cx),
            }
            return;
        }
        self.retire_closed_follows_focus();
        let section = |follows| guide_view::FollowsSection::of(follows, &self.hub);
        let sources = self.sources_sheet_open() && section(&before) != section(&self.follows);
        let staged = taken == Taken::Published
            && pulled
            && matches!(
                (&before, &self.follows),
                (FollowsState::Ready(_), FollowsState::Ready(_))
            );
        let follows = home_follows(&self.follows);
        let changed = if staged {
            self.home.stage_follows(follows)
        } else {
            self.home.set_follows(follows)
        };
        if changed {
            self.sync_view(cx);
            cx.notify();
        } else if sources {
            cx.notify();
        }
    }

    /// A press on Home: focus its target without revealing focus, then
    /// Activate it.
    pub(super) fn activate_home(
        &mut self,
        focus: HomeFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_dock_focus();
        if self.home.set_focus(focus) {
            self.home_key(ScreenKey::Activate, window, cx);
        }
    }

    /// A press in the open Carrier sheet.
    pub(super) fn activate_carrier(
        &mut self,
        hit: CarrierHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.home.chooser().and_then(|(_, card)| hit.focus(card));
        if let Some(focus) = focus
            && self.home.set_chooser_focus(focus)
        {
            self.home_key(ScreenKey::Activate, window, cx);
        }
    }

    /// Page keys move Home a screen of rows; Home and End reach the ends of
    /// the focused row. Keys act on what is in view, so the dock gives up
    /// focus.
    pub(super) fn home_page_key(&mut self, key: &str, cx: &mut Context<Self>) {
        self.clear_dock_focus();
        self.home.jump(match key {
            "pageup" => HomeJump::PageUp,
            "pagedown" => HomeJump::PageDown,
            "home" => HomeJump::RowStart,
            _ => HomeJump::RowEnd,
        });
        self.sync_view(cx);
    }

    /// Tab moves between Home's toolbar and its rows.
    pub(super) fn home_next_region(&mut self, cx: &mut Context<Self>) {
        self.clear_dock_focus();
        if self.home.toolbar_focus().is_some() {
            self.home.focus_content();
        } else {
            self.set_toolbar_focus(ToolbarFocus::Search);
        }
        self.sync_view(cx);
    }

    /// Sends Home's queued reads, its Events read first.
    pub(super) fn dispatch_home_reads(&mut self, cx: &Context<Self>) {
        for read in self.home.take_reads() {
            match read {
                HomeRead::Status => self.catalog.reconcile_status(),
                HomeRead::Events(read) => {
                    let unavailable = read.unavailable();
                    let run = move |core: &CatalogAccess| read.run(core);
                    self.dispatch_home_read(run, unavailable, HomeScreen::events_completed, cx);
                }
                HomeRead::Watched(read) => {
                    let unavailable = read.unavailable();
                    let run = move |core: &CatalogAccess| read.run(core);
                    self.dispatch_home_read(run, unavailable, HomeScreen::watched_completed, cx);
                }
                HomeRead::Sports(read) => self.dispatch_sports_read(read, cx),
            }
        }
        self.arm_sports_timer(cx);
    }

    /// Home asks under the Hub's permit, or without one fails at once,
    /// having sent nothing. The answer counts only under the permit Home
    /// follows when it arrives.
    fn dispatch_sports_read(&mut self, read: SportsRead, cx: &Context<Self>) {
        let request = (self.hub.permit().zip(self.catalog.hub()))
            .and_then(|(permit, hub)| hub.enrich(permit, read.events()));
        let Some((sent, request)) = request else {
            let now = cx.background_executor().now();
            let failed = read.completed(0, Err(SportsFailure::UNSTATED));
            self.home.sports_completed(failed, now);
            return;
        };
        cx.spawn(async move |view, cx| {
            let enriched = request.await;
            let _ = view.update(cx, |view, cx| {
                view.sports_read_finished(read, sent, enriched, cx);
            });
        })
        .detach();
    }

    /// Hands Home what the Hub made of `read`, whose first `sent` Events the
    /// request held, which counts only under the permit Home follows now;
    /// `None` when the request ended unanswered.
    pub(super) fn sports_read_finished(
        &mut self,
        read: SportsRead,
        sent: usize,
        enriched: Option<Enriched>,
        cx: &mut Context<Self>,
    ) {
        let outcome = (enriched.zip(self.hub.permit()))
            .and_then(|(enriched, followed)| enriched.outcome_for(followed));
        let completion = read.completed(sent, outcome.unwrap_or(Err(SportsFailure::UNSTATED)));
        let before = self.home.revision();
        let now = cx.background_executor().now();
        self.home.sports_completed(completion, now);
        if self.home.revision() == before {
            // Nothing drawn changed: no repaint, and so the timer is
            // armed here.
            self.arm_sports_timer(cx);
        } else {
            self.sync_view(cx);
        }
    }

    /// Keeps the one timer Home wants for its Sports reads, set for what
    /// remains of Home's deadline on the executor's monotonic clock, and
    /// none before the first frame or while the surface is inactive: shown
    /// again, it is set for what then remains. Only this timer starts a
    /// Sports read. Each dispatch of Home's reads, and so each frame, keeps
    /// it.
    pub(super) fn arm_sports_timer(&mut self, cx: &Context<Self>) {
        let now = cx.background_executor().now();
        let wanted = (self.activation.is_some() && self.arrival.presented)
            .then(|| self.home.arm_sports_timer(now))
            .flatten();
        if self.sports_timer.as_ref().map(|(at, _)| *at) == wanted {
            return;
        }
        self.sports_timer = wanted.map(|at| {
            let task = cx.spawn(async move |view, cx| {
                // What remains is measured when the task first runs, not
                // when it was made.
                let executor = cx.background_executor();
                executor
                    .timer(at.saturating_duration_since(executor.now()))
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.sports_timer = None;
                    let now = cx.background_executor().now();
                    view.home.sports_timer_fired(now);
                    view.dispatch_home_reads(cx);
                });
            });
            (at, task)
        });
    }

    /// Home follows the Hub's permit, which changed: a new one starts Sport
    /// over, none stops it.
    pub(super) fn follow_hub_on_home(&mut self, cx: &mut Context<Self>) {
        if self.hub.permit().is_some() {
            self.home.start_sports();
        } else {
            self.home.stop_sports();
        }
        self.sync_view(cx);
    }

    /// Runs one of Home's reads on the catalog worker and hands Home its
    /// completion, or `unavailable` when the read cannot start or is lost.
    /// What the completion changes is drawn.
    fn dispatch_home_read<C: Send + 'static>(
        &mut self,
        run: impl FnOnce(&CatalogAccess) -> C + Send + 'static,
        unavailable: C,
        complete: fn(&mut HomeScreen, C),
        cx: &Context<Self>,
    ) {
        let Some(task) = self.catalog.read(run) else {
            complete(&mut self.home, unavailable);
            return;
        };
        cx.spawn(async move |view, cx| {
            let completion = task.await.unwrap_or(unavailable);
            let _ = view.update(cx, |view, cx| {
                let before = view.home.revision();
                complete(&mut view.home, completion);
                if view.home.revision() != before {
                    view.sync_view(cx);
                }
            });
        })
        .detach();
    }

    /// The Guide region's layout.
    pub(super) fn guide_layout(&self, window: &Window) -> guide_view::Layout {
        let layout = self.layout(window);
        layout.region(layout.m.guide)
    }
}

/// How Follows the surface takes reach Home.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Taken {
    /// Woken by a publication or an edit's reply: staged when only the
    /// Hub's writes changed ready Follows since the surface last took them.
    Published,
    /// As the list of Follows opens or closes.
    AtOnce,
}

#[cfg(test)]
pub(super) mod tests {
    use chrono::{TimeDelta, Timelike, Utc};
    use gpui::{
        AppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        TestAppContext, WindowHandle, point, px,
    };
    use sparrow_core::{ChannelDirection, ChannelId, ChannelQuality};
    use sparrow_installed_catalog::{InstalledCatalog, WatchRecord, WatchRecordId, WatchedChannel};
    use std::sync::Arc;

    use sparrow_installed_playback::tv::{
        TvPlaybackCommand as Command, TvPlaybackPhase, TvPlaybackRunner,
    };
    use sparrow_tv_guide::{
        guide_screen::{ScreenFocus, ScreenKey, ToolbarFocus},
        home::{HomeCard, HomeFocus, HomeHistory, HomeRow, HomeState, Viewed},
        normalize_preference_title,
        now_focus::Direction,
    };

    use super::Shown;
    use crate::{
        Catalog, FormFactor, HostEvent, HostKey,
        guide_surface::{
            GuideSurface, Layer,
            input::tests::{
                click, docked, find, fixture_catalog, fixture_catalog_with_guide, host_event,
                launch, launch_on, layer, load_m3u, remote, show_catalog, surface, wait_until,
            },
            playback_ui::tests::{RecordingHost, playing_snapshot},
            pointer_ui::HitTarget,
        },
        guide_view::{self, CarrierHit, PocketMode},
    };

    const ORBIT: &str = "Orbit Play XYZ SE";
    const TIDE: &str = "Tidecast XYZ SE";
    const PLAIN_EVENTS: &str = "XYZ Events SE";
    const FIRST: HomeFocus = HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0,
    };

    /// A status-first Event Channel name for a match `minutes` from now.
    pub(in crate::guide_surface) fn event(home: &str, away: &str, minutes: i64) -> String {
        let now = Utc::now()
            .with_second(0)
            .unwrap()
            .with_nanosecond(0)
            .unwrap();
        event_at(home, away, now + TimeDelta::minutes(minutes))
    }

    /// A status-first Event Channel name for a match at `starts`, to the
    /// minute.
    pub(in crate::guide_surface) fn event_at(
        home: &str,
        away: &str,
        starts: chrono::DateTime<Utc>,
    ) -> String {
        format!(
            "NEXT | {home} VS {away} | {} UTC",
            starts.format("%a %d %b %H:%M")
        )
    }

    /// Two Events in Next up, both opening soon enough to tune; the first is
    /// on two services.
    fn events() -> [(String, String); 3] {
        [
            (ORBIT, event("Alpha FC", "Beta FC", 5)),
            (TIDE, event("Alpha FC", "Beta FC", 5)),
            (ORBIT, event("Gamma FC", "Delta FC", 10)),
        ]
        .map(|(group, name)| (group.to_owned(), name))
    }

    /// [`events`] in the Guide and on Home.
    pub(in crate::guide_surface) fn load_events(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> tempfile::TempDir {
        let directory = load_m3u(cx, window, &events(), true);
        let rows = window
            .update(cx, |view, _, _| view.home.rows().len())
            .unwrap();
        assert_eq!(rows, 1, "both Events are in Next up");
        directory
    }

    /// The first card's first Carrier.
    fn first_channel(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> ChannelId {
        card_channel(cx, window, 0)
    }

    /// The first Carrier of Next up's card at `index`.
    fn card_channel(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        index: usize,
    ) -> ChannelId {
        window
            .update(cx, |view, _, _| {
                let card = view
                    .home
                    .card(HomeRow::NextUp, index)
                    .and_then(HomeCard::event)
                    .unwrap();
                card.entries()[0].members()[0].channel().id().clone()
            })
            .unwrap()
    }

    /// Focuses Next up's card at `index` and activates it.
    fn activate_card(
        view: &mut GuideSurface,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<GuideSurface>,
        index: usize,
    ) {
        assert!(view.home.set_focus(HomeFocus::Card {
            row: HomeRow::NextUp,
            index,
        }));
        view.home_key(ScreenKey::Activate, window, cx);
    }

    fn shown(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Shown {
        window.update(cx, |view, _, _| view.shown).unwrap()
    }

    fn feedback(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Option<&'static str> {
        window
            .update(cx, |view, _, _| {
                view.feedback.as_ref().map(|said| said.words())
            })
            .unwrap()
    }

    /// Shows Home from the Guide with the toolbar's Switch.
    fn switch_to_home(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
            })
            .unwrap();
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_surface_opens_on_home_and_back_from_the_guide_returns_there(cx: &mut TestAppContext) {
        let host = RecordingHost::new(FormFactor::Television);
        let window = launch(cx, host.clone(), (1920., 1080.));
        let _catalog = load_events(cx, window);
        assert_eq!(shown(cx, window), Shown::Home);
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);

        // Home's "Guide" button, then Back from the Guide.
        remote(cx, window, HostKey::Arrow(Direction::Up));
        remote(cx, window, HostKey::Arrow(Direction::Left));
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Guide);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Home);
        assert_eq!(host.finishes(), 0);

        // Back from Home's toolbar returns to its rows; Back on the rows
        // leaves the app.
        remote(cx, window, HostKey::Arrow(Direction::Up));
        host_event(cx, window, HostEvent::Back);
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);
        assert_eq!(host.finishes(), 0);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Home);
        assert_eq!(host.finishes(), 1);
    }

    /// The Shield dump's Home fields name what is shown and hold no Event,
    /// service, Channel or Watch History text.
    #[gpui::test]
    fn the_dump_reports_home_by_name_only(cx: &mut TestAppContext) {
        let window = launch(
            cx,
            RecordingHost::new(FormFactor::Television),
            (1920., 1080.),
        );
        let channels = [
            (
                "Marker Play XYZ SE",
                event("Markerhome FC", "Markeraway FC", 5),
            ),
            (
                "Marker Play XYZ SE",
                event("Markerthird FC", "Markerfourth FC", 10),
            ),
            ("Marker Linear XYZ SE", "Markerlinear One".to_owned()),
        ]
        .map(|(group, name)| (group.to_owned(), name));
        let (_directory, catalog) = fixture_catalog(&channels);
        window
            .update(cx, |view, _, _| {
                view.home
                    .set_history(viewed("Marker Linear XYZ SE", "Markerlinear One"));
            })
            .unwrap();
        show_catalog(cx, window, &catalog, true);
        let (diagnostics, number) = window
            .update(cx, |view, _, _| {
                let card = view
                    .home
                    .card(HomeRow::Watched, 0)
                    .and_then(HomeCard::channel);
                (view.catalog.clone(), card.unwrap().family().number())
            })
            .unwrap();
        let (guide, _) = diagnostics.guide_diagnostics();
        assert_eq!(guide.focus_name(), "home:watched:0");
        assert_eq!(guide.channel, Some(number));
        let fields = guide.home_fields();
        assert_eq!(
            fields,
            format!(
                "screen=home home_state=ready home_rows=0,1,0,2,0 home_focus=home:watched:0 history={} home_followed=0",
                guide.home.history
            )
        );
        let shown = format!("{fields} {}", guide.focus_name());
        assert!(!shown.to_lowercase().contains("marker"), "{shown}");
    }

    /// The Guide's open row of hours stays with the Guide.
    #[gpui::test]
    fn back_on_home_passes_over_the_guides_hours(cx: &mut TestAppContext) {
        let host = RecordingHost::new(FormFactor::Handheld);
        let window = launch(cx, host.clone(), (412., 915.));
        let _catalog = load_events(cx, window);
        window
            .update(cx, |view, window, cx| {
                view.show(Shown::Guide, cx);
                view.toggle_hours(cx);
                assert!(view.hours_shown(window));
                view.show(Shown::Home, cx);
            })
            .unwrap();
        host_event(cx, window, HostEvent::Back);
        assert_eq!(host.finishes(), 1);
    }

    #[gpui::test]
    fn the_switch_shows_home_and_the_guide_in_turn(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Television, (1920., 1080.));
        let _catalog = load_events(cx, window);
        assert_eq!(shown(cx, window), Shown::Guide);

        switch_to_home(cx, window);
        // Home opens on its content, not on the Switch that showed it.
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);

        // Up reaches the toolbar's Search, and Left the Switch, which shows
        // the Guide again.
        remote(cx, window, HostKey::Arrow(Direction::Up));
        remote(cx, window, HostKey::Arrow(Direction::Left));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, HomeFocus::Toolbar(ToolbarFocus::Switch));
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Guide);

        // Activate on a card tunes it; this surface has no player.
        switch_to_home(cx, window);
        assert_eq!(feedback(cx, window), None);
        remote(cx, window, HostKey::Activate);
        assert_eq!(feedback(cx, window), Some("Playback is unavailable."));
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_search_shortcut_opens_search_from_a_home_card(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (1280., 720.));
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        cx.simulate_keystrokes(window.into(), "ctrl-k");
        assert_eq!(layer(cx, window), Layer::Search);
        cx.simulate_keystrokes(window.into(), "escape");
        assert_eq!(layer(cx, window), Layer::Screen);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    /// With the dock focused, the Search shortcut opens Search on Home and
    /// on the Guide: the dock does not take it as its own Activate.
    #[gpui::test]
    fn the_search_shortcut_opens_search_from_the_dock(cx: &mut TestAppContext) {
        for screen in [Shown::Home, Shown::Guide] {
            for keys in ["ctrl-k", "/"] {
                let host = RecordingHost::new(FormFactor::Desktop);
                let (window, _catalog) = docked_home(cx, host);
                window
                    .update(cx, |view, _, cx| view.show(screen, cx))
                    .unwrap();
                enter_dock(cx, window);
                cx.simulate_keystrokes(window.into(), keys);
                assert_eq!(layer(cx, window), Layer::Search, "{keys} on {screen:?}");
                let fullscreen = window
                    .update(cx, |view, _, _| {
                        view.playback.attempted(&Command::Fullscreen)
                    })
                    .unwrap();
                assert!(!fullscreen, "{keys} on {screen:?}");
            }
        }
    }

    /// Home with a Channel playing in the dock and focus on its Search.
    fn docked_home(
        cx: &mut TestAppContext,
        host: std::rc::Rc<RecordingHost>,
    ) -> (WindowHandle<GuideSurface>, tempfile::TempDir) {
        let window = launch(cx, host, (1280., 720.));
        let catalog = load_events(cx, window);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                assert!(view.set_toolbar_focus(ToolbarFocus::Search));
            })
            .unwrap();
        cx.run_until_parked();
        (window, catalog)
    }

    fn dock_focused(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> bool {
        window
            .update(cx, |view, _, _| view.playback.dock_focused())
            .unwrap()
    }

    /// Left from the leftmost toolbar control, the Switch, enters the dock.
    fn enter_dock(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "left");
        assert!(
            dock_focused(cx, window),
            "Left from the Switch enters the dock"
        );
    }

    #[gpui::test]
    fn left_from_homes_switch_enters_the_dock(cx: &mut TestAppContext) {
        let host = RecordingHost::new(FormFactor::Desktop);
        let (window, _catalog) = docked_home(cx, host.clone());
        cx.simulate_keystrokes(window.into(), "left");
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, HomeFocus::Toolbar(ToolbarFocus::Switch));
        assert!(!dock_focused(cx, window));
        cx.simulate_keystrokes(window.into(), "left");
        assert!(
            dock_focused(cx, window),
            "Left from the Switch enters the dock"
        );
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.screen_key_focus(), ScreenFocus::None);
            })
            .unwrap();
        // Back with the dock focused is Back on Home: it leaves the app.
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Home);
        assert_eq!(host.finishes(), 1);
    }

    /// Back from the Guide with the dock focused shows Home with its card
    /// focused, so Activate tunes the card rather than fill the screen.
    #[gpui::test]
    fn back_from_the_guide_leaves_the_dock_behind(cx: &mut TestAppContext) {
        let host = RecordingHost::new(FormFactor::Desktop);
        let (window, _catalog) = docked_home(cx, host.clone());
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
            })
            .unwrap();
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Guide);
        enter_dock(cx, window);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Home);
        assert!(!dock_focused(cx, window));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);
        remote(cx, window, HostKey::Activate);
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();
        assert_eq!(host.finishes(), 0);
    }

    /// Keys that move Home take focus out of the dock.
    #[gpui::test]
    fn homes_page_keys_and_tab_leave_the_dock(cx: &mut TestAppContext) {
        let (window, _catalog) = docked_home(cx, RecordingHost::new(FormFactor::Desktop));
        for key in ["pageup", "pagedown", "home", "end", "tab"] {
            enter_dock(cx, window);
            cx.simulate_keystrokes(window.into(), key);
            assert!(!dock_focused(cx, window), "{key}");
        }
    }

    /// Home and End reach a row's ends, and a page key a screen of rows
    /// away at the same slot, through the surface's keys.
    #[gpui::test]
    fn homes_page_keys_move_focus(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 720.));
        let _catalog = load_four(cx, window);
        let focus =
            |cx: &mut TestAppContext| window.update(cx, |view, _, _| view.home.focus()).unwrap();
        let (kinds, page) = window
            .update(cx, |view, window, _| {
                let metrics = crate::guide_view::home::metrics(view.guide_layout(window));
                let kinds: Vec<_> = view.home.rows().iter().map(|row| row.kind).collect();
                (
                    kinds,
                    ((metrics.height / metrics.row_pitch).floor() as usize).max(1),
                )
            })
            .unwrap();
        assert_eq!(
            kinds,
            [HomeRow::StartedRecently, HomeRow::NextUp, HomeRow::Later]
        );
        window
            .update(cx, |view, _, _| assert!(view.home.set_focus(FIRST)))
            .unwrap();
        cx.simulate_keystrokes(window.into(), "end");
        assert_eq!(
            focus(cx),
            HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 3
            }
        );
        cx.simulate_keystrokes(window.into(), "home");
        assert_eq!(focus(cx), FIRST);
        cx.simulate_keystrokes(window.into(), "pagedown");
        let row = kinds[(1 + page).min(kinds.len() - 1)];
        assert_eq!(focus(cx), HomeFocus::Card { row, index: 0 });
    }

    /// A press on a card while the dock has focus tunes the card.
    #[gpui::test]
    fn a_click_on_a_card_takes_focus_from_the_dock(cx: &mut TestAppContext) {
        let (window, _catalog) = docked_home(cx, RecordingHost::new(FormFactor::Desktop));
        enter_dock(cx, window);
        let card = find(cx, window, |hit| hit == Some(HitTarget::Home(FIRST)));
        click(cx, window, card);
        assert!(!dock_focused(cx, window));
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.home.focus(), FIRST);
                assert!(!view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_carrier_sheet_takes_back_and_channel_keys(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Desktop);
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        // The first card is on two services: Right reaches its "+1".
        remote(cx, window, HostKey::Arrow(Direction::Right));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(
            focus,
            HomeFocus::More {
                row: HomeRow::NextUp,
                index: 0
            }
        );
        remote(cx, window, HostKey::Activate);
        assert_eq!(layer(cx, window), Layer::Carriers);

        remote(cx, window, HostKey::Channel(ChannelDirection::Next));
        cx.simulate_keystrokes(window.into(), "ctrl-down");
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.zapped(), "the sheet swallows Channel keys");
            })
            .unwrap();
        assert_eq!(layer(cx, window), Layer::Carriers);

        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    /// Each Carrier sheet entry's detail line, by Channel Group, at
    /// `clock`, for the one Event card Home holds.
    fn entry_lines(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        clock: chrono::DateTime<chrono::FixedOffset>,
    ) -> Vec<(String, String)> {
        window
            .update(cx, |view, _, _| {
                view.set_clock(clock);
                let card = (view.home.rows().iter())
                    .flat_map(|row| row.cards.iter().filter_map(HomeCard::event))
                    .next()
                    .expect("the card");
                (card.entries().iter())
                    .map(|entry| {
                        let line = guide_view::carrier_entry_detail(entry, card, clock.to_utc());
                        (entry.group().to_owned(), line)
                    })
                    .collect()
            })
            .unwrap()
    }

    /// Home on one match listed by Channel Group at the given minutes from
    /// `now`, an optional quality prefix making two listings on one group
    /// two members of one entry.
    fn one_match(
        cx: &mut TestAppContext,
        now: chrono::DateTime<chrono::FixedOffset>,
        listings: &[(&str, &str, i64)],
    ) -> (WindowHandle<GuideSurface>, tempfile::TempDir) {
        let window = docked(cx, FormFactor::Desktop);
        window
            .update(cx, |view, _, _| {
                view.set_clock(now);
            })
            .unwrap();
        let channels: Vec<(String, String)> = (listings.iter())
            .map(|&(group, quality, minutes)| {
                let name = event_at("Alpha FC", "Beta FC", at(now, minutes));
                (
                    group.to_owned(),
                    name.replacen("| ", &format!("| {quality}"), 1),
                )
            })
            .collect();
        let directory = load_m3u(cx, window, &channels, true);
        (window, directory)
    }

    fn at(now: chrono::DateTime<chrono::FixedOffset>, minutes: i64) -> chrono::DateTime<Utc> {
        now.to_utc() + TimeDelta::minutes(minutes)
    }

    /// Noon tomorrow, or a time past it: one instant for the fixture and
    /// the surface's clock, so midnight passing while a test runs changes
    /// nothing.
    fn tomorrow_at(hour: u32, minute: u32) -> chrono::DateTime<chrono::FixedOffset> {
        (chrono::Local::now().date_naive() + chrono::Days::new(1))
            .and_hms_opt(hour, minute, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap()
            .fixed_offset()
    }

    /// A match whose first service opens with a pre-show: the card starts
    /// at the latest listing, here a 4K feed in the pre-show's own entry,
    /// and the sheet names the start an earlier entry's members share,
    /// "Started" once it has and "Starts" before, before the card's start
    /// and after it. The pre-show's entry, whose feeds start apart, names
    /// none: its chips name their own. The started pre-show is the member
    /// the card tunes.
    #[gpui::test]
    fn a_carrier_sheet_entry_reads_started_or_starts_by_its_members_start(cx: &mut TestAppContext) {
        const SOLO: &str = "Solo XYZ SE";
        let now = tomorrow_at(12, 0);
        let (window, _catalog) = one_match(
            cx,
            now,
            &[
                (ORBIT, "HD: ", -30),
                (ORBIT, "4K: ", 20),
                (TIDE, "", -10),
                (SOLO, "", 15),
            ],
        );
        window
            .update(cx, |view, _, _| {
                let card = view
                    .home
                    .card(HomeRow::NextUp, 0)
                    .and_then(HomeCard::event)
                    .expect("the card starts at its latest listing, in Next up");
                assert_eq!(card.starts_at(), at(now, 20));
                assert_eq!(card.entries()[0].members().len(), 2);
                let tunes = card.default_member().unwrap();
                assert_eq!(tunes.starts_at(), at(now, -30));
            })
            .unwrap();
        let clock = |minutes| guide_view::clock_time(at(now, minutes));
        let lines =
            |pairs: [(&str, String); 3]| pairs.map(|(group, line)| (group.to_owned(), line));
        assert_eq!(
            entry_lines(cx, window, now),
            lines([
                (ORBIT, String::new()),
                (TIDE, format!("Started {}", clock(-10))),
                (SOLO, format!("Starts {}", clock(15))),
            ])
        );
        let after_kickoff = now + TimeDelta::minutes(25);
        assert_eq!(
            entry_lines(cx, window, after_kickoff),
            lines([
                (ORBIT, String::new()),
                (TIDE, format!("Started {}", clock(-10))),
                (SOLO, format!("Started {}", clock(15))),
            ])
        );
    }

    /// A pre-show that opens before midnight for a kickoff after it reads
    /// as started on both sides of midnight, and a later entry's start
    /// names its day until that day comes.
    #[gpui::test]
    fn a_carrier_sheet_entry_reads_right_across_midnight(cx: &mut TestAppContext) {
        let now = tomorrow_at(23, 40);
        let (window, _catalog) = one_match(
            cx,
            now,
            &[(ORBIT, "", -10), (TIDE, "", 40), (PLAIN_EVENTS, "", 45)],
        );
        let clock = |minutes| guide_view::clock_time(at(now, minutes));
        assert_eq!(
            entry_lines(cx, window, now),
            [
                (ORBIT.to_owned(), format!("Started {}", clock(-10))),
                (TIDE.to_owned(), format!("Tomorrow {}", clock(40))),
                (PLAIN_EVENTS.to_owned(), String::new()),
            ]
        );
        assert_eq!(
            entry_lines(cx, window, now + TimeDelta::minutes(42)),
            [
                (ORBIT.to_owned(), format!("Started {}", clock(-10))),
                (TIDE.to_owned(), format!("Started {}", clock(40))),
                (PLAIN_EVENTS.to_owned(), String::new()),
            ]
        );
    }

    #[gpui::test]
    fn the_carrier_sheet_closes_from_its_close_button(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (1280., 720.));
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        let more = find(cx, window, |hit| {
            matches!(hit, Some(HitTarget::Home(HomeFocus::More { .. })))
        });
        click(cx, window, more);
        assert_eq!(layer(cx, window), Layer::Carriers);
        let close = find(cx, window, |hit| {
            hit == Some(HitTarget::Carrier(crate::guide_view::CarrierHit::Close))
        });
        click(cx, window, close);
        assert_eq!(layer(cx, window), Layer::Screen);
    }

    fn drag(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        from: gpui::Point<gpui::Pixels>,
        to: gpui::Point<gpui::Pixels>,
    ) {
        let events = [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers: Default::default(),
                click_count: 1,
            }),
        ];
        for event in events {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    }

    /// A window point inside what Home paints at `rect`, in Home's region:
    /// a quarter in from its left, clear of a card's "+N" chip, and halfway
    /// down.
    fn painted(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        rect: impl FnOnce(crate::guide_view::Layout, &sparrow_tv_guide::home::HomeScreen) -> [f32; 4],
    ) -> gpui::Point<gpui::Pixels> {
        window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                let [left, top, ..] = crate::guide_view::home::region(guide);
                let [x, y, width, height] = rect(guide, &view.home);
                point(
                    px((guide.origin[0] + left + x + width / 4.) * layout.unit),
                    px((guide.origin[1] + top + y + height / 2.) * layout.unit),
                )
            })
            .unwrap()
    }

    /// Where a Next up card is painted.
    fn painted_card(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        index: usize,
    ) -> gpui::Point<gpui::Pixels> {
        painted(cx, window, |layout, home| {
            crate::guide_view::home::card_rect(layout, home, 0, index)
        })
    }

    fn pointer(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, event: PlatformInput) {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_event(event, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn press(at: gpui::Point<gpui::Pixels>) -> PlatformInput {
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        })
    }

    fn release(at: gpui::Point<gpui::Pixels>) -> PlatformInput {
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: 1,
        })
    }

    const SECOND: HomeFocus = HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 1,
    };

    #[gpui::test]
    fn a_click_on_a_card_tunes_and_a_drag_from_it_does_not(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Desktop, (1280., 720.));
        let at = painted_card(cx, window, 1);
        // A drag that ends on the card it began on is still no tap.
        drag(cx, window, at, point(at.x + px(20.), at.y));
        assert!(
            sent_tunes(cx, &mut commands, false).is_empty(),
            "a drag tunes nothing"
        );

        let at = painted_card(cx, window, 1);
        click(cx, window, at);
        let second = card_channel(cx, window, 1);
        assert_eq!(sent_tunes(cx, &mut commands, true), [second]);
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, SECOND);
    }

    /// A phone's touch moves arrive as wheel travel, not as pointer moves,
    /// so the release alone tells a drag from a tap.
    #[gpui::test]
    fn a_phone_tap_tunes_and_a_release_away_from_the_press_does_not(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, (915., 412.));
        let at = painted_card(cx, window, 1);
        pointer(cx, window, press(at));
        pointer(cx, window, release(point(at.x + px(12.), at.y)));
        assert!(
            sent_tunes(cx, &mut commands, false).is_empty(),
            "a drag tunes nothing"
        );
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);

        pointer(cx, window, press(at));
        pointer(cx, window, release(at));
        let second = card_channel(cx, window, 1);
        assert_eq!(sent_tunes(cx, &mut commands, true), [second]);
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, SECOND);
    }

    /// A press holds the Event under it: when another Event takes the
    /// card's place in the same catalog, or a new catalog arrives, before
    /// the release, nothing tunes.
    #[gpui::test]
    fn a_tap_whose_card_changed_under_it_tunes_nothing(cx: &mut TestAppContext) {
        let channels = [
            (ORBIT, event("Alpha FC", "Beta FC", 5)),
            (TIDE, event("Gamma FC", "Delta FC", 6)),
            (ORBIT, event("Epsilon FC", "Zeta FC", 7)),
        ]
        .map(|(group, name)| (group.to_owned(), name));
        let (window, _catalog, mut commands) =
            surface_taking_tunes_on(cx, FormFactor::Desktop, (1280., 720.), &channels);
        let at = painted_card(cx, window, 1);
        let held = card_channel(cx, window, 1);
        pointer(cx, window, press(at));
        // Hiding the held Event's group, in the same catalog, moves the next
        // Event into its place.
        window
            .update(cx, |view, _, cx| {
                let generation = view.home.generation();
                view.set_group_exclusions([TIDE.to_owned()].into());
                view.sync_view(cx);
                assert_eq!(view.home.generation(), generation);
            })
            .unwrap();
        cx.run_until_parked();
        let moved_in = card_channel(cx, window, 1);
        assert_ne!(moved_in, held);
        pointer(cx, window, release(at));
        assert!(
            sent_tunes(cx, &mut commands, false).is_empty(),
            "another Event took the card's place"
        );

        // Unchanged, the same press tunes.
        pointer(cx, window, press(at));
        pointer(cx, window, release(at));
        assert_eq!(sent_tunes(cx, &mut commands, true), [moved_in]);

        // The same Events in a newer catalog.
        pointer(cx, window, press(at));
        let _newer = load_m3u(cx, window, &channels, true);
        pointer(cx, window, release(at));
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
        assert_eq!(
            feedback(cx, window),
            None,
            "the catalog changed under the press"
        );
    }

    /// A Home surface on the Events of [`load_events`], whose catalog's
    /// playback runner takes the commands the surface sends.
    fn surface_taking_tunes(
        cx: &mut TestAppContext,
        form: FormFactor,
        size: (f32, f32),
    ) -> (
        WindowHandle<GuideSurface>,
        tempfile::TempDir,
        tokio::sync::mpsc::Receiver<Command>,
    ) {
        surface_taking_tunes_on(cx, form, size, &events())
    }

    /// A Home surface on `channels`, whose catalog's playback runner takes
    /// the commands the surface sends.
    fn surface_taking_tunes_on(
        cx: &mut TestAppContext,
        form: FormFactor,
        size: (f32, f32),
        channels: &[(String, String)],
    ) -> (
        WindowHandle<GuideSurface>,
        tempfile::TempDir,
        tokio::sync::mpsc::Receiver<Command>,
    ) {
        // A tune's lookup runs on the catalog worker's runtime, which wakes
        // the surface's task from its own thread.
        cx.executor().allow_parking();
        let (directory, installed) = fixture_catalog(channels);
        let (runner, commands) = TvPlaybackRunner::taking_commands();
        let catalog = Arc::new(Catalog::attached(Arc::clone(&installed), runner));
        let window = launch_on(cx, RecordingHost::new(form), size, catalog);
        show_catalog(cx, window, &installed, true);
        (window, directory, commands)
    }

    /// The Channels of the tunes the runner took, waiting a moment for the
    /// catalog's query when `expected`.
    fn sent_tunes(
        cx: &mut TestAppContext,
        commands: &mut tokio::sync::mpsc::Receiver<Command>,
        expected: bool,
    ) -> Vec<ChannelId> {
        let mut tunes = Vec::new();
        for _ in 0..if expected { 400 } else { 40 } {
            cx.run_until_parked();
            while let Ok(command) = commands.try_recv() {
                if let Command::Tune { target, .. } = command {
                    tunes.push(target.channel);
                }
            }
            if !tunes.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        tunes
    }

    fn select(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        channel: Option<&ChannelId>,
        phase: TvPlaybackPhase,
    ) {
        window
            .update(cx, |view, _, cx| {
                let mut snapshot = playing_snapshot(false, phase);
                if let Some(channel) = channel {
                    snapshot.selected.as_mut().unwrap().channel = channel.clone();
                }
                view.playback_update(snapshot, cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn mode(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> PocketMode {
        window.update(cx, |view, _, _| view.pocket_mode()).unwrap()
    }

    const PORTRAIT: (f32, f32) = (412., 915.);

    /// A portrait phone opens Watch when the viewer tunes from Home, as
    /// from the Guide and Search: the owner acknowledges no command, so
    /// Watch shows whatever is selected until the owner switches.
    #[gpui::test]
    fn a_portrait_phone_opens_watch_when_a_card_tunes(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        // Another Channel plays.
        select(cx, window, None, TvPlaybackPhase::Playing);
        let channel = first_channel(cx, window);
        remote(cx, window, HostKey::Activate);
        assert_eq!(mode(cx, window), PocketMode::Watch);
        assert_eq!(sent_tunes(cx, &mut commands, true), [channel]);
    }

    /// The Guide and Search open Watch by the same rule as Home's cards.
    #[gpui::test]
    fn the_guide_and_search_open_watch_when_they_tune(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        select(cx, window, None, TvPlaybackPhase::Playing);
        let channel = first_channel(cx, window);
        window
            .update(cx, |view, _, cx| {
                view.show(Shown::Guide, cx);
                assert!(view.screen.set_focus(ScreenFocus::Board(
                    sparrow_tv_guide::now_focus::NowFocus::Channel(0)
                )));
                assert!(view.guide_tune(false, cx));
            })
            .unwrap();
        assert_eq!(mode(cx, window), PocketMode::Watch, "the Guide");
        assert_eq!(sent_tunes(cx, &mut commands, true).len(), 1);

        window
            .update(cx, |view, _, cx| {
                assert!(view.pocket.leave_watch(PocketMode::Watch));
                let generation = view.screen.generation().unwrap();
                view.search_tune(
                    sparrow_tv_guide::search::SearchTune {
                        generation,
                        channel: channel.clone(),
                    },
                    cx,
                );
            })
            .unwrap();
        assert_eq!(mode(cx, window), PocketMode::Watch, "Search");
        assert_eq!(sent_tunes(cx, &mut commands, true), [channel]);
    }

    /// Of two cards activated before either lookup completes, only the
    /// second is tuned: the viewer's last choice wins.
    #[gpui::test]
    fn of_two_cards_activated_at_once_only_the_second_tunes(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Desktop, (1280., 720.));
        let [first, second] = [0, 1].map(|index| card_channel(cx, window, index));
        assert_ne!(first, second);
        window
            .update(cx, |view, window, cx| {
                activate_card(view, window, cx, 0);
                activate_card(view, window, cx, 1);
            })
            .unwrap();
        assert_eq!(sent_tunes(cx, &mut commands, true), [second]);
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
    }

    /// Opening a Carrier sheet chooses nothing yet, so a tune whose lookup
    /// still runs is sent, as a Guide tune is when Search opens after it.
    #[gpui::test]
    fn opening_a_carrier_sheet_keeps_an_earlier_tune(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Desktop, (1280., 720.));
        let later = card_channel(cx, window, 1);
        window
            .update(cx, |view, window, cx| {
                activate_card(view, window, cx, 1);
                assert!(view.home.set_focus(HomeFocus::More {
                    row: HomeRow::NextUp,
                    index: 0,
                }));
                view.home_key(ScreenKey::Activate, window, cx);
            })
            .unwrap();
        assert_eq!(layer(cx, window), Layer::Carriers);
        assert_eq!(sent_tunes(cx, &mut commands, true), [later]);
    }

    /// A Carrier that is stopping or failed is not playing: it does not
    /// take the card's tune from the default member. A playing one does.
    #[gpui::test]
    fn only_a_playing_carrier_chooses_the_member_a_card_tunes(cx: &mut TestAppContext) {
        let failed = TvPlaybackPhase::Failed {
            failure: sparrow_installed_playback::tv::TvPlaybackFailure::SourceUnavailable,
            can_restart: true,
        };
        for phase in [TvPlaybackPhase::Stopping, failed, TvPlaybackPhase::Playing] {
            let (window, _catalog, mut commands) =
                surface_taking_tunes(cx, FormFactor::Television, (1920., 1080.));
            let (default, other) = window
                .update(cx, |view, _, _| {
                    let card = view
                        .home
                        .card(HomeRow::NextUp, 0)
                        .and_then(HomeCard::event)
                        .unwrap();
                    let member = |entry: usize| card.entries()[entry].members()[0].channel().id();
                    assert_eq!(card.default_member().unwrap().channel().id(), member(0));
                    (member(0).clone(), member(1).clone())
                })
                .unwrap();
            select(cx, window, Some(&other), phase);
            remote(cx, window, HostKey::Activate);
            let tuned = if phase == TvPlaybackPhase::Playing {
                &other
            } else {
                &default
            };
            assert_eq!(
                sent_tunes(cx, &mut commands, true),
                std::slice::from_ref(tuned),
                "{phase:?}"
            );
        }
    }

    #[gpui::test]
    fn the_selected_channels_card_shows_watch_on_a_portrait_phone_without_a_tune(
        cx: &mut TestAppContext,
    ) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        let channel = first_channel(cx, window);
        select(cx, window, Some(&channel), TvPlaybackPhase::Playing);
        remote(cx, window, HostKey::Activate);
        assert_eq!(mode(cx, window), PocketMode::Watch);
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
    }

    /// The commands the runner took, by kind.
    fn sent_commands(
        cx: &mut TestAppContext,
        commands: &mut tokio::sync::mpsc::Receiver<Command>,
    ) -> Vec<std::mem::Discriminant<Command>> {
        let mut sent = Vec::new();
        for _ in 0..40 {
            cx.run_until_parked();
            while let Ok(command) = commands.try_recv() {
                sent.push(std::mem::discriminant(&command));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        sent
    }

    /// `(selected, Stopping)` is the owner switching to that Channel, which
    /// it starts once the old session stops. Its card sends nothing, since
    /// the owner turns a same-Channel tune into Fullscreen
    /// (`a_tune_of_the_channel_being_switched_to_fills_the_screen` pins the
    /// owner's side), and on a portrait phone shows Watch.
    #[gpui::test]
    fn the_card_of_the_channel_being_switched_to_sends_nothing(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Television, (1920., 1080.));
        let channel = first_channel(cx, window);
        select(cx, window, Some(&channel), TvPlaybackPhase::Stopping);
        remote(cx, window, HostKey::Activate);
        assert!(sent_commands(cx, &mut commands).is_empty());

        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        let channel = first_channel(cx, window);
        select(cx, window, Some(&channel), TvPlaybackPhase::Stopping);
        remote(cx, window, HostKey::Activate);
        assert!(sent_commands(cx, &mut commands).is_empty());
        assert_eq!(mode(cx, window), PocketMode::Watch);
    }

    /// A card activated while another card's lookup runs supersedes it,
    /// even when it sends nothing itself.
    #[gpui::test]
    fn an_activation_that_sends_nothing_still_drops_an_earlier_lookup(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        let playing = card_channel(cx, window, 0);
        select(cx, window, Some(&playing), TvPlaybackPhase::Playing);
        window
            .update(cx, |view, window, cx| {
                activate_card(view, window, cx, 1);
                activate_card(view, window, cx, 0);
            })
            .unwrap();
        assert_eq!(mode(cx, window), PocketMode::Watch);
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
    }

    /// The selected Channel's failure is shown again, never tuned over.
    #[gpui::test]
    fn the_failed_channels_card_shows_its_failure(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Television, (1920., 1080.));
        let channel = first_channel(cx, window);
        let failed = || TvPlaybackPhase::Failed {
            failure: sparrow_installed_playback::tv::TvPlaybackFailure::SourceUnavailable,
            can_restart: true,
        };
        select(cx, window, Some(&channel), failed());
        remote(cx, window, HostKey::Activate);
        let mut sent = Vec::new();
        while let Ok(command) = commands.try_recv() {
            sent.push(std::mem::discriminant(&command));
        }
        assert_eq!(sent, [std::mem::discriminant(&Command::Fullscreen)]);
        assert!(sent_tunes(cx, &mut commands, false).is_empty());

        let (window, _catalog, mut commands) =
            surface_taking_tunes(cx, FormFactor::Handheld, PORTRAIT);
        let channel = first_channel(cx, window);
        select(cx, window, Some(&channel), failed());
        remote(cx, window, HostKey::Activate);
        assert_eq!(mode(cx, window), PocketMode::Watch);
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
    }

    /// Four Events in Next up, which a phone cannot show at once, one
    /// started and one Later.
    fn load_four(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> tempfile::TempDir {
        let channels: Vec<_> = (0..4)
            .map(|index| {
                (
                    ORBIT.to_owned(),
                    event(&format!("Team{index} FC"), "Rival FC", 5 + index),
                )
            })
            .chain([
                (ORBIT.to_owned(), event("Early FC", "Rival FC", -10)),
                (ORBIT.to_owned(), event("Late FC", "Rival FC", 180)),
            ])
            .collect();
        load_m3u(cx, window, &channels, true)
    }

    /// What Home's hit test finds at a point in Home's own region.
    fn home_hit(view: &GuideSurface, window: &gpui::Window, [x, y]: [f32; 2]) -> Option<HomeFocus> {
        let layout = view.layout(window);
        let guide = layout.region(layout.m.guide);
        let [left, top, ..] = crate::guide_view::home::region(guide);
        crate::guide_view::home::hit(guide, &view.home, [x + left, y + top])
    }

    #[gpui::test]
    fn presses_beside_below_or_left_of_what_home_draws_hit_nothing(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Handheld), (915., 412.));
        let _catalog = load_four(cx, window);
        window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                let metrics = crate::guide_view::home::metrics(guide);
                // The row scrolled by exactly one card draws from its second.
                assert!(view.home.scroll_row_by(HomeRow::NextUp, metrics.card_pitch));
                assert_eq!(view.home.rows()[1].first, 1.);
                let [gutter, card_top, _, card_height] =
                    crate::guide_view::home::card_rect(guide, &view.home, 1, 1);
                let y = card_top + card_height / 2.;
                assert!(home_hit(view, window, [gutter + 2., y]).is_some());
                // The first card is off screen to the left: neither the
                // gutter nor the picture column beside Home reaches it.
                assert_eq!(home_hit(view, window, [1., y]), None);
                assert_eq!(home_hit(view, window, [-20., y]), None);
                // Below Home's region nothing of it is drawn, though the
                // next row's card runs on there.
                let [_, later_top, _, later_height] =
                    crate::guide_view::home::card_rect(guide, &view.home, 2, 0);
                let below = (metrics.height + 1.).max(later_top + 1.);
                assert!(below < later_top + later_height, "{below} {later_top}");
                assert_eq!(home_hit(view, window, [gutter + 2., below]), None);
                let region = crate::guide_view::home::region(guide);
                let guide_point = [gutter + 2., below + region[1]];
                assert_eq!(
                    crate::guide_view::home::row_hit(guide, &view.home, guide_point),
                    None
                );
            })
            .unwrap();
        // The lower row's card is drawn, running on below Home's region.
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let (unit, region_bottom) = window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                let [_, top, _, height] = crate::guide_view::home::region(guide);
                (layout.unit, (guide.origin[1] + top + height) * layout.unit)
            })
            .unwrap();
        let Some(card) = painted_bounds(cx, window, crate::guide_view::home::card_selector(2, 0))
        else {
            return;
        };
        assert!(f32::from(card.top()) < region_bottom - unit);
        assert!(f32::from(card.bottom()) > region_bottom);
    }

    /// Where the element of a debug selector was painted, in window pixels.
    /// GPUI records it only where its debug assertions are on.
    pub(in crate::guide_surface) fn painted_bounds(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        selector: String,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        let bounds =
            gpui::VisualTestContext::from_window(window.into(), cx).debug_bounds(selector.leak());
        assert!(
            bounds.is_some() || !cfg!(debug_assertions),
            "the element is drawn"
        );
        bounds
    }

    /// Home's scroll offset and each row's first card.
    fn home_scroll(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Vec<f32> {
        window
            .update(cx, |view, _, _| {
                std::iter::once(view.home.scroll_offset())
                    .chain(view.home.rows().iter().map(|row| row.first))
                    .collect()
            })
            .unwrap()
    }

    fn wheel(at: gpui::Point<gpui::Pixels>, [x, y]: [f32; 2]) -> PlatformInput {
        PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(point(px(x), px(y))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
        })
    }

    /// Points the pointer finds nothing at, outside Home's region and in
    /// it, with Home's region in window pixels as `[left, top, right,
    /// bottom]`.
    fn empty_points(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> (Vec<[f32; 2]>, gpui::Point<gpui::Pixels>, [f32; 4]) {
        window
            .update(cx, |view, window, _| {
                let size = window.viewport_size();
                let mut points = Vec::new();
                for y in (0..f32::from(size.height) as i32).step_by(6) {
                    for x in (0..f32::from(size.width) as i32).step_by(6) {
                        let at = point(px(x as f32), px(y as f32));
                        if view.hit_test(window, at).is_none() {
                            points.push(at);
                        }
                    }
                }
                let (inside, outside): (Vec<_>, Vec<_>) = points
                    .into_iter()
                    .partition(|at| view.over_home(window, *at));
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                let [left, top, width, height] = crate::guide_view::home::region(guide);
                let [x, y] = [guide.origin[0] + left, guide.origin[1] + top];
                let home = [x, y, x + width, y + height].map(|edge| edge * layout.unit);
                let outside = outside
                    .into_iter()
                    .map(|at| [f32::from(at.x), f32::from(at.y)])
                    .collect();
                (outside, inside[inside.len() / 2], home)
            })
            .unwrap()
    }

    /// The middle one of `points` that `wanted` accepts.
    fn one_of(points: &[[f32; 2]], wanted: impl Fn([f32; 2]) -> bool, region: &str) -> [f32; 2] {
        let matching: Vec<_> = points.iter().copied().filter(|at| wanted(*at)).collect();
        assert!(!matching.is_empty(), "no empty point in {region}");
        matching[matching.len() / 2]
    }

    /// Outside Home's region, in the picture column of a short landscape
    /// phone, the gap under its toolbar or a bottom inset, a drag or wheel
    /// travel leaves Home's scroll alone; inside it, they scroll Home.
    #[gpui::test]
    fn only_gestures_in_homes_region_scroll_it(cx: &mut TestAppContext) {
        // A phone takes drags as wheel travel.
        let window = launch(cx, RecordingHost::new(FormFactor::Handheld), (915., 412.));
        let _catalog = load_four(cx, window);
        window
            .update(cx, |view, window, cx| {
                let insets = crate::host::Insets {
                    bottom: 40.,
                    ..Default::default()
                };
                view.host_event(HostEvent::Insets(insets), window, cx);
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let (outside, inside, [left, top, right, bottom]) = empty_points(cx, window);
        let across = |x: f32| x > left && x < right;
        let along = |y: f32| y > top && y < bottom;
        let beside = one_of(
            &outside,
            |[x, y]| x < left && along(y),
            "the picture column",
        );
        // The sample row just above Home's top, under the toolbar.
        let under = |y: f32| y < top && y >= top - 6.;
        let gap = one_of(
            &outside,
            |[x, y]| under(y) && across(x),
            "the gap under the toolbar",
        );
        let below = one_of(
            &outside,
            |[x, y]| y > bottom && across(x),
            "the bottom inset",
        );
        let before = home_scroll(cx, window);
        for [x, y] in [beside, gap, below] {
            pointer(cx, window, wheel(point(px(x), px(y)), [-90., -90.]));
            assert_eq!(home_scroll(cx, window), before, "at {x}, {y}");
        }
        pointer(cx, window, wheel(inside, [0., -90.]));
        assert_ne!(home_scroll(cx, window), before, "inside, travel scrolls");

        // A desktop window drags with the mouse: from the gap under the
        // toolbar nothing moves.
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 560.));
        let _catalog = load_four(cx, window);
        let (outside, inside, [left, top, right, _]) = empty_points(cx, window);
        let before = home_scroll(cx, window);
        let [x, y] = one_of(
            &outside,
            |[x, y]| y < top && y >= top - 6. && x > left && x < right,
            "the gap under the toolbar",
        );
        let gap = point(px(x), px(y));
        let up = |at: gpui::Point<gpui::Pixels>| point(at.x, at.y - px(90.));
        drag(cx, window, gap, up(gap));
        pointer(cx, window, wheel(gap, [0., -90.]));
        assert_eq!(home_scroll(cx, window), before, "at {gap:?}");
        drag(cx, window, inside, up(inside));
        assert_ne!(home_scroll(cx, window), before, "inside, a drag scrolls");
    }

    /// One Event on Carriers of one service a minute apart, one per quality
    /// prefix, so its one entry's chips each name their own start.
    fn one_service(qualities: &[&str]) -> Vec<(String, String)> {
        qualities
            .iter()
            .enumerate()
            .map(|(index, quality)| {
                let name = event("Alpha FC", "Beta FC", 5 + index as i64);
                (
                    ORBIT.to_owned(),
                    name.replacen("| ", &format!("| {quality}"), 1),
                )
            })
            .collect()
    }

    /// Opens a Next up card's Carrier sheet from its "+N" chip.
    pub(in crate::guide_surface) fn open_carriers(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        index: usize,
    ) {
        window
            .update(cx, |view, _, _| {
                assert!(view.home.set_focus(HomeFocus::More {
                    row: HomeRow::NextUp,
                    index,
                }));
            })
            .unwrap();
        remote(cx, window, HostKey::Activate);
        assert_eq!(layer(cx, window), Layer::Carriers);
        cx.refresh().unwrap();
        cx.run_until_parked();
    }

    fn chooser_focus(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Option<(usize, usize)> {
        window
            .update(cx, |view, _, _| {
                let (chooser, card) = view.home.chooser().unwrap();
                chooser.position(card)
            })
            .unwrap()
    }

    /// Every chip the remote can focus is drawn where a press reaches it,
    /// however many there are: on the TV five chips with their own starts
    /// run past one line, on a tablet three do.
    #[gpui::test]
    fn every_chip_of_the_carrier_sheet_can_be_focused_and_pressed(cx: &mut TestAppContext) {
        for (form, size, qualities) in [
            (
                FormFactor::Television,
                (1920., 1080.),
                &["", "SD: ", "HD: ", "FHD: ", "4K: "][..],
            ),
            (
                FormFactor::Handheld,
                (600., 900.),
                &["", "HD: ", "4K: "][..],
            ),
        ] {
            let window = launch(cx, RecordingHost::new(form), size);
            let _catalog = load_m3u(cx, window, &one_service(qualities), true);
            open_carriers(cx, window, 0);
            let members = window
                .update(cx, |view, _, _| {
                    let (_, card) = view.home.chooser().unwrap();
                    assert_eq!(card.entries().len(), 1, "one service");
                    assert!(card.entries()[0].mixed_starts());
                    card.entries()[0].members().len()
                })
                .unwrap();
            assert_eq!(members, qualities.len(), "{size:?}");
            // The sheet opens on the highest quality, the last chip; the
            // remote reaches each chip in turn, and each is under a press.
            assert_eq!(chooser_focus(cx, window), Some((0, members - 1)));
            for _ in 1..members {
                remote(cx, window, HostKey::Arrow(Direction::Left));
            }
            for member in 0..members {
                if member > 0 {
                    remote(cx, window, HostKey::Arrow(Direction::Right));
                }
                assert_eq!(chooser_focus(cx, window), Some((0, member)), "{size:?}");
                // A press on the chip, drawn inside the sheet, reaches it.
                find(cx, window, |hit| {
                    hit == Some(HitTarget::Carrier(CarrierHit::Member(0, member)))
                });
            }
        }
    }

    /// The member whose chip is drawn nearest below `at`, straight down.
    fn chip_below(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        at: gpui::Point<gpui::Pixels>,
        from: usize,
    ) -> Option<usize> {
        window
            .update(cx, |view, window, _| {
                (1..200).find_map(|step| {
                    let below = point(at.x, at.y + px(step as f32 * 2.));
                    match view.hit_test(window, below) {
                        Some(HitTarget::Carrier(CarrierHit::Member(0, member)))
                            if member != from =>
                        {
                            Some(member)
                        }
                        _ => None,
                    }
                })
            })
            .unwrap()
    }

    /// Up and Down move by drawn line inside an entry whose chips wrap:
    /// Down from the first line focuses the chip drawn right under it, and
    /// Up from there returns, then reaches the close button.
    #[gpui::test]
    fn up_and_down_move_by_drawn_line_across_wrapped_chips(cx: &mut TestAppContext) {
        let qualities = ["", "SD: ", "HD: ", "FHD: ", "4K: "];
        let window = launch(
            cx,
            RecordingHost::new(FormFactor::Television),
            (1920., 1080.),
        );
        let _catalog = load_m3u(cx, window, &one_service(&qualities), true);
        open_carriers(cx, window, 0);
        for _ in 1..qualities.len() {
            remote(cx, window, HostKey::Arrow(Direction::Left));
        }
        assert_eq!(chooser_focus(cx, window), Some((0, 0)));
        let first = find(cx, window, |hit| {
            hit == Some(HitTarget::Carrier(CarrierHit::Member(0, 0)))
        });
        let below = chip_below(cx, window, first, 0).expect("the chips wrap");
        assert!(below > 1, "the first line holds more than one chip");
        remote(cx, window, HostKey::Arrow(Direction::Down));
        assert_eq!(chooser_focus(cx, window), Some((0, below)));
        remote(cx, window, HostKey::Arrow(Direction::Up));
        assert_eq!(chooser_focus(cx, window), Some((0, 0)));
        remote(cx, window, HostKey::Arrow(Direction::Up));
        assert_eq!(chooser_focus(cx, window), None, "the close button");
    }

    const SERVICES: usize = 20;

    /// Two Events in Next up, each on more services than a Carrier sheet
    /// shows at once.
    fn many_services() -> Vec<(String, String)> {
        ["Alpha FC", "Gamma FC"]
            .into_iter()
            .enumerate()
            .flat_map(|(at, home)| {
                (0..SERVICES).map(move |service| {
                    (
                        format!("Service{service} XYZ SE"),
                        event(home, "Rival FC", 5 + at as i64),
                    )
                })
            })
            .collect()
    }

    /// What the Carrier sheet's hit test finds at a point in the sheet area.
    fn sheet_hit(
        view: &GuideSurface,
        window: &gpui::Window,
        point: [f32; 2],
    ) -> Option<CarrierHit> {
        let layout = view.layout(window);
        let sheet = layout.region(layout.m.sheet);
        let (_, card) = view.home.chooser()?;
        let follows = view.home.sheet_follows()?;
        crate::guide_view::carrier_sheet_hit(sheet, card, &follows, &view.carrier_viewport, point)
    }

    #[gpui::test]
    fn a_closed_carrier_sheet_forgets_its_scroll(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1920., 1080.));
        let _catalog = load_m3u(cx, window, &many_services(), true);
        open_carriers(cx, window, 0);
        assert_eq!(chooser_focus(cx, window), Some((0, 0)));
        // The wheel takes the first sheet's list down, away from its focus.
        window
            .update(cx, |view, _, _| view.carrier_viewport.scroll(8.))
            .unwrap();
        cx.refresh().unwrap();
        cx.run_until_parked();
        let close = find(cx, window, |hit| {
            hit == Some(HitTarget::Carrier(CarrierHit::Close))
        });
        click(cx, window, close);
        assert_eq!(layer(cx, window), Layer::Screen);
        cx.refresh().unwrap();
        cx.run_until_parked();
        // The next card's sheet, opened by pointer, shows its own focus.
        let more = find(cx, window, |hit| {
            hit == Some(HitTarget::Home(HomeFocus::More {
                row: HomeRow::NextUp,
                index: 1,
            }))
        });
        click(cx, window, more);
        assert_eq!(layer(cx, window), Layer::Carriers);
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(chooser_focus(cx, window), Some((0, 0)));
        find(cx, window, |hit| {
            hit == Some(HitTarget::Carrier(CarrierHit::Member(0, 0)))
        });
    }

    #[gpui::test]
    fn the_carrier_sheet_hits_only_what_it_draws(cx: &mut TestAppContext) {
        let window = launch(
            cx,
            RecordingHost::new(FormFactor::Television),
            (1920., 1080.),
        );
        let _catalog = load_m3u(cx, window, &many_services(), true);
        open_carriers(cx, window, 0);
        window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let sheet = layout.region(layout.m.sheet);
                let x = sheet.width - sheet.sheet_width() / 2.;
                // The last entry in sight is cut by the sheet's bottom: it is
                // drawn there, so a press there reaches it, and below the
                // sheet nothing does.
                let bottom = sheet.height - 2.;
                let Some(CarrierHit::Member(last, 0)) = sheet_hit(view, window, [x, bottom]) else {
                    panic!("an entry at the sheet's bottom");
                };
                assert!(last + 1 < SERVICES, "more entries follow below the sheet");
                assert_eq!(sheet_hit(view, window, [x, sheet.height + 20.]), None);
            })
            .unwrap();
    }

    /// The entry the sheet's bottom cuts is drawn there, and a press on
    /// its visible part chooses it. At this window's height the sheet's
    /// bottom falls inside an entry.
    #[gpui::test]
    fn the_carrier_sheets_cut_entry_is_drawn_and_takes_a_press(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) =
            surface_taking_tunes_on(cx, FormFactor::Desktop, (1920., 1015.), &many_services());
        open_carriers(cx, window, 0);
        let (last, channel, unit, sheet_bottom, at) = window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let sheet = layout.region(layout.m.sheet);
                let x = sheet.width - sheet.sheet_width() / 2.;
                let y = sheet.height - 2.;
                let Some(CarrierHit::Member(last, 0)) = sheet_hit(view, window, [x, y]) else {
                    panic!("an entry at the sheet's bottom");
                };
                let (_, card) = view.home.chooser().unwrap();
                let channel = card.entries()[last].members()[0].channel().id().clone();
                let [left, top] = sheet.origin;
                let bottom = (top + sheet.height) * layout.unit;
                let at = point(px((left + x) * layout.unit), px((top + y) * layout.unit));
                (last, channel, layout.unit, bottom, at)
            })
            .unwrap();
        // Where GPUI records painted bounds, the entry is drawn across the
        // sheet's bottom, under the point pressed below.
        if let Some(entry) =
            painted_bounds(cx, window, crate::guide_view::carrier_entry_selector(last))
        {
            assert!(f32::from(entry.top()) < sheet_bottom - unit, "{entry:?}");
            assert!(f32::from(entry.bottom()) > sheet_bottom, "{entry:?}");
            assert!(entry.contains(&at), "{entry:?} {at:?}");
        }
        click(cx, window, at);
        assert_eq!(sent_tunes(cx, &mut commands, true), [channel]);
    }

    /// Focus moved down a list of entries is revealed, however tall the
    /// entries above it are.
    #[gpui::test]
    fn the_carrier_sheet_reveals_the_focused_entry(cx: &mut TestAppContext) {
        let window = launch(
            cx,
            RecordingHost::new(FormFactor::Television),
            (1920., 1080.),
        );
        let _catalog = load_m3u(cx, window, &many_services(), true);
        open_carriers(cx, window, 0);
        for entry in 1..SERVICES {
            remote(cx, window, HostKey::Arrow(Direction::Down));
            cx.refresh().unwrap();
            cx.run_until_parked();
            assert_eq!(chooser_focus(cx, window), Some((entry, 0)));
            let layout = window
                .update(cx, |view, window, _| view.layout(window))
                .unwrap();
            let sheet = layout.region(layout.m.sheet);
            let x = sheet.width - sheet.sheet_width() / 2.;
            // The whole entry is in view: hits at the top and bottom of it.
            let rows: Vec<_> = (0..(sheet.height as usize))
                .filter(|y| {
                    window
                        .update(cx, |view, window, _| {
                            sheet_hit(view, window, [x, *y as f32])
                                == Some(CarrierHit::Member(entry, 0))
                        })
                        .unwrap()
                })
                .collect();
            assert!(rows.len() >= 119, "entry {entry} shows {} rows", rows.len());
        }
    }

    /// The Carrier sheet stills what moves under it, as the other sheets do.
    #[gpui::test]
    fn an_open_carrier_sheet_holds_the_minute_the_toolbar_and_the_backdrop(
        cx: &mut TestAppContext,
    ) {
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 720.));
        let _catalog = load_events(cx, window);
        open_carriers(cx, window, 0);
        window
            .update(cx, |view, _, _| {
                assert!(view.toolbar_covered());
                assert!(view.backdrop_paused());
                let clock = view.now + TimeDelta::seconds(60);
                view.minute_boundary(clock);
                assert!(
                    view.minute_tick.is_none(),
                    "no minute animation under the sheet"
                );
                assert!(view.home.close_chooser());
                assert!(!view.toolbar_covered());
                assert!(!view.backdrop_paused());
                view.minute_boundary(clock + TimeDelta::seconds(60));
                assert!(view.minute_tick.is_some());
            })
            .unwrap();
    }

    #[gpui::test]
    fn fullscreen_closes_the_carrier_sheet(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 720.));
        let _catalog = load_events(cx, window);
        open_carriers(cx, window, 0);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(!chooser_open(cx, window));
        assert_ne!(layer(cx, window), Layer::Carriers);
    }

    fn chooser_open(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> bool {
        window
            .update(cx, |view, _, _| view.home.chooser().is_some())
            .unwrap()
    }

    /// A catalog that failed to start before the surface was ever activated.
    fn failed_before_activation(
        cx: &mut TestAppContext,
        host: std::rc::Rc<RecordingHost>,
    ) -> WindowHandle<GuideSurface> {
        let window = launch(cx, host, (1280., 720.));
        window
            .update(cx, |view, _, cx| {
                view.catalog_update(None, crate::Phase::StartupFailed, 0, None, false, cx);
                assert_eq!(view.activation, None);
                assert_eq!(view.home.state(), HomeState::ReadFailed);
                assert_eq!(view.home.focus(), HomeFocus::OpenGuide);
            })
            .unwrap();
        cx.run_until_parked();
        window
    }

    /// Open the guide, and Back, work on a surface whose catalog failed to
    /// start before activation; nothing that needs the catalog does.
    #[gpui::test]
    fn open_the_guide_works_before_activation_after_a_failed_start(cx: &mut TestAppContext) {
        let host = RecordingHost::new(FormFactor::Desktop);
        let window = failed_before_activation(cx, host.clone());
        assert_eq!(drawn(cx, window), "home");
        host_event(
            cx,
            window,
            HostEvent::Key {
                key: HostKey::Activate,
                held: false,
            },
        );
        assert_eq!(drawn(cx, window), "guide");
        escape(cx, window);
        assert_eq!(drawn(cx, window), "home");

        let button = painted(cx, window, |layout, home| {
            crate::guide_view::home::button_bounds(layout, home).unwrap()
        });
        click(cx, window, button);
        assert_eq!(drawn(cx, window), "guide");
        host_event(cx, window, HostEvent::Back);
        assert_eq!(drawn(cx, window), "home");
        escape(cx, window);
        assert_eq!(drawn(cx, window), "home");
        assert_eq!(host.finishes(), 0, "Escape does not leave the app");
        host_event(cx, window, HostEvent::Back);
        assert_eq!(host.finishes(), 1);
    }

    /// The screen the surface last drew.
    fn drawn(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> &'static str {
        window
            .update(cx, |view, _, _| view.catalog.guide.lock().unwrap().screen)
            .unwrap()
    }

    fn escape(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        let event = gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        window
            .update(cx, |view, window, cx| view.key(&event, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// The shown screen's focused toolbar control, if any.
    fn toolbar_focus(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Option<ToolbarFocus> {
        window
            .update(cx, |view, _, _| match view.shown {
                Shown::Home => match view.home.focus() {
                    HomeFocus::Toolbar(control) => Some(control),
                    _ => None,
                },
                Shown::Guide => match view.screen.focus() {
                    ScreenFocus::Toolbar(control) => Some(control),
                    _ => None,
                },
            })
            .unwrap()
    }

    /// The compact toolbar's tools a pointer finds across the top of the
    /// window.
    fn drawn_tools(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Vec<crate::guide_view::PocketTool> {
        window
            .update(cx, |view, window, _| {
                let mut tools = Vec::new();
                for y in (0..200).step_by(4) {
                    for x in (0..412).step_by(4) {
                        let at = point(px(x as f32), px(y as f32));
                        if let Some(HitTarget::Tool(tool)) = view.hit_test(window, at)
                            && !tools.contains(&tool)
                        {
                            tools.push(tool);
                        }
                    }
                }
                tools
            })
            .unwrap()
    }

    /// The compact toolbar's keys step only along the controls it draws:
    /// Search and Sources on the Guide, which draws Choose groups where
    /// Home draws the Switch, and Search, the Switch and Sources on Home.
    #[gpui::test]
    fn the_compact_toolbars_keys_reach_only_what_it_draws(cx: &mut TestAppContext) {
        use ToolbarFocus::{Search, Sources, Switch};
        let window = launch(cx, RecordingHost::new(FormFactor::Handheld), PORTRAIT);
        let _catalog = load_events(cx, window);
        for (screen, keyed) in [
            (Shown::Home, [Search, Switch, Sources].as_slice()),
            (Shown::Guide, [Search, Sources].as_slice()),
        ] {
            window
                .update(cx, |view, _, cx| {
                    view.show(screen, cx);
                    assert!(view.set_toolbar_focus(Search));
                })
                .unwrap();
            cx.run_until_parked();
            let drawn = drawn_tools(cx, window);
            let mut walked = vec![Search];
            for direction in [[Direction::Right; 3], [Direction::Left; 3]].concat() {
                remote(cx, window, HostKey::Arrow(direction));
                let focus = toolbar_focus(cx, window).expect("the toolbar keeps focus");
                assert!(
                    drawn.iter().any(|tool| tool.keyed() == Some(focus)),
                    "{focus:?} is not drawn on {screen:?}"
                );
                if walked.last() != Some(&focus) {
                    walked.push(focus);
                }
            }
            let back: Vec<_> = keyed.iter().rev().skip(1).copied().collect();
            assert_eq!(walked, [keyed, &back].concat(), "on {screen:?}");
        }
    }

    /// Without the Switch, as on a tablet with a Channel docked, a populated
    /// Home still reaches the Guide: Open the guide follows its last row.
    #[gpui::test]
    fn a_tablet_without_the_switch_opens_the_guide_from_below_the_rows(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Handheld), (600., 900.));
        let _catalog = load_events(cx, window);
        window
            .update(cx, |view, window, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                let layout = view.layout(window);
                view.sync_update_state(window, layout);
                assert!(view.playback.docked());
                assert!(!view.home.toolbar().contains(ToolbarFocus::Switch));
                assert!(!view.screen.toolbar().contains(ToolbarFocus::Switch));
            })
            .unwrap();
        cx.run_until_parked();
        // By remote: Down from the last row, then Activate.
        remote(cx, window, HostKey::Arrow(Direction::Down));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, HomeFocus::OpenGuide);
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Guide);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Home);

        // By pointer, at the button as painted.
        let button = painted(cx, window, |layout, home| {
            crate::guide_view::home::button_bounds(layout, home).unwrap()
        });
        click(cx, window, button);
        assert_eq!(shown(cx, window), Shown::Guide);
    }

    /// An Events read the catalog worker cannot run leaves Home failed, with
    /// Open the guide, not loading for ever.
    #[gpui::test]
    fn a_read_the_worker_cannot_run_fails_home(cx: &mut TestAppContext) {
        let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 720.));
        let (_directory, installed) = fixture_catalog(&events());
        window
            .update(cx, |view, _, cx| {
                view.home.catalog_status(&installed.core().status());
                assert_eq!(view.home.state(), HomeState::Loading);
                view.dispatch_home_reads(cx);
                assert_eq!(view.home.state(), HomeState::ReadFailed);
                assert!(view.home.offers_open_guide());
            })
            .unwrap();
    }

    pub(in crate::guide_surface) const LINEAR: &str = "XYZ SE";

    /// [`events`], and an ordinary Channel in two Quality Variants.
    fn with_watched_channel() -> Vec<(String, String)> {
        let mut channels = events().to_vec();
        channels.extend(
            [(LINEAR, "Orbit One HD"), (LINEAR, "Orbit One 4K")]
                .map(|(group, name)| (group.to_owned(), name.to_owned())),
        );
        channels
    }

    /// A viewing of the ordinary Channel `name` in `group`.
    fn viewed(group: &str, name: &str) -> HomeHistory {
        HomeHistory::Ready(
            vec![Viewed {
                ended_at: Utc::now(),
                watched_seconds: 1_800,
                group: group.to_owned(),
                name: name.to_owned(),
                subject: None,
            }]
            .into(),
        )
    }

    /// Watch History names the ordinary Channel; waits for Watched before
    /// to find it through the catalog worker. Its card is drawn by the
    /// surface's own repaint.
    pub(in crate::guide_surface) fn watch_orbit(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) {
        window
            .update(cx, |view, _, cx| {
                view.home.set_history(viewed(LINEAR, "Orbit One"));
                view.dispatch_home_reads(cx);
            })
            .unwrap();
        wait_until(cx, window, "Watched before finds the Channel", |view| {
            view.home.card(HomeRow::Watched, 0).is_some()
        });
    }

    pub(in crate::guide_surface) const WATCHED: HomeFocus = HomeFocus::Card {
        row: HomeRow::Watched,
        index: 0,
    };

    /// Where Watched before is drawn, and its card's family number.
    fn watched_row(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> (usize, u32) {
        window
            .update(cx, |view, _, _| {
                let position = view
                    .home
                    .rows()
                    .iter()
                    .position(|row| row.kind == HomeRow::Watched)
                    .unwrap();
                let card = view.home.card(HomeRow::Watched, 0).unwrap();
                (position, card.channel().unwrap().family().number())
            })
            .unwrap()
    }

    /// Without Events, Watched before is Home's only row, so the first
    /// card drawn is the Channel's own, painted once it is found.
    #[gpui::test]
    fn a_click_on_a_watched_channel_tunes_the_variant_the_guide_would(cx: &mut TestAppContext) {
        let channels = with_watched_channel()[events().len()..].to_vec();
        let (window, _catalog, mut commands) =
            surface_taking_tunes_on(cx, FormFactor::Desktop, (1280., 720.), &channels);
        let rows = window
            .update(cx, |view, _, _| view.home.rows().len())
            .unwrap();
        assert_eq!(rows, 0, "nothing is drawn before the Channel is found");
        watch_orbit(cx, window);
        let (position, _) = watched_row(cx, window);
        assert_eq!(position, 0);
        let uhd = window
            .update(cx, |view, _, _| {
                let card = view.home.card(HomeRow::Watched, 0).unwrap();
                card.channel()
                    .unwrap()
                    .family()
                    .variants()
                    .iter()
                    .find(|row| row.channel().name().ends_with("4K"))
                    .unwrap()
                    .channel()
                    .id()
                    .clone()
            })
            .unwrap();
        let Some(bounds) = painted_bounds(
            cx,
            window,
            crate::guide_view::home::card_selector(position, 0),
        ) else {
            return;
        };
        click(
            cx,
            window,
            point(bounds.origin.x + bounds.size.width / 4., bounds.center().y),
        );
        assert_eq!(
            sent_tunes(cx, &mut commands, true),
            [uhd],
            "the highest quality"
        );
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, WATCHED);
    }

    #[gpui::test]
    fn the_band_previews_a_focused_watched_channel_as_the_guide_does(cx: &mut TestAppContext) {
        let (window, _catalog, _commands) = surface_taking_tunes_on(
            cx,
            FormFactor::Desktop,
            (1280., 720.),
            &with_watched_channel(),
        );
        watch_orbit(cx, window);
        let (_, number) = watched_row(cx, window);
        window
            .update(cx, |view, _, cx| {
                assert!(view.home.set_focus(WATCHED));
                view.sync_view(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let selector = crate::guide_view::band::preview_selector(number);
        let Some(_) = painted_bounds(cx, window, selector.clone()) else {
            return;
        };

        window
            .update(cx, |view, _, cx| {
                assert!(view.home.set_focus(FIRST));
                view.sync_view(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let bounds =
            gpui::VisualTestContext::from_window(window.into(), cx).debug_bounds(selector.leak());
        assert!(bounds.is_none(), "an Event card has its own preview");
    }

    /// A card kept from the previous catalog generation, until the new
    /// one's reads, answers a press as unavailable and tunes nothing.
    #[gpui::test]
    fn a_channel_card_of_an_older_generation_is_unavailable(cx: &mut TestAppContext) {
        let (window, _catalog, mut commands) = surface_taking_tunes_on(
            cx,
            FormFactor::Desktop,
            (1280., 720.),
            &with_watched_channel(),
        );
        watch_orbit(cx, window);
        let (_directory, newer) = fixture_catalog(&with_watched_channel());
        window
            .update(cx, |view, window, cx| {
                view.home.catalog_status(&newer.core().status());
                assert!(view.home.set_focus(WATCHED));
                view.home_key(ScreenKey::Activate, window, cx);
            })
            .unwrap();
        assert_eq!(feedback(cx, window), Some("This action is unavailable."));
        assert!(sent_tunes(cx, &mut commands, false).is_empty());
    }

    /// Different Programmes on the two Quality Variants: the HD one ten
    /// minutes in, the 4K one fifty.
    fn variant_guide() -> String {
        let now = Utc::now();
        let stamp = |minutes: i64| {
            (now + TimeDelta::minutes(minutes))
                .format("%Y%m%d%H%M%S +0000")
                .to_string()
        };
        format!(
            r#"<tv>
    <channel id="hd"><display-name>Orbit One HD</display-name></channel>
    <channel id="uhd"><display-name>Orbit One 4K</display-name></channel>
    <programme start="{}" stop="{}" channel="hd"><title>Harbour Desk</title><desc>Markerdesc harbour.</desc></programme>
    <programme start="{}" stop="{}" channel="uhd"><title>Summit Live</title><desc>Markerdesc summit.</desc></programme>
</tv>"#,
            stamp(-10),
            stamp(50),
            stamp(-50),
            stamp(10),
        )
    }

    /// A Home surface on [`with_watched_channel`] and [`variant_guide`],
    /// with the ordinary Channel found.
    fn surface_with_guide(
        cx: &mut TestAppContext,
    ) -> (WindowHandle<GuideSurface>, tempfile::TempDir) {
        cx.executor().allow_parking();
        let (directory, installed) =
            fixture_catalog_with_guide(&with_watched_channel(), Some(&variant_guide()));
        let (runner, _commands) = TvPlaybackRunner::taking_commands();
        let catalog = Arc::new(Catalog::attached(Arc::clone(&installed), runner));
        let window = launch_on(
            cx,
            RecordingHost::new(FormFactor::Desktop),
            (1280., 720.),
            catalog,
        );
        show_catalog(cx, window, &installed, true);
        watch_orbit(cx, window);
        (window, directory)
    }

    /// The width of the focused Channel card's elapsed part, as painted.
    fn elapsed_width(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        number: u32,
    ) -> Option<f32> {
        let selector = crate::guide_view::home::elapsed_selector(number);
        painted_bounds(cx, window, selector).map(|bounds| f32::from(bounds.size.width))
    }

    /// A Quality Variant choice reaches the drawn card through the
    /// catalog's preference writer and feed: the card shows that variant's
    /// Programme.
    #[gpui::test]
    fn a_quality_variant_choice_redraws_the_channel_card(cx: &mut TestAppContext) {
        // The catalog worker runs on its own runtime and wakes the
        // surface's tasks from its threads.
        cx.executor().allow_parking();
        let (directory, installed) =
            fixture_catalog_with_guide(&with_watched_channel(), Some(&variant_guide()));
        drop(installed);
        // A viewing of the ordinary Channel, as the recorder closes one.
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let installed = InstalledCatalog::prepare(directory.path())
                .unwrap()
                .finish_open()
                .await
                .unwrap();
            installed.load_watch_history().await.unwrap();
            let ended = Utc::now();
            let channel = WatchedChannel::new("Orbit One", LINEAR, None).unwrap();
            let record = WatchRecord::new(
                WatchRecordId::random(),
                ended - TimeDelta::minutes(30),
                ended,
                1_800,
                channel,
            );
            installed.close_viewing(record).await.unwrap();
        });
        let catalog = Arc::new(Catalog::new(None));
        catalog.start(directory.path().to_path_buf());
        let host = RecordingHost::new(FormFactor::Desktop);
        catalog.set_active(crate::GuideHost::id(&*host), true);
        let window = launch_on(cx, host, (1280., 720.), Arc::clone(&catalog));
        wait_until(cx, window, "Watched before finds the Channel", |view| {
            view.home.card(HomeRow::Watched, 0).is_some()
        });
        let (_, number) = watched_row(cx, window);
        let Some(highest) = elapsed_width(cx, window, number) else {
            return;
        };

        let saved = catalog
            .prefer_variant(
                LINEAR.to_owned(),
                normalize_preference_title("Orbit One"),
                ChannelQuality::Hd,
            )
            .expect("the catalog takes the choice");
        // The feed hands the Guide and Home the same choice at once.
        wait_until(cx, window, "the feed carries the choice", |view| {
            view.screen
                .variant_preferences()
                .quality(LINEAR, "Orbit One")
                .is_some()
        });
        assert_eq!(saved.blocking_recv(), Ok(true));
        let chosen = elapsed_width(cx, window, number).unwrap();
        // The 4K Programme is five sixths through, the HD one a sixth.
        assert!(chosen * 3. < highest, "{chosen} {highest}");
    }

    /// The band's description belongs to the Guide Programme it was read
    /// for: Home's Channel card, with a Programme of its own, shows none.
    #[gpui::test]
    fn home_shows_no_description_read_on_the_guide(cx: &mut TestAppContext) {
        let (window, _catalog) = surface_with_guide(cx);
        let (_, number) = watched_row(cx, window);
        // As a dwell on a Guide Programme leaves it. The dwell, and the
        // Guide's own preview, start from a frame callback, which a test
        // window does not run.
        window
            .update(cx, |view, _, cx| {
                view.show(Shown::Guide, cx);
                view.description = Some("Markerdesc of the Guide.".into());
                view.sync_view(cx);
            })
            .unwrap();
        cx.run_until_parked();
        switch_to_home(cx, window);
        window
            .update(cx, |view, _, cx| {
                assert!(view.home.set_focus(WATCHED));
                view.sync_view(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let preview = crate::guide_view::band::preview_selector(number);
        let Some(_) = painted_bounds(cx, window, preview) else {
            return;
        };
        let shown = gpui::VisualTestContext::from_window(window.into(), cx)
            .debug_bounds(crate::guide_view::band::DESCRIPTION_SELECTOR);
        assert!(shown.is_none(), "the Guide Programme's description");
    }
}

#[cfg(test)]
mod received_tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, Utc};
    use serde_json::{Value, json};
    use sparrow_core::ReceivedViewing;
    use sparrow_installed_catalog::{WatchHistory, WatchHistoryState};
    use sparrow_tv_guide::home::{HomeHistory, Viewed};

    use super::{HistoryClock, home_history};

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-05T20:00:00Z")
            .unwrap()
            .to_utc()
    }

    fn stamp(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }

    /// A viewing of `name` another device sent, ended at `ended`.
    fn received(name: &str, ended: DateTime<Utc>, subject: Option<Value>) -> ReceivedViewing {
        let mut record = json!({
            "id": "0b8c1e2a-3c4d-4e5f-8a6b-7c8d9e0f1a2b",
            "startedAt": stamp(ended - TimeDelta::minutes(30)),
            "endedAt": stamp(ended),
            "watchedSeconds": 1_200, "channelName": name, "group": "XYZ SE",
        });
        if let Some(subject) = subject {
            record["subject"] = subject;
        }
        ReceivedViewing::from_kept(&record.to_string()).unwrap()
    }

    fn ready() -> WatchHistoryState {
        WatchHistoryState::Ready(Arc::new(WatchHistory::default()))
    }

    fn names(history: &HomeHistory) -> Vec<&str> {
        let HomeHistory::Ready(viewed) = history else {
            panic!("ranked from nothing: {history:?}");
        };
        viewed.iter().map(|viewed| viewed.name.as_str()).collect()
    }

    /// A device that cannot read its own history ranks from nothing, as
    /// with no Hub, and what it received waits.
    #[test]
    fn what_was_received_waits_while_this_devices_history_is_off_or_loading() {
        let kept = [received("Coral Sound", now(), None)];
        let (off, _) = home_history(&WatchHistoryState::Off, &kept, now());
        assert!(matches!(off, HomeHistory::Off));
        let (loading, _) = home_history(&WatchHistoryState::Loading, &kept, now());
        assert!(matches!(loading, HomeHistory::Loading));
        let (ready, held) = home_history(&ready(), &kept, now());
        assert_eq!(names(&ready), ["Coral Sound"]);
        assert_eq!(held, None);
    }

    /// Sides count only when both came; a subject without a start, which
    /// only another sender sends, takes the viewing's.
    #[test]
    fn a_received_viewing_ranks_by_its_channel_and_its_subject() {
        let ended = now() - TimeDelta::hours(2);
        let lone = json!({"title": "Alpha FC", "home": "Alpha FC", "label": "Orbit Play"});
        let both = json!({
            "title": "Alpha FC - Beta FC", "home": "Alpha FC", "away": "Beta FC",
            "startsAt": stamp(ended - TimeDelta::hours(1)),
        });
        let kept = [
            received("Coral Sound", ended, Some(lone)),
            received("Orbit One", ended, Some(both)),
        ];
        let (history, _) = home_history(&ready(), &kept, now());
        let HomeHistory::Ready(viewed) = history else {
            panic!("ranked from nothing");
        };
        let [lone, both]: &[Viewed; 2] = viewed[..].try_into().unwrap();
        assert_eq!(
            (lone.group.as_str(), lone.name.as_str()),
            ("XYZ SE", "Coral Sound")
        );
        assert_eq!((lone.ended_at, lone.watched_seconds), (ended, 1_200));
        let subject = lone.subject.as_ref().unwrap();
        assert_eq!(subject.sides, None);
        assert_eq!(subject.label.as_deref(), Some("Orbit Play"));
        assert_eq!(
            subject.starts_at,
            ended - TimeDelta::minutes(30),
            "its start"
        );
        let subject = both.subject.as_ref().unwrap();
        assert_eq!(
            subject.sides,
            Some(("Alpha FC".to_owned(), "Beta FC".to_owned()))
        );
        assert_eq!(subject.starts_at, ended - TimeDelta::hours(1));
    }

    /// A viewing that ended more than a day after this device's clock
    /// would be the newest and fade every other one: it waits, kept,
    /// until the clock comes within a day of it. A clock set back then
    /// takes nothing away that counts.
    #[test]
    fn a_viewing_far_ahead_of_the_clock_waits_for_it() {
        let ahead = now() + TimeDelta::days(3);
        let kept = [
            received("Coral Sound", now() - TimeDelta::hours(1), None),
            received("Tide News", ahead, None),
            received("Orbit One", now() + TimeDelta::hours(23), None),
        ];
        let local = ready();
        let (history, held) = home_history(&local, &kept, now());
        assert_eq!(names(&history), ["Coral Sound", "Orbit One"]);
        assert_eq!(held, Some(ahead - TimeDelta::days(1)));

        let mut clock = HistoryClock::new(now());
        assert_eq!(
            names(&clock.merge(&local, &kept)),
            ["Coral Sound", "Orbit One"]
        );
        assert!(!clock.advance(ahead - TimeDelta::days(1) - TimeDelta::minutes(1)));
        assert!(clock.advance(ahead - TimeDelta::days(1)));
        assert_eq!(
            names(&clock.merge(&local, &kept)),
            ["Coral Sound", "Tide News", "Orbit One"]
        );
        // The clock steps back: what counts still does.
        assert!(!clock.advance(now()));
        assert_eq!(
            names(&clock.merge(&local, &kept)),
            ["Coral Sound", "Tide News", "Orbit One"]
        );
    }
}
