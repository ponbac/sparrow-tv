use std::{
    collections::HashSet,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::{DateTime, FixedOffset, Local, Timelike, Utc};
use gpui::{
    Context, Div, FocusHandle, IntoElement, KeyDownEvent, Render, SharedString, Task, Window, div,
    prelude::*, px, rgb,
};
use sparrow_core::{
    CatalogStatus, ChannelGroupView, ChannelIcon, CoreError, EventKey, GuideWindowChannel, Page,
};
use sparrow_hub_client::{FollowsCounts, HubState};
use sparrow_installed_catalog::FollowsState;
use sparrow_tv_guide::{
    GroupPageRequest, GuidePageRequest, PageStatus, PageUpdate,
    follows_list::FollowsListFocus,
    group_chooser::{GroupChooserFocus, GroupChooserIntent},
    guide_screen::{
        GROUP_PREFETCH_DELAY, GroupPrefetchTicket, GroupVisibilityChange, GuideMode, GuideRead,
        GuideScreen, LaneFocus, ScreenAction, ScreenFocus, ScreenKey, ScreenNotice, ToolbarFocus,
    },
    home::{
        CarrierPosition, HomeDiagnostics, HomeFocus, HomeHistory, HomeRow, HomeScreen, HomeState,
    },
    now_focus::{Direction, NowFocus},
    preview::{DescriptionPage, PreviewProgramme},
    search::{SearchDebounce, SearchView},
    setup::{Setup, SetupControl, SetupGate, SetupStep},
    timeline_focus::TimelineFocus,
};
use tokio::task::AbortHandle;

use crate::{
    Catalog, Edit, EditorKey, GuideHost, HostEvent, HostKey, Insets, Phase, PlaybackHost,
    channel_icons::ChannelIcons,
    guide_view::{self, FormFactor, Profile},
    search_flow::{SearchEffect, SearchFlow},
};

#[cfg(test)]
mod follows_list_tests;
#[cfg(test)]
mod follows_tests;
mod follows_ui;
mod home_ui;
mod hub_flow;
mod input;
mod playback_ui;
mod pocket_ui;
mod pointer_ui;
mod search_ui;
mod sections;
mod setup_ui;
mod source_flow;
use home_ui::Shown;
use input::Layer;
use playback_ui::PlaybackUi;
use pointer_ui::PointerState;
use source_flow::SourceFlow;

const PREVIEW_DWELL: Duration = Duration::from_millis(300);
const FEEDBACK_DURATION: Duration = Duration::from_millis(1500);
const STARTUP_UPDATE_CHECK_DELAY: Duration = Duration::from_millis(2500);

/// Words the surface shows for the feedback's time. One message shows at
/// a time, the newest: words set later replace whatever showed.
#[derive(PartialEq)]
pub(super) enum Said {
    /// Shown in the toast.
    Plain(&'static str),
    /// A Follow edit's words, with where its press was made: shown in that
    /// sheet's own line while that same sheet is open, and in the toast
    /// otherwise.
    Follow(&'static str, FollowOrigin),
}

/// Where a Follow press was made, passed with the write rather than read
/// back from whatever is open when its reply comes.
#[derive(Clone, PartialEq)]
pub(super) enum FollowOrigin {
    /// The sheet of this Event, wherever it opens again.
    Event(EventKey),
    /// This opening of the list of Follows, and no later one.
    List(u64),
}

impl Said {
    pub(super) fn words(&self) -> &'static str {
        match self {
            Self::Plain(words) | Self::Follow(words, _) => words,
        }
    }
}

impl std::fmt::Debug for Said {
    /// The words, which are the app's own; never the Event.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plain(words) => write!(formatter, "Plain({words:?})"),
            Self::Follow(words, _) => write!(formatter, "Follow({words:?})"),
        }
    }
}

/// Allowlisted Guide and Home diagnostics: indexes, counts and names from
/// fixed sets, never Event, service, Channel or Watch History text.
#[derive(Clone, Copy)]
pub struct GuideDiagnostics {
    /// The shown screen: `home` or `guide`.
    pub screen: &'static str,
    pub home: HomeDiagnostics,
    pub mode: GuideMode,
    /// The Guide's focus, the dock's or the group sheet's: `None` while
    /// Home's own focus holds the keys, which `home` names.
    pub focus: Option<&'static str>,
    /// The focus in the list of Follows while it is open over the Sources
    /// sheet: Close or a row's index, never what the row names.
    pub follows: Option<FollowsListFocus>,
    /// The focused Channel's number: on Home, the focused Event card's
    /// default member's, or the focused Channel card's.
    pub channel: Option<u32>,
    pub group_index: Option<usize>,
    pub chip_index: Option<usize>,
    pub programme_index: Option<usize>,
    pub pan_minutes: Option<i64>,
    pub first_row: usize,
    pub scroll_offset_units: u32,
    pub loaded_families: usize,
    pub page_status: Option<PageStatus>,
}

/// How the connection to the Hub stands, for diagnostics: the status's name,
/// how long ago a check last succeeded, and how many cards Home draws with a
/// Sport. Never the address, the token, an Event or which Sport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubDiagnostics {
    /// [`sparrow_hub_client::HubStatus::name`].
    pub state: &'static str,
    /// Whole seconds since the last successful check in this run.
    pub contact_age_seconds: Option<u64>,
    /// Home's cards drawn with a Sport label.
    pub sports: u16,
    /// Whether this device shares its Watch History with the Hub.
    pub sharing: bool,
    /// Whole seconds since an upload last succeeded in this run.
    pub sent_age_seconds: Option<u64>,
    /// Whole seconds since a read of the other devices' viewings last
    /// succeeded in this run.
    pub read_age_seconds: Option<u64>,
    /// How syncing Follows stands, first that holds: `none` (no Hub
    /// saved), `follows-off`, `over` (the Hub's list held more than this
    /// device read or keeps), `failed` (the last round failed, or could not
    /// keep Follows safely), `ok` (synced, nothing waiting) or `waiting`.
    pub follows: &'static str,
    /// Whole seconds since a round of Follows last went through in this
    /// run, under the Hub's current permit.
    pub follows_age_seconds: Option<u64>,
    /// What the last round that went through did not take in. Counts only.
    pub follows_counts: FollowsCounts,
}

/// The word [`HubDiagnostics::follows`] gives.
fn follows_sync_word(state: &HubState, follows: &FollowsState) -> &'static str {
    let sync = state.follows_sync();
    let waiting = match follows {
        FollowsState::Ready(follows) => Some(follows.waiting()),
        FollowsState::Loading | FollowsState::Off => None,
    };
    first_sync_word([
        sync.is_none(),
        matches!(follows, FollowsState::Off),
        sync.is_some_and(|sync| sync.unread() || sync.over()),
        sync.is_some_and(|sync| sync.failed()),
        sync.is_some_and(|sync| sync.synced()) && waiting == Some(0),
    ])
}

/// The first of `none`, `follows-off`, `over`, `failed` and `ok` that
/// `holds`, or else `waiting`.
fn first_sync_word(holds: [bool; 5]) -> &'static str {
    let words = ["none", "follows-off", "over", "failed", "ok"];
    (words.into_iter().zip(holds))
        .find_map(|(word, holds)| holds.then_some(word))
        .unwrap_or("waiting")
}

impl HubDiagnostics {
    pub(crate) fn of(state: &HubState, follows: &FollowsState, sports: u16) -> Self {
        let sync = state.follows_sync().unwrap_or_default();
        Self {
            state: state.status().name(),
            contact_age_seconds: state.contact_age().map(|age| age.as_secs()),
            sports,
            sharing: state.sharing().is_some(),
            sent_age_seconds: (state.sharing())
                .and_then(|sharing| sharing.sent_age())
                .map(|age| age.as_secs()),
            read_age_seconds: (state.sharing())
                .and_then(|sharing| sharing.read_age())
                .map(|age| age.as_secs()),
            follows: follows_sync_word(state, follows),
            follows_age_seconds: sync.synced_age().map(|age| age.as_secs()),
            follows_counts: sync.counts(),
        }
    }

    /// The age of the last round of Follows that went through, as Copy
    /// diagnostics and the Activity dump write it.
    fn follows_age(self) -> String {
        self.follows_age_seconds
            .map_or_else(|| "none".to_owned(), |age| age.to_string())
    }

    /// The counts of the last round, named as Copy diagnostics and the
    /// Activity dump write them after their prefix.
    const fn follows_counted(self) -> [(&'static str, usize); 6] {
        let counts = self.follows_counts;
        [
            ("over", counts.over),
            ("other", counts.other),
            ("unresolved", counts.unresolved),
            ("unkept", counts.unkept),
            ("unreadable", counts.unreadable),
            ("unrepresentable", counts.unrepresentable),
        ]
    }

    /// The contact age as Copy diagnostics and the Activity dump write it.
    fn age(self) -> String {
        self.contact_age_seconds
            .map_or_else(|| "none".to_owned(), |age| age.to_string())
    }

    /// Whether sharing is on, as Copy diagnostics and the Activity dump
    /// write it.
    const fn sharing(self) -> &'static str {
        if self.sharing { "on" } else { "off" }
    }

    /// The age of the last upload, as Copy diagnostics and the Activity
    /// dump write it.
    fn sent_age(self) -> String {
        self.sent_age_seconds
            .map_or_else(|| "none".to_owned(), |age| age.to_string())
    }

    /// The age of the last read, as Copy diagnostics and the Activity dump
    /// write it.
    fn read_age(self) -> String {
        self.read_age_seconds
            .map_or_else(|| "none".to_owned(), |age| age.to_string())
    }

    /// The Hub fields of the Shield Activity dump.
    pub fn hub_fields(&self) -> String {
        let mut fields = format!(
            "hub={} hub_age={} hub_sports={} hub_sharing={} hub_sent_age={} hub_read_age={} \
             hub_follows={} hub_follows_age={}",
            self.state,
            self.age(),
            self.sports,
            self.sharing(),
            self.sent_age(),
            self.read_age(),
            self.follows,
            self.follows_age(),
        );
        for (name, count) in self.follows_counted() {
            fields.push_str(&format!(" hub_follows_{name}={count}"));
        }
        fields
    }

    /// The Hub's Follows lines of Copy diagnostics.
    fn follows_lines(self) -> Vec<String> {
        let mut lines = vec![
            format!("hub.follows={}", self.follows),
            format!("hub.follows-age-seconds={}", self.follows_age()),
        ];
        for (name, count) in self.follows_counted() {
            lines.push(format!("hub.follows-{name}={count}"));
        }
        lines
    }
}

/// What this device's Follows hold, for diagnostics: whether they could be
/// read, and how many there are. Never a Follow's text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FollowsDiagnostics {
    /// `loading`, `ready` or `off`.
    pub state: &'static str,
    /// Active team Follows.
    pub teams: usize,
    /// Active title Follows.
    pub phrases: usize,
    /// Records kept, removed Follows among them.
    pub records: usize,
    /// Teams and titles a Hub has yet to hold: never offered, or pending.
    pub waiting: usize,
}

impl FollowsDiagnostics {
    pub(crate) fn of(follows: &sparrow_installed_catalog::FollowsState) -> Self {
        use sparrow_installed_catalog::FollowsState;
        let (state, follows) = match follows {
            FollowsState::Loading => ("loading", None),
            FollowsState::Ready(follows) => ("ready", Some(follows)),
            FollowsState::Off => ("off", None),
        };
        Self {
            state,
            teams: follows.map_or(0, |follows| follows.active_teams().count()),
            phrases: follows.map_or(0, |follows| follows.active_phrases().count()),
            records: follows.map_or(0, |follows| follows.records().len()),
            waiting: follows.map_or(0, |follows| follows.waiting()),
        }
    }

    /// The Follows fields of the Shield Activity dump.
    pub fn follows_fields(&self) -> String {
        format!(
            "follows={} follows_teams={} follows_phrases={} follows_records={} follows_waiting={}",
            self.state, self.teams, self.phrases, self.records, self.waiting,
        )
    }

    /// The Follows lines of Copy diagnostics.
    fn lines(&self) -> [String; 5] {
        [
            format!("follows.state={}", self.state),
            format!("follows.teams={}", self.teams),
            format!("follows.phrases={}", self.phrases),
            format!("follows.records={}", self.records),
            format!("follows.waiting={}", self.waiting),
        ]
    }
}

#[derive(Clone, Copy)]
pub struct WorkflowDiagnostics {
    pub search: SearchView,
    pub channel_results: usize,
    pub programme_results: usize,
    pub hidden_groups: usize,
    pub groups_open: bool,
    pub sources_open: bool,
    /// Whether the list of Follows is open over the Sources sheet.
    pub follows_open: bool,
    pub editor_open: bool,
    pub setup: &'static str,
    pub setup_focus: &'static str,
}

impl Default for WorkflowDiagnostics {
    fn default() -> Self {
        Self {
            search: SearchView::Closed,
            channel_results: 0,
            programme_results: 0,
            hidden_groups: 0,
            groups_open: false,
            sources_open: false,
            follows_open: false,
            editor_open: false,
            setup: "None",
            setup_focus: "None",
        }
    }
}

impl GuideDiagnostics {
    /// Home's cards per row, by row name.
    pub fn home_rows(&self) -> [(&'static str, u16); 5] {
        std::array::from_fn(|slot| (HomeRow::ALL[slot].name(), self.home.rows[slot]))
    }

    /// The screen and Home fields of the Shield Activity dump.
    pub fn home_fields(&self) -> String {
        let rows = self.home.rows.map(|count| count.to_string()).join(",");
        format!(
            "screen={} home_state={} home_rows={rows} home_focus={} history={} home_followed={}",
            self.screen,
            self.home.state.name(),
            home_focus_name(&self.home),
            self.home.history,
            self.home.followed,
        )
    }

    /// The control that holds the keys, as every diagnostic names it. The
    /// list of Follows is the topmost sheet while it is open.
    pub fn focus_name(&self) -> String {
        match (self.follows, self.focus) {
            (Some(FollowsListFocus::Close), _) => "follows:close".to_owned(),
            (Some(FollowsListFocus::Row(row)), _) => format!("follows:row:{row}"),
            (None, Some(focus)) => focus.to_owned(),
            (None, None) => home_focus_name(&self.home),
        }
    }
}

/// Home's focus as every diagnostic names it. A row is named by its kind,
/// not its index, because empty rows are not drawn.
fn home_focus_name(home: &HomeDiagnostics) -> String {
    match (home.carriers, home.focus) {
        (Some(CarrierPosition::Member(entry, member)), _) => {
            format!("home:carriers:{entry}:{member}")
        }
        (Some(CarrierPosition::Follow(slot)), _) => format!("home:carriers:follow:{slot}"),
        (Some(CarrierPosition::Close), _) => "home:carriers:close".to_owned(),
        (None, HomeFocus::None) => "home:none".to_owned(),
        (None, HomeFocus::Toolbar(control)) => {
            let control = match control {
                ToolbarFocus::Switch => "switch",
                ToolbarFocus::Search => "search",
                ToolbarFocus::Update => "update",
                ToolbarFocus::Sources => "sources",
            };
            format!("home:toolbar:{control}")
        }
        (None, HomeFocus::Card { row, index }) => format!("home:{}:{index}", row.name()),
        (None, HomeFocus::More { row, index }) => format!("home:{}:{index}:more", row.name()),
        (None, HomeFocus::OpenGuide) => "home:openGuide".to_owned(),
    }
}

impl Default for GuideDiagnostics {
    fn default() -> Self {
        Self {
            screen: home_ui::START.name(),
            home: HomeDiagnostics {
                state: HomeState::Loading,
                rows: [0; 5],
                focus: HomeFocus::None,
                carriers: None,
                history: HomeHistory::Loading.name(),
                channel: None,
                sports: 0,
                followed: 0,
            },
            mode: GuideMode::Now,
            focus: None,
            follows: None,
            channel: None,
            group_index: None,
            chip_index: None,
            programme_index: None,
            pan_minutes: None,
            first_row: 0,
            scroll_offset_units: 0,
            loaded_families: 0,
            page_status: None,
        }
    }
}

pub struct GuideSurface {
    host: Rc<dyn GuideHost>,
    /// The last selected profile, kept for class hysteresis.
    profile: Profile,
    insets: Insets,
    catalog: Arc<Catalog>,
    sections: sections::Sections,
    /// The screen under the toolbar.
    shown: Shown,
    screen: GuideScreen,
    home: HomeScreen,
    carrier_viewport: guide_view::SheetViewport,
    follows_viewport: guide_view::SheetViewport,
    focus: FocusHandle,
    group_slide: guide_view::GroupSlide,
    arrival: guide_view::arrival::Arrival,
    now_lane: guide_view::LaneViewport,
    timeline_rail: guide_view::RailViewport,
    group_viewport: guide_view::SheetViewport,
    loaded_exclusions: bool,
    pending_exclusions: Option<u64>,
    pending_ambient: Option<(bool, Task<()>)>,
    pending_backdrop: Option<(sparrow_installed_catalog::GuideBackdrop, Task<()>)>,
    tint_dwell: Option<Task<()>>,
    backdrop_motion: guide_view::BackdropMotion,
    editor_generation: u64,
    active_editor: Option<ActiveEditor>,
    search: SearchFlow,
    search_viewport: guide_view::SearchViewport,
    search_dwell: Option<Task<()>>,
    source: Option<SourceFlow>,
    source_sequence: u64,
    setup: Option<Setup>,
    setup_gate: SetupGate,
    now: DateTime<FixedOffset>,
    description: Option<SharedString>,
    description_programme: Option<PreviewProgramme>,
    desired_preview: Option<PreviewTarget>,
    preview_revision: u64,
    presented_preview: Option<guide_view::PreviewSelection>,
    preview_frame: PreviewFrame,
    group_ticket: Option<GroupPrefetchTicket>,
    activation: Option<u64>,
    status_revision: Option<u64>,
    /// The M3U Source or the EPG Source is refreshing.
    sources_refreshing: bool,
    feedback: Option<Said>,
    group_dwell: Option<Task<()>>,
    preview_dwell: Option<Task<()>>,
    feedback_timeout: Option<Task<()>>,
    clock: Option<Task<()>>,
    minute_tick: Option<guide_view::MinuteTick>,
    _catalog_updates: Task<()>,
    _group_writes: Task<()>,
    icons: ChannelIcons,
    _icon_updates: [Task<()>; 2],
    playback: PlaybackUi,
    pocket: pocket_ui::PocketState,
    pointer: PointerState,
    update: crate::UpdateSnapshot,
    startup_update_checked: bool,
    last_prompt_eligible: Option<bool>,
    _startup_update_check: Option<Task<()>>,
    _playback_updates: Option<Task<()>>,
    _variant_updates: Task<()>,
    watch_history: sparrow_installed_catalog::WatchHistoryState,
    /// The clock Home's history is merged at.
    history_clock: home_ui::HistoryClock,
    _watch_history_updates: Task<()>,
    hub: HubState,
    _hub_updates: Task<()>,
    /// The one timer Home's Sports reads wait on, and the moment it ends.
    sports_timer: Option<(Instant, Task<()>)>,
    /// Follows as the surface last took them from the catalog: what the
    /// Sources sheet's Follows section reads.
    follows: sparrow_installed_catalog::FollowsState,
    _follows_updates: Task<()>,
    /// The one Follow edit pending, until its reply.
    follow_edit: Option<Task<()>>,
    /// How many times the list of Follows has opened, so a press's words
    /// name the opening it was made in.
    follows_openings: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewFrame {
    Idle,
    WaitingForPaint,
    Scheduled,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TextTarget {
    GroupFilter,
    Search,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ActiveEditor {
    generation: u64,
    target: TextTarget,
    rect: [i32; 4],
}

#[derive(PartialEq, Eq)]
struct PreviewTarget {
    number: u32,
    programme: Option<PreviewProgramme>,
}

enum ReadResult {
    Groups(GroupPageRequest, Result<Page<ChannelGroupView>, CoreError>),
    Guide(
        GuidePageRequest,
        Result<Page<GuideWindowChannel>, CoreError>,
    ),
}

impl GuideSurface {
    pub fn new(
        host: Rc<dyn GuideHost>,
        catalog: Arc<Catalog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The first frame lays out the guide. Let a native launch cover stay
        // in place until GPUI has had a chance to present that frame.
        let presenter = Rc::clone(&host);
        let painted = Arc::clone(&catalog);
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                presenter.guide_painted();
                painted.guide_presented();
            });
        });
        if catalog
            .playback()
            .is_some_and(PlaybackHost::embedded_picture)
        {
            cx.observe_window_visibility(window, |view, _, window, cx| {
                view.update_playback_viewports(window, Default::default(), cx);
            })
            .detach();
        }
        if host.form_factor() != FormFactor::Television {
            cx.observe_window_activation(window, |view, window, cx| {
                view.set_window_active(window.is_window_active(), cx);
            })
            .detach();
        }
        let host_id = host.id();
        let insets = host.initial_insets();
        let update = host.initial_update();
        let now = Local::now().fixed_offset();
        let mut screen = GuideScreen::new(now.to_utc(), *now.offset(), HashSet::new());
        let viewport = window.viewport_size();
        let profile = Profile::select(
            host.form_factor(),
            (f32::from(viewport.width), f32::from(viewport.height)),
            None,
        );
        let initial_layout =
            guide_view::Layout::placed(profile, viewport, insets, Default::default());
        screen.set_board_metrics(initial_layout.m.board);
        screen.set_toolbar(&home_ui::toolbar_controls(
            initial_layout,
            false,
            update.shows_indicator() && guide_view::band::fits_update_pill(initial_layout, false),
            Shown::Guide,
        ));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut playback = PlaybackUi::default();
        playback.volume_slider = host.form_factor() == FormFactor::Desktop;
        playback.picture_in_picture_button =
            host.form_factor() == FormFactor::Handheld && host.supports_picture_in_picture();

        let mut updates = catalog.subscribe();
        let catalog_updates = cx.spawn(async move |view, cx| {
            loop {
                let (activation, phase, revision, status, refreshing) = {
                    let publication = updates.borrow_and_update();
                    (
                        publication.activation(host_id),
                        publication.phase(),
                        publication.status_revision,
                        publication.status.clone(),
                        publication.refreshing(),
                    )
                };
                if view
                    .update(cx, |view, cx| {
                        view.catalog_update(
                            activation,
                            phase,
                            revision,
                            status.as_deref(),
                            refreshing,
                            cx,
                        );
                    })
                    .is_err()
                    || updates.changed().await.is_err()
                {
                    break;
                }
            }
        });
        let mut writes = catalog.subscribe_group_writes();
        let group_writes = cx.spawn(async move |view, cx| {
            while writes.changed().await.is_ok() {
                let revision = *writes.borrow_and_update();
                if view
                    .update(cx, |view, cx| view.reconcile_group_writes(revision, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let (icons, mut icon_updates, mut disk_updates) =
            ChannelIcons::new(catalog.icon_cache.get().cloned(), host.form_factor());
        let icon_updates = cx.spawn(async move |view, cx| {
            while let Some(batch) = icon_updates.next_batch(cx.background_executor()).await {
                if view
                    .update(cx, |view, cx| {
                        if view.icons.apply(batch, cx) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let disk_updates = cx.spawn(async move |view, cx| {
            // Publish disk hits independently of HTTP notification batching.
            while let Some(first) = disk_updates.recv().await {
                let completions = std::iter::once(first)
                    .chain(std::iter::from_fn(|| disk_updates.try_recv().ok()));
                if view
                    .update(cx, |view, cx| {
                        if view.icons.apply(completions, cx) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut variants = catalog.variant_preferences();
        let variant_updates = cx.spawn(async move |view, cx| {
            loop {
                let preferences = variants.borrow_and_update().clone();
                if view
                    .update(cx, |view, cx| {
                        view.home.set_variant_preferences(Arc::clone(&preferences));
                        view.screen.set_variant_preferences(preferences);
                        view.sync_search_preferences(cx);
                        view.sync_view(cx);
                    })
                    .is_err()
                    || variants.changed().await.is_err()
                {
                    break;
                }
            }
        });
        let mut history = catalog.watch_history();
        let watch_history = history.borrow_and_update().clone();
        let watch_history_updates = cx.spawn(async move |view, cx| {
            while history.changed().await.is_ok() {
                let state = history.borrow_and_update().clone();
                if view
                    .update(cx, |view, cx| {
                        view.watch_history = state;
                        view.rank_history();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut follows = catalog.follows();
        let follows_state = follows.borrow_and_update().clone();
        let follows_updates = cx.spawn(async move |view, cx| {
            while follows.changed().await.is_ok() {
                follows.mark_unchanged();
                if view
                    .update(cx, |view, cx| view.take_published_follows(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut hub_states = catalog.hub_state();
        let hub = hub_states.borrow_and_update().clone();
        let mut home = HomeScreen::new(now.to_utc());
        home.set_follows(home_ui::home_follows(&follows_state));
        // What an earlier run kept ranks from the first Home when the Hub
        // has read it by now; read later, it waits for Home's next rebuild,
        // as a page does.
        let mut history_clock = home_ui::HistoryClock::new(now.to_utc());
        home.set_history(history_clock.merge(&watch_history, home_ui::viewings(&hub)));
        if hub.permit().is_some() {
            home.start_sports();
        }
        let hub_updates = cx.spawn(async move |view, cx| {
            while hub_states.changed().await.is_ok() {
                if view
                    .update(cx, |view, cx| view.take_published_hub_state(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            host,
            profile,
            insets,
            catalog,
            sections: sections::Sections::new(cx),
            shown: home_ui::START,
            screen,
            home,
            carrier_viewport: Default::default(),
            follows_viewport: Default::default(),
            focus,
            group_slide: Default::default(),
            arrival: Default::default(),
            now_lane: guide_view::LaneViewport::default(),
            timeline_rail: guide_view::RailViewport::default(),
            group_viewport: guide_view::SheetViewport::default(),
            loaded_exclusions: false,
            pending_exclusions: None,
            pending_ambient: None,
            pending_backdrop: None,
            tint_dwell: None,
            backdrop_motion: Default::default(),
            editor_generation: 0,
            active_editor: None,
            search: SearchFlow::new(None),
            search_viewport: guide_view::SearchViewport::default(),
            search_dwell: None,
            source: None,
            source_sequence: 0,
            setup: None,
            setup_gate: SetupGate::default(),
            now,
            description: None,
            description_programme: None,
            desired_preview: None,
            preview_revision: 0,
            presented_preview: None,
            preview_frame: PreviewFrame::Idle,
            group_ticket: None,
            activation: None,
            status_revision: None,
            sources_refreshing: false,
            feedback: None,
            group_dwell: None,
            preview_dwell: None,
            feedback_timeout: None,
            clock: None,
            minute_tick: None,
            _catalog_updates: catalog_updates,
            _group_writes: group_writes,
            icons,
            _icon_updates: [icon_updates, disk_updates],
            playback,
            pocket: Default::default(),
            pointer: PointerState::new(window.is_window_hovered(), window.is_window_active()),
            update,
            startup_update_checked: false,
            last_prompt_eligible: None,
            _startup_update_check: None,
            _playback_updates: None,
            _variant_updates: variant_updates,
            watch_history,
            history_clock,
            _watch_history_updates: watch_history_updates,
            hub,
            _hub_updates: hub_updates,
            sports_timer: None,
            follows: follows_state,
            _follows_updates: follows_updates,
            follow_edit: None,
            follows_openings: 0,
        }
    }

    fn catalog_update(
        &mut self,
        activation: Option<u64>,
        phase: Phase,
        revision: u64,
        status: Option<&CatalogStatus>,
        refreshing: bool,
        cx: &mut Context<Self>,
    ) {
        let resumed = activation.is_some() && self.activation != activation;
        if self.activation != activation {
            self.disarm_confirmation(cx);
            self.activation = activation;
            self.clock = None;
            self.minute_tick = None;
            self.sports_timer = None;
            self.group_dwell = None;
            self.group_ticket = None;
            self.retire_preview_read();
            self.preview_frame = PreviewFrame::Idle;
            self.feedback = None;
            self.feedback_timeout = None;
            self.retire_query_editor();
            self.icons.hide();
            self.source_visibility_changed(cx);
            if activation.is_none() {
                self._startup_update_check = None;
                if self.last_prompt_eligible != Some(false) {
                    self.last_prompt_eligible = Some(false);
                    self.host.set_update_prompt_eligible(false);
                }
            }
        }

        if phase == Phase::StartupFailed {
            self.screen.catalog_open_failed();
            self.home.catalog_open_failed();
            cx.notify();
            return;
        }
        let Some(activation) = activation else {
            return;
        };
        if resumed {
            self.observe_playback(cx);
            self.set_clock(Local::now().fixed_offset());
            if !self.startup_update_checked && self.update.enabled() {
                self._startup_update_check = Some(cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(STARTUP_UPDATE_CHECK_DELAY)
                        .await;
                    let _ = view.update(cx, |view, _| {
                        if view.activation == Some(activation) && view.update.enabled() {
                            view.startup_update_checked = true;
                            view.host.check_for_update(false);
                        }
                    });
                }));
            }
            let mut clock = self.now;
            self.clock = Some(cx.spawn(async move |view, cx| {
                loop {
                    let until_minute = Duration::from_secs(u64::from(60 - clock.second()))
                        .saturating_sub(Duration::from_nanos(u64::from(clock.nanosecond())));
                    cx.background_executor().timer(until_minute).await;
                    clock = Local::now().fixed_offset();
                    if view
                        .update(cx, |view, cx| {
                            if view.activation == Some(activation) {
                                view.minute_boundary(clock);
                                view.refresh_playback_subject(cx);
                                view.sync_view(cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        if let Some(status) = status
            && (resumed || self.status_revision != Some(revision))
        {
            if !self.loaded_exclusions
                && let Some(exclusions) = self.catalog.group_exclusions()
            {
                self.loaded_exclusions = true;
                self.set_group_exclusions(exclusions);
            }
            self.status_revision = Some(revision);
            self.sources_refreshing = refreshing;
            self.screen.catalog_status(status);
            self.home.catalog_status(status);
            self.setup_catalog(status, cx);
            self.icons.set_generation(self.screen.generation());
            self.refresh_playback_subject(cx);
            let timer = self.search.set_generation(self.screen.generation());
            self.schedule_search(timer, cx);
            self.sync_search_preferences(cx);
            self.sync_view(cx);
        }
    }

    fn arm_badge_timer(&mut self, cx: &Context<Self>) {
        if let Some(tick) = &mut self.minute_tick
            && tick.needs_badge_timer()
        {
            let fade = tick.badge_fade_at();
            let end = tick.expires_at();
            tick.badge_expiry = Some(cx.spawn(async move |view, cx| {
                for deadline in [fade, end] {
                    while let Some(delay) =
                        deadline.checked_duration_since(std::time::Instant::now())
                    {
                        cx.background_executor().timer(delay).await;
                    }
                    let _ = view.update(cx, |view, cx| {
                        if deadline == end {
                            view.minute_tick = None;
                        }
                        cx.notify();
                    });
                }
            }));
        }
    }

    fn minute_boundary(&mut self, clock: DateTime<FixedOffset>) {
        let previous = self.now;
        let rolled = self.set_clock(clock);
        self.minute_tick = None;
        if self.setup.is_some()
            || self.source.is_some()
            || self.screen.group_chooser().is_some()
            || self.carrier_sheet_open()
            || self.search.state().view() == SearchView::Desk
            || (self.playback.fullscreen() && !self.playback.controls_visible())
            || clock <= previous
            || clock - previous > chrono::TimeDelta::seconds(90)
            || previous.offset() != clock.offset()
            || guide_view::clock_time(previous.to_utc()) == guide_view::clock_time(clock.to_utc())
        {
            return;
        }
        let decorate = !self.playback.fullscreen() && self.screen.mode() == GuideMode::Now;
        // The pager retains these rows until the new half-hour query completes.
        let prior_rows = if rolled && decorate {
            self.screen.families()[self.screen.visible_families(0)].to_vec()
        } else {
            Vec::new()
        };
        self.minute_tick = Some(guide_view::MinuteTick::new(
            previous, rolled, decorate, prior_rows,
        ));
    }

    fn set_clock(&mut self, clock: DateTime<FixedOffset>) -> bool {
        if let Some(preview) = &self.presented_preview
            && self.description.is_some()
        {
            let selected = |clock| preview.programme(clock).map(|(_, programme)| programme);
            // The displayed Channel's live-or-next slot follows the clock even
            // if a focus change is still waiting for the next frame.
            if selected(self.now) != selected(clock) {
                self.description = None;
                self.description_programme = None;
            }
        }
        self.now = clock;
        if self.history_clock.advance(clock.to_utc()) {
            // A received viewing held back counts from now on; the clock's
            // rebuild takes it.
            self.stage_history();
        }
        self.home.set_clock(clock.to_utc(), *clock.offset());
        self.screen.set_clock(clock.to_utc(), *clock.offset())
    }

    /// Hidden Channel Groups apply to the Guide and to Home's Carriers.
    fn set_group_exclusions(&mut self, exclusions: HashSet<String>) {
        self.home.set_exclusions(exclusions.clone());
        self.screen.set_group_exclusions(exclusions);
    }

    fn observe_playback(&mut self, cx: &mut Context<Self>) {
        if self._playback_updates.is_some() {
            return;
        }
        let Some(runner) = self.catalog.runner() else {
            return;
        };
        let mut updates = runner.subscribe();
        self._playback_updates = Some(cx.spawn(async move |view, cx| {
            loop {
                let snapshot = updates.borrow_and_update().clone();
                if view
                    .update(cx, |view, cx| view.playback_update(snapshot, cx))
                    .is_err()
                    || updates.changed().await.is_err()
                {
                    break;
                }
            }
        }));
    }

    fn cancel_arrival(&mut self, cx: &mut Context<Self>) {
        if self.arrival.cancel() {
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modified_enter = event.keystroke.key == "enter" && event.keystroke.modifiers.modified();
        if event.keystroke.key != "enter" || modified_enter {
            self.disarm_confirmation(cx);
        }
        // Only an unmodified Enter may arm or confirm a clear or a removal.
        if modified_enter
            && self
                .source_focus()
                .is_some_and(guide_view::SourceFocus::confirms)
        {
            cx.stop_propagation();
            return;
        }
        let editor_key = self.host.editor_key(event, cx);
        if !matches!(editor_key, EditorKey::Ignored) {
            cx.stop_propagation();
            match editor_key {
                EditorKey::Ignored | EditorKey::Handled => {}
                EditorKey::QueryCancelled(generation) => {
                    if self.query_edited(generation, Edit::Cancelled, cx).is_some() {
                        self.close_top_layer(window, cx);
                    }
                }
                EditorKey::QueryCommitted {
                    generation,
                    text,
                    key,
                } => match self.query_edited(generation, Edit::Committed(text), cx) {
                    Some(TextTarget::Search) => {
                        self.search_viewport.follow_focus();
                        let effect = self.search.leave_editor(key);
                        self.search_effect(effect, Some((window, false)), cx);
                    }
                    Some(TextTarget::GroupFilter) if matches!(key, ScreenKey::Arrow(_)) => {
                        self.press(key, false, window, cx);
                    }
                    _ => {}
                },
            }
            cx.notify();
            return;
        }
        self.cancel_arrival(cx);
        if self.shortcut(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        let key = match event.keystroke.key.as_str() {
            "up" => ScreenKey::Arrow(Direction::Up),
            "down" => ScreenKey::Arrow(Direction::Down),
            "left" => ScreenKey::Arrow(Direction::Left),
            "right" => ScreenKey::Arrow(Direction::Right),
            "enter" => ScreenKey::Activate,
            _ => return,
        };
        let modifiers = event.keystroke.modifiers;
        if matches!(key, ScreenKey::Arrow(_))
            && (modifiers.control || modifiers.alt || modifiers.platform)
        {
            return;
        }
        if key != ScreenKey::Activate || !event.is_held {
            self.press(key, event.is_held, window, cx);
        }
    }

    pub fn host_event(&mut self, event: HostEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let HostEvent::Key { key, .. } = event
            && !matches!(key, HostKey::Activate)
        {
            self.disarm_confirmation(cx);
        }
        if matches!(event, HostEvent::Back | HostEvent::Key { .. }) {
            self.cancel_arrival(cx);
        }
        match event {
            HostEvent::Insets(insets) => {
                if self.insets != insets {
                    self.insets = insets;
                    cx.notify();
                }
            }
            HostEvent::PictureInPicture(active) => {
                self.picture_in_picture_changed(active, window, cx)
            }
            HostEvent::PictureBottom(bottom) => {
                if self.playback.picture_bottom == 0 && bottom != 0 {
                    self.flight_picture_placed(cx);
                }
                self.playback.picture_bottom = bottom;
                if self.playback.fullscreen() {
                    cx.notify();
                }
            }
            HostEvent::Presented => {
                self.arrival.presented = true;
                cx.notify();
            }
            HostEvent::Source { session, update } => {
                self.source_event(session, update, cx);
            }
            HostEvent::LivePicture(image) => {
                self.playback.set_live_picture(image, window, cx);
            }
            HostEvent::Update(snapshot) => {
                if snapshot.revision > 0 && snapshot.revision < self.update.revision {
                    return;
                }
                self.update = snapshot;
                if self.sources_sheet_open() && !self.update.enabled() {
                    self.retire_disabled_update_focus();
                }
                let layout = self.layout(window);
                self.sync_update_state(window, layout);
                cx.notify();
            }
            HostEvent::RefreshUpdateEligibility => {
                self.last_prompt_eligible = None;
                let layout = self.layout(window);
                self.sync_update_state(window, layout);
                cx.notify();
            }
            // Before activation only Home's way to the Guide, and Back from
            // it, work: see `press`.
            HostEvent::Back if self.activation.is_none() => {
                if self.shown == home_ui::START {
                    self.host.finish(window);
                } else {
                    self.show(home_ui::START, cx);
                }
            }
            HostEvent::Key { key, held } if self.activation.is_none() => {
                if let Some(key) = remote_navigation(key, held) {
                    self.press(key, held, window, cx);
                }
            }
            _ if self.activation.is_none() => {}
            // Setup owns the remote: media, channel and held keys stop here.
            HostEvent::Key { key, held } if self.top_layer() == Layer::Setup => {
                if let Some(key) = remote_navigation(key, held) {
                    self.press(key, held, window, cx);
                }
            }
            HostEvent::Ambient { epoch, colors } => self.ambient_sample(epoch, colors, cx),
            HostEvent::FlightStill(request, frame) => {
                self.flight_still_captured(request, frame, cx);
            }
            HostEvent::PlaybackDiagnosticsCopied { attempt, copied } => {
                self.playback_diagnostics_copied(attempt, copied, cx);
            }
            HostEvent::Back => {
                if !self.close_top_layer(window, cx) {
                    self.host.finish(window);
                }
            }
            HostEvent::Key { key, held } => {
                if self.media_key(key, held, cx) {
                    return;
                }
                if let Some(key) = remote_navigation(key, held) {
                    self.press(key, held, window, cx);
                } else if matches!(key, HostKey::Activate)
                    && self.top_layer() == Layer::Screen
                    && self.shown == Shown::Guide
                {
                    self.guide_tune(true, cx);
                } else if matches!(key, HostKey::Menu) && !held {
                    self.open_follow_sheet(cx);
                }
            }
            HostEvent::Edited { generation, edit } => {
                if self.query_edited(generation, edit, cx).is_some() {
                    cx.notify();
                }
            }
        }
    }

    fn query_edited(
        &mut self,
        generation: u64,
        edit: Edit,
        cx: &mut Context<Self>,
    ) -> Option<TextTarget> {
        let editor = self.active_editor?;
        if editor.generation != generation {
            return None;
        }
        let target = editor.target;
        self.minute_tick = None;
        self.icons.note_navigation();
        if !matches!(edit, Edit::Changed(_)) {
            self.active_editor = None;
        }
        match edit {
            Edit::Changed(text) | Edit::Committed(text) => match target {
                TextTarget::GroupFilter => {
                    self.screen
                        .group_chooser_intent(GroupChooserIntent::Filter(text));
                    self.sync_view(cx);
                }
                TextTarget::Search => {
                    let timer = self.search.edit(text);
                    self.schedule_search(timer, cx);
                }
            },
            Edit::Rejected => self.show_feedback(Some("Couldn’t open the keyboard."), cx),
            Edit::Cancelled => {}
        }
        Some(target)
    }

    /// Whether an open text editor holds the keys a screen would take.
    fn editor_holds_keys(&self) -> bool {
        self.active_editor.is_some() || self.source_editor_open()
    }

    fn press(&mut self, key: ScreenKey, repeat: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_holds_keys() {
            return;
        }
        if self.activation.is_none() {
            // A catalog that failed to start never activates the surface.
            // Home's Open the guide needs no catalog, so it still works;
            // everything that does stays shut.
            if key == ScreenKey::Activate && self.offers_unactivated_guide() {
                self.show(Shown::Guide, cx);
            }
            return;
        }
        self.minute_tick = None;
        self.icons.note_navigation();
        self.group_viewport.follow_focus();
        self.search_viewport.follow_focus();
        self.carrier_viewport.follow_focus();
        self.follows_viewport.follow_focus();
        match self.top_layer() {
            Layer::Setup => return self.setup_key(key, window, cx),
            Layer::Follows => return self.follows_key(key, cx),
            Layer::Sources => return self.source_key(key, window, cx),
            Layer::Search => {
                let effect = self.search.key(key);
                return self.search_effect(effect, Some((window, repeat)), cx);
            }
            Layer::Fullscreen => return self.fullscreen_key(key, repeat, cx),
            // Watch has no keyboard focus of its own, and the Guide it is
            // drawn in place of must not move.
            Layer::Watch => return,
            Layer::Carriers => return self.home_key(key, window, cx),
            // `GuideScreen` moves focus in its own Choose groups sheet.
            Layer::Groups => {}
            Layer::Screen => {
                if self.dock_key(key, cx) {
                    return;
                }
                if self.shown == Shown::Home {
                    return self.home_key(key, window, cx);
                }
                if self.screen_activate(key, repeat, window, cx) {
                    return;
                }
            }
        }
        let now = Local::now().fixed_offset();
        if matches!(key, ScreenKey::Arrow(_)) && self.tint_dwell.is_some() {
            self.defer_tint(cx);
        }
        let previous_group = self.screen.selected_group().cloned();
        let previous = (self.screen.mode(), self.screen.selected_lane());
        let action = self.screen.press(key, now.to_utc(), *now.offset());
        let group_changed = previous_group.as_ref() != self.screen.selected_group();
        if group_changed {
            self.presented_preview = None;
            self.preview_frame = PreviewFrame::Idle;
        }
        self.group_slide.press(
            previous,
            (self.screen.mode(), self.screen.selected_lane()),
            group_changed,
            repeat,
        );
        if self.screen.mode() != previous.0 {
            self.now_lane = guide_view::LaneViewport::default();
            self.timeline_rail = guide_view::RailViewport::default();
        }
        let feedback = match action {
            ScreenAction::Unavailable
                if key == ScreenKey::Activate && self.guide_tune(false, cx) =>
            {
                self.sync_view(cx);
                return;
            }
            ScreenAction::Unavailable => Some("This action is unavailable."),
            ScreenAction::None => None,
            ScreenAction::GroupVisibilityChanged(change) => self.save_group_visibility(change, cx),
            ScreenAction::EditGroupFilter => {
                (!self.open_group_filter(window)).then_some("Couldn’t open the keyboard.")
            }
        };
        self.show_feedback(feedback, cx);
        self.sync_view(cx);
    }

    /// Acts on Activate at a shown screen control that the surface opens
    /// itself. Returns whether it did.
    fn screen_activate(
        &mut self,
        key: ScreenKey,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key != ScreenKey::Activate {
            return false;
        }
        if self.screen.focus() == ScreenFocus::GroupLane(LaneFocus::Phase)
            && self.time_chips_shown(window)
        {
            self.toggle_hours(cx);
            return true;
        }
        match self.toolbar_focus() {
            Some(ToolbarFocus::Search) => self.open_inline_search(repeat, window, cx),
            Some(ToolbarFocus::Update) => self.open_sources_on_update(cx),
            Some(ToolbarFocus::Sources) => self.open_sources(cx),
            Some(ToolbarFocus::Switch) => self.show(Shown::Home, cx),
            None => return false,
        }
        true
    }

    fn open_inline_search(&mut self, repeat: bool, window: &mut Window, cx: &mut Context<Self>) {
        let timer = self.search.open_inline();
        self.schedule_search(timer, cx);
        self.search_effect(SearchEffect::Edit, Some((window, repeat)), cx);
    }

    fn open_group_filter(&mut self, window: &Window) -> bool {
        let sheet = self.sheet_layout(window);
        let rect = guide_view::group_filter_rect(
            sheet,
            window.scale_factor(),
            self.screen.group_chooser_can_show_all(),
        );
        self.open_query_editor(
            TextTarget::GroupFilter,
            sheet.to_window(rect, window.scale_factor()),
        )
    }

    fn open_query_editor(&mut self, target: TextTarget, rect: [i32; 4]) -> bool {
        if self.active_editor.is_some() {
            return true;
        }
        let text = match target {
            TextTarget::GroupFilter => {
                let Some(chooser) = self.screen.group_chooser() else {
                    return false;
                };
                chooser.filter()
            }
            TextTarget::Search => self.search.term(),
        };
        self.editor_generation += 1;
        let generation = self.editor_generation;
        // Keep the first generation until its terminal event, even before the
        // posted request reaches Android's main thread.
        self.active_editor = Some(ActiveEditor {
            generation,
            target,
            rect,
        });
        if self.host.open_query(generation, rect, text) {
            true
        } else {
            self.active_editor = None;
            false
        }
    }

    fn retire_query_editor(&mut self) {
        if let Some(editor) = self.active_editor.take() {
            self.host.close_editor(editor.generation);
        }
    }

    fn reconcile_group_writes(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self
            .pending_exclusions
            .is_some_and(|pending| pending > revision)
        {
            return;
        }
        self.pending_exclusions = None;
        if let Some(exclusions) = self.catalog.group_exclusions() {
            self.set_group_exclusions(exclusions);
            self.refresh_playback_subject(cx);
        }
        self.sync_search_preferences(cx);
        self.sync_view(cx);
    }

    fn save_group_visibility(
        &mut self,
        change: GroupVisibilityChange,
        cx: &mut Context<Self>,
    ) -> Option<&'static str> {
        use sparrow_installed_catalog::GuidePreferenceChange;
        let update = match change {
            GroupVisibilityChange::Set { name, hidden } => {
                GuidePreferenceChange::SetGroupVisibility { name, hidden }
            }
            GroupVisibilityChange::ShowAll => GuidePreferenceChange::ShowAllGroups,
        };
        if let Some((sequence, saved)) = self.catalog.save_group_visibility(update) {
            self.pending_exclusions = Some(sequence);
            cx.spawn(async move |view, cx| {
                if !saved.await.unwrap_or(false) {
                    let _ = view.update(cx, |view, cx| {
                        view.show_feedback(Some("Couldn’t save channel groups."), cx);
                        cx.notify();
                    });
                }
            })
            .detach();
            return None;
        }
        if let Some(exclusions) = self.catalog.group_exclusions() {
            self.set_group_exclusions(exclusions);
            self.refresh_playback_subject(cx);
        }
        Some("Couldn’t save channel groups.")
    }

    /// Shows what a key or a press had to say, or clears what the last one
    /// said. A Follow edit's words were said by its write, not by a key, so
    /// a key with nothing to say leaves them their time; a key with
    /// something to say replaces them.
    fn show_feedback(&mut self, feedback: Option<&'static str>, cx: &mut Context<Self>) {
        if feedback.is_none() && matches!(self.feedback, Some(Said::Follow(..))) {
            return;
        }
        self.say(feedback.map(Said::Plain), cx);
    }

    /// Shows `said` for the feedback's time in place of whatever showed, or
    /// clears what showed.
    fn say(&mut self, said: Option<Said>, cx: &mut Context<Self>) {
        self.feedback = said;
        self.feedback_timeout = self.feedback.is_some().then(|| {
            cx.spawn(async |view, cx| {
                cx.background_executor().timer(FEEDBACK_DURATION).await;
                let _ = view.update(cx, |view, cx| {
                    view.feedback = None;
                    cx.notify();
                });
            })
        });
    }

    /// The open Event sheet's line, when what shows is that Event's own
    /// Follow words.
    fn sheet_words(&self) -> Option<&'static str> {
        let (chooser, _) = self.home.chooser().filter(|_| self.carrier_sheet_open())?;
        match &self.feedback {
            Some(Said::Follow(words, FollowOrigin::Event(about))) if about == chooser.event() => {
                Some(words)
            }
            _ => None,
        }
    }

    /// The open list's line, when what shows is the words of a press made
    /// in this same opening of it.
    fn follows_words(&self) -> Option<&'static str> {
        let opening = self.follows_opening()?;
        match &self.feedback {
            Some(Said::Follow(words, FollowOrigin::List(about))) if *about == opening => {
                Some(words)
            }
            _ => None,
        }
    }

    /// What the toast says: whatever shows, unless an open sheet's line
    /// says it.
    fn toast(&self) -> Option<&'static str> {
        let said = self.feedback.as_ref()?;
        (self.sheet_words().is_none() && self.follows_words().is_none()).then(|| said.words())
    }

    fn sync_view(&mut self, cx: &mut Context<Self>) {
        let Some(activation) = self.activation else {
            // In-flight reads complete into the reducer while hidden. Retain any
            // newly queued requests so their pager tickets remain valid on resume.
            return;
        };
        self.setup_roster();
        self.dispatch_reads(cx);
        let next_ticket = self.screen.prefetch_ticket();
        if next_ticket != self.group_ticket {
            self.group_ticket = next_ticket;
            self.group_dwell = next_ticket.map(|ticket| {
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(GROUP_PREFETCH_DELAY).await;
                    let _ = view.update(cx, |view, cx| {
                        if view.activation == Some(activation) {
                            view.screen.prefetch(ticket);
                            view.dispatch_reads(cx);
                        }
                    });
                })
            });
        }
        self.sync_preview(cx);
        cx.notify();
    }

    fn dispatch_reads(&mut self, cx: &Context<Self>) {
        self.dispatch_home_reads(cx);
        for read in self.screen.take_reads() {
            let task = match read {
                GuideRead::Status => {
                    self.catalog.reconcile_status();
                    continue;
                }
                GuideRead::Groups(request) => self.catalog.read(move |core| {
                    let result = core.list_groups(request.query().clone());
                    ReadResult::Groups(request, result)
                }),
                GuideRead::Guide(request) => self.catalog.read(move |core| {
                    let result = core.guide_window(request.query().clone());
                    ReadResult::Guide(request, result)
                }),
            };
            let Some(task) = task else {
                continue;
            };
            cx.spawn(async move |view, cx| {
                if let Ok(result) = task.await {
                    let _ = view.update(cx, |view, cx| view.apply_read(result, cx));
                }
            })
            .detach();
        }
    }

    fn apply_read(&mut self, result: ReadResult, cx: &mut Context<Self>) {
        let update = match result {
            ReadResult::Groups(request, result) => self.screen.groups_completed(request, result),
            ReadResult::Guide(request, result) => self.screen.guide_completed(request, result),
        };
        if update != PageUpdate::Superseded {
            self.sync_view(cx);
        }
    }

    fn sync_preview(&mut self, cx: &Context<Self>) {
        let selection = guide_view::PreviewSelection::from_screen(&self.screen);
        // The same Programme can move to a different cell index after an
        // updated Guide window. Keep the existing lookup if its identity stays.
        let desired = selection.as_ref().map(|selection| {
            let programme = self.screen.generation().and_then(|generation| {
                let (row, programme) = selection.programme(self.now)?;
                PreviewProgramme::for_row(generation, row, programme)
            });
            PreviewTarget {
                number: selection.family.number(),
                programme,
            }
        });
        if self.desired_preview != desired {
            self.defer_tint(cx);
            self.desired_preview = desired;
            self.retire_preview_read();
            if self.presented_preview.is_some() {
                self.preview_frame = PreviewFrame::WaitingForPaint;
            }
        }
        if self.preview_frame == PreviewFrame::Idle {
            self.publish_preview(selection, cx);
        }
    }

    fn retire_preview_read(&mut self) {
        self.preview_revision = self.preview_revision.wrapping_add(1);
        self.preview_dwell = None;
        // Keep an already displayed description paired with its old band until
        // publication. An interrupted lookup can restart if focus returns.
        if self.description.is_none() {
            self.description_programme = None;
        }
    }

    fn schedule_preview_frame(&mut self, window: &Window, cx: &Context<Self>) {
        if self.preview_frame != PreviewFrame::WaitingForPaint {
            return;
        }
        self.preview_frame = PreviewFrame::Scheduled;
        let activation = self.activation;
        let revision = self.preview_revision;
        let view = cx.weak_entity();
        // GPUI runs the callback before drawing its next frame. Registering
        // during render lets the current focus update paint first.
        window.on_next_frame(move |_, cx| {
            let _ = view.update(cx, |view, cx| {
                if view.activation == activation
                    && view.preview_revision == revision
                    && view.preview_frame == PreviewFrame::Scheduled
                {
                    view.preview_frame = PreviewFrame::Idle;
                    let selection = guide_view::PreviewSelection::from_screen(&view.screen);
                    view.publish_preview(selection, cx);
                    cx.notify();
                }
            });
        });
    }

    fn publish_preview(
        &mut self,
        selection: Option<guide_view::PreviewSelection>,
        cx: &Context<Self>,
    ) {
        self.presented_preview = selection;
        let key = self
            .desired_preview
            .as_ref()
            .and_then(|target| target.programme.clone());
        if self.description_programme == key {
            return;
        }
        self.description_programme.clone_from(&key);
        self.description = None;
        let window_start = self.screen.displayed_window().starts_at();
        let activation = self.activation;
        let revision = self.preview_revision;
        let catalog = Arc::clone(&self.catalog);
        self.preview_dwell = key.map(|key| {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(PREVIEW_DWELL).await;
                let current = |view: &Self| {
                    view.activation == activation
                        && view.preview_revision == revision
                        && view.description_programme.as_ref() == Some(&key)
                };
                let description = read_description(&catalog, &key, window_start, || {
                    view.read_with(cx, |view, _| current(view)).unwrap_or(false)
                })
                .await;
                let _ = view.update(cx, |view, cx| {
                    if current(view) {
                        view.description = description;
                        cx.notify();
                    }
                });
            })
        });
    }
}

struct CancelScheduleRead(AbortHandle);

impl Drop for CancelScheduleRead {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn read_description(
    catalog: &Catalog,
    key: &PreviewProgramme,
    window_start: DateTime<Utc>,
    mut current: impl FnMut() -> bool,
) -> Option<SharedString> {
    let mut lookup = key.description(window_start);
    while current() {
        let query = lookup.query();
        let read = catalog.read(move |core| core.schedule(query))?;
        // A queued blocking read can be aborted. If it already started, it
        // finishes one page, which cannot publish or schedule a continuation.
        let _cancel = CancelScheduleRead(read.abort_handle());
        let page = read.await.ok()?.ok()?;
        match lookup.accept(&page) {
            DescriptionPage::Finished(description) => return description.map(SharedString::from),
            DescriptionPage::Next(next) => lookup = next,
        }
    }
    None
}

fn remote_navigation(key: HostKey, held: bool) -> Option<ScreenKey> {
    match key {
        HostKey::Arrow(direction) => Some(ScreenKey::Arrow(direction)),
        HostKey::Activate if !held => Some(ScreenKey::Activate),
        _ => None,
    }
}

const fn step_name(step: SetupStep) -> &'static str {
    match step {
        SetupStep::Channels => "Channels",
        SetupStep::Guide => "Guide",
        SetupStep::Loading => "Loading",
        SetupStep::Failed(_) => "Failed",
        SetupStep::Found => "Found",
    }
}

const fn control_name(control: SetupControl) -> &'static str {
    match control {
        SetupControl::Field => "Field",
        SetupControl::Clear => "Clear",
        SetupControl::Next => "Next",
        SetupControl::Skip => "Skip",
        SetupControl::Load => "Load",
        SetupControl::TryAgain => "TryAgain",
        SetupControl::ChangeSources => "ChangeSources",
        SetupControl::OpenGuide => "OpenGuide",
    }
}

fn guide_diagnostics(surface: &GuideSurface, focused_dock: Option<u32>) -> GuideDiagnostics {
    let screen = &surface.screen;
    let home = surface.home.diagnostics();
    let chooser_focus = screen.group_chooser().map(|chooser| match chooser.focus() {
        GroupChooserFocus::Close => ("GroupClose", None),
        GroupChooserFocus::Filter => ("GroupFilter", None),
        GroupChooserFocus::ShowAll => ("GroupShowAll", None),
        GroupChooserFocus::Pick(row) => ("GroupPick", Some(row)),
        GroupChooserFocus::Toggle(row) => ("GroupToggle", Some(row)),
    });
    let (focus, family, group_index, chip_index, programme_index) = match screen.focus() {
        ScreenFocus::None => ("None", None, None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Switch) => ("Switch", None, None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Search) => ("Search", None, None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Update) => ("Update", None, None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Sources) => ("Sources", None, None, None, None),
        ScreenFocus::GroupLane(LaneFocus::Phase) => ("Phase", None, None, None, None),
        ScreenFocus::GroupLane(LaneFocus::All) => ("All", None, None, None, None),
        ScreenFocus::GroupLane(LaneFocus::Group(index)) => ("Group", None, Some(index), None, None),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups) => ("ChooseGroups", None, None, None, None),
        ScreenFocus::Board(NowFocus::Channel(family))
        | ScreenFocus::TimelineBoard(TimelineFocus::Channel(family)) => {
            ("Channel", Some(family), None, None, None)
        }
        ScreenFocus::Board(NowFocus::Variant { family, chip })
        | ScreenFocus::TimelineBoard(TimelineFocus::Variant { family, chip }) => {
            ("Quality", Some(family), None, Some(chip), None)
        }
        ScreenFocus::TimelineBoard(TimelineFocus::Programme { family, cell }) => {
            ("Programme", Some(family), None, None, Some(cell))
        }
        ScreenFocus::Board(NowFocus::Retry) | ScreenFocus::TimelineBoard(TimelineFocus::Retry) => {
            ("Retry", None, None, None, None)
        }
    };
    let (focus, family) = match surface.shown {
        Shown::Home => (None, None),
        Shown::Guide => (Some(focus), family),
    };
    let channel = match surface.shown {
        Shown::Home => home.channel,
        Shown::Guide => family
            .and_then(|index| screen.families().get(index))
            .map(|row| row.number()),
    };
    let focused_control = focused_dock.map_or((focus, channel, group_index), |number| {
        (Some("Dock"), Some(number), None)
    });
    let (focus, channel, group_index) =
        chooser_focus.map_or(focused_control, |(focus, row)| (Some(focus), None, row));
    GuideDiagnostics {
        screen: surface.shown.name(),
        home,
        mode: screen.mode(),
        focus,
        follows: surface.follows_list().map(|list| list.focus()),
        channel,
        group_index,
        chip_index,
        programme_index,
        pan_minutes: screen.timeline().map(|timeline| {
            (timeline.starts_at() - screen.displayed_window().starts_at()).num_minutes()
        }),
        first_row: screen.first_visible_row(),
        scroll_offset_units: screen.scroll_offset().round() as u32,
        loaded_families: screen.families().len(),
        page_status: screen.page_status(),
    }
}

impl GuideSurface {
    pub(super) fn band_update_pill_visible(&self, layout: guide_view::Layout) -> bool {
        self.update.shows_indicator()
            && guide_view::band::fits_update_pill(layout, self.playback.docked())
    }

    pub(super) fn band_update_pill(&self, layout: guide_view::Layout) -> Option<String> {
        self.band_update_pill_visible(layout)
            .then(|| self.update.toolbar_pill_label())
            .flatten()
    }

    /// A sheet covers the Guide's toolbar.
    fn toolbar_covered(&self) -> bool {
        self.sources_sheet_open()
            || self.screen.group_chooser().is_some()
            || self.carrier_sheet_open()
            || self.search.state().view() == SearchView::Desk
    }

    /// Whether Home's Carrier sheet is open over Home.
    pub(super) fn carrier_sheet_open(&self) -> bool {
        self.shown == Shown::Home && self.home.chooser().is_some()
    }

    /// The backdrop holds still under a sheet, except under Sources while
    /// its backdrop preview is focused, and before activation.
    fn backdrop_paused(&self) -> bool {
        self.activation.is_none()
            || self.search.state().view() == SearchView::Desk
            || (self.sources_sheet_open() && !self.backdrop_preview_focused())
            || self.screen.group_chooser().is_some()
            || self.carrier_sheet_open()
    }

    pub(super) fn band_update_badge(&self, layout: guide_view::Layout) -> bool {
        self.update.shows_indicator() && !self.band_update_pill_visible(layout)
    }

    fn sync_update_state(&mut self, window: &Window, layout: guide_view::Layout) {
        let pill_visible = self.band_update_pill_visible(layout);
        self.sync_home_layout(layout, pill_visible);
        if let Some(editor) = self.active_editor.as_mut()
            && editor.target == TextTarget::Search
            && self.search.state().view() == SearchView::Inline
        {
            let sheet = layout.region(layout.m.sheet);
            let rect = sheet.to_window(
                guide_view::search_editor_rect(
                    sheet,
                    window.scale_factor(),
                    self.search.state(),
                    self.search.has_exclusions(),
                    self.playback.docked(),
                    pill_visible,
                ),
                window.scale_factor(),
            );
            if editor.rect != rect {
                editor.rect = rect;
                self.host.reposition_editor(editor.generation, rect);
            }
        }
        let watch = layout
            .pocket()
            .is_some_and(|pocket| pocket.mode == guide_view::PocketMode::Watch);
        let eligible = self.activation.is_some()
            && !self.playback.fullscreen()
            && !self.playback.picture_in_picture()
            && !watch
            && self.setup.is_none();
        if self.last_prompt_eligible != Some(eligible) {
            self.last_prompt_eligible = Some(eligible);
            self.host.set_update_prompt_eligible(eligible);
        }
    }

    fn search_panel_inputs<'a>(
        &'a self,
        update_pill: bool,
        marker: Option<&'a guide_view::playing_marker::PlayingMarker>,
    ) -> guide_view::SearchPanel<'a> {
        Self::search_panel_inputs_from(
            &self.search,
            &self.screen,
            &self.playback,
            self.active_editor,
            self.now,
            update_pill,
            marker,
        )
    }

    fn search_panel_inputs_from<'a>(
        search: &'a SearchFlow,
        screen: &'a GuideScreen,
        playback: &PlaybackUi,
        active_editor: Option<ActiveEditor>,
        now: DateTime<FixedOffset>,
        update_pill: bool,
        marker: Option<&'a guide_view::playing_marker::PlayingMarker>,
    ) -> guide_view::SearchPanel<'a> {
        guide_view::SearchPanel {
            marker,
            state: search.state(),
            display_term: search.term(),
            focus: search.focus(),
            editing: active_editor.is_some_and(|editor| editor.target == TextTarget::Search),
            has_exclusions: search.has_exclusions(),
            docked: playback.docked(),
            update_pill,
            families: screen.families(),
            now: now.to_utc(),
        }
    }

    /// The window's layout. Guide sections add the backdrop's translucency.
    pub(super) fn layout(&self, window: &Window) -> guide_view::Layout {
        guide_view::Layout {
            focus_visible: self.host.form_factor() == FormFactor::Television
                || window.last_input_was_keyboard(),
            ..guide_view::Layout::placed(
                self.profile,
                window.viewport_size(),
                self.insets,
                self.pocket_mode(),
            )
        }
    }

    /// The Search, Choose groups and Sources region.
    pub(super) fn sheet_layout(&self, window: &Window) -> guide_view::Layout {
        let layout = self.layout(window);
        layout.region(layout.m.sheet)
    }

    /// Setup fills the safe area.
    pub(super) fn setup_layout(&self, window: &Window) -> guide_view::Layout {
        let layout = self.layout(window);
        layout.region(layout.m.safe)
    }

    fn ambient_light(&self) -> bool {
        self.pending_ambient
            .as_ref()
            .map_or_else(|| self.catalog.ambient_light(), |(enabled, _)| *enabled)
    }

    fn backdrop(&self) -> sparrow_installed_catalog::GuideBackdrop {
        self.pending_backdrop
            .as_ref()
            .map_or_else(|| self.catalog.backdrop(), |(choice, _)| *choice)
    }

    fn defer_tint(&mut self, cx: &Context<Self>) {
        if self.backdrop() == sparrow_installed_catalog::GuideBackdrop::ChannelTint
            && !self.playback.docked()
        {
            self.tint_dwell = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(380))
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.tint_dwell = None;
                    cx.notify();
                });
            }));
        }
    }

    fn render_search(
        &mut self,
        window: &mut Window,
        choice: sparrow_installed_catalog::GuideBackdrop,
        marker: Option<&guide_view::playing_marker::PlayingMarker>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let layout = self.sheet_layout(window);
        let update_pill = self.band_update_pill_visible(self.layout(window));
        let search = guide_view::SearchFrame::new(
            layout,
            Self::search_panel_inputs_from(
                &self.search,
                &self.screen,
                &self.playback,
                self.active_editor,
                self.now,
                update_pill,
                marker,
            ),
            &mut self.search_viewport,
        );
        if self.activation.is_none() {
            return search.render(&self.icons);
        }
        let generation = self.screen.generation();
        self.icons.set_generation(generation);
        if generation.is_none() {
            return search.render(&self.icons);
        }
        let guide_visible = self.search.state().view() != SearchView::Desk;
        let home = self.shown == Shown::Home;
        let guide_area = self.guide_layout(window);
        let preview = if home {
            self.home
                .focused_card()
                .and_then(guide_view::home::card_icon)
        } else {
            self.presented_preview
                .as_ref()
                .and_then(|preview| guide_view::family_icon(&preview.family))
        }
        .filter(|_| guide_visible);
        let visible = self.screen.visible_families(0);
        let overscan = self.screen.visible_families(3);
        let guide_icons = visible
            .clone()
            .chain(visible.end..overscan.end)
            .chain(overscan.start..visible.start)
            .take_while(|_| guide_visible && !home)
            .filter_map(|index| guide_view::family_icon(&self.screen.families()[index]));
        let home_icons = guide_view::home::visible_icons(guide_area, &self.home)
            .take_while(|_| guide_visible && home);
        self.icons.reconcile(
            self.playback
                .channel_icon()
                .filter(|_| {
                    guide_visible && choice == sparrow_installed_catalog::GuideBackdrop::ChannelTint
                })
                .into_iter()
                .chain(preview)
                .chain(search.visible_icons())
                .chain(guide_icons)
                .chain(home_icons)
                .map(ChannelIcon::as_str),
            Some(window),
            cx,
        );
        search.render(&self.icons)
    }
}

impl Render for GuideSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let profile = Profile::select(
            self.host.form_factor(),
            (f32::from(viewport.width), f32::from(viewport.height)),
            Some(self.profile),
        );
        if self.profile != profile {
            let previous = self.profile;
            let shown = self.pocket_mode();
            self.retire_query_editor();
            self.retire_source_editor();
            self.profile = profile;
            let playing = self.playback.selected()
                && self.playback.stage() == guide_view::playback::PlaybackStage::Playing;
            if let Some(turn) = self.pocket.turn(
                self.host.form_factor(),
                (previous, profile),
                f32::from(viewport.height),
                shown,
                playing,
                self.playback.fullscreen(),
            ) {
                self.turn_fullscreen(turn, cx);
            } else if self.playback.fullscreen() {
                self.arm_fullscreen_idle(cx, false);
            }
        }
        // Watch takes no keys, so a dock that held them lets go once Watch is
        // shown, however it came: a tap, a tune, or a phone turned upright.
        if self.pocket_mode() == guide_view::PocketMode::Watch {
            self.clear_dock_focus();
        }
        let layout = self.layout(window);
        self.sync_update_state(window, layout);
        if pocket_ui::fit_time_chips(
            &mut self.screen,
            &mut self.pocket,
            layout.time_chips(),
            self.now,
        ) {
            self.sync_view(cx);
        }
        let pocket = layout.pocket().is_some();
        let watch = layout
            .pocket()
            .is_some_and(|pocket| pocket.mode == guide_view::PocketMode::Watch);
        let guide_area = layout.region(layout.m.guide);
        let sheet_area = layout.region(layout.m.sheet);
        let carrier_follows = self.home.sheet_follows();
        let sheet_words = self.sheet_words();
        // A Pocket region lays out from its own corner; TV and Desktop fill the window.
        let in_area = |area: guide_view::Layout, content: Div| {
            if pocket { area.place(content) } else { content }
        };
        self.screen.set_board_metrics(guide_area.m.board);
        if self.activation.is_some() {
            self.dispatch_reads(cx);
        }
        let (frame, picture) = self.playback.fullscreen_frame(window, cx.reduce_motion());
        self.update_playback_viewports(window, picture, cx);
        self.sync_ambient(cx.reduce_motion());
        self.schedule_preview_frame(window, cx);
        *self.catalog.guide.lock().unwrap() =
            guide_diagnostics(self, self.playback.focused_dock_channel());
        *self.catalog.workflows.lock().unwrap() = WorkflowDiagnostics {
            search: self.search.state().view(),
            channel_results: self.search.state().channels().len(),
            programme_results: self.search.state().programmes().len(),
            hidden_groups: self.screen.exclusions().len(),
            groups_open: self.screen.group_chooser().is_some(),
            sources_open: self.sources_sheet_open(),
            follows_open: self.follows_list().is_some(),
            editor_open: self.active_editor.is_some() || self.source_editor_open(),
            setup: self
                .setup
                .as_ref()
                .map_or("None", |setup| step_name(setup.step())),
            setup_focus: self
                .setup
                .as_ref()
                .map_or("None", |setup| control_name(setup.focus())),
        };
        let editor = self.host.editor_overlay(window);
        if self.host.form_factor() != FormFactor::Television {
            self.sync_window_hover(window.is_window_hovered(), cx);
        }
        let root = div()
            .id("sparrow-guide")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .when(self.host.form_factor() != FormFactor::Television, |root| {
                let view = cx.weak_entity();
                root.cursor(self.cursor())
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::mouse_down))
                    // The host's form factor, so a desktop window narrowed
                    // into the Pocket layout keeps it.
                    .when(self.host.form_factor() == FormFactor::Desktop, |root| {
                        root.on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(Self::secondary_down),
                        )
                    })
                    .on_scroll_wheel(cx.listener(Self::scroll_wheel))
                    // Register exit at the window level so keyboard input cannot suppress it
                    // via element hitbox hover filtering.
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |_, (), window, _| {
                                let view = view.clone();
                                let exit_view = view.clone();
                                window.on_mouse_event(
                                    move |event: &gpui::MouseExitEvent, phase, window, cx| {
                                        if phase == gpui::DispatchPhase::Bubble {
                                            let _ = exit_view.update(cx, |view, cx| {
                                                view.mouse_exit(event, window, cx);
                                            });
                                        }
                                    },
                                );
                                // A press on a lane pill ends wherever it is released.
                                window.on_mouse_event(
                                    move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                        if phase == gpui::DispatchPhase::Bubble {
                                            let _ = view.update(cx, |view, cx| {
                                                view.mouse_up(event, window, cx);
                                            });
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .size_0(),
                    )
            });
        if let Some(setup) = self.render_setup(window) {
            self.arrival.leave();
            self.icons.hide();
            return root
                .child(in_area(layout.region(layout.m.safe), setup))
                .children(editor);
        }
        let choice = self.backdrop();
        let marker = self.playback.playing_marker();
        let search = (!self.playback.fullscreen())
            .then(|| self.render_search(window, choice, marker.as_ref(), cx))
            .flatten();
        let minute = guide_view::MinuteFrame::new(
            self.now,
            self.minute_tick.as_ref(),
            !cx.reduce_motion(),
            window,
        );
        // The screen and its sheets fade out under the fullscreen picture and
        // are not drawn at all once it covers them.
        let opacity = (1. - frame.fullscreen * 1.45).max(0.);
        let player = self.playback.render(
            window,
            layout,
            self.player_pointer(opacity > 0., cx),
            minute,
            cx.reduce_motion(),
            frame,
            self.picture_reveal_duration(),
            self.activation.is_some() && (self.playback.fullscreen() || !self.dock_hidden()),
            self.shown == Shown::Home,
        );
        let root = root.relative().overflow_hidden().bg(rgb(guide_view::INK));
        let glow = self
            .playback
            .ambient
            .layer(window, layout, picture, cx.reduce_motion());
        if opacity == 0. {
            if frame.fullscreen >= 1. {
                self.arrival.leave();
                self.icons.hide();
            }
            return root
                .when(frame.fullscreen < 1. || frame.band > 0., |root| {
                    root.child(glow())
                })
                .children(player);
        }
        let shown = self.shown;
        let loading = match shown {
            Shown::Guide => self.screen.notice() == Some(ScreenNotice::Loading),
            Shown::Home => self.home.state() == HomeState::Loading,
        };
        let (screen, home) = (&self.screen, &self.home);
        if let Some(loading) = self.arrival.loading(
            loading,
            || match shown {
                Shown::Guide => guide_view::arrival::loading_status(screen),
                Shown::Home => guide_view::home::loading_status(home).to_owned(),
            },
            layout,
            cx.reduce_motion(),
        ) {
            return root.child(loading);
        }
        let wave = self.arrival.frame(window, cx.reduce_motion());
        let selected = self.playback.docked() || self.playback.fullscreen();
        let icon = if selected {
            self.playback.channel_icon()
        } else if self.shown == Shown::Home {
            self.home
                .focused_card()
                .and_then(guide_view::home::card_icon)
        } else {
            self.presented_preview
                .as_ref()
                .and_then(|p| guide_view::family_icon(&p.family))
        };
        let tint = icon
            .and_then(|i| self.icons.get(i))
            .and_then(|image| image.tint());
        let backdrop = self.backdrop_motion.render(
            choice,
            tint,
            self.tint_dwell.is_some() && !self.playback.docked(),
            layout,
            cx.reduce_motion() || self.backdrop_paused(),
        );
        let slide = self.group_slide.frame(
            window,
            cx.reduce_motion(),
            !self.screen.families().is_empty(),
        );
        let time_chips = self.time_chips_shown(window);
        let update_pill = self.band_update_pill(layout);
        let update_badge = self.band_update_badge(layout);
        let refresh = guide_view::SourcesRefresh::new(
            self.sources_refreshing,
            cx.reduce_motion() || self.toolbar_covered(),
        );
        let band_focus = layout.shown_focus(self.screen_key_focus());
        let home_focus = match self.home.focus() {
            focus @ (HomeFocus::Card { .. } | HomeFocus::More { .. } | HomeFocus::OpenGuide)
                if layout.focus_visible && !self.playback.dock_focused() =>
            {
                focus
            }
            _ => HomeFocus::None,
        };
        let guide = (!watch).then(|| {
            self.sections.guide(
                &self.screen,
                &self.home,
                self.presented_preview.as_ref(),
                self.description.as_ref(),
                &self.icons,
                marker,
                update_pill,
                sections::GuideFrame {
                    viewport,
                    layout: guide_view::Layout {
                        translucent: choice != sparrow_installed_catalog::GuideBackdrop::Flat,
                        ..guide_area
                    },
                    minute: minute.sample(),
                    wave,
                    slide,
                    docked: selected,
                    inline_search: self.search.state().view() == SearchView::Inline,
                    band_focus,
                    hover: match self.pointer.hover {
                        Some(pointer_ui::HitTarget::Toolbar(control)) => {
                            ScreenFocus::Toolbar(control)
                        }
                        Some(pointer_ui::HitTarget::Screen(focus)) => focus,
                        _ => ScreenFocus::None,
                    },
                    time_chips,
                    hours_open: time_chips && self.pocket.hours_open,
                    lane_scroll: self.now_lane.position(),
                    rail_scroll: self.timeline_rail.position(),
                    update_badge,
                    refresh,
                    shown: self.shown,
                    home_focus,
                    home_hover: match self.pointer.hover {
                        Some(pointer_ui::HitTarget::Home(focus)) => Some(focus),
                        _ => None,
                    },
                },
                minute,
            )
        });

        root.child(backdrop.opacity(wave.backdrop_opacity()))
            .child(glow())
            .children(guide.map(|guide| in_area(guide_area, guide)))
            .when(!watch && !selected, |root| {
                root.children(guide_view::idle_band(layout, self.shown == Shown::Home))
            })
            .when(frame.fullscreen > 0., |root| {
                root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgb(guide_view::INK))
                        .opacity(1. - opacity),
                )
                .child(glow().opacity(1. - opacity))
            })
            .children(self.arrival.landing(layout, wave))
            .children(player)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(opacity)
                    .children(
                        guide_view::group_sheet(
                            sheet_area,
                            &self.screen,
                            &mut self.group_viewport,
                            self.active_editor
                                .is_some_and(|editor| editor.target == TextTarget::GroupFilter),
                        )
                        .map(|sheet| in_area(sheet_area, sheet)),
                    )
                    .children(
                        guide_view::carrier_sheet(
                            sheet_area,
                            (self.home.chooser().filter(|_| self.carrier_sheet_open()))
                                .zip(carrier_follows.as_ref())
                                .map(|((chooser, card), follows)| (chooser, card, follows)),
                            &mut self.carrier_viewport,
                            self.now.to_utc(),
                            sheet_words,
                        )
                        .map(|sheet| in_area(sheet_area, sheet)),
                    )
                    .children(
                        self.sources_sheet(window)
                            .map(|sheet| in_area(sheet_area, sheet)),
                    )
                    .children(
                        self.follows_sheet(window)
                            .map(|sheet| in_area(sheet_area, sheet)),
                    )
                    .children(search.map(|search| in_area(sheet_area, search)))
                    .when_some(self.toast(), |surface, message| {
                        // Pocket keeps feedback off the native picture, above the bottom chrome.
                        // It is never wider than the window less its margins, and
                        // takes no width in a window narrower than them.
                        let toast = div()
                            .absolute()
                            .right(px(20.))
                            .max_w(px((layout.width * layout.unit - 40.).max(0.)));
                        let toast = if pocket {
                            let [_, top, _, height] = layout.m.safe;
                            toast.bottom(px((layout.height - top - height + 132.) * layout.unit))
                        } else {
                            toast.top(px(78.))
                        };
                        surface.child(
                            toast
                                .debug_selector(|| "feedback".into())
                                .rounded(px(8.))
                                .bg(rgb(0x22324f))
                                .text_color(rgb(0xeef3f8))
                                .px(px(12.))
                                .py(px(8.))
                                .child(message),
                        )
                    }),
            )
            .children(editor)
    }
}

#[cfg(test)]
mod update_tests {
    use std::cell::{Cell, RefCell};

    use gpui::{
        App, MouseButton, MouseDownEvent, PlatformInput, TestAppContext, Window, point, px, size,
    };
    use sparrow_installed_catalog::SavedSourceLocations;
    use sparrow_tv_guide::setup::SetupField;

    use super::*;
    use crate::{
        ClipboardTarget, DraftField, DraftForm, TextEditorHost, UpdatePhase, UpdateSnapshot,
        guide_surface::input::tests::show_guide,
    };

    pub(super) struct UpdateTestHost {
        form_factor: FormFactor,
        initial: UpdateSnapshot,
        opened_rects: RefCell<Vec<(u64, [i32; 4])>>,
        repositioned: RefCell<Vec<(u64, [i32; 4])>>,
        start_calls: Cell<usize>,
        prompt_eligible: RefCell<Vec<bool>>,
    }

    impl UpdateTestHost {
        pub(super) fn new(form_factor: FormFactor, initial: UpdateSnapshot) -> Rc<Self> {
            Rc::new(Self {
                form_factor,
                initial,
                opened_rects: RefCell::new(Vec::new()),
                repositioned: RefCell::new(Vec::new()),
                start_calls: Cell::new(0),
                prompt_eligible: RefCell::new(Vec::new()),
            })
        }
    }

    impl TextEditorHost for UpdateTestHost {
        fn open_query(&self, generation: u64, rect: [i32; 4], _: &str) -> bool {
            self.opened_rects.borrow_mut().push((generation, rect));
            true
        }
        fn close_editor(&self, _: u64) {}
        fn reposition_editor(&self, generation: u64, rect: [i32; 4]) {
            self.repositioned.borrow_mut().push((generation, rect));
        }
        fn begin_draft(&self, _: u64, _: Option<SavedSourceLocations>) -> bool {
            true
        }
        fn begin_hub_draft(&self, _: u64) -> bool {
            true
        }
        fn close_draft(&self, _: u64, _: DraftForm) {}
        fn edit_field(&self, _: u64, _: u64, _: DraftField, _: [i32; 4]) -> bool {
            false
        }
        fn clear_field(&self, _: u64, _: u64, _: SetupField) -> bool {
            false
        }
        fn submit_draft(&self, _: u64, _: u64, _: DraftForm) -> bool {
            false
        }
        fn finish_save(&self, _: u64, _: u64, _: DraftForm, _: bool) {}
        fn cancel_editor(&self) {}
    }

    impl GuideHost for UpdateTestHost {
        fn id(&self) -> u64 {
            1
        }
        fn form_factor(&self) -> FormFactor {
            self.form_factor
        }
        fn finish(&self, _: &mut Window) {}
        fn copy_diagnostics(&self, _: ClipboardTarget, _: &str, _: &mut App) -> bool {
            false
        }
        fn initial_update(&self) -> UpdateSnapshot {
            self.initial.clone()
        }
        fn start_update(&self) {
            self.start_calls.set(self.start_calls.get() + 1);
        }
        fn set_update_prompt_eligible(&self, eligible: bool) {
            self.prompt_eligible.borrow_mut().push(eligible);
        }
    }

    #[gpui::test]
    fn async_update_discovery_repositions_live_search_editor_and_routes_pill_click_to_sources(
        cx: &mut TestAppContext,
    ) {
        let initial = UpdateSnapshot {
            revision: 0,
            current_version: Some("0.11.4".to_owned()),
            phase: UpdatePhase::Idle,
        };
        let host = UpdateTestHost::new(FormFactor::Desktop, initial);
        let catalog = Arc::new(Catalog::new(None));
        let host_trait: Rc<dyn GuideHost> = host.clone();
        let window = cx.add_window(|window, cx| GuideSurface::new(host_trait, catalog, window, cx));
        cx.run_until_parked();
        show_guide(cx, window);

        // Activate and open inline Search with a long query while editing.
        window
            .update(cx, |view, window, cx| {
                view.activation = Some(1);
                assert!(
                    view.screen
                        .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search))
                );
                view.press(ScreenKey::Activate, false, window, cx);
                let timer = view
                    .search
                    .edit("Eurosport 1 Full HD Sweden Live".to_owned());
                view.schedule_search(timer, cx);
            })
            .unwrap();
        cx.run_until_parked();

        let (editor_gen, initial_rect) = *host.opened_rects.borrow().last().expect("editor opened");
        assert!(host.repositioned.borrow().is_empty());

        // Async discovery arrives while inline Search is still being edited.
        window
            .update(cx, |view, window, cx| {
                view.host_event(
                    HostEvent::Update(UpdateSnapshot {
                        revision: 1,
                        current_version: Some("0.11.4".to_owned()),
                        phase: UpdatePhase::Available {
                            version: "0.12.0".to_owned(),
                        },
                    }),
                    window,
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();

        // Search remains active and focused, and the live editor was repositioned narrower.
        let (repositioned_gen, new_rect) = *host
            .repositioned
            .borrow()
            .last()
            .expect("editor repositioned");
        assert_eq!(repositioned_gen, editor_gen);
        assert!(
            new_rect[2] < initial_rect[2],
            "expected narrower search editor rect after update pill appeared: {new_rect:?} vs {initial_rect:?}"
        );

        let pill_click_pos = window
            .update(cx, |view, window, _| {
                assert_eq!(view.search.state().view(), SearchView::Inline);
                assert_eq!(
                    view.screen.focus(),
                    ScreenFocus::Toolbar(ToolbarFocus::Search)
                );
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                // Probe across the toolbar row (BAND_TOP = 27, height = 58) for the Update pill.
                let y = 51.;
                let mut found = None;
                for step in 0..200 {
                    let x = guide.width * (step as f32 / 200.);
                    if guide_view::band::toolbar_hit(guide, window, false, true, [x, y])
                        == Some(ToolbarFocus::Update)
                    {
                        found = Some(point(px(x * layout.unit), px(y * layout.unit)));
                        break;
                    }
                }
                found.expect("update pill hit position")
            })
            .unwrap();

        // Clicking the visible Update pill closes Search and opens Sources focused on Update.
        cx.update_window(window.into(), |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: pill_click_pos,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();

        window
            .update(cx, |view, window, cx| {
                assert_eq!(view.search.state().view(), SearchView::Closed);
                assert!(view.sources_sheet_open());
                assert_eq!(view.source_focus(), Some(guide_view::SourceFocus::Update));
                view.press(ScreenKey::Activate, false, window, cx);
            })
            .unwrap();
        assert_eq!(host.start_calls.get(), 1);
    }

    #[gpui::test]
    fn resizing_to_compact_pocket_drops_update_toolbar_focus_to_sources(cx: &mut TestAppContext) {
        let initial = UpdateSnapshot {
            revision: 0,
            current_version: Some("0.11.4".to_owned()),
            phase: UpdatePhase::Available {
                version: "0.12.0".to_owned(),
            },
        };
        let host = UpdateTestHost::new(FormFactor::Desktop, initial);
        let catalog = Arc::new(Catalog::new(None));
        let host_trait: Rc<dyn GuideHost> = host.clone();
        let window = cx.add_window(|window, cx| GuideSurface::new(host_trait, catalog, window, cx));
        cx.run_until_parked();

        window
            .update(cx, |view, _, _| {
                assert!(
                    view.screen
                        .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Update))
                );
            })
            .unwrap();

        // Resize below the compact Pocket threshold (900x520).
        cx.simulate_window_resize(window.into(), size(px(800.), px(480.)));
        cx.run_until_parked();

        window
            .update(cx, |view, window, _| {
                assert!(!view.band_update_pill_visible(view.layout(window)));
                assert!(view.band_update_badge(view.layout(window)));
                assert_eq!(
                    view.screen.focus(),
                    ScreenFocus::Toolbar(ToolbarFocus::Sources)
                );
                assert!(
                    !view
                        .screen
                        .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Update))
                );
            })
            .unwrap();
        assert_eq!(host.prompt_eligible.borrow().last().copied(), Some(false));
    }

    #[gpui::test]
    fn narrow_portrait_tablet_docked_geometry_falls_back_from_pill_and_keeps_search_usable(
        cx: &mut TestAppContext,
    ) {
        let initial = UpdateSnapshot {
            revision: 0,
            current_version: Some("0.11.4".to_owned()),
            phase: UpdatePhase::Available {
                version: "0.12.0".to_owned(),
            },
        };
        let host = UpdateTestHost::new(FormFactor::Handheld, initial);
        let catalog = Arc::new(Catalog::new(None));
        let host_trait: Rc<dyn GuideHost> = host.clone();
        let window = cx.add_window(|window, cx| GuideSurface::new(host_trait, catalog, window, cx));
        cx.simulate_window_resize(window.into(), size(px(600.), px(900.)));
        cx.run_until_parked();
        show_guide(cx, window);

        window
            .update(cx, |view, window, cx| {
                view.activation = Some(1);
                assert!(
                    view.screen
                        .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search))
                );
                view.press(ScreenKey::Activate, false, window, cx);
                assert_eq!(view.search.state().view(), SearchView::Inline);

                let layout = view.layout(window);
                let sheet = view.sheet_layout(window);
                // Docked playback narrows the toolbar on a 600x900 portrait tablet.
                assert!(!guide_view::band::fits_update_pill(layout, true));
                let rect = guide_view::search_editor_rect(
                    sheet,
                    window.scale_factor(),
                    view.search.state(),
                    false,
                    true,
                    guide_view::band::fits_update_pill(layout, true),
                );
                assert!(
                    rect[2] > 0,
                    "inline search editor must remain usable on 600x900 portrait tablet: {rect:?}"
                );
            })
            .unwrap();
    }
}

#[cfg(test)]
mod watch_history_tests {
    use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

    use gpui::{
        Keystroke, MouseButton, MouseDownEvent, Pixels, PlatformInput, Point, ScrollDelta,
        ScrollWheelEvent, TestAppContext, WindowHandle, point, px, size,
    };
    use sparrow_installed_catalog::{InstalledCatalog, WatchHistory, WatchHistoryState};
    use tempfile::TempDir;

    use super::{update_tests::UpdateTestHost, *};
    use crate::{
        UpdatePhase, UpdateSnapshot,
        guide_view::{ClearHistoryControl, SourceFocus},
    };

    /// Real-time bound on work done by the catalog's own runtime.
    const DEADLINE: Duration = Duration::from_secs(10);

    fn surface(cx: &mut TestAppContext, catalog: Arc<Catalog>) -> WindowHandle<GuideSurface> {
        let host: Rc<dyn GuideHost> = UpdateTestHost::new(
            FormFactor::Desktop,
            UpdateSnapshot {
                revision: 0,
                current_version: None,
                phase: UpdatePhase::Idle,
            },
        );
        let window = cx.add_window(|window, cx| GuideSurface::new(host, catalog, window, cx));
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.activation = Some(1);
                view.open_sources(cx);
            })
            .unwrap();
        window
    }

    /// A surface whose Watch History is ready, on a catalog with no worker:
    /// every clear it asks for fails.
    fn ready_surface(cx: &mut TestAppContext) -> WindowHandle<GuideSurface> {
        let window = surface(cx, Arc::new(Catalog::new(None)));
        window
            .update(cx, |view, _, _| {
                view.watch_history = WatchHistoryState::Ready(Arc::new(WatchHistory::default()));
            })
            .unwrap();
        down_to_clear_history(cx, window);
        window
    }

    fn control(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> ClearHistoryControl {
        window
            .update(cx, |view, _, _| {
                view.source
                    .as_ref()
                    .expect("the Sources sheet is open")
                    .clear_control(&view.watch_history)
            })
            .unwrap()
    }

    fn press(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, key: ScreenKey) {
        window
            .update(cx, |view, window, cx| view.press(key, false, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn down_to_clear_history(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        for _ in 0..3 {
            press(cx, window, ScreenKey::Arrow(Direction::Down));
        }
        let focus = window.update(cx, |view, _, _| view.source_focus()).unwrap();
        assert_eq!(focus, Some(SourceFocus::ClearHistory));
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

    /// A window position in the Sources sheet, from a point in sheet units.
    fn sheet_point(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        find: impl Fn(&GuideSurface, guide_view::Layout) -> [f32; 2],
    ) -> Point<Pixels> {
        window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let sheet = layout.region(layout.m.sheet);
                let [x, y] = find(view, sheet);
                point(
                    px((sheet.origin[0] + x) * layout.unit),
                    px((sheet.origin[1] + y) * layout.unit),
                )
            })
            .unwrap()
    }

    fn click(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, position: Point<Pixels>) {
        cx.update_window(window.into(), |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click_clear_history(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        let position = sheet_point(cx, window, |view, sheet| {
            let x = sheet.width - sheet.sheet_width() / 2.;
            let y = (0..sheet.height as u32)
                .map(|y| y as f32)
                .find(|&y| {
                    view.source_sheet_target(sheet, [x, y]) == Some(SourceFocus::ClearHistory)
                })
                .expect("the control can be clicked");
            [x, y]
        });
        click(cx, window, position);
    }

    /// A viewing checkpointed by the recorder, with no viewing closed yet.
    const CHECKPOINT: &[u8] = br#"{"version":1,"viewing":{"id":"6f1c1a7e-3b2d-4c5e-9f8a-0b1c2d3e4f50","startedAt":"2026-12-05T19:40:00.000Z","endedAt":"2026-12-05T19:50:00.000Z","watchedSeconds":600,"channelName":"Alpha FC","group":"XYZ SE"}}"#;

    /// Without a playback runner the catalog clears the store directly; the
    /// recorder's route and its ordering are tested with the runner.
    #[gpui::test]
    fn clearing_a_checkpoint_from_sources_leaves_no_history_after_a_restart(
        cx: &mut TestAppContext,
    ) {
        // The catalog worker runs on its own runtime and wakes the Guide's
        // tasks from its threads.
        cx.executor().allow_parking();
        let data = TempDir::new().unwrap();
        let catalog = Arc::new(Catalog::new(None));
        let mut history = catalog.watch_history();
        catalog.start(data.path().to_path_buf());
        let blocking = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let loaded = blocking
            .block_on(async {
                let ready = history.wait_for(|state| matches!(state, WatchHistoryState::Ready(_)));
                tokio::time::timeout(DEADLINE, ready)
                    .await
                    .map(|ready| ready.is_ok())
            })
            .expect("Watch History loads in time");
        assert!(loaded);
        let checkpoint = data.path().join("private-v1").join("watch-open-v1.json");
        fs::write(&checkpoint, CHECKPOINT).unwrap();
        fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o600)).unwrap();

        let window = surface(cx, Arc::clone(&catalog));
        down_to_clear_history(cx, window);
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "enabled with zero records"
        );
        press(cx, window, ScreenKey::Activate);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        assert!(checkpoint.exists(), "the first press only arms");

        history.borrow_and_update();
        press(cx, window, ScreenKey::Activate);
        blocking
            .block_on(async { tokio::time::timeout(DEADLINE, history.changed()).await })
            .expect("the clear is published")
            .unwrap();
        assert!(!checkpoint.exists());

        // The toast follows the acknowledgement, which crosses runtimes.
        let deadline = Instant::now() + DEADLINE;
        let toast = loop {
            cx.run_until_parked();
            if let Some(toast) = feedback(cx, window) {
                break toast;
            }
            assert!(Instant::now() < deadline, "the clear is reported");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(toast, "Watch history cleared.");

        // A restart reads an empty history and finds nothing to settle.
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        drop(catalog);
        let records = blocking
            .block_on(async {
                tokio::time::timeout(DEADLINE, async {
                    let catalog = InstalledCatalog::prepare(data.path())
                        .unwrap()
                        .finish_open()
                        .await
                        .unwrap();
                    catalog.load_watch_history().await.unwrap().records().len()
                })
                .await
            })
            .expect("the catalog opens again in time");
        assert_eq!(records, 0);
        assert!(!checkpoint.exists());
    }

    #[gpui::test]
    fn a_second_press_within_four_seconds_clears_and_the_first_then_lapses(
        cx: &mut TestAppContext,
    ) {
        let window = ready_surface(cx);
        press(cx, window, ScreenKey::Activate);
        cx.executor().advance_clock(Duration::from_millis(3_900));
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        press(cx, window, ScreenKey::Activate);
        assert_eq!(feedback(cx, window), Some("Couldn’t clear watch history."));
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "a clear disarms"
        );

        press(cx, window, ScreenKey::Activate);
        cx.executor().advance_clock(source_flow::CLEAR_CONFIRM);
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "four seconds disarm it"
        );

        // A pointer or touch uses the same two presses.
        cx.executor().advance_clock(FEEDBACK_DURATION);
        assert_eq!(feedback(cx, window), None);
        click_clear_history(cx, window);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        assert_eq!(feedback(cx, window), None);
        click_clear_history(cx, window);
        assert_eq!(feedback(cx, window), Some("Couldn’t clear watch history."));
    }

    /// The expiry timer has not run yet when the second press arrives: the
    /// deadline still decides.
    #[gpui::test]
    fn a_second_press_after_the_deadline_arms_again_before_the_timer_runs(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        press(cx, window, ScreenKey::Activate);
        window
            .update(cx, |view, _, cx| {
                view.set_clear_deadline(cx.background_executor().now());
            })
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                view.press(ScreenKey::Activate, false, window, cx);
            })
            .unwrap();
        assert_eq!(feedback(cx, window), None, "nothing was cleared");
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Armed,
            "armed anew"
        );
    }

    #[gpui::test]
    fn other_input_disarms_the_control(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        let arm = |cx: &mut TestAppContext| {
            press(cx, window, ScreenKey::Activate);
            assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        };
        let keystroke = |key: &str| KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };

        arm(cx);
        window
            .update(cx, |view, window, cx| {
                view.key(&keystroke("tab"), window, cx)
            })
            .unwrap();
        assert_eq!(control(cx, window), ClearHistoryControl::Ready, "Tab");

        arm(cx);
        window
            .update(cx, |view, window, cx| {
                // A held Enter is ignored and keeps the first press.
                view.key(
                    &KeyDownEvent {
                        is_held: true,
                        ..keystroke("enter")
                    },
                    window,
                    cx,
                );
                assert!(view.feedback.is_none());
                view.host_event(
                    HostEvent::Key {
                        key: HostKey::Activate,
                        held: true,
                    },
                    window,
                    cx,
                );
                assert!(view.feedback.is_none());
            })
            .unwrap();
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Armed,
            "held Enter"
        );
        window
            .update(cx, |view, window, cx| {
                view.host_event(
                    HostEvent::Key {
                        key: HostKey::TogglePause,
                        held: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "a media key"
        );

        arm(cx);
        window
            .update(cx, |view, _, cx| {
                view.set_window_active(true, cx);
                view.set_window_active(false, cx);
            })
            .unwrap();
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "deactivation"
        );

        arm(cx);
        // The sheet's header holds no control.
        let header = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., 100.]
        });
        click(cx, window, header);
        assert_eq!(
            control(cx, window),
            ClearHistoryControl::Ready,
            "an empty-area click"
        );
        assert_eq!(feedback(cx, window), None);
    }

    fn key(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, key: &str) {
        let event = KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        window
            .update(cx, |view, window, cx| view.key(&event, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// The armed control may scroll out of view, so a scroll disarms it.
    #[gpui::test]
    fn scrolling_the_sheet_disarms_the_control(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        press(cx, window, ScreenKey::Activate);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        let position = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., sheet.height / 2.]
        });
        window
            .update(cx, |view, window, cx| {
                let event = ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Lines(point(0., -1.)),
                    ..ScrollWheelEvent::default()
                };
                view.scroll_wheel(&event, window, cx);
            })
            .unwrap();
        assert_eq!(control(cx, window), ClearHistoryControl::Ready);

        press(cx, window, ScreenKey::Activate);
        assert_eq!(feedback(cx, window), None, "nothing was cleared");
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
    }

    /// Whether any point of the Sources sheet shows the control.
    fn control_on_screen(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> bool {
        !control_rows(cx, window).is_empty()
    }

    /// The wheel leaves focus on a control it scrolled away. A press must not
    /// arm what the viewer cannot see, so the press brings it back first.
    #[gpui::test]
    fn a_press_brings_the_control_back_into_view_as_it_arms(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        cx.simulate_window_resize(window.into(), size(px(960.), px(480.)));
        cx.run_until_parked();
        let position = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., sheet.height / 2.]
        });
        window
            .update(cx, |view, window, cx| {
                let event = ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Lines(point(0., -100.)),
                    ..ScrollWheelEvent::default()
                };
                view.scroll_wheel(&event, window, cx);
            })
            .unwrap();
        assert!(!control_on_screen(cx, window), "the wheel scrolled it away");

        press(cx, window, ScreenKey::Activate);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        assert!(control_on_screen(cx, window));
    }

    /// The sheet rows, in layout units, at which a press hits the control.
    fn control_rows(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Vec<f32> {
        window
            .update(cx, |view, window, _| {
                let sheet = view.sheet_layout(window);
                let x = sheet.width - sheet.sheet_width() / 2.;
                (0..sheet.height as u32)
                    .map(|y| y as f32)
                    .filter(|&y| {
                        view.source_sheet_target(sheet, [x, y]) == Some(SourceFocus::ClearHistory)
                    })
                    .collect()
            })
            .unwrap()
    }

    /// A sheet too short for the whole row cannot show a key the confirmation,
    /// so keys neither arm nor clear. A press on the part that shows still
    /// counts: the pointer is on it.
    #[gpui::test]
    fn a_sheet_too_short_for_the_whole_control_takes_presses_but_not_keys(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        let whole = control_rows(cx, window).len();
        cx.simulate_window_resize(window.into(), size(px(960.), px(92.)));
        cx.run_until_parked();
        let rows = control_rows(cx, window);
        assert!(
            !rows.is_empty() && rows.len() < whole,
            "part of the row shows"
        );

        press(cx, window, ScreenKey::Activate);
        assert_eq!(control(cx, window), ClearHistoryControl::Ready);
        press(cx, window, ScreenKey::Activate);
        assert_eq!(feedback(cx, window), None, "nothing was cleared");

        let position = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., rows[rows.len() / 2]]
        });
        click(cx, window, position);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        click(cx, window, position);
        assert_eq!(feedback(cx, window), Some("Couldn’t clear watch history."));
    }

    /// The sheet follows keyboard focus to a control further down. A press on
    /// the Watch history control must not let it follow the new focus back,
    /// or the second press at the same place would land on another control.
    #[gpui::test]
    fn a_press_after_keyboard_navigation_leaves_the_sheet_where_it_is(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        // Tall enough that the control stays in view when the sheet follows
        // focus past the Follows and Hub sections to Update.
        cx.simulate_window_resize(window.into(), size(px(960.), px(800.)));
        cx.run_until_parked();
        let before = control_rows(cx, window);
        let mut rows = before.clone();
        for _ in 0..6 {
            if rows != before {
                break;
            }
            press(cx, window, ScreenKey::Arrow(Direction::Down));
            rows = control_rows(cx, window);
        }
        assert!(
            rows != before && !rows.is_empty(),
            "the sheet followed focus down"
        );
        let position = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., rows[rows.len() / 2]]
        });

        click(cx, window, position);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        assert_eq!(control_rows(cx, window), rows, "the sheet stayed put");
        click(cx, window, position);
        assert_eq!(feedback(cx, window), Some("Couldn’t clear watch history."));
    }

    /// A press on a control clipped by the header must not move the sheet, or
    /// the second press at the same place would miss it.
    #[gpui::test]
    fn two_presses_at_one_place_confirm_a_partly_clipped_control(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        cx.simulate_window_resize(window.into(), size(px(960.), px(480.)));
        cx.run_until_parked();
        let whole = control_rows(cx, window).len();
        while control_rows(cx, window).len() == whole {
            let moved = window
                .update(cx, |view, window, _| {
                    let sheet = view.sheet_layout(window);
                    view.scroll_sources(sheet, 4.)
                })
                .unwrap();
            assert!(moved, "the sheet scrolls far enough to clip the control");
        }
        let rows = control_rows(cx, window);
        assert!(
            !rows.is_empty() && rows.len() < whole,
            "the header clips it"
        );
        let position = sheet_point(cx, window, |_, sheet| {
            [sheet.width - sheet.sheet_width() / 2., rows[0] + 1.]
        });

        click(cx, window, position);
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        assert_eq!(control_rows(cx, window), rows, "the sheet stayed put");
        click(cx, window, position);
        assert_eq!(
            feedback(cx, window),
            Some("Couldn’t clear watch history."),
            "the clear was asked for"
        );
    }

    #[gpui::test]
    fn only_an_unmodified_enter_arms_or_confirms(cx: &mut TestAppContext) {
        let window = ready_surface(cx);
        key(cx, window, "enter");
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
        key(cx, window, "ctrl-enter");
        assert_eq!(control(cx, window), ClearHistoryControl::Ready);
        key(cx, window, "enter");
        assert_eq!(feedback(cx, window), None, "nothing was cleared");
        assert_eq!(control(cx, window), ClearHistoryControl::Armed);
    }

    #[gpui::test]
    fn the_control_is_disabled_while_loading_and_says_when_history_is_off(cx: &mut TestAppContext) {
        let window = surface(cx, Arc::new(Catalog::new(None)));
        for (state, shown) in [
            (WatchHistoryState::Loading, ClearHistoryControl::Loading),
            (WatchHistoryState::Off, ClearHistoryControl::Off),
        ] {
            window
                .update(cx, |view, _, _| view.watch_history = state)
                .unwrap();
            assert_eq!(control(cx, window), shown);
            assert!(!shown.enabled());
            window
                .update(cx, |view, window, cx| {
                    // Focus skips it, a press or a click does nothing.
                    view.focus_source(SourceFocus::Ambient);
                    view.press(ScreenKey::Arrow(Direction::Down), false, window, cx);
                    assert_ne!(view.source_focus(), Some(SourceFocus::ClearHistory));
                    view.focus_source(SourceFocus::ClearHistory);
                    view.press(ScreenKey::Activate, false, window, cx);
                    assert_eq!(view.feedback, None);
                    let layout = view.layout(window);
                    let sheet = layout.region(layout.m.sheet);
                    let x = sheet.width - sheet.sheet_width() / 2.;
                    assert!((0..sheet.height as u32).all(|y| {
                        view.source_sheet_target(sheet, [x, y as f32])
                            != Some(SourceFocus::ClearHistory)
                    }));
                })
                .unwrap();
            assert_eq!(control(cx, window), shown);
        }
    }
}

#[cfg(test)]
mod follows_sync_word_tests {
    use super::first_sync_word;

    /// The first that holds wins: no Hub, Follows off, over, failed, then
    /// ok; else waiting. `over` outranks a later failure, since the list
    /// read before still held more than this device keeps.
    #[test]
    fn the_first_word_that_holds_wins() {
        assert_eq!(first_sync_word([true; 5]), "none");
        assert_eq!(
            first_sync_word([false, true, true, true, true]),
            "follows-off"
        );
        assert_eq!(first_sync_word([false, false, true, true, true]), "over");
        assert_eq!(first_sync_word([false, false, false, true, true]), "failed");
        assert_eq!(first_sync_word([false, false, false, false, true]), "ok");
        assert_eq!(first_sync_word([false; 5]), "waiting");
    }
}
