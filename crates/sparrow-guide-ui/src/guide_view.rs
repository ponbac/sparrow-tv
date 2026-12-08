//! The shared Guide, laid out in profile layout units (see `layout`).

mod backdrop;
pub(super) use backdrop::BackdropMotion;
pub(crate) mod ambient;
pub(super) mod arrival;
pub(super) mod band;
pub(super) mod board;
mod carrier_sheet;
mod channel_icon;
mod follows_sheet;
mod glow;
mod group_slide;
mod groups;
pub(super) mod home;
mod layout;
pub use layout::FormFactor;
use layout::{BAND_TOP, CARD_GAP, GUTTER, POCKET_GUTTER, WatchGeometry};
pub(crate) use layout::{Layout, PocketClass, PocketMode, Pointer, Profile, contains};
pub(super) mod lane;
mod minute;
mod pocket;
pub(crate) use minute::{MinuteFrame, MinuteSample, MinuteTick};
pub(crate) use pocket::{
    PocketTool, idle_band, toolbar as pocket_toolbar, toolbar_hit as pocket_toolbar_hit,
    tools as pocket_tools,
};
pub(super) mod playback;
pub(super) mod playing_marker;
mod search_panel;
mod setup;
mod sources;
mod sources_mark;
pub(crate) use sources_mark::SourcesRefresh;
pub(super) mod timeline;

use std::sync::Arc;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use carrier_sheet::tests::assert_lines_fit as assert_carrier_lines_fit;
pub(super) use carrier_sheet::{
    CarrierHit, ENTRY_PITCH as CARRIER_PITCH, hit as carrier_sheet_hit, render as carrier_sheet,
    sheet_chip_lines as carrier_chip_lines,
};
#[cfg(test)]
pub(crate) use carrier_sheet::{
    DIM_LINE_SELECTOR as CARRIER_DIM_LINE, FEEDBACK_SELECTOR as CARRIER_FEEDBACK,
    SHEET_SELECTOR as CARRIER_SHEET, entry_detail as carrier_entry_detail,
    entry_selector as carrier_entry_selector, follow_selector as carrier_follow_selector,
};
pub(super) use channel_icon::family_icon;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use follows_sheet::tests::assert_lines_fit as assert_follows_lines_fit;
#[cfg(test)]
pub(crate) use follows_sheet::{
    EMPTY_SELECTOR as FOLLOWS_EMPTY_LINE, LINE_SELECTOR as FOLLOWS_SHEET_LINE,
    LIST_SELECTOR as FOLLOWS_LIST, SHEET_SELECTOR as FOLLOWS_SHEET,
    name_selector as follows_name_selector, removed_selector as follows_removed_selector,
    row_selector as follows_row_selector,
};
pub(super) use follows_sheet::{
    FollowsSheet, hit as follows_sheet_hit, pitch as follows_pitch, render as follows_sheet,
};
pub(crate) use group_slide::{GroupSlide, SlideFrame};
pub(super) use groups::{group_filter_rect, group_sheet, group_sheet_hit};
pub(crate) use lane::LaneViewport;
pub(super) use layout::SheetViewport;
pub(super) use search_panel::{
    SearchFrame, SearchHit, SearchPanel, SearchViewport, search_editor_rect, search_hit,
};
pub(super) use setup::{SetupPanel, render as setup_screen, setup_editor_rect, setup_hit};
#[cfg(all(test, target_os = "linux"))]
pub(super) use sources::tests::assert_lines_fit;
pub(super) use sources::{
    ClearHistoryControl, FollowsSection, HubPanel, HubSection, ShareLine, SheetContent,
    SourceFocus, SourcePanel, hub_actions_paired, scroll_source_sheet, source_editor_rect,
    source_focus_shown, source_sheet_hit, sources_sheet,
};
#[cfg(test)]
pub(super) use sources::{
    FOLLOWS_LINE_SELECTOR, HISTORY_LINE_SELECTOR, HUB_FAILURE_SELECTOR, SEE_FOLLOWS_SELECTOR,
    SHARE_LINE_SELECTOR, hub_selector,
};
pub(crate) use timeline::RailViewport;

use chrono::{DateTime, FixedOffset, Local, Utc};
use sparrow_core::{GuideProgramme, GuideWindowChannel};
use sparrow_tv_guide::{
    GuideFamily, VariantPreferences,
    guide_screen::{GuideScreen, ScreenFocus},
    preview::select_programme,
};

pub(super) const INK: u32 = 0x0a111e;
const PANEL: u32 = 0x0f1828;
const CELL: u32 = 0x131d30;
const WASH: u32 = 0x243858;
const CELL_ELAPSED: u32 = 0x1a2842;
const PLATE: u32 = 0x22324f;
const FOCUSED_PLATE: u32 = 0x39637a;
const TEXT: u32 = 0xeef3f8;
const DIM: u32 = 0xeef3f8b8;
const MUTE: u32 = 0xeef3f894;
const FAINT: u32 = 0xeef3f81f;
const ICE: u32 = 0x9fe0ff;
const ICE_ELAPSED: u32 = 0x78c8ee;
const ON_ICE: u32 = 0x06121c;
const ON_ICE_DIM: u32 = 0x06121cb8;
/// A control under the pointer on Desktop.
const CELL_HOVER: u32 = 0x17233a;
pub(super) const HOVER_EDGE: u32 = 0x9fe0ff47;

pub(super) const SAIRA: &str = "Sparrow Guide 92";
const SAIRA_PREVIEW: &str = "Sparrow Guide 72";
const SAIRA_TITLE: &str = "Sparrow Guide 80";
const SAIRA_NOTICE: &str = "Sparrow Guide 84";
const SAIRA_CLOCK: &str = "Sparrow Guide 100";
const SAIRA_NUMBER: &str = "Sparrow Guide 110";

fn layout_hover_fill() -> gpui::Rgba {
    gpui::rgb(CELL_HOVER)
}

/// The 1px rim on a control under the pointer. A control with its own border
/// recolors that to `HOVER_EDGE` instead, or it would show two outlines.
fn hover_rim(layout: Layout, radius: f32) -> gpui::Div {
    use gpui::{Styled, div};
    div()
        .absolute()
        .inset_0()
        .rounded(layout.px(radius))
        .border(gpui::px(1.))
        .border_color(gpui::rgba(HOVER_EDGE))
}

const CLOSE: &[u8] = include_bytes!("../assets/icons/close.svg");

/// A sheet's round close button. `bounds` places it; `idle` fills it unfocused.
fn close_button(layout: Layout, bounds: gpui::Div, focused: bool, idle: u32) -> gpui::Div {
    use gpui::{ParentElement, Styled, rgb};
    bounds
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(if focused { ICE } else { idle }))
        .child(layout.icon(CLOSE, 28., rgb(if focused { ON_ICE } else { TEXT })))
}

pub(super) struct GuideBand<'a> {
    pub(super) minute: MinuteFrame<'a>,
    pub(super) hover: Option<sparrow_tv_guide::guide_screen::ToolbarFocus>,
    pub(super) preview: Option<&'a PreviewSelection>,
    pub(super) description: Option<&'a gpui::SharedString>,
    pub(super) docked: bool,
    pub(super) inline_search: bool,
    pub(super) focus: ScreenFocus,
    pub(super) update_pill: Option<&'a str>,
    pub(super) update_badge: bool,
    pub(super) refresh: SourcesRefresh,
    /// Home is shown: the Switch control reads "Guide".
    pub(super) home: bool,
    /// The focused Home card, previewed in place of a Channel.
    pub(super) event: Option<&'a home::EventPreview>,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct PreviewSelection {
    pub(super) family: GuideFamily,
    cell: Option<usize>,
    preferences: Arc<VariantPreferences>,
}

impl PreviewSelection {
    pub(super) fn from_screen(screen: &GuideScreen) -> Option<Self> {
        Some(Self {
            family: screen.preview_family()?.clone(),
            cell: screen.preview_cell(),
            preferences: Arc::clone(screen.variant_preferences()),
        })
    }

    /// The focused Home Channel card's family, previewed as the Guide
    /// previews it: its live or next Programme.
    pub(super) fn from_family(family: &GuideFamily, preferences: &Arc<VariantPreferences>) -> Self {
        Self {
            family: family.clone(),
            cell: None,
            preferences: Arc::clone(preferences),
        }
    }

    pub(super) fn preferred_variant(&self) -> &GuideWindowChannel {
        self.family.preferred_variant(&self.preferences)
    }

    pub(super) fn programme(
        &self,
        now: DateTime<FixedOffset>,
    ) -> Option<(&GuideWindowChannel, &GuideProgramme)> {
        select_programme(&self.family, &self.preferences, self.cell, now.to_utc())
    }
}

fn programme_title(programme: &GuideProgramme) -> gpui::SharedString {
    if programme.title_truncated() {
        format!("{}…", programme.title()).into()
    } else {
        programme.title().into()
    }
}

pub(super) fn clock_time(instant: DateTime<Utc>) -> String {
    instant.with_timezone(&Local).format("%H:%M").to_string()
}
