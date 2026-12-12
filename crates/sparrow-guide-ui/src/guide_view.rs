//! The shared Guide, laid out in profile layout units (see `layout`).

pub(super) mod backdrop;
pub(super) use backdrop::BackdropMotion;
pub(crate) mod ambient;
pub(super) mod arrival;
pub(super) mod band;
pub(super) mod board;
mod channel_icon;
mod glow;
mod group_slide;
mod groups;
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

pub(super) use channel_icon::family_icon;
pub(crate) use group_slide::{GroupSlide, SlideFrame};
pub(super) use groups::{GroupViewport, group_filter_rect, group_sheet, group_sheet_hit};
pub(crate) use lane::LaneViewport;
pub(super) use search_panel::{
    SearchFrame, SearchHit, SearchPanel, SearchViewport, search_editor_rect, search_hit,
};
pub(super) use setup::{SetupPanel, render as setup_screen, setup_editor_rect, setup_hit};
pub(super) use sources::{
    SourceFocus, SourcePanel, scroll_source_sheet, source_editor_rect, source_sheet_hit,
    sources_sheet,
};
pub(crate) use timeline::RailViewport;

use chrono::{DateTime, FixedOffset, Local, Utc};
use sparrow_core::{GuideProgramme, GuideWindowChannel};
use sparrow_tv_guide::{
    GuideFamily, VariantPreferences,
    guide_screen::{GuideScreen, ScreenFocus},
    preview::select_programme,
};

pub(super) const INK: u32 = 0x100f1e;
const SCRIM: u32 = 0x090812;
const PANEL: u32 = 0x171527;
const CELL: u32 = 0x1c1b31;
const WASH: u32 = 0x514380;
const CARD_HOVER: u32 = 0x24223c;
const CELL_ELAPSED: u32 = 0x2b2947;
pub(super) const PLATE: u32 = 0x383353;
const FOCUSED_PLATE: u32 = 0x584c7a;
pub const TEXT: u32 = 0xeef3f8;
const DIM: u32 = TEXT << 8 | 0xb8;
const MUTE: u32 = TEXT << 8 | 0x94;
const FAINT: u32 = TEXT << 8 | 0x1f;
pub const ACCENT: u32 = 0xd1c1ff;
const PROGRESS: u32 = 0xff986a;
const ACCENT_ELAPSED: u32 = 0xb29af4;
const ON_ACCENT: u32 = 0x191332;
const ON_ACCENT_DIM: u32 = ON_ACCENT << 8 | 0xcc;
/// A control under the pointer on Desktop.
const CELL_HOVER: u32 = 0x3c345d;
pub(super) const HOVER_EDGE: u32 = ACCENT << 8 | 0x47;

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
        .bg(rgb(if focused { ACCENT } else { idle }))
        .child(layout.icon(CLOSE, 28., rgb(if focused { ON_ACCENT } else { TEXT })))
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
