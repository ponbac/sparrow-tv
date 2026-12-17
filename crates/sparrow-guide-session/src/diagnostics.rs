use sparrow_hub_client::{FollowsCounts, FollowsWord, HubState};
use sparrow_installed_catalog::FollowsState;
use sparrow_tv_guide::{
    PageStatus,
    follows_list::FollowsListFocus,
    group_chooser::GroupChooserFocus,
    guide_screen::{GuideMode, GuideScreen, LaneFocus, ScreenFocus, ToolbarFocus},
    home::{
        CarrierPosition, HomeDiagnostics, HomeFocus, HomeHistory, HomeRow, HomeScreen, HomeState,
    },
    now_focus::NowFocus,
    search::SearchView,
    timeline_focus::TimelineFocus,
};

/// The screen under the toolbar. The app opens on Home, and Back from the
/// Guide returns there.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Shown {
    #[default]
    Home,
    Guide,
}

impl Shown {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Guide => "guide",
        }
    }
}

#[derive(Clone, Copy)]
pub struct GuideDiagnostics {
    /// The shown screen: `home` or `guide`.
    pub screen: &'static str,
    pub home: HomeDiagnostics,
    pub mode: GuideMode,
    /// The Guide's focus, the dock's or the group sheet's: `None` while
    /// Home's own focus holds the keys, which `home` names.
    pub focus: Option<&'static str>,
    /// The focus in the list of Follows while it is open: Close or a row's
    /// index, never what the row names.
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

/// How the connection to the Hub stands, for diagnostics. Never its address or
/// token, this device's id there, an Event or which Sport.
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
    /// Whole seconds since a read of the other devices' viewings last succeeded
    /// in this run.
    pub read_age_seconds: Option<u64>,
    /// How syncing Follows stands, first that holds: `none` (no Hub saved),
    /// `follows-off`, `over` (the Hub's list held more than this device read or
    /// keeps), `failed` (the last round failed, or could not keep Follows
    /// safely), `ok` (synced, nothing waiting) or `waiting`.
    pub follows: &'static str,
    /// Whole seconds since a round of Follows last went through in this run,
    /// under the Hub's current permit.
    pub follows_age_seconds: Option<u64>,
    /// What the last round that went through did not take in.
    pub follows_counts: FollowsCounts,
}

/// The word [`HubDiagnostics::follows`] gives.
fn follows_sync_word(state: &HubState, follows: &FollowsState) -> &'static str {
    let Some(sync) = state.follows_sync() else {
        return "none";
    };
    let waiting = match follows {
        FollowsState::Off => return "follows-off",
        FollowsState::Ready(follows) => Some(follows.waiting()),
        FollowsState::Loading => None,
    };
    match sync.word(waiting) {
        FollowsWord::Over => "over",
        FollowsWord::Failed => "failed",
        FollowsWord::Ok => "ok",
        FollowsWord::Waiting => "waiting",
    }
}

impl HubDiagnostics {
    pub(crate) fn of(state: &HubState, follows: &FollowsState, sports: u16) -> Self {
        let sharing = state.sharing();
        let sync = state.follows_sync().unwrap_or_default();
        Self {
            state: state.status().name(),
            contact_age_seconds: state.contact_age().map(|age| age.as_secs()),
            sports,
            sharing: sharing.is_some(),
            sent_age_seconds: sharing
                .and_then(|sharing| sharing.sent_age())
                .map(|age| age.as_secs()),
            read_age_seconds: sharing
                .and_then(|sharing| sharing.read_age())
                .map(|age| age.as_secs()),
            follows: follows_sync_word(state, follows),
            follows_age_seconds: sync.synced_age().map(|age| age.as_secs()),
            follows_counts: sync.counts(),
        }
    }

    /// The counts of the last round, as both texts name them.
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

    /// The Hub fields of the Shield Activity dump.
    pub fn hub_fields(self) -> String {
        let mut fields = format!(
            "hub={} hub_age={} hub_sports={} hub_sharing={} hub_sent_age={} hub_read_age={} \
             hub_follows={} hub_follows_age={}",
            self.state,
            age(self.contact_age_seconds),
            self.sports,
            on_off(self.sharing),
            age(self.sent_age_seconds),
            age(self.read_age_seconds),
            self.follows,
            age(self.follows_age_seconds),
        );
        for (name, count) in self.follows_counted() {
            fields.push_str(&format!(" hub_follows_{name}={count}"));
        }
        fields
    }

    /// The Hub's lines of Copy diagnostics.
    pub(crate) fn copied_lines(self) -> Vec<String> {
        let mut lines = vec![
            format!("hub.state={}", self.state),
            format!("hub.contact-age-seconds={}", age(self.contact_age_seconds)),
            format!("hub.sports={}", self.sports),
            format!("hub.sharing={}", on_off(self.sharing)),
            format!("hub.sent-age-seconds={}", age(self.sent_age_seconds)),
            format!("hub.read-age-seconds={}", age(self.read_age_seconds)),
            format!("hub.follows={}", self.follows),
            format!("hub.follows-age-seconds={}", age(self.follows_age_seconds)),
        ];
        let counts = self.follows_counted().into_iter();
        lines.extend(counts.map(|(name, count)| format!("hub.follows-{name}={count}")));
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
    pub(crate) fn of(follows: &FollowsState) -> Self {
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
    pub fn follows_fields(self) -> String {
        format!(
            "follows={} follows_teams={} follows_phrases={} follows_records={} follows_waiting={}",
            self.state, self.teams, self.phrases, self.records, self.waiting,
        )
    }

    /// The Follows lines of Copy diagnostics.
    pub(crate) fn copied_lines(self) -> [String; 5] {
        [
            format!("follows.state={}", self.state),
            format!("follows.teams={}", self.teams),
            format!("follows.phrases={}", self.phrases),
            format!("follows.records={}", self.records),
            format!("follows.waiting={}", self.waiting),
        ]
    }
}

fn age(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "none".to_owned(), |age| age.to_string())
}

const fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

#[derive(Clone, Copy)]
pub struct WorkflowDiagnostics {
    pub search: SearchView,
    pub channel_results: usize,
    pub programme_results: usize,
    pub hidden_groups: usize,
    pub groups_open: bool,
    pub sources_open: bool,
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
        (Some(CarrierPosition::Follow(slot)), _) => format!("home:carriers:follow:{slot}"),
        (Some(CarrierPosition::Member(entry, member)), _) => {
            format!("home:carriers:{entry}:{member}")
        }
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
            screen: Shown::default().name(),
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

pub(crate) fn guide_diagnostics(
    shown: Shown,
    screen: &GuideScreen,
    home: &HomeScreen,
    focused_dock: Option<u32>,
    follows: Option<FollowsListFocus>,
) -> GuideDiagnostics {
    let home = home.diagnostics();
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
    let (focus, channel) = match shown {
        Shown::Home => (None, home.channel),
        Shown::Guide => (
            Some(focus),
            family
                .and_then(|index| screen.families().get(index))
                .map(|row| row.number()),
        ),
    };
    let focused_control = focused_dock.map_or((focus, channel, group_index), |number| {
        (Some("Dock"), Some(number), None)
    });
    let (focus, channel, group_index) =
        chooser_focus.map_or(focused_control, |(focus, row)| (Some(focus), None, row));
    GuideDiagnostics {
        screen: shown.name(),
        home,
        mode: screen.mode(),
        focus,
        follows,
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
use sparrow_tv_guide::setup::{SetupControl, SetupStep};
pub const fn step_name(step: SetupStep) -> &'static str {
    match step {
        SetupStep::Channels => "Channels",
        SetupStep::Guide => "Guide",
        SetupStep::Loading => "Loading",
        SetupStep::Failed(_) => "Failed",
        SetupStep::Found => "Found",
    }
}

pub const fn control_name(control: SetupControl) -> &'static str {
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
