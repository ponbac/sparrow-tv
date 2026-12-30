use sparrow_tv_guide::{
    PageStatus,
    group_chooser::{GroupChooserFocus, Step},
    guide_screen::{GuideMode, GuideScreen, LaneFocus, ScreenFocus, ToolbarFocus},
    now_focus::NowFocus,
    timeline_focus::TimelineFocus,
};
#[derive(Clone, Copy)]
pub struct GuideDiagnostics {
    pub mode: GuideMode,
    pub focus: &'static str,
    pub channel: Option<u32>,
    pub group_index: Option<usize>,
    pub programme_index: Option<usize>,
    pub pan_minutes: Option<i64>,
    pub first_row: usize,
    pub scroll_offset_units: u32,
    pub loaded_families: usize,
    pub page_status: Option<PageStatus>,
}

#[derive(Clone, Copy)]
pub struct WorkflowDiagnostics {
    pub home_open: bool,
    pub search_open: bool,
    pub own_results: usize,
    pub hidden_results: usize,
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
            home_open: false,
            search_open: false,
            own_results: 0,
            hidden_results: 0,
            hidden_groups: 0,
            groups_open: false,
            sources_open: false,
            editor_open: false,
            setup: "None",
            setup_focus: "None",
        }
    }
}

impl Default for GuideDiagnostics {
    fn default() -> Self {
        Self {
            mode: GuideMode::Now,
            focus: "None",
            channel: None,
            group_index: None,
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
    screen: &GuideScreen,
    focused_dock: Option<u32>,
) -> GuideDiagnostics {
    let chooser_focus = screen.group_chooser().map(|chooser| match chooser.focus() {
        GroupChooserFocus::Close => ("GroupClose", None),
        GroupChooserFocus::ResetOrder => ("GroupResetOrder", None),
        GroupChooserFocus::Filter => ("GroupFilter", None),
        GroupChooserFocus::ShowAll => ("GroupShowAll", None),
        GroupChooserFocus::HideAll => ("GroupHideAll", None),
        GroupChooserFocus::Pick(row) => ("GroupPick", Some(row)),
        GroupChooserFocus::Move(Step::Up, row) => ("GroupMoveUp", Some(row)),
        GroupChooserFocus::Move(Step::Down, row) => ("GroupMoveDown", Some(row)),
        GroupChooserFocus::Toggle(row) => ("GroupToggle", Some(row)),
    });
    let (focus, family, group_index, programme_index) = match screen.focus() {
        ScreenFocus::None => ("None", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Home) => ("Home", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Guide) => ("Guide", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Interests) => ("Interests", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Search) => ("Search", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Update) => ("Update", None, None, None),
        ScreenFocus::Toolbar(ToolbarFocus::Sources) => ("Sources", None, None, None),
        ScreenFocus::GroupLane(LaneFocus::Phase) => ("Phase", None, None, None),
        ScreenFocus::GroupLane(LaneFocus::All) => ("All", None, None, None),
        ScreenFocus::GroupLane(LaneFocus::Group(index)) => ("Group", None, Some(index), None),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups) => ("ChooseGroups", None, None, None),
        ScreenFocus::Board(NowFocus::Channel(family))
        | ScreenFocus::TimelineBoard(TimelineFocus::Channel(family)) => {
            ("Channel", Some(family), None, None)
        }
        ScreenFocus::TimelineBoard(TimelineFocus::Programme { family, cell }) => {
            ("Programme", Some(family), None, Some(cell))
        }
        ScreenFocus::Board(NowFocus::Retry) | ScreenFocus::TimelineBoard(TimelineFocus::Retry) => {
            ("Retry", None, None, None)
        }
    };
    let channel = family
        .and_then(|index| screen.families().get(index))
        .map(|row| row.number());
    let focused_control = focused_dock.map_or((focus, channel, group_index), |number| {
        ("Dock", Some(number), None)
    });
    let (focus, channel, group_index) =
        chooser_focus.map_or(focused_control, |(focus, row)| (focus, None, row));
    GuideDiagnostics {
        mode: screen.mode(),
        focus,
        channel,
        group_index,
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
