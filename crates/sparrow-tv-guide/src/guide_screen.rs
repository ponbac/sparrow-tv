//! Remote-control focus, viewport, and catalog reads for the television Guide.

use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    sync::Arc,
    time::Duration,
};

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use sparrow_core::{
    CatalogGeneration, CatalogStatus, ChannelGroupFilter, ChannelGroupView, ChannelId, CoreError,
    GuideProgramme, GuideWindowChannel, Page,
};

use crate::{
    BoardView, ChannelGroupPages, GroupPageRequest, GuideFamily, GuidePageRequest, GuidePages,
    GuideWindow, PageStatus, PageUpdate, VariantPreferences,
    group_chooser::{
        BulkActions, GroupChooser, GroupChooserFocus, GroupChooserIntent, GroupRosterCounts,
    },
    group_order,
    home::HomeTab,
    now_focus::{Direction, NowFocus, NowMove, NowNavigation},
    time::{ProgrammeFocus, ProgrammeStep, Timeline},
    timeline_focus::{TimelineFocus, TimelineMove, TimelineNavigation},
    viewport::VerticalViewport,
};

pub const NOW_FOOTER_GAP: f32 = 18.;
pub const NOW_RETAINED_RETRY_HEIGHT: f32 = 78.;
pub const NOW_MORE_HEIGHT: f32 = 54.;

const FOCUS_MARGIN: f32 = 24.;
const BOARD_ENTRY_TOLERANCE: f32 = 8.;
pub const GROUP_PREFETCH_DELAY: Duration = Duration::from_millis(150);
const CACHED_GROUPS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ToolbarFocus {
    Home,
    Guide,
    Search,
    Update,
    Interests,
    Sources,
}

impl From<HomeTab> for ToolbarFocus {
    fn from(tab: HomeTab) -> Self {
        match tab {
            HomeTab::Home => Self::Home,
            HomeTab::Guide => Self::Guide,
            HomeTab::Search => Self::Search,
            HomeTab::Interests => Self::Interests,
            HomeTab::Sources => Self::Sources,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LaneFocus {
    Phase,
    All,
    Group(usize),
    ChooseGroups,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GuideMode {
    Now,
    Timeline,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ScreenFocus {
    None,
    Toolbar(ToolbarFocus),
    GroupLane(LaneFocus),
    Board(NowFocus),
    TimelineBoard(TimelineFocus),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKey {
    Arrow(Direction),
    Activate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScreenAction {
    None,
    Unavailable,
    EditGroupFilter,
    GroupVisibilityChanged(GroupVisibilityChange),
    /// The complete Channel Group order to store. Empty follows the catalog.
    GroupOrderChanged(Vec<String>),
}

/// A Channel Group visibility edit already applied optimistically to the Guide.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GroupVisibilityChange {
    Set {
        name: String,
        hidden: bool,
    },
    /// Hides these groups and keeps every earlier exclusion.
    Hide(Vec<String>),
    /// Clears every exclusion, including groups absent from the current catalog.
    ShowAll,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenNotice {
    Loading,
    NotConfigured,
    CatalogUnavailable,
    Empty,
    AllGroupsHidden,
    ReadFailed,
}

pub enum GuideRead {
    Status,
    Groups(GroupPageRequest),
    Guide(GuidePageRequest),
}

/// Remains valid only while the same Channel Group control holds focus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupPrefetchTicket(u64);

struct CachedGroup {
    key: Option<ChannelGroupFilter>,
    pages: GuidePages,
}

#[derive(Clone, Copy)]
struct FamilyTarget {
    index: usize,
    number: u32,
}

impl FamilyTarget {
    fn resolve(self, families: &[GuideFamily]) -> Option<usize> {
        if families
            .get(self.index)
            .is_some_and(|family| family.number() == self.number)
        {
            Some(self.index)
        } else {
            families
                .iter()
                .position(|family| family.number() == self.number)
        }
    }
}

#[derive(Clone)]
struct ProgrammeTarget {
    family: FamilyTarget,
    programme: ProgrammeFocus,
    cell: Option<usize>,
}

struct PreviewFocus {
    family: FamilyTarget,
    programme: Option<ProgrammeTarget>,
}

struct BoardTarget {
    family: FamilyTarget,
    programme: Option<ProgrammeFocus>,
}

/// The lane control an arrow key left, so the arrow back lands on it again.
/// A group is kept by name because hiding another group shifts the indices.
enum LaneOrigin {
    /// Phase, All or Choose groups; never a group.
    Control(LaneFocus),
    Group(String),
}

#[derive(Clone, Copy)]
enum FocusZone {
    None,
    Toolbar(ToolbarFocus),
    GroupLane(LaneFocus),
    Board,
}

enum BoardMode {
    Now {
        navigation: NowNavigation,
        focus: NowFocus,
    },
    Timeline {
        navigation: TimelineNavigation,
        focus: TimelineFocus,
        axis: Timeline,
        return_target: Option<ProgrammeTarget>,
    },
}

/// Row geometry of one Guide board, in the host's layout units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardGeometry {
    /// Surface y of the board's top edge.
    pub top: f32,
    pub row_top: f32,
    pub row_height: f32,
    pub pitch: f32,
    pub columns: usize,
    /// Board height hidden under a pinned header, such as the Timeline ruler.
    pub covered_top: f32,
    pub bottom_padding: f32,
}

/// Geometry for both boards and the surface they sit on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardMetrics {
    pub now: BoardGeometry,
    pub timeline: BoardGeometry,
    pub surface_height: f32,
}

impl BoardMetrics {
    /// The television Now board in 1920-wide reference units.
    pub const TV_NOW: BoardGeometry = BoardGeometry {
        top: 522.,
        row_top: 4.,
        row_height: 100.,
        pitch: 111.,
        columns: 3,
        covered_top: 0.,
        bottom_padding: 24.,
    };
    /// The television Timeline board in 1920-wide reference units.
    pub const TV_TIMELINE: BoardGeometry = BoardGeometry {
        top: 444.,
        row_top: 48.,
        row_height: 83.,
        pitch: 83.,
        columns: 1,
        covered_top: 48.,
        bottom_padding: 60.,
    };

    pub const fn tv(surface_height: f32) -> Self {
        Self {
            now: Self::TV_NOW,
            timeline: Self::TV_TIMELINE,
            surface_height,
        }
    }

    pub const fn board(&self, mode: GuideMode) -> BoardGeometry {
        match mode {
            GuideMode::Now => self.now,
            GuideMode::Timeline => self.timeline,
        }
    }
}

impl BoardGeometry {
    pub fn row(&self, index: usize) -> Range<f32> {
        let top = self.row_top + (index / self.columns) as f32 * self.pitch;
        top..top + self.row_height
    }
}

/// The host dispatches read intents off the UI thread and delivers the results on it.
/// Focus movement over loaded families never waits for a catalog read.
pub struct GuideScreen {
    window: GuideWindow,
    exclusions: HashSet<String>,
    group_order: Vec<String>,
    preferences: Arc<VariantPreferences>,
    configured: Option<bool>,
    open_failed: bool,
    generation: Option<CatalogGeneration>,
    group_pages: Option<ChannelGroupPages>,
    /// The loaded groups in the viewer's order, hidden ones included.
    roster: Vec<ChannelGroupView>,
    visible_groups: Vec<ChannelGroupView>,
    group_chooser: Option<GroupChooser>,
    selected: Option<ChannelGroupFilter>,
    selected_lane: LaneFocus,
    lane_origin: Option<LaneOrigin>,
    pages: Option<GuidePages>,
    cached: VecDeque<CachedGroup>,
    mode: BoardMode,
    zone: FocusZone,
    extended: bool,
    viewing_instant: Option<DateTime<Utc>>,
    preview: Option<PreviewFocus>,
    focus_epoch: u64,
    viewport: VerticalViewport,
    metrics: BoardMetrics,
    /// Arrow keys reveal focus; pointer scrolling owns the offset until the next one.
    follow_focus: bool,
    update_toolbar_visible: bool,
    home_toolbar_visible: bool,
    reads: Vec<GuideRead>,
}

impl GuideScreen {
    pub fn new(now: DateTime<Utc>, offset: FixedOffset, exclusions: HashSet<String>) -> Self {
        Self {
            window: GuideWindow::at(now, offset, false),
            exclusions,
            group_order: Vec::new(),
            preferences: Arc::default(),
            configured: None,
            open_failed: false,
            generation: None,
            group_pages: None,
            roster: Vec::new(),
            visible_groups: Vec::new(),
            group_chooser: None,
            selected: None,
            selected_lane: LaneFocus::All,
            lane_origin: None,
            pages: None,
            cached: VecDeque::new(),
            mode: BoardMode::Now {
                navigation: NowNavigation::default(),
                focus: NowFocus::Channel(0),
            },
            zone: FocusZone::None,
            extended: false,
            viewing_instant: None,
            preview: None,
            focus_epoch: 0,
            viewport: VerticalViewport::default(),
            metrics: BoardMetrics::tv(0.),
            follow_focus: true,
            update_toolbar_visible: false,
            home_toolbar_visible: false,
            reads: Vec::new(),
        }
    }

    pub fn set_update_toolbar_visible(&mut self, visible: bool) {
        self.update_toolbar_visible = visible;
        if !visible && self.focus() == ScreenFocus::Toolbar(ToolbarFocus::Update) {
            self.move_focus(ScreenFocus::Toolbar(ToolbarFocus::Sources));
        }
    }

    pub fn set_home_toolbar_visible(&mut self, visible: bool) {
        self.home_toolbar_visible = visible;
        if !visible
            && matches!(
                self.focus(),
                ScreenFocus::Toolbar(ToolbarFocus::Home | ToolbarFocus::Interests)
            )
        {
            self.move_focus(ScreenFocus::Toolbar(ToolbarFocus::Search));
        }
    }

    pub fn tabs(&self) -> impl DoubleEndedIterator<Item = HomeTab> {
        HomeTab::ALL.into_iter().filter(|tab| {
            self.home_toolbar_visible || !matches!(tab, HomeTab::Home | HomeTab::Interests)
        })
    }

    /// The order of the visible destinations, including the optional update action.
    fn adjacent_toolbar(
        &self,
        current: ToolbarFocus,
        direction: Direction,
    ) -> Option<ToolbarFocus> {
        let mut items = self.tabs().flat_map(|tab| {
            let update = (tab == HomeTab::Search && self.update_toolbar_visible)
                .then_some(ToolbarFocus::Update);
            std::iter::once(ToolbarFocus::from(tab)).chain(update)
        });
        if direction == Direction::Left {
            items.rfind(|&t| t == current)?;
            items.next_back()
        } else {
            items.find(|&t| t == current)?;
            items.next()
        }
    }

    pub fn home_toolbar_visible(&self) -> bool {
        self.home_toolbar_visible
    }

    pub fn generation(&self) -> Option<CatalogGeneration> {
        self.generation
    }

    pub fn mode(&self) -> GuideMode {
        match self.mode {
            BoardMode::Now { .. } => GuideMode::Now,
            BoardMode::Timeline { .. } => GuideMode::Timeline,
        }
    }

    pub fn timeline(&self) -> Option<Timeline> {
        match self.mode {
            BoardMode::Now { .. } => None,
            BoardMode::Timeline { axis, .. } => Some(axis),
        }
    }

    pub fn focus(&self) -> ScreenFocus {
        match self.zone {
            FocusZone::None => ScreenFocus::None,
            FocusZone::Toolbar(focus) => ScreenFocus::Toolbar(focus),
            FocusZone::GroupLane(focus) => ScreenFocus::GroupLane(focus),
            FocusZone::Board => match self.mode {
                BoardMode::Now { focus, .. } => ScreenFocus::Board(focus),
                BoardMode::Timeline { focus, .. } => ScreenFocus::TimelineBoard(focus),
            },
        }
    }

    /// Reveals the preferred Channel in the loaded Guide, preserving its current
    /// focusable control when returning from fullscreen.
    pub fn restore_playback_focus(&mut self, channel: Option<&ChannelId>, preserve_origin: bool) {
        let family = channel.and_then(|channel| {
            self.families().iter().position(|family| {
                family
                    .variants()
                    .iter()
                    .any(|variant| variant.channel().id() == channel)
            })
        });
        let current = self.focus();
        self.cancel_pending_navigation();
        self.follow_focus = true;
        if preserve_origin && family.is_some() && family == board_family(current) {
            self.reveal_focus();
        } else if let Some(index) = family.or_else(|| (!self.families().is_empty()).then_some(0)) {
            self.move_focus(match self.mode() {
                GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(index)),
                GuideMode::Timeline => ScreenFocus::TimelineBoard(TimelineFocus::Channel(index)),
            });
        } else {
            self.move_focus(ScreenFocus::None);
            self.recover_focus();
        }
        self.schedule_reads();
    }

    pub fn selected_group(&self) -> Option<&ChannelGroupFilter> {
        self.selected.as_ref()
    }

    pub fn clear_group_selection(&mut self) {
        self.select_group(None);
    }

    pub fn groups(&self) -> &[ChannelGroupView] {
        &self.visible_groups
    }

    pub fn exclusions(&self) -> &HashSet<String> {
        &self.exclusions
    }

    pub fn variant_preferences(&self) -> &Arc<VariantPreferences> {
        &self.preferences
    }

    pub fn set_variant_preferences(&mut self, preferences: Arc<VariantPreferences>) {
        if self.preferences == preferences {
            return;
        }
        let focused = self.board_target();
        if self.timeline().is_some() {
            self.cancel_pending_navigation();
        }
        self.preferences = preferences;
        self.reconcile_timeline_return();
        self.reconcile_preview();
        self.restore_board_target(focused);
    }

    pub fn group_chooser(&self) -> Option<&GroupChooser> {
        self.group_chooser.as_ref()
    }

    /// The unfiltered catalog roster in the viewer's order, including hidden groups.
    pub fn group_roster(&self) -> &[ChannelGroupView] {
        &self.roster
    }

    pub fn group_roster_counts(&self) -> GroupRosterCounts {
        let shown = self.visible_groups.len();
        GroupRosterCounts {
            shown,
            hidden: self.group_roster().len() - shown,
        }
    }

    pub fn group_roster_status(&self) -> Option<PageStatus> {
        self.group_pages.as_ref().map(ChannelGroupPages::status)
    }

    pub fn group_chooser_can_show_all(&self) -> bool {
        !self.exclusions.is_empty()
    }

    pub fn group_chooser_can_reset_order(&self) -> bool {
        !self.group_order.is_empty()
    }

    /// Hide all needs the whole roster loaded and listed, so it cannot miss a group that is
    /// still to come or hide one the filter keeps out of sight.
    pub fn group_chooser_can_hide_all(&self) -> bool {
        self.group_roster_status() == Some(PageStatus::Complete)
            && self
                .group_chooser()
                .is_some_and(|chooser| !chooser.is_filtered())
            && !self.visible_groups.is_empty()
    }

    fn bulk_actions(&self) -> BulkActions {
        BulkActions {
            show_all: self.group_chooser_can_show_all(),
            hide_all: self.group_chooser_can_hide_all(),
            reset_order: self.group_chooser_can_reset_order(),
        }
    }

    /// Applies a complete preference snapshot without changing the active Guide mode.
    pub fn set_group_exclusions(&mut self, exclusions: HashSet<String>) -> bool {
        self.apply_group_exclusions(exclusions, self.selected.clone())
    }

    /// Orders the group lane and the chooser. The board keeps Channel Number order.
    pub fn set_group_order(&mut self, order: Vec<String>) -> bool {
        if order == self.group_order {
            return false;
        }
        self.group_order = order;
        self.rebuild_groups();
        true
    }

    /// Shows a hidden group again, wherever the viewer found it.
    pub fn show_group(&mut self, name: &str) -> ScreenAction {
        let mut exclusions = self.exclusions.clone();
        if !exclusions.remove(name) {
            return ScreenAction::None;
        }
        self.set_group_exclusions(exclusions);
        ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::Set {
            name: name.to_owned(),
            hidden: false,
        })
    }

    pub fn group_chooser_intent(&mut self, intent: GroupChooserIntent) -> ScreenAction {
        if self.group_chooser.is_none() {
            return ScreenAction::None;
        }
        match intent {
            GroupChooserIntent::Close => {
                self.close_group_chooser(LaneFocus::ChooseGroups);
                ScreenAction::None
            }
            GroupChooserIntent::Filter(filter) => {
                if let Some(chooser) = &mut self.group_chooser {
                    chooser.change_filter(filter, &self.roster, &self.exclusions);
                }
                self.focus_epoch = self.focus_epoch.wrapping_add(1);
                ScreenAction::None
            }
            GroupChooserIntent::Activate(target) => self.activate_group_chooser(target),
        }
    }

    pub fn families(&self) -> &[GuideFamily] {
        self.pages.as_ref().map_or(&[], GuidePages::families)
    }

    /// Keeps the last focused Channel in the preview while browsing other controls.
    pub fn preview_family(&self) -> Option<&GuideFamily> {
        self.remembered_preview_family()
            .or_else(|| self.families().first())
    }

    /// Index into the same schedule used to render the preview family.
    pub fn preview_cell(&self) -> Option<usize> {
        self.remembered_preview_family()?;
        self.preview.as_ref()?.programme.as_ref()?.cell
    }

    fn remembered_preview_family(&self) -> Option<&GuideFamily> {
        let target = self.preview.as_ref()?.family;
        self.families()
            .get(target.index)
            .filter(|family| family.number() == target.number)
    }

    pub fn displayed_window(&self) -> GuideWindow {
        self.pages
            .as_ref()
            .map_or(self.window, GuidePages::displayed_window)
    }

    pub fn page_status(&self) -> Option<PageStatus> {
        self.pages.as_ref().map(GuidePages::displayed_status)
    }

    pub fn notice(&self) -> Option<ScreenNotice> {
        if self.open_failed {
            return Some(ScreenNotice::CatalogUnavailable);
        }
        if !self.families().is_empty() {
            return None;
        }
        match self.configured {
            None => return Some(ScreenNotice::Loading),
            Some(false) => return Some(ScreenNotice::NotConfigured),
            Some(true) if self.generation.is_none() => {
                return Some(ScreenNotice::CatalogUnavailable);
            }
            Some(true) => {}
        }
        if self.retry_available() {
            return Some(ScreenNotice::ReadFailed);
        }
        if self.all_groups_hidden() {
            return Some(ScreenNotice::AllGroupsHidden);
        }
        // An empty Guide can answer before the groups that say whether it is all hidden.
        match (self.page_status(), self.group_roster_status()) {
            (Some(PageStatus::Complete), Some(PageStatus::Complete)) => Some(ScreenNotice::Empty),
            _ => Some(ScreenNotice::Loading),
        }
    }

    pub fn retry_available(&self) -> bool {
        self.board().is_some_and(BoardView::failed)
    }

    pub fn board_metrics(&self) -> BoardMetrics {
        self.metrics
    }

    /// Board geometry and surface height, in the host's layout units.
    pub fn set_board_metrics(&mut self, metrics: BoardMetrics) {
        if self.metrics != metrics {
            self.metrics = metrics;
            self.viewport.height = (metrics.surface_height - self.geometry().top).max(0.);
            self.reveal_focus();
            self.schedule_reads();
        }
    }

    fn geometry(&self) -> BoardGeometry {
        self.metrics.board(self.mode())
    }

    fn resize_board(&mut self) {
        let height = (self.metrics.surface_height - self.geometry().top).max(0.);
        if self.viewport.height != height {
            self.viewport.height = height;
            self.reveal_focus();
        }
    }

    pub fn scroll_offset(&self) -> f32 {
        self.viewport.offset
    }

    pub fn first_visible_row(&self) -> usize {
        let geometry = self.geometry();
        if self.viewport.height <= geometry.covered_top {
            return self.families().len().div_ceil(geometry.columns);
        }
        self.first_row_after(self.scroll_offset() + geometry.covered_top)
    }

    /// Family indices for intersecting rows, including overscan on each side.
    pub fn visible_families(&self, overscan: usize) -> Range<usize> {
        let available = self.families().len();
        let geometry = self.geometry();
        if self.viewport.height <= geometry.covered_top {
            return available..available;
        }
        let first = self.first_visible_row().saturating_sub(overscan) * geometry.columns;
        let bottom = self.scroll_offset() + self.viewport.height;
        let end = ((bottom - geometry.row_top) / geometry.pitch).ceil() as usize;
        first.min(available)
            ..end
                .saturating_add(overscan)
                .saturating_mul(geometry.columns)
                .min(available)
    }

    /// The board-relative top of the footer, pinned to the viewport for a retained error.
    pub fn footer_top(&self) -> f32 {
        let top = self.rows_bottom() + NOW_FOOTER_GAP - self.scroll_offset();
        if self.retained_retry() {
            top.min((self.viewport.height - NOW_RETAINED_RETRY_HEIGHT).max(0.))
        } else {
            top
        }
    }

    pub fn take_reads(&mut self) -> Vec<GuideRead> {
        std::mem::take(&mut self.reads)
    }

    /// Call on catalog notifications, or let a rejected cursor queue the same read.
    pub fn request_status(&mut self) {
        if !self
            .reads
            .iter()
            .any(|read| matches!(read, GuideRead::Status))
        {
            self.reads.push(GuideRead::Status);
        }
    }

    pub fn catalog_open_failed(&mut self) {
        self.open_failed = true;
        self.recover_focus();
    }

    pub fn catalog_status(&mut self, status: &CatalogStatus) {
        let displayed = self.displayed_window();
        self.open_failed = false;
        self.configured = Some(status.configuration().is_configured());
        let generation = status.generation();
        if generation != self.generation {
            self.generation = generation;
            self.preview = None;
            self.clear_timeline_return();
            self.group_pages = generation.map(ChannelGroupPages::new);
            self.rebuild_groups();
            self.cached.clear();
            self.viewport.offset = 0.;
            self.follow_focus = true;
            self.focus_epoch = self.focus_epoch.wrapping_add(1);
            self.cancel_pending_navigation();
            self.reads.clear();
            if matches!(
                self.focus(),
                ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_)
            ) {
                self.move_focus(ScreenFocus::None);
            }
            self.pages = generation.map(|generation| {
                GuidePages::new(
                    generation,
                    self.selected.clone(),
                    self.window,
                    self.exclusions.clone(),
                )
            });
        } else if let Some(generation) = generation {
            if let Some(groups) = &mut self.group_pages
                && groups.status() == PageStatus::ReconcileGeneration
            {
                groups.select(generation);
                self.rebuild_groups();
            }
            if let Some(pages) = &mut self.pages
                && pages.status() == PageStatus::ReconcileGeneration
            {
                pages.select(generation, self.selected.clone(), self.window);
            }
        }
        self.reanchor_timeline(displayed);
        self.recover_focus();
        self.schedule_reads();
    }

    /// Extends this Guide's reads to eight hours, retaining the visible rows
    /// while the wider window loads. Returns whether the query window changed.
    pub fn enable_extended_window(&mut self, now: DateTime<Utc>, offset: FixedOffset) -> bool {
        self.extended = true;
        self.set_clock(now, offset)
    }

    /// The selected time chip. `None` follows the Guide clock.
    pub fn viewing_instant(&self) -> Option<DateTime<Utc>> {
        self.viewing_instant
    }

    /// Selects a time chip without changing the query window.
    pub fn set_viewing_instant(&mut self, instant: Option<DateTime<Utc>>, now: DateTime<Utc>) {
        self.viewing_instant = instant.filter(|instant| *instant > now);
    }

    /// Advances the Guide clock and reports whether it requested a new window.
    pub fn set_clock(&mut self, now: DateTime<Utc>, offset: FixedOffset) -> bool {
        self.set_viewing_instant(self.viewing_instant, now);
        let window = GuideWindow::at(now, offset, self.extended);
        if self.window == window {
            return false;
        }
        let displayed = self.displayed_window();
        self.window = window;
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.cached.clear();
        self.reads
            .retain(|read| !matches!(read, GuideRead::Guide(_)));
        if let (Some(generation), Some(pages)) = (self.generation, &mut self.pages) {
            pages.select(generation, self.selected.clone(), window);
        }
        self.reanchor_timeline(displayed);
        self.recover_focus();
        self.schedule_reads();
        true
    }

    pub fn groups_completed(
        &mut self,
        request: GroupPageRequest,
        result: Result<Page<ChannelGroupView>, CoreError>,
    ) -> PageUpdate {
        let Some(pages) = &mut self.group_pages else {
            return PageUpdate::Superseded;
        };
        let update = pages.complete(request, result);
        if update == PageUpdate::Applied {
            let groups_complete = pages.status() == PageStatus::Complete;
            self.rebuild_groups();
            if groups_complete && self.selected.is_some() && self.selected_lane == LaneFocus::All {
                self.select_group(None);
            }
        }
        self.apply_update(update);
        update
    }

    pub fn guide_completed(
        &mut self,
        request: GuidePageRequest,
        result: Result<Page<GuideWindowChannel>, CoreError>,
    ) -> PageUpdate {
        let group = request.query().channels().group();
        let active = group == self.selected.as_ref().map(ChannelGroupFilter::as_str);
        if active {
            let focused = self.board_target();
            let displayed = self.displayed_window();
            let Some(pages) = &mut self.pages else {
                return PageUpdate::Superseded;
            };
            let update = pages.complete(request, result);
            if update != PageUpdate::Superseded {
                self.reanchor_timeline(displayed);
                self.restore_board_target(focused);
                self.reconcile_timeline_return();
            }
            self.apply_update(update);
            return update;
        }
        let Some(index) = self
            .cached
            .iter()
            .position(|entry| entry.key.as_ref().map(ChannelGroupFilter::as_str) == group)
        else {
            return PageUpdate::Superseded;
        };
        let update = self.cached[index].pages.complete(request, result);
        if matches!(update, PageUpdate::Failed | PageUpdate::ReconcileGeneration) {
            self.cached.remove(index);
        }
        if update == PageUpdate::ReconcileGeneration {
            self.request_status();
        }
        update
    }

    pub fn prefetch_ticket(&self) -> Option<GroupPrefetchTicket> {
        self.generation?;
        let group = self.focused_group()?;
        (group != self.selected
            && group
                .as_ref()
                .is_none_or(|group| !self.exclusions.contains(group.as_str()))
            && !self.cached.iter().any(|entry| entry.key == group))
        .then_some(GroupPrefetchTicket(self.focus_epoch))
    }

    /// The host calls this when `GROUP_PREFETCH_DELAY` has elapsed.
    pub fn prefetch(&mut self, ticket: GroupPrefetchTicket) {
        if self.prefetch_ticket() != Some(ticket) {
            return;
        }
        if let (Some(generation), Some(group)) = (self.generation, self.focused_group()) {
            let mut pages = GuidePages::new(
                generation,
                group.clone(),
                self.window,
                self.exclusions.clone(),
            );
            if let Some(request) = pages.request_next() {
                self.reads.push(GuideRead::Guide(request));
            }
            self.cache_group(group, pages);
        }
    }

    pub fn press(
        &mut self,
        key: ScreenKey,
        now: DateTime<Utc>,
        offset: FixedOffset,
    ) -> ScreenAction {
        if key != ScreenKey::Arrow(Direction::Down) {
            self.cancel_pending_navigation();
        }
        if matches!(key, ScreenKey::Arrow(_)) {
            self.follow_focus = true;
        }
        if let Some(focus) = self.group_chooser.as_ref().map(GroupChooser::focus) {
            return match key {
                ScreenKey::Activate => self.activate_group_chooser(focus),
                ScreenKey::Arrow(direction) => {
                    let bulk = self.bulk_actions();
                    if let Some(chooser) = &mut self.group_chooser {
                        chooser.arrow(direction, bulk);
                        if chooser.focus() != focus {
                            self.focus_epoch = self.focus_epoch.wrapping_add(1);
                        }
                    }
                    ScreenAction::None
                }
            };
        }
        match key {
            ScreenKey::Activate => self.activate(now, offset),
            ScreenKey::Arrow(direction) => {
                let previous = self.focus();
                self.arrow(direction, now);
                self.remember_lane_origin(previous);
                self.schedule_reads();
                ScreenAction::None
            }
        }
    }

    /// Only the next arrow move, including a deferred Down when it lands, can return to
    /// the lane control an arrow move leaves. Refreshes that re-place focus keep it.
    fn remember_lane_origin(&mut self, previous: ScreenFocus) {
        let focus = self.focus();
        if focus == previous {
            return;
        }
        self.lane_origin = match (previous, focus) {
            (_, ScreenFocus::GroupLane(_)) => None,
            (ScreenFocus::GroupLane(LaneFocus::Group(index)), _) => self
                .visible_groups
                .get(index)
                .map(|group| LaneOrigin::Group(group.name().to_owned())),
            (ScreenFocus::GroupLane(lane), _) => Some(LaneOrigin::Control(lane)),
            _ => None,
        };
    }

    fn cancel_pending_navigation(&mut self) {
        match &mut self.mode {
            BoardMode::Now { navigation, .. } => *navigation = NowNavigation::default(),
            BoardMode::Timeline { navigation, .. } => navigation.cancel_pending(),
        }
    }

    fn activate(&mut self, now: DateTime<Utc>, offset: FixedOffset) -> ScreenAction {
        match self.focus() {
            ScreenFocus::None => ScreenAction::None,
            ScreenFocus::GroupLane(LaneFocus::Phase) => {
                self.toggle_mode(now, offset);
                ScreenAction::None
            }
            ScreenFocus::GroupLane(LaneFocus::All | LaneFocus::Group(_)) => {
                if let Some(group) = self.focused_group() {
                    self.select_group(group);
                }
                ScreenAction::None
            }
            ScreenFocus::Board(NowFocus::Retry)
            | ScreenFocus::TimelineBoard(TimelineFocus::Retry) => {
                self.retry();
                ScreenAction::None
            }
            ScreenFocus::GroupLane(LaneFocus::ChooseGroups) => {
                self.group_chooser = Some(GroupChooser::new(
                    &self.roster,
                    &self.exclusions,
                    self.selected_group(),
                ));
                self.focus_epoch = self.focus_epoch.wrapping_add(1);
                ScreenAction::None
            }
            ScreenFocus::Toolbar(ToolbarFocus::Guide) => {
                // Step into the visible guide without resetting the selected group or scroll.
                self.arrow(Direction::Down, now);
                self.schedule_reads();
                ScreenAction::None
            }
            ScreenFocus::Toolbar(_) | ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => {
                ScreenAction::Unavailable
            }
        }
    }

    /// Returns the board to Now on a layout that offers no Timeline. Returns
    /// whether the board was showing Timeline.
    pub fn leave_timeline(&mut self, now: DateTime<Utc>, offset: FixedOffset) -> bool {
        let timeline = self.mode() == GuideMode::Timeline;
        if timeline {
            self.toggle_mode(now, offset);
        }
        timeline
    }

    fn toggle_mode(&mut self, now: DateTime<Utc>, offset: FixedOffset) {
        self.mode = match self.mode {
            BoardMode::Now { .. } => {
                self.extended = true;
                BoardMode::Timeline {
                    navigation: TimelineNavigation::default(),
                    focus: TimelineFocus::Channel(0),
                    axis: Timeline::new(self.displayed_window()),
                    return_target: None,
                }
            }
            BoardMode::Timeline { .. } => BoardMode::Now {
                navigation: NowNavigation::default(),
                focus: NowFocus::Channel(0),
            },
        };
        self.resize_board();
        self.set_clock(now, offset);
        self.reveal_focus();
    }

    /// Up and Down between bands go to fixed logical targets, not to the
    /// control nearest in measured horizontal position, so a move does not
    /// depend on the layout's widths.
    fn arrow(&mut self, direction: Direction, now: DateTime<Utc>) {
        match self.focus() {
            ScreenFocus::None => self.recover_focus(),
            ScreenFocus::Toolbar(toolbar) => {
                if direction == Direction::Down && self.mode() == GuideMode::Timeline {
                    let focus = self.timeline_entry(now).map_or(
                        ScreenFocus::GroupLane(self.lane_return()),
                        ScreenFocus::TimelineBoard,
                    );
                    self.move_focus(focus);
                    return;
                }
                let focus = match direction {
                    Direction::Down => ScreenFocus::GroupLane(match toolbar {
                        ToolbarFocus::Home | ToolbarFocus::Guide | ToolbarFocus::Search => {
                            self.lane_return()
                        }
                        ToolbarFocus::Update | ToolbarFocus::Interests | ToolbarFocus::Sources => {
                            LaneFocus::ChooseGroups
                        }
                    }),
                    Direction::Left | Direction::Right => {
                        let Some(next) = self.adjacent_toolbar(toolbar, direction) else {
                            return;
                        };
                        ScreenFocus::Toolbar(next)
                    }
                    Direction::Up => return,
                };
                self.move_focus(focus);
            }
            ScreenFocus::GroupLane(lane) => match self.mode() {
                GuideMode::Now => self.lane_arrow(lane, direction),
                GuideMode::Timeline => self.rail_arrow(lane, direction, now),
            },
            ScreenFocus::Board(focus) => {
                if let Some(board) = self.board()
                    && let BoardMode::Now { navigation, .. } = &mut self.mode
                {
                    let movement = navigation.press(focus, direction, board);
                    self.apply_movement(movement);
                }
            }
            ScreenFocus::TimelineBoard(focus) => self.timeline_arrow(focus, direction, now),
        }
    }

    fn rail_arrow(&mut self, lane: LaneFocus, direction: Direction, now: DateTime<Utc>) {
        let last = self.visible_groups.len().checked_sub(1);
        let lane = match (lane, direction) {
            (_, Direction::Left) => return,
            (_, Direction::Right) => {
                if let Some(focus) = self.timeline_entry(now) {
                    self.move_focus(ScreenFocus::TimelineBoard(focus));
                }
                return;
            }
            (LaneFocus::Phase, Direction::Up) => {
                self.move_focus(ScreenFocus::Toolbar(ToolbarFocus::Sources));
                return;
            }
            (LaneFocus::All, Direction::Up) => LaneFocus::Phase,
            (LaneFocus::Group(0), Direction::Up) => LaneFocus::All,
            (LaneFocus::Group(index), Direction::Up) => LaneFocus::Group(index - 1),
            (LaneFocus::ChooseGroups, Direction::Up) => {
                last.map_or(LaneFocus::All, LaneFocus::Group)
            }
            (LaneFocus::Phase, Direction::Down) => LaneFocus::All,
            (LaneFocus::All, Direction::Down) => {
                last.map_or(LaneFocus::ChooseGroups, |_| LaneFocus::Group(0))
            }
            (LaneFocus::Group(index), Direction::Down) if Some(index) != last => {
                LaneFocus::Group(index + 1)
            }
            (LaneFocus::Group(_), Direction::Down) => LaneFocus::ChooseGroups,
            (LaneFocus::ChooseGroups, Direction::Down) => return,
        };
        self.move_focus(ScreenFocus::GroupLane(lane));
    }

    fn timeline_entry(&self, now: DateTime<Utc>) -> Option<TimelineFocus> {
        let BoardMode::Timeline {
            axis,
            return_target,
            ..
        } = &self.mode
        else {
            return None;
        };
        if let Some(target) = return_target
            && let Some(cell) = target.cell
        {
            return Some(TimelineFocus::Programme {
                family: target.family.index,
                cell,
            });
        }
        let first = self.board_entry_row();
        if let Some(family) = self.families().get(first) {
            let anchor = axis.anchor(now, None);
            let target = axis.cell_at(family.programmes(&self.preferences), anchor);
            Some(timeline_cell(first, target))
        } else {
            self.retry_available().then_some(TimelineFocus::Retry)
        }
    }

    fn timeline_arrow(&mut self, focus: TimelineFocus, direction: Direction, now: DateTime<Utc>) {
        let Some(axis) = self.timeline() else {
            return;
        };
        let current = focus
            .family()
            .and_then(|family| self.families().get(family));
        let focused = match focus {
            TimelineFocus::Programme { cell, .. } => {
                current.and_then(|family| family.programmes(&self.preferences).get(cell))
            }
            _ => None,
        };
        let anchor = axis.anchor(now, focused);
        match direction {
            Direction::Up | Direction::Down => {
                let Some(board) = self.board() else {
                    return;
                };
                let BoardMode::Timeline { navigation, .. } = &mut self.mode else {
                    return;
                };
                let movement = if direction == Direction::Up {
                    navigation.up(focus, anchor, board)
                } else {
                    navigation.down(focus, anchor, board)
                };
                if movement == TimelineMove::ToGroupLane && focus == TimelineFocus::Retry {
                    self.move_focus(ScreenFocus::GroupLane(self.lane_return()));
                } else {
                    self.apply_timeline_movement(movement);
                }
            }
            Direction::Left | Direction::Right => {
                if let Some(family) = current {
                    let cells = family.programmes(&self.preferences);
                    let target =
                        self.timeline_horizontal_target(focus, direction, anchor, axis, cells);
                    if target != self.focus() {
                        self.move_focus(target);
                    }
                }
            }
        }
    }

    fn timeline_horizontal_target(
        &self,
        focus: TimelineFocus,
        direction: Direction,
        anchor: DateTime<Utc>,
        axis: Timeline,
        cells: &[GuideProgramme],
    ) -> ScreenFocus {
        let current = ScreenFocus::TimelineBoard(focus);
        let Some(family) = focus.family() else {
            return current;
        };
        let rail = ScreenFocus::GroupLane(self.lane_return());
        let programme = |cell| TimelineFocus::Programme { family, cell };
        let board = ScreenFocus::TimelineBoard;
        match (focus, direction) {
            (TimelineFocus::Channel(_), Direction::Left) => rail,
            (TimelineFocus::Channel(_), Direction::Right) => axis
                .cell_at(cells, anchor)
                .map(programme)
                .map_or(current, board),
            (TimelineFocus::Programme { cell, .. }, Direction::Left) => axis
                .step_programme(cells, cell, ProgrammeStep::Earlier)
                .map(programme)
                .map_or(rail, board),
            (TimelineFocus::Programme { cell, .. }, Direction::Right) => axis
                .step_programme(cells, cell, ProgrammeStep::Later)
                .map(programme)
                .map_or(current, board),
            _ => current,
        }
    }

    fn lane_arrow(&mut self, lane: LaneFocus, direction: Direction) {
        let last = self.visible_groups.len().checked_sub(1);
        let target = match (lane, direction) {
            // Sources sits above Choose groups, and Search above everything else.
            (LaneFocus::ChooseGroups, Direction::Up) => {
                self.move_focus(ScreenFocus::Toolbar(ToolbarFocus::Sources));
                return;
            }
            (_, Direction::Up) => {
                self.move_focus(ScreenFocus::Toolbar(ToolbarFocus::Search));
                return;
            }
            (_, Direction::Down) => {
                let columns = self.metrics.now.columns;
                let first = self.board_entry_row() * columns;
                let choices = self.families().len().saturating_sub(first).min(columns);
                if choices > 0 {
                    let offset = if lane == LaneFocus::ChooseGroups {
                        choices - 1
                    } else {
                        0
                    };
                    self.move_focus(ScreenFocus::Board(NowFocus::Channel(first + offset)));
                } else if self.retry_available() {
                    self.move_focus(ScreenFocus::Board(NowFocus::Retry));
                }
                return;
            }
            (LaneFocus::All, Direction::Left) => LaneFocus::Phase,
            (LaneFocus::Group(0), Direction::Left) => LaneFocus::All,
            (LaneFocus::Group(index), Direction::Left) => LaneFocus::Group(index - 1),
            (LaneFocus::ChooseGroups, Direction::Left) => {
                last.map_or(LaneFocus::All, LaneFocus::Group)
            }
            (LaneFocus::Phase, Direction::Right) => LaneFocus::All,
            (LaneFocus::All, Direction::Right) => {
                last.map_or(LaneFocus::ChooseGroups, |_| LaneFocus::Group(0))
            }
            (LaneFocus::Group(index), Direction::Right) if Some(index) != last => {
                LaneFocus::Group(index + 1)
            }
            (LaneFocus::Group(_), Direction::Right) => LaneFocus::ChooseGroups,
            _ => return,
        };
        self.move_focus(ScreenFocus::GroupLane(target));
    }

    fn board_entry_row(&self) -> usize {
        let tolerance = BOARD_ENTRY_TOLERANCE.min(self.viewport.height);
        self.first_row_after(self.scroll_offset() + tolerance)
    }

    fn board(&self) -> Option<BoardView> {
        let mut board = self.pages.as_ref()?.board(self.geometry().columns);
        if board.page == PageStatus::Complete
            && self.group_pages.as_ref().is_some_and(|groups| {
                matches!(
                    groups.status(),
                    PageStatus::Failed | PageStatus::ReconcileGeneration
                )
            })
        {
            board.page = PageStatus::Failed;
        }
        Some(board)
    }

    fn all_groups_hidden(&self) -> bool {
        self.visible_groups.is_empty()
            && self.group_pages.as_ref().is_some_and(|pages| {
                pages.status() == PageStatus::Complete && !pages.groups().is_empty()
            })
    }

    pub fn selected_lane(&self) -> LaneFocus {
        self.selected_lane
    }

    /// Where an arrow back into the lane lands: the control it left, else the checked group.
    fn lane_return(&self) -> LaneFocus {
        match &self.lane_origin {
            Some(LaneOrigin::Control(lane)) => *lane,
            Some(LaneOrigin::Group(name)) => self
                .visible_groups
                .iter()
                .position(|group| group.name() == name)
                .map_or(self.selected_lane, LaneFocus::Group),
            None => self.selected_lane,
        }
    }

    fn update_selected_lane(&mut self) {
        self.selected_lane = self
            .selected
            .as_ref()
            .and_then(|selected| {
                self.visible_groups
                    .iter()
                    .position(|group| group.name() == selected.as_str())
            })
            .map_or(LaneFocus::All, LaneFocus::Group);
    }

    fn focused_group(&self) -> Option<Option<ChannelGroupFilter>> {
        if let Some(chooser) = self.group_chooser() {
            return match chooser.focus() {
                GroupChooserFocus::Pick(0) => Some(None),
                GroupChooserFocus::Pick(row) => self.chooser_group(row).map(Some),
                _ => None,
            };
        }
        match self.focus() {
            ScreenFocus::GroupLane(LaneFocus::All) => Some(None),
            ScreenFocus::GroupLane(LaneFocus::Group(index)) => self
                .visible_groups
                .get(index)
                .and_then(|group| ChannelGroupFilter::parse(group.name()).ok())
                .map(Some),
            _ => None,
        }
    }

    /// Applies the viewer's order and exclusions to the loaded groups. Focus stays on the
    /// same group, which can move when a page arrives or either preference changes.
    fn rebuild_groups(&mut self) {
        let lane_group = match self.focus() {
            ScreenFocus::GroupLane(LaneFocus::Group(index)) => {
                self.visible_groups.get(index).cloned()
            }
            _ => None,
        };
        let chosen = self
            .group_chooser()
            .and_then(|chooser| chooser.group_index(chooser.focus().row()?))
            .map(|index| self.roster[index].clone());
        let catalog = self
            .group_pages
            .as_ref()
            .map_or(&[][..], ChannelGroupPages::groups);
        self.roster = group_order::sorted(catalog, &self.group_order);
        self.visible_groups = self
            .roster
            .iter()
            .filter(|group| !self.exclusions.contains(group.name()))
            .cloned()
            .collect();
        self.update_selected_lane();
        let bulk = self.bulk_actions();
        if let Some(chooser) = &mut self.group_chooser {
            let focus = chooser.focus();
            let chosen = chosen.as_ref().map(ChannelGroupView::name);
            chooser.update(&self.roster, &self.exclusions, chosen, bulk);
            if chooser.focus() != focus {
                self.focus_epoch = self.focus_epoch.wrapping_add(1);
            }
        }
        if let Some(group) = lane_group {
            let lane = self
                .visible_groups
                .iter()
                .position(|visible| visible.name() == group.name())
                .map_or(self.selected_lane, LaneFocus::Group);
            self.move_focus(ScreenFocus::GroupLane(lane));
        }
    }

    fn chooser_group(&self, row: usize) -> Option<ChannelGroupFilter> {
        let index = self.group_chooser()?.group_index(row)?;
        ChannelGroupFilter::parse(self.group_roster().get(index)?.name()).ok()
    }

    /// Closes the chooser on `lane`: the picked group, or Choose groups when dismissed.
    fn close_group_chooser(&mut self, lane: LaneFocus) {
        self.group_chooser = None;
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.move_focus(ScreenFocus::GroupLane(lane));
    }

    fn activate_group_chooser(&mut self, target: GroupChooserFocus) -> ScreenAction {
        let bulk = self.bulk_actions();
        if !self
            .group_chooser
            .as_mut()
            .is_some_and(|chooser| chooser.focus_control(target, bulk))
        {
            return ScreenAction::None;
        }
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        let change = match target {
            GroupChooserFocus::Close => {
                self.close_group_chooser(LaneFocus::ChooseGroups);
                None
            }
            GroupChooserFocus::Filter => return ScreenAction::EditGroupFilter,
            GroupChooserFocus::Pick(0) => {
                self.select_group(None);
                self.close_group_chooser(self.selected_lane);
                None
            }
            GroupChooserFocus::Pick(row) => {
                let Some(group) = self.chooser_group(row) else {
                    return ScreenAction::None;
                };
                let change = if self.exclusions.contains(group.as_str()) {
                    let name = group.as_str().to_owned();
                    let mut exclusions = self.exclusions.clone();
                    exclusions.remove(&name);
                    self.apply_group_exclusions(exclusions, Some(group));
                    Some(GroupVisibilityChange::Set {
                        name,
                        hidden: false,
                    })
                } else {
                    self.select_group(Some(group));
                    None
                };
                self.close_group_chooser(self.selected_lane);
                change
            }
            GroupChooserFocus::Move(step, row) => {
                let name = |row| Some(self.roster[self.group_chooser()?.group_index(row)?].name());
                let order = self
                    .group_chooser()
                    .and_then(|chooser| chooser.neighbour(step, row))
                    .and_then(|other| {
                        let catalog = self.group_pages.as_ref()?.groups();
                        group_order::swapped(catalog, &self.group_order, name(row)?, name(other)?)
                    });
                return self.change_group_order(order);
            }
            GroupChooserFocus::ResetOrder => {
                let action = self.change_group_order(Some(Vec::new()));
                self.focus_selected_in_chooser();
                return action;
            }
            GroupChooserFocus::Toggle(row) => {
                let Some(group) = self.chooser_group(row) else {
                    return ScreenAction::None;
                };
                let name = group.as_str().to_owned();
                let mut exclusions = self.exclusions.clone();
                let hidden = !exclusions.remove(&name);
                if hidden {
                    exclusions.insert(name.clone());
                }
                self.set_group_exclusions(exclusions);
                if let Some(chooser) = &mut self.group_chooser {
                    chooser.focus_after_toggle(row, hidden);
                }
                Some(GroupVisibilityChange::Set { name, hidden })
            }
            GroupChooserFocus::HideAll => {
                let shown = self.visible_groups.iter();
                let names: Vec<_> = shown.map(|group| group.name().to_owned()).collect();
                let mut exclusions = self.exclusions.clone();
                exclusions.extend(names.iter().cloned());
                self.set_group_exclusions(exclusions);
                if let Some(chooser) = &mut self.group_chooser {
                    chooser.focus_first_toggle();
                }
                Some(GroupVisibilityChange::Hide(names))
            }
            GroupChooserFocus::ShowAll => {
                self.set_group_exclusions(HashSet::new());
                self.focus_selected_in_chooser();
                Some(GroupVisibilityChange::ShowAll)
            }
        };
        change.map_or(ScreenAction::None, ScreenAction::GroupVisibilityChanged)
    }

    fn change_group_order(&mut self, order: Option<Vec<String>>) -> ScreenAction {
        match order {
            Some(order) if self.set_group_order(order.clone()) => {
                ScreenAction::GroupOrderChanged(order)
            }
            _ => ScreenAction::None,
        }
    }

    fn focus_selected_in_chooser(&mut self) {
        if let Some(chooser) = &mut self.group_chooser {
            chooser.focus_selected(&self.roster, self.selected.as_ref());
        }
    }

    fn apply_group_exclusions(
        &mut self,
        exclusions: HashSet<String>,
        group: Option<ChannelGroupFilter>,
    ) -> bool {
        if exclusions == self.exclusions {
            return false;
        }
        let focused = self.board_target();
        let displayed = self.displayed_window();
        self.exclusions = exclusions;
        let selected = group.filter(|group| !self.exclusions.contains(group.as_str()));
        if selected != self.selected {
            self.clear_timeline_return();
        }
        self.selected = selected;
        self.cached.clear();
        self.reads
            .retain(|read| !matches!(read, GuideRead::Guide(_)));
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.cancel_pending_navigation();
        if let Some(generation) = self.generation {
            let mut pages = GuidePages::new(
                generation,
                self.selected.clone(),
                self.window,
                self.exclusions.clone(),
            );
            if let Some(previous) = &self.pages {
                pages.keep_compatible_rows(previous);
            }
            self.pages = Some(pages);
        }
        self.rebuild_groups();
        self.reanchor_timeline(displayed);
        self.restore_board_target(focused);
        self.reconcile_timeline_return();
        self.recover_focus();
        self.schedule_reads();
        true
    }

    fn select_group(&mut self, group: Option<ChannelGroupFilter>) {
        let Some(generation) = self.generation else {
            return;
        };
        if self.selected == group {
            return;
        }
        let mut next = self
            .cached
            .iter()
            .position(|entry| entry.key == group)
            .and_then(|index| self.cached.remove(index))
            .map_or_else(
                || {
                    GuidePages::new(
                        generation,
                        group.clone(),
                        self.window,
                        self.exclusions.clone(),
                    )
                },
                |entry| entry.pages,
            );
        let focused = self.board_target();
        let displayed = self.displayed_window();
        let previous_key = std::mem::replace(&mut self.selected, group);
        self.update_selected_lane();
        if let Some(previous) = self.pages.take() {
            next.keep_compatible_rows(&previous);
            self.cache_group(previous_key, previous);
        }
        self.pages = Some(next);
        self.viewport.offset = 0.;
        self.follow_focus = true;
        self.cancel_pending_navigation();
        self.clear_timeline_return();
        self.reanchor_timeline(displayed);
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.restore_board_target(focused);
        self.recover_focus();
        self.schedule_reads();
    }

    fn cache_group(&mut self, key: Option<ChannelGroupFilter>, pages: GuidePages) {
        if matches!(
            pages.status(),
            PageStatus::Failed | PageStatus::ReconcileGeneration
        ) {
            return;
        }
        if self.cached.len() == CACHED_GROUPS {
            // Keep the main board warm while browsing individual Channel Groups.
            let oldest_group = self.cached.iter().position(|entry| entry.key.is_some());
            self.cached.remove(oldest_group.unwrap_or(0));
        }
        self.cached.push_back(CachedGroup { key, pages });
    }

    fn apply_update(&mut self, update: PageUpdate) {
        if update == PageUpdate::Superseded {
            return;
        }
        if update == PageUpdate::ReconcileGeneration {
            self.request_status();
        }
        self.recover_focus();
        if let Some(board) = self.board() {
            let focus = self.focus();
            match &mut self.mode {
                BoardMode::Now { navigation, .. } => {
                    let target = match focus {
                        ScreenFocus::Board(target) => Some(target),
                        _ => None,
                    };
                    let movement = navigation.settle(target, board);
                    self.apply_movement(movement);
                }
                BoardMode::Timeline { navigation, .. } => {
                    let target = match focus {
                        ScreenFocus::TimelineBoard(target) => Some(target),
                        _ => None,
                    };
                    let movement = navigation.settle(target, board);
                    self.apply_timeline_movement(movement);
                }
            }
            // A deferred Down landing now is the arrow move it was held for.
            self.remember_lane_origin(focus);
        }
        self.schedule_reads();
    }

    fn board_target(&self) -> Option<BoardTarget> {
        let focus = self.focus();
        let index = board_family(focus)?;
        let family = self.families().get(index)?;
        let programme = match focus {
            ScreenFocus::TimelineBoard(TimelineFocus::Programme { cell, .. }) => {
                ProgrammeFocus::at(family.programmes(&self.preferences), cell)
            }
            _ => None,
        };
        Some(BoardTarget {
            family: FamilyTarget {
                index,
                number: family.number(),
            },
            programme,
        })
    }

    fn restore_board_target(&mut self, prior: Option<BoardTarget>) {
        let Some(prior) = prior else {
            return;
        };
        let previous = self.focus();
        let mut retained_programme = None;
        let families = self.families();
        let next = prior
            .family
            .resolve(families)
            .map_or(ScreenFocus::None, |index| {
                let Some(mut axis) = self.timeline() else {
                    return ScreenFocus::Board(NowFocus::Channel(index));
                };
                let cell = prior.programme.as_ref().and_then(|programme| {
                    let cells = families[index].programmes(&self.preferences);
                    if let Some(cell) = axis.exact_focus(cells, programme) {
                        retained_programme = Some(TimelineFocus::Programme {
                            family: index,
                            cell,
                        });
                        Some(cell)
                    } else {
                        axis.restore_focus(cells, programme)
                    }
                });
                ScreenFocus::TimelineBoard(timeline_cell(index, cell))
            });
        if let ScreenFocus::TimelineBoard(origin @ TimelineFocus::Programme { .. }) = previous
            && let BoardMode::Timeline { navigation, .. } = &mut self.mode
        {
            navigation.rebase_programme(origin, retained_programme);
        }
        self.move_focus(next);
    }

    fn recover_focus(&mut self) {
        let focus = self.focus();
        match focus {
            ScreenFocus::None => {
                if let Some(board) = self.board() {
                    match &mut self.mode {
                        BoardMode::Now { navigation, .. } => {
                            let movement = navigation.recover(board);
                            self.apply_movement(movement);
                        }
                        BoardMode::Timeline { navigation, .. } => {
                            let movement = navigation.recover(board);
                            self.apply_timeline_movement(movement);
                        }
                    }
                }
                if self.focus() == ScreenFocus::None && self.notice() != Some(ScreenNotice::Loading)
                {
                    self.move_focus(ScreenFocus::GroupLane(self.selected_lane()));
                }
            }
            ScreenFocus::Board(NowFocus::Retry)
            | ScreenFocus::TimelineBoard(TimelineFocus::Retry)
                if !self.retry_available() =>
            {
                let last = self.families().len().checked_sub(1);
                let next = match (self.mode(), last) {
                    (GuideMode::Now, Some(last)) => ScreenFocus::Board(NowFocus::Channel(last)),
                    (GuideMode::Timeline, Some(last)) => {
                        ScreenFocus::TimelineBoard(TimelineFocus::Channel(last))
                    }
                    (_, None) => ScreenFocus::GroupLane(self.selected_lane()),
                };
                self.move_focus(next);
            }
            _ if board_family(focus).is_some_and(|index| index >= self.families().len()) => {
                self.move_focus(ScreenFocus::None);
                self.recover_focus();
            }
            _ => {}
        }
        self.reconcile_preview();
        self.reveal_focus();
    }

    fn reanchor_timeline(&mut self, old_window: GuideWindow) {
        let window = self.displayed_window();
        if old_window != window
            && let BoardMode::Timeline { axis, .. } = &mut self.mode
        {
            axis.reanchor(window);
        }
    }

    fn clear_timeline_return(&mut self) {
        if let BoardMode::Timeline { return_target, .. } = &mut self.mode {
            *return_target = None;
        }
    }

    fn reconcile_timeline_return(&mut self) {
        let BoardMode::Timeline {
            axis,
            return_target,
            ..
        } = &self.mode
        else {
            return;
        };
        let Some(mut target) = return_target.clone() else {
            return;
        };
        let next = locate_programme(*axis, self.families(), &self.preferences, &target).map(
            |(index, cell)| {
                target.family.index = index;
                target.cell = Some(cell);
                target
            },
        );
        if let BoardMode::Timeline { return_target, .. } = &mut self.mode {
            *return_target = next;
        }
    }

    fn reconcile_preview(&mut self) {
        let Some(mut preview) = self.preview.take() else {
            return;
        };
        let families = self.families();
        let index = preview.family.resolve(families);
        if let Some(index) = index {
            preview.family.index = index;
        }
        if let Some(target) = &mut preview.programme {
            target.cell = index.and_then(|index| {
                target.family.index = index;
                Timeline::new(self.displayed_window()).exact_focus(
                    families[index].programmes(&self.preferences),
                    &target.programme,
                )
            });
        }
        self.preview = Some(preview);
    }

    fn apply_movement(&mut self, movement: NowMove) {
        match movement {
            NowMove::Stay => {}
            NowMove::Focus(focus) => self.move_focus(ScreenFocus::Board(focus)),
            NowMove::ToGroupLane => self.move_focus(ScreenFocus::GroupLane(self.lane_return())),
            NowMove::LoadMore => self.load_guide_page(),
        }
    }

    fn apply_timeline_movement(&mut self, movement: TimelineMove) {
        match movement {
            TimelineMove::Stay => {}
            TimelineMove::Focus(focus) => self.move_focus(ScreenFocus::TimelineBoard(focus)),
            TimelineMove::Row { family, anchor } => {
                if let Some(axis) = self.timeline()
                    && let Some(row) = self.families().get(family)
                {
                    let cell = axis.cell_at(row.programmes(&self.preferences), anchor);
                    self.move_focus(ScreenFocus::TimelineBoard(timeline_cell(family, cell)));
                }
            }
            TimelineMove::ToGroupLane => self.move_focus(ScreenFocus::GroupLane(LaneFocus::Phase)),
            TimelineMove::LoadMore => self.load_guide_page(),
        }
    }

    fn move_focus(&mut self, focus: ScreenFocus) {
        let previous = self.focus();
        let mut timeline_update = None;
        if let Some(index) = board_family(focus)
            && let Some(row) = self.families().get(index)
        {
            let family = FamilyTarget {
                index,
                number: row.number(),
            };
            let mut preview = PreviewFocus {
                family,
                programme: None,
            };
            if let ScreenFocus::TimelineBoard(TimelineFocus::Programme { cell, .. }) = focus
                && let Some(mut axis) = self.timeline()
            {
                let cells = row.programmes(&self.preferences);
                if let Some(programme) = ProgrammeFocus::at(cells, cell) {
                    axis.reveal(&cells[cell]);
                    let target = ProgrammeTarget {
                        family,
                        programme,
                        cell: Some(cell),
                    };
                    timeline_update = Some((axis, target.clone()));
                    preview.programme = Some(target);
                }
            }
            self.preview = Some(preview);
        }
        self.zone = match focus {
            ScreenFocus::None => FocusZone::None,
            ScreenFocus::Toolbar(target) => FocusZone::Toolbar(target),
            ScreenFocus::GroupLane(target) => FocusZone::GroupLane(target),
            ScreenFocus::Board(target) => {
                let BoardMode::Now { focus, .. } = &mut self.mode else {
                    return;
                };
                *focus = target;
                FocusZone::Board
            }
            ScreenFocus::TimelineBoard(target) => {
                let BoardMode::Timeline {
                    focus,
                    axis,
                    return_target,
                    ..
                } = &mut self.mode
                else {
                    return;
                };
                *focus = target;
                if let Some((pan, target)) = timeline_update {
                    *axis = pan;
                    *return_target = Some(target);
                }
                FocusZone::Board
            }
        };
        if previous != focus {
            self.focus_epoch = self.focus_epoch.wrapping_add(1);
        }
        self.reveal_focus();
    }

    fn first_row_after(&self, top: f32) -> usize {
        let geometry = self.geometry();
        let first = ((top - geometry.row_top - geometry.row_height) / geometry.pitch).floor() + 1.;
        (first as usize).min(self.families().len().div_ceil(geometry.columns))
    }

    fn rows_bottom(&self) -> f32 {
        let geometry = self.geometry();
        self.families()
            .len()
            .checked_sub(1)
            .map_or(0., |last| geometry.row(last).end)
    }

    fn retained_retry(&self) -> bool {
        !self.families().is_empty() && self.retry_available()
    }

    /// Board content height, including the footer below the rows.
    fn content_bottom(&self) -> f32 {
        let rows_bottom = self.rows_bottom();
        let footer_top = rows_bottom + NOW_FOOTER_GAP;
        if self.retained_retry() {
            footer_top + NOW_RETAINED_RETRY_HEIGHT
        } else if rows_bottom > 0.
            && matches!(
                self.page_status(),
                Some(PageStatus::Ready | PageStatus::Loading)
            )
        {
            footer_top + NOW_MORE_HEIGHT
        } else {
            rows_bottom
        }
    }

    fn needs_viewport_page(&self) -> bool {
        self.viewport.height > 0.
            && self.content_bottom()
                < self.viewport.offset + self.viewport.height + self.geometry().pitch
    }

    fn reveal_focus(&mut self) {
        let footer_top = self.rows_bottom() + NOW_FOOTER_GAP;
        let retained_retry = self.retained_retry();
        let content_bottom = self.content_bottom();
        let geometry = self.geometry();
        let focus = self.focus();
        let (target, covered_bottom) = match focus {
            ScreenFocus::Board(NowFocus::Retry)
            | ScreenFocus::TimelineBoard(TimelineFocus::Retry)
                if retained_retry =>
            {
                (Some(footer_top..content_bottom), 0.)
            }
            ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => {
                let target = board_family(focus).map(|family| geometry.row(family));
                let covered_bottom = if retained_retry {
                    NOW_RETAINED_RETRY_HEIGHT
                } else {
                    0.
                };
                (target, covered_bottom)
            }
            _ => (None, 0.),
        };
        self.viewport.reveal(
            content_bottom + geometry.bottom_padding,
            target.filter(|_| self.follow_focus),
            FOCUS_MARGIN + geometry.covered_top,
            FOCUS_MARGIN + covered_bottom,
        );
    }

    /// Moves focus to a control under the pointer without scrolling the board.
    /// Returns false when the control is not on screen in the current mode.
    pub fn set_focus(&mut self, focus: ScreenFocus) -> bool {
        let families = self.families().len();
        let available = match focus {
            ScreenFocus::None => false,
            ScreenFocus::Toolbar(ToolbarFocus::Update) => self.update_toolbar_visible,
            ScreenFocus::Toolbar(ToolbarFocus::Home | ToolbarFocus::Interests) => {
                self.home_toolbar_visible
            }
            ScreenFocus::Toolbar(_) => true,
            ScreenFocus::GroupLane(LaneFocus::Group(index)) => index < self.visible_groups.len(),
            ScreenFocus::GroupLane(_) => true,
            ScreenFocus::Board(target) => {
                self.mode() == GuideMode::Now
                    && match target {
                        NowFocus::Channel(family) => family < families,
                        NowFocus::Retry => self.retry_available(),
                    }
            }
            ScreenFocus::TimelineBoard(target) => {
                self.mode() == GuideMode::Timeline
                    && match target {
                        TimelineFocus::Channel(family) => family < families,
                        TimelineFocus::Programme { family, cell } => self
                            .families()
                            .get(family)
                            .is_some_and(|row| cell < row.programmes(&self.preferences).len()),
                        TimelineFocus::Retry => self.retry_available(),
                    }
            }
        };
        if !available || self.group_chooser.is_some() {
            return false;
        }
        self.cancel_pending_navigation();
        self.follow_focus = false;
        self.move_focus(focus);
        self.lane_origin = None;
        self.schedule_reads();
        true
    }

    /// Scrolls the board under pointer control and loads the next page near its end.
    /// Returns whether the board moved.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        let before = self.viewport.offset;
        let limit =
            (self.content_bottom() + self.geometry().bottom_padding - self.viewport.height).max(0.);
        self.follow_focus = false;
        self.viewport.offset = (before + delta).clamp(0., limit);
        let last_shown = self.visible_families(1).end.checked_sub(1);
        if !self.all_groups_hidden()
            && self.pages.as_ref().is_some_and(|pages| {
                pages.needs_automatic_page()
                    || last_shown.is_some_and(|family| pages.should_prefetch(family))
            })
        {
            self.load_guide_page();
        }
        self.viewport.offset != before
    }

    /// Pans the Timeline by whole half hours inside the loaded Guide window.
    pub fn pan_timeline(&mut self, half_hours: i64) -> bool {
        TimeDelta::try_minutes(half_hours.saturating_mul(30))
            .is_some_and(|delta| self.pan_timeline_by(delta))
    }

    /// Pans the Timeline by elapsed time, for continuous pointer input.
    pub fn pan_timeline_by(&mut self, delta: TimeDelta) -> bool {
        let BoardMode::Timeline { axis, .. } = &mut self.mode else {
            return false;
        };
        let before = axis.starts_at();
        axis.pan_by(delta);
        axis.starts_at() != before
    }

    fn schedule_reads(&mut self) {
        if let Some(groups) = &mut self.group_pages
            && let Some(request) = groups.request_next()
        {
            self.reads.push(GuideRead::Groups(request));
        }
        let focus = board_family(self.focus());
        if !self.all_groups_hidden()
            && self.pages.as_ref().is_some_and(|pages| {
                pages.needs_automatic_page()
                    || self.needs_viewport_page()
                    || focus.is_some_and(|family| pages.should_prefetch(family))
            })
        {
            self.load_guide_page();
        }
    }

    fn load_guide_page(&mut self) {
        if let Some(request) = self.pages.as_mut().and_then(GuidePages::request_next) {
            self.reads.push(GuideRead::Guide(request));
        }
    }

    fn retry(&mut self) {
        if self
            .pages
            .as_ref()
            .is_some_and(|pages| pages.status() == PageStatus::ReconcileGeneration)
            || self
                .group_pages
                .as_ref()
                .is_some_and(|groups| groups.status() == PageStatus::ReconcileGeneration)
        {
            self.request_status();
        }
        if let Some(request) = self.group_pages.as_mut().and_then(ChannelGroupPages::retry) {
            self.reads.push(GuideRead::Groups(request));
        }
        if let Some(request) = self.pages.as_mut().and_then(GuidePages::retry) {
            self.reads.push(GuideRead::Guide(request));
        }
        if self.families().is_empty() && !self.retry_available() {
            self.move_focus(ScreenFocus::None);
        }
        self.recover_focus();
    }
}

fn board_family(focus: ScreenFocus) -> Option<usize> {
    match focus {
        ScreenFocus::Board(focus) => focus.family(),
        ScreenFocus::TimelineBoard(focus) => focus.family(),
        _ => None,
    }
}

fn timeline_cell(family: usize, cell: Option<usize>) -> TimelineFocus {
    cell.map_or(TimelineFocus::Channel(family), |cell| {
        TimelineFocus::Programme { family, cell }
    })
}

fn locate_programme(
    axis: Timeline,
    families: &[GuideFamily],
    preferences: &VariantPreferences,
    target: &ProgrammeTarget,
) -> Option<(usize, usize)> {
    let index = target.family.resolve(families)?;
    axis.exact_focus(families[index].programmes(preferences), &target.programme)
        .map(|cell| (index, cell))
}
