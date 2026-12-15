//! Read-only presentation of the two television Search surfaces.

use std::ops::Range;

use chrono::{DateTime, Utc};
use gpui::{BoxShadow, Div, div, linear_color_stop, linear_gradient, prelude::*, rgb, rgba};
use sparrow_core::{ChannelIcon, ProgrammeSearchHit};
use sparrow_tv_guide::{
    GuideFamily,
    search::{SearchChannelRow, SearchState, SearchStatus, SearchView},
    time::minutes_left,
};

use crate::{channel_icons::ChannelIcons, search_flow::SearchFocus};

use super::playing_marker::{PlayingMarker, mark_row};
use super::{
    ACCENT, CELL, CELL_ELAPSED, CLOSE, DIM, FAINT, INK, Layout, MUTE, ON_ACCENT, ON_ACCENT_DIM,
    PANEL, SAIRA, TEXT,
    band::{BAND_TOP, TOOLBAR_HEIGHT, panel_bounds},
    board::quality_chip,
    channel_icon::{Plate, plate},
    clock_time,
    layout::RowScroll,
    programme_title,
};

const SEARCH: &[u8] = include_bytes!("../../../sparrow-guide-session/assets/icons/search.svg");
const SEARCH_AGAIN: &[u8] =
    include_bytes!("../../../sparrow-guide-session/assets/icons/search-again.svg");
const RESULT_TITLE: &str = "Sparrow Guide 84";
const DESK_TITLE: &str = "Sparrow Guide 76";

// The toolbar's Sources control, tabular clock, and gaps.
pub(super) const INLINE_TRAILING_WIDTH: f32 = 259.4;
const INLINE_TEXT_LEFT: f32 = 54.;
const INLINE_CLEAR_INSET: f32 = 50.;
const INLINE_POPUP_Y: f32 = BAND_TOP + TOOLBAR_HEIGHT + 14.;
const INLINE_ROW_HEIGHT: f32 = 56.;
const INLINE_PITCH: f32 = INLINE_ROW_HEIGHT + 2.;
const INLINE_PADDING: f32 = 8.;

const DESK_PADDING: f32 = 30.;
const DESK_FILTER_Y: f32 = 126.2;
const DESK_FILTER_HEIGHT: f32 = 56.;
const DESK_LIST_Y: f32 = DESK_FILTER_Y + DESK_FILTER_HEIGHT + 18.;
const DESK_ROW_HEIGHT: f32 = 78.;
const DESK_PITCH: f32 = DESK_ROW_HEIGHT + 4.;
const DESK_FOOTER_SPACE: f32 = 96.;
const INCLUDE_WIDTH: f32 = 140.6;
/// The Desk notice reserves two lines for its message above the retry button.
const DESK_NOTICE_TOP: f32 = 12.;
const DESK_NOTICE_HEIGHT: f32 = 48.;
const DESK_BUTTON_HEIGHT: f32 = 44.;
const DESK_RETRY_WIDTH: f32 = 170.;

pub(in super::super) struct SearchPanel<'a> {
    pub(in super::super) marker: Option<&'a PlayingMarker>,
    pub(in super::super) state: &'a SearchState,
    pub(in super::super) display_term: &'a str,
    pub(in super::super) focus: SearchFocus,
    pub(in super::super) editing: bool,
    pub(in super::super) has_exclusions: bool,
    pub(in super::super) docked: bool,
    pub(in super::super) update_pill: bool,
    pub(in super::super) families: &'a [GuideFamily],
    pub(in super::super) now: DateTime<Utc>,
}

pub(in super::super) struct SearchViewport {
    inline_scroll: RowScroll,
    desk_scroll: RowScroll,
    /// Cleared by the scroll wheel; the next key press reveals focus again.
    follow_focus: bool,
}

impl Default for SearchViewport {
    fn default() -> Self {
        Self {
            inline_scroll: RowScroll::default(),
            desk_scroll: RowScroll::default(),
            follow_focus: true,
        }
    }
}

impl SearchViewport {
    pub(in super::super) fn scroll(&mut self, view: SearchView, rows: f32) {
        let scroll = match view {
            SearchView::Inline => &mut self.inline_scroll,
            SearchView::Desk => &mut self.desk_scroll,
            SearchView::Closed => return,
        };
        scroll.advance(rows);
        self.follow_focus = false;
    }

    pub(in super::super) fn follow_focus(&mut self) {
        self.follow_focus = true;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum SearchHit {
    Control(SearchFocus),
    Empty,
    Scrim,
}

/// Hit-tests Search in layout units using the geometry drawn by `SearchFrame`.
pub(in super::super) fn search_hit(
    layout: Layout,
    panel: &SearchPanel<'_>,
    viewport: &SearchViewport,
    [x, y]: [f32; 2],
) -> SearchHit {
    let focus = match panel.state.view() {
        SearchView::Closed => None,
        SearchView::Inline => {
            let geometry = InlineGeometry::new(layout, panel.docked, panel.update_pill);
            if super::contains(
                [geometry.x, BAND_TOP, geometry.width, geometry.field_height],
                [x, y],
            ) {
                let clear = !panel.display_term.is_empty()
                    && x >= geometry.x + geometry.width - INLINE_CLEAR_INSET;
                return SearchHit::Control(if clear {
                    SearchFocus::Clear
                } else {
                    SearchFocus::Field
                });
            }
            let rows = inline_rows(panel.state, panel.display_term);
            let list_y = y - INLINE_POPUP_Y;
            let list_x = x - geometry.popup_x;
            if rows.is_empty()
                || !(0. ..geometry.popup_width).contains(&list_x)
                || !(0. ..inline_height(layout, rows.len())).contains(&list_y)
            {
                return SearchHit::Scrim;
            }
            let offset =
                list_y - (INLINE_PADDING - 1.) + viewport.inline_scroll.clipped(INLINE_PITCH);
            let slot = (offset / INLINE_PITCH).floor();
            if !(INLINE_PADDING..geometry.popup_width - INLINE_PADDING).contains(&list_x)
                || slot < 0.
                || offset - slot * INLINE_PITCH >= INLINE_ROW_HEIGHT
            {
                return SearchHit::Empty;
            }
            rows.get(viewport.inline_scroll.first() + slot as usize)
                .and_then(InlineRow::focus)
        }
        SearchView::Desk => {
            let x = x - desk_x(layout);
            let width = layout.sheet_width();
            if !(0. ..width).contains(&x) || !(0. ..layout.height).contains(&y) {
                return SearchHit::Scrim;
            }
            if (width - 78. ..width - 30.).contains(&x) && (30. ..78.).contains(&y) {
                return SearchHit::Control(SearchFocus::Close);
            }
            let x = x - DESK_PADDING;
            if (DESK_FILTER_Y..DESK_FILTER_Y + DESK_FILTER_HEIGHT).contains(&y) {
                let field = desk_field_width(layout, panel.state, panel.has_exclusions);
                let content_width = desk_content_width(layout);
                if (0. ..field).contains(&x) {
                    return SearchHit::Control(SearchFocus::Field);
                }
                if panel.has_exclusions
                    && (content_width - INCLUDE_WIDTH..content_width).contains(&x)
                {
                    return SearchHit::Control(SearchFocus::IncludeHidden);
                }
                return SearchHit::Empty;
            }
            let offset = y - DESK_LIST_Y;
            if offset < 0. || !(0. ..desk_content_width(layout)).contains(&x) {
                return SearchHit::Empty;
            }
            if desk_retry_label(panel.state.status()).is_some() {
                super::contains(DESK_RETRY_BOUNDS, [x, offset]).then_some(SearchFocus::Retry)
            } else {
                let rows = panel.state.channels();
                let offset = offset + viewport.desk_scroll.clipped(DESK_PITCH);
                let index = viewport.desk_scroll.first() + (offset / DESK_PITCH) as usize;
                match rows.get(index) {
                    Some(row) if offset % DESK_PITCH <= DESK_ROW_HEIGHT => {
                        Some(SearchFocus::Channel(row.channel().number()))
                    }
                    None if index == rows.len() && panel.state.has_more() => {
                        Some(SearchFocus::More)
                    }
                    _ => None,
                }
            }
        }
    };
    focus.map_or(SearchHit::Empty, SearchHit::Control)
}

/// The Desk notice's retry button, relative to the result list.
const DESK_RETRY_BOUNDS: [f32; 4] = [
    0.,
    DESK_NOTICE_TOP + DESK_NOTICE_HEIGHT + 10.,
    DESK_RETRY_WIDTH,
    DESK_BUTTON_HEIGHT,
];

/// A Desk that cannot list results offers to search again.
fn desk_retry_label(status: SearchStatus) -> Option<&'static str> {
    match status {
        SearchStatus::Failed => Some("Try again"),
        SearchStatus::ReconcileGeneration => Some("Search again"),
        _ => None,
    }
}

fn desk_x(layout: Layout) -> f32 {
    layout.width - layout.sheet_width()
}

fn desk_content_width(layout: Layout) -> f32 {
    layout.sheet_width() - DESK_PADDING * 2.
}

pub(in super::super) struct SearchFrame<'a> {
    layout: Layout,
    panel: SearchPanel<'a>,
    rows: SearchRows<'a>,
}

enum SearchRows<'a> {
    Closed,
    Inline(Vec<InlineRow<'a>>, Option<SearchSlice>),
    Desk(Option<SearchSlice>),
}

impl<'a> SearchFrame<'a> {
    pub(in super::super) fn new(
        layout: Layout,
        panel: SearchPanel<'a>,
        viewport: &mut SearchViewport,
    ) -> Self {
        let focus = viewport.follow_focus.then_some(panel.focus);
        let rows = match panel.state.view() {
            SearchView::Closed => {
                *viewport = SearchViewport::default();
                SearchRows::Closed
            }
            SearchView::Inline => {
                viewport.desk_scroll = RowScroll::default();
                let rows = inline_rows(panel.state, panel.display_term);
                let slice = (!rows.is_empty())
                    .then(|| inline_slice(layout, focus, &rows, viewport.inline_scroll));
                viewport.inline_scroll =
                    slice.as_ref().map_or_else(RowScroll::default, |s| s.scroll);
                SearchRows::Inline(rows, slice)
            }
            SearchView::Desk => {
                viewport.inline_scroll = RowScroll::default();
                let slice = (panel.state.status() == SearchStatus::Ready).then(|| {
                    desk_slice(
                        layout,
                        focus,
                        panel.state.channels(),
                        panel.state.has_more(),
                        viewport.desk_scroll,
                    )
                });
                viewport.desk_scroll = slice.as_ref().map_or_else(RowScroll::default, |s| s.scroll);
                SearchRows::Desk(slice)
            }
        };
        Self {
            layout,
            panel,
            rows,
        }
    }

    pub(in super::super) fn visible_icons(&self) -> Vec<&'a ChannelIcon> {
        match &self.rows {
            SearchRows::Inline(rows, Some(slice)) => rows[slice.visible.clone()]
                .iter()
                .filter_map(InlineRow::icon)
                .collect(),
            SearchRows::Desk(Some(slice)) => self.panel.state.channels()[slice.visible.clone()]
                .iter()
                .filter_map(|hit| hit.channel().icon())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(in super::super) fn render(self, icons: &ChannelIcons) -> Option<Div> {
        match self.rows {
            SearchRows::Closed => None,
            SearchRows::Inline(rows, slice) => {
                Some(inline(self.layout, &self.panel, &rows, slice, icons))
            }
            SearchRows::Desk(slice) => Some(desk(self.layout, &self.panel, slice, icons)),
        }
    }
}

struct InlineGeometry {
    x: f32,
    width: f32,
    field_height: f32,
    /// The result popup. On compact Pocket it spans the content width, wider
    /// than the field the toolbar buttons squeeze.
    popup_x: f32,
    popup_width: f32,
}

impl InlineGeometry {
    fn new(layout: Layout, docked: bool, update_pill: bool) -> Self {
        // The compact Pocket toolbar keeps its buttons right of the field.
        let compact = layout.compact_pocket();
        let (x, toolbar_width, trailing) = if compact {
            (
                super::POCKET_GUTTER,
                layout.width - 2. * super::POCKET_GUTTER,
                super::pocket::TRAILING_WIDTH,
            )
        } else {
            let (x, width) = panel_bounds(layout, docked);
            let pill = if update_pill {
                super::band::UPDATE_PILL_RESERVED
            } else {
                0.
            };
            (x, width, INLINE_TRAILING_WIDTH + pill)
        };
        let width = (toolbar_width - trailing).max(0.);
        Self {
            x,
            width,
            field_height: (layout.height - BAND_TOP).clamp(0., TOOLBAR_HEIGHT),
            popup_x: x,
            popup_width: if compact {
                toolbar_width.max(0.)
            } else {
                width
            },
        }
    }

    fn editor_rect(&self, scale: f32) -> [i32; 4] {
        let physical = |length: f32| (length * scale).round() as i32;
        let left = physical(self.x + INLINE_TEXT_LEFT);
        let top = physical(BAND_TOP);
        [
            left,
            top,
            (physical(self.x + self.width - INLINE_CLEAR_INSET) - left).max(0),
            physical(BAND_TOP + self.field_height) - top,
        ]
    }
}

/// The native editor takes the text area while GPUI keeps the surrounding field.
pub(in super::super) fn search_editor_rect(
    layout: Layout,
    pixel_scale: f32,
    state: &SearchState,
    has_exclusions: bool,
    docked: bool,
    update_pill: bool,
) -> [i32; 4] {
    let scale = layout.unit * pixel_scale;
    match state.view() {
        SearchView::Closed => [0; 4],
        SearchView::Inline => InlineGeometry::new(layout, docked, update_pill).editor_rect(scale),
        SearchView::Desk => [
            desk_x(layout) + DESK_PADDING + 55.,
            DESK_FILTER_Y,
            (desk_field_width(layout, state, has_exclusions) - 76.).max(0.),
            DESK_FILTER_HEIGHT,
        ]
        .map(|length| (length * scale).round() as i32),
    }
}

fn inline(
    layout: Layout,
    panel: &SearchPanel<'_>,
    rows: &[InlineRow<'_>],
    slice: Option<SearchSlice>,
    icons: &ChannelIcons,
) -> Div {
    let mut overlay = div().absolute().inset_0();
    let geometry = InlineGeometry::new(layout, panel.docked, panel.update_pill);
    if let Some(slice) = slice {
        overlay = overlay
            .bg(rgba(INK << 8 | 0xb8))
            .child(inline_popup(layout, &geometry, panel, rows, slice, icons));
    }
    let field_focus = panel.focus == SearchFocus::Field || panel.editing;
    let rim = if field_focus { 3. } else { 0. };
    let field = field(
        layout,
        layout.rect(geometry.x, BAND_TOP, geometry.width, geometry.field_height),
        panel,
        field_focus,
        false,
    )
    .when(!panel.display_term.is_empty(), |field| {
        let clear_focus = panel.focus == SearchFocus::Clear;
        field.child(
            layout
                .rect(
                    geometry.width - INLINE_CLEAR_INSET - rim,
                    8. - rim,
                    42.,
                    42.,
                )
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(clear_focus, |clear| clear.bg(rgb(ACCENT)))
                .child(layout.icon(
                    CLOSE,
                    20.,
                    if clear_focus {
                        rgb(ON_ACCENT)
                    } else {
                        rgba(DIM)
                    },
                )),
        )
    });
    overlay.child(field)
}

enum InlineRow<'a> {
    Desk,
    Retry,
    Channel(&'a SearchChannelRow),
    Programme(usize, &'a ProgrammeSearchHit),
    Notice(&'static str),
}

impl<'a> InlineRow<'a> {
    fn focus(&self) -> Option<SearchFocus> {
        match self {
            Self::Desk => Some(SearchFocus::Desk),
            Self::Retry => Some(SearchFocus::Retry),
            Self::Channel(row) => Some(SearchFocus::Channel(row.channel().number())),
            Self::Programme(index, _) => Some(SearchFocus::Programme(*index)),
            Self::Notice(_) => None,
        }
    }

    fn icon(&self) -> Option<&'a ChannelIcon> {
        match self {
            Self::Channel(hit) => hit.channel().icon(),
            Self::Programme(_, hit) => hit.channel().icon(),
            _ => None,
        }
    }
}

fn inline_rows<'a>(state: &'a SearchState, term: &str) -> Vec<InlineRow<'a>> {
    use SearchStatus::*;
    let status = state.status();
    if term.trim().is_empty() || status == Idle {
        return Vec::new();
    }
    if matches!(status, Invalid | Unavailable) {
        return status_text(status, SearchView::Inline)
            .map(InlineRow::Notice)
            .into_iter()
            .collect();
    }

    let mut rows = Vec::with_capacity(18);
    if status == ReconcileGeneration {
        rows.push(InlineRow::Retry);
    }
    rows.push(InlineRow::Desk);
    if status == Ready {
        rows.extend(state.channels().iter().map(InlineRow::Channel));
        rows.extend(
            state
                .programmes()
                .iter()
                .enumerate()
                .map(|(index, hit)| InlineRow::Programme(index, hit)),
        );
    } else if let Some(message) = status_text(status, SearchView::Inline) {
        rows.push(InlineRow::Notice(message));
    }
    rows
}

struct SearchSlice {
    height: f32,
    scroll: RowScroll,
    visible: Range<usize>,
    rendered: Range<usize>,
}

fn inline_height(layout: Layout, row_count: usize) -> f32 {
    let all_rows = row_count as f32 * INLINE_PITCH - 2.;
    let available = (layout.height - INLINE_POPUP_Y).clamp(0., 720.);
    (all_rows + INLINE_PADDING * 2.).min(available)
}

fn inline_slice(
    layout: Layout,
    focus: Option<SearchFocus>,
    rows: &[InlineRow<'_>],
    mut scroll: RowScroll,
) -> SearchSlice {
    let height = inline_height(layout, rows.len());
    let capacity = ((height - INLINE_PADDING * 2. + 2.) / INLINE_PITCH)
        .floor()
        .max(1.) as usize;
    let target = focus.and_then(|focus| rows.iter().position(|row| row.focus() == Some(focus)));
    scroll.reveal(rows.len(), capacity, target);
    let first = scroll.first();
    let clipped = scroll.clipped(INLINE_PITCH);
    let visible_rows = ((height - (INLINE_PADDING - 1.) + clipped) / INLINE_PITCH).ceil() as usize;
    let rendered_end = (first + capacity + 1 + usize::from(clipped > 0.)).min(rows.len());
    SearchSlice {
        height,
        scroll,
        visible: first..(first + visible_rows).min(rendered_end),
        rendered: first..rendered_end,
    }
}

fn inline_popup(
    layout: Layout,
    geometry: &InlineGeometry,
    panel: &SearchPanel<'_>,
    rows: &[InlineRow<'_>],
    slice: SearchSlice,
    icons: &ChannelIcons,
) -> Div {
    layout
        .rect(
            geometry.popup_x,
            INLINE_POPUP_Y,
            geometry.popup_width,
            slice.height,
        )
        .rounded(layout.px(12.))
        .bg(rgb(PANEL))
        .shadow(vec![
            BoxShadow::new(layout.px(0.), layout.px(24.), rgba(0x00000073).into())
                .blur_radius(layout.px(60.)),
        ])
        .border(layout.px(1.))
        .border_color(rgba(FAINT))
        .overflow_hidden()
        .children(rows[slice.rendered].iter().enumerate().map(|(row, item)| {
            let y = INLINE_PADDING - 1. + row as f32 * INLINE_PITCH
                - slice.scroll.clipped(INLINE_PITCH);
            let row_rect = layout.rect(
                INLINE_PADDING - 1.,
                y,
                geometry.popup_width - INLINE_PADDING * 2.,
                INLINE_ROW_HEIGHT,
            );
            inline_row(
                layout,
                row_rect,
                item,
                item.focus() == Some(panel.focus),
                icons,
                panel.marker,
            )
        }))
}

fn inline_row(
    layout: Layout,
    row: Div,
    item: &InlineRow<'_>,
    focused: bool,
    icons: &ChannelIcons,
    marker: Option<&PlayingMarker>,
) -> Div {
    let tint = match item {
        InlineRow::Channel(hit) => marker.and_then(|marker| marker.tint(hit.variants().iter())),
        _ => None,
    };
    let ink = if focused { rgb(ON_ACCENT) } else { rgb(TEXT) };
    let supporting = if focused {
        rgba(ON_ACCENT_DIM)
    } else {
        rgba(DIM)
    };
    let icon = item.icon().and_then(|location| icons.get(location));
    let (lead, name, detail) = match item {
        InlineRow::Desk => (
            action_icon(layout, SEARCH, supporting),
            result_title(layout, "Open full channel search", ink),
            "All matches".to_owned(),
        ),
        InlineRow::Retry => (
            action_icon(layout, SEARCH_AGAIN, supporting),
            result_title(layout, "Search again", ink),
            "Reload channels".to_owned(),
        ),
        InlineRow::Channel(hit) => (
            plate(
                layout,
                Plate::InlineSearch,
                hit.channel().number(),
                focused,
                icon,
            ),
            channel_title(layout, hit, focused, ink, icon.is_some()),
            group_name(hit.channel().group()).to_owned(),
        ),
        InlineRow::Programme(_, hit) => (
            plate(
                layout,
                Plate::InlineSearch,
                hit.channel().number(),
                focused,
                icon,
            ),
            result_title(layout, hit.title(), ink),
            format!(
                "{}, {} to {}",
                hit.channel().name(),
                clock_time(hit.starts_at()),
                clock_time(hit.ends_at()),
            ),
        ),
        InlineRow::Notice(message) => {
            return row.flex().items_center().px(layout.px(18.)).child(
                layout
                    .text(SAIRA, 18., 24., 400.)
                    .text_color(rgba(DIM))
                    .child(*message),
            );
        }
    };
    mark_row(row, layout, tint, focused, INLINE_ROW_HEIGHT, rgb)
        .rounded(layout.px(8.))
        .pl(layout.px(7.))
        .pr(layout.px(18.))
        .gap(layout.px(16.))
        .flex()
        .items_center()
        .child(lead)
        .child(div().min_w_0().flex_1().child(name))
        .child(
            layout
                .text(SAIRA, 16., 22., 400.)
                .max_w(layout.px(336.))
                .text_color(supporting)
                .truncate()
                .child(detail),
        )
}

fn desk(
    layout: Layout,
    panel: &SearchPanel<'_>,
    slice: Option<SearchSlice>,
    icons: &ChannelIcons,
) -> Div {
    let close_focus = panel.focus == SearchFocus::Close;
    let filter_width = desk_field_width(layout, panel.state, panel.has_exclusions);
    let toolbar = layout
        .rect(
            DESK_PADDING,
            DESK_FILTER_Y,
            desk_content_width(layout),
            DESK_FILTER_HEIGHT,
        )
        .flex()
        .items_center()
        .gap(layout.px(18.))
        .pl(layout.px(filter_width + 18.))
        .child(desk_tally(layout, panel.state))
        .when(panel.has_exclusions, |toolbar| {
            let include = panel.state.include_hidden();
            toolbar.child(desk_button(
                layout,
                div().w(layout.px(INCLUDE_WIDTH)),
                "Include hidden",
                panel.focus == SearchFocus::IncludeHidden,
                include,
            ))
        });

    let list = desk_list(layout, panel, slice, icons);
    let sheet = layout
        .rect(desk_x(layout), 0., layout.sheet_width(), layout.height)
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .shadow(vec![
            BoxShadow::new(layout.px(-30.), layout.px(0.), rgba(0x00000066).into())
                .blur_radius(layout.px(60.)),
        ])
        .child(
            layout
                .rect(DESK_PADDING, 30., desk_content_width(layout) - 72., 80.)
                .child(
                    layout
                        .text(DESK_TITLE, 40., 42., 700.)
                        .child("Find a channel"),
                )
                .child(
                    layout
                        .text(SAIRA, 18., 25.2, 400.)
                        .mt(layout.px(8.))
                        .text_color(rgba(DIM))
                        .child("Search every channel by name. Hidden groups are left out."),
                ),
        )
        .child(
            layout
                .rect(layout.sheet_width() - 78., 30., 48., 48.)
                .rounded_full()
                .bg(rgb(if close_focus { ACCENT } else { CELL }))
                .flex()
                .items_center()
                .justify_center()
                .child(layout.icon(CLOSE, 22., rgb(if close_focus { ON_ACCENT } else { TEXT }))),
        )
        .child(toolbar)
        .child(field(
            layout,
            layout.rect(
                DESK_PADDING,
                DESK_FILTER_Y,
                filter_width,
                DESK_FILTER_HEIGHT,
            ),
            panel,
            panel.focus == SearchFocus::Field || panel.editing,
            true,
        ))
        .child(list);
    div()
        .absolute()
        .inset_0()
        .bg(rgba(super::SCRIM << 8 | 0xb3))
        .child(sheet)
}

fn desk_field_width(layout: Layout, state: &SearchState, has_exclusions: bool) -> f32 {
    // Advances measured from the bundled Saira 92 at 16 units. Digits are tabular.
    let digits = |count: usize| {
        count
            .checked_ilog10()
            .map_or(1., |length| (length + 1) as f32)
    };
    let mut tally = 43.84 + 9.25 * digits(state.channels().len());
    if state.hidden_count() != 0 {
        tally += 57.6 + 9.25 * digits(state.hidden_count());
    }
    let controls = if has_exclusions {
        18. + INCLUDE_WIDTH
    } else {
        0.
    };
    (desk_content_width(layout) - tally - 18. - controls).max(0.)
}

fn desk_tally(layout: Layout, state: &SearchState) -> Div {
    let count = |value: usize| {
        layout
            .text(SAIRA, 16., 24., 600.)
            .text_color(rgb(TEXT))
            .child(value.to_string())
    };
    layout
        .text(SAIRA, 16., 24., 400.)
        .text_color(rgba(DIM))
        .flex_none()
        .flex()
        .items_center()
        .child(count(state.channels().len()))
        .child(" found")
        .when(state.hidden_count() != 0, |tally| {
            tally
                .child(", ")
                .child(count(state.hidden_count()))
                .child(" hidden")
        })
}

fn desk_slice(
    layout: Layout,
    focus: Option<SearchFocus>,
    rows: &[SearchChannelRow],
    has_more: bool,
    mut scroll: RowScroll,
) -> SearchSlice {
    let height = (layout.height - DESK_LIST_Y).max(0.);
    let capacity = ((height - DESK_FOOTER_SPACE + 4.) / DESK_PITCH)
        .floor()
        .max(1.) as usize;
    let target = match focus {
        Some(SearchFocus::Channel(number)) => {
            rows.iter().position(|row| row.channel().number() == number)
        }
        Some(SearchFocus::More) if has_more => Some(rows.len()),
        _ => None,
    };
    scroll.reveal(rows.len() + 1, capacity, target);
    let first = scroll.first();
    let visible_rows = ((height + scroll.clipped(DESK_PITCH)) / DESK_PITCH).ceil() as usize;
    SearchSlice {
        height,
        scroll,
        visible: first..(first + visible_rows).min(rows.len()),
        rendered: first..(first + visible_rows + 1).min(rows.len()),
    }
}

fn desk_list(
    layout: Layout,
    panel: &SearchPanel<'_>,
    slice: Option<SearchSlice>,
    icons: &ChannelIcons,
) -> Div {
    let height = (layout.height - DESK_LIST_Y).max(0.);
    let list = layout
        .rect(
            DESK_PADDING,
            DESK_LIST_Y,
            desk_content_width(layout),
            height,
        )
        .overflow_hidden();
    let Some(slice) = slice else {
        let status = panel.state.status();
        let message = layout
            .text(SAIRA, 17., 24., 500.)
            .text_color(rgba(DIM))
            .child(status_text(status, SearchView::Desk).unwrap_or_default());
        return match desk_retry_label(status) {
            // The message keeps to its two lines so the button has one place.
            Some(label) => {
                let [x, y, width, _] = DESK_RETRY_BOUNDS;
                list.child(
                    layout
                        .rect(
                            0.,
                            DESK_NOTICE_TOP,
                            desk_content_width(layout),
                            DESK_NOTICE_HEIGHT,
                        )
                        .flex()
                        .flex_col()
                        .justify_end()
                        .child(message),
                )
                .child(desk_button(
                    layout,
                    layout.rect(x, y, width, DESK_BUTTON_HEIGHT),
                    label,
                    panel.focus == SearchFocus::Retry,
                    false,
                ))
            }
            None => list.child(div().pt(layout.px(DESK_NOTICE_TOP)).child(message)),
        };
    };
    let rows = panel.state.channels();
    let clipped = slice.scroll.clipped(DESK_PITCH);
    let footer_y = (rows.len() - slice.scroll.first()) as f32 * DESK_PITCH + 8. - clipped;
    list.children(rows[slice.rendered].iter().enumerate().map(|(index, hit)| {
        desk_row(layout, panel, hit, index as f32 * DESK_PITCH - clipped, icons)
    }))
    .when(footer_y < height, |list| {
        list.child(
            layout.rect(0., footer_y, desk_content_width(layout), 44.).child(
                if panel.state.has_more() {
                    desk_button(
                        layout,
                        div(),
                        if panel.state.loading_more() { "Loading more channels…" } else { "More channels" },
                        panel.focus == SearchFocus::More,
                        false,
                    )
                } else {
                    layout
                        .text(SAIRA, 16., 22.4, 400.)
                        .px(layout.px(10.))
                        .text_color(rgba(MUTE))
                        .child("That is every channel found. To search again, go up to the search field and press OK.")
                },
            ),
        )
    })
    .child(
        layout.rect(0., (height - 84.).max(0.), desk_content_width(layout), 84.)
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgba(PANEL << 8), 0.),
                linear_color_stop(rgb(PANEL), 0.7),
            )),
    )
}

fn desk_row(
    layout: Layout,
    panel: &SearchPanel<'_>,
    hit: &SearchChannelRow,
    y: f32,
    icons: &ChannelIcons,
) -> Div {
    let number = hit.channel().number();
    let focused = panel.focus == SearchFocus::Channel(number);
    let supporting = if focused {
        rgba(ON_ACCENT_DIM)
    } else {
        rgba(DIM)
    };
    let icon = hit
        .channel()
        .icon()
        .and_then(|location| icons.get(location));
    let now = panel
        .families
        .binary_search_by_key(&number, GuideFamily::number)
        .ok()
        .and_then(|index| hit.programme_on_now(&panel.families[index], panel.now));
    let tint = panel
        .marker
        .and_then(|marker| marker.tint(hit.variants().iter()));
    let ink = if focused { rgb(ON_ACCENT) } else { rgb(TEXT) };
    layout
        .rect(0., y, desk_content_width(layout), DESK_ROW_HEIGHT)
        .rounded(layout.px(8.))
        .bg(rgb(CELL))
        .map(|row| mark_row(row, layout, tint, focused, DESK_ROW_HEIGHT, rgb))
        .flex()
        .items_center()
        .pl(layout.px(10.))
        .pr(layout.px(21.))
        .gap(layout.px(12.))
        .child(plate(layout, Plate::SearchDesk, number, focused, icon).mr(layout.px(4.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(layout.px(8.))
                .child(channel_title(layout, hit, focused, ink, icon.is_some()))
                .when_some(now, |body, programme| {
                    body.child(
                        layout
                            .text(SAIRA, 16., 18.4, 400.)
                            .text_color(supporting)
                            .flex()
                            .gap(layout.px(12.))
                            .child(div().min_w_0().truncate().child(programme_title(programme)))
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .gap(layout.px(12.))
                                    .text_color(if focused { supporting } else { rgba(MUTE) })
                                    .child("·")
                                    .child(format!(
                                        "{} min left",
                                        minutes_left(programme.ends_at(), panel.now)
                                    )),
                            ),
                    )
                }),
        )
        .when(hit.is_hidden(), |row| {
            row.child(
                layout
                    .text(SAIRA, 16., 22., 500.)
                    .flex_none()
                    .text_color(supporting)
                    .child("Hidden"),
            )
        })
        .child(
            layout
                .text(SAIRA, 16., 16., 400.)
                .max_w(layout.px(172.))
                .pl(layout.px(12.))
                .flex_none()
                .truncate()
                .text_color(supporting)
                .child(group_name(hit.channel().group()).to_owned()),
        )
}

fn field(layout: Layout, field: Div, panel: &SearchPanel<'_>, focused: bool, desk: bool) -> Div {
    let rim = if focused {
        3.
    } else if desk {
        2.
    } else {
        0.
    };
    let label = if panel.display_term.is_empty() {
        if desk {
            "Search channels"
        } else {
            "Search channels and programmes"
        }
    } else {
        panel.display_term
    };
    let text_color = if panel.display_term.is_empty() {
        rgba(if desk { MUTE } else { DIM })
    } else {
        rgb(TEXT)
    };
    field
        .rounded_full()
        .bg(rgb(if desk { INK } else { CELL }))
        .flex()
        .items_center()
        .pl(layout.px(if desk { 21. - rim } else { 20. - rim }))
        .pr(layout.px(if desk { 21. - rim } else { 50. - rim }))
        .gap(layout.px(12.))
        .when(rim != 0., |field| {
            field.border(layout.px(rim)).border_color(if focused {
                rgb(ACCENT)
            } else {
                rgba(FAINT)
            })
        })
        .child(layout.icon(SEARCH, 22., rgba(DIM)))
        .when(!panel.editing, |field| {
            field.child(
                layout
                    .text(SAIRA, if desk { 21. } else { 20. }, 28., 400.)
                    .text_color(text_color)
                    .min_w_0()
                    .truncate()
                    .child(label.to_owned()),
            )
        })
}

fn desk_button(
    layout: Layout,
    rect: Div,
    label: &'static str,
    focused: bool,
    pressed: bool,
) -> Div {
    rect.h(layout.px(DESK_BUTTON_HEIGHT))
        .px(layout.px(20.))
        .rounded_full()
        .bg(rgb(if focused {
            ACCENT
        } else if pressed {
            super::WASH
        } else {
            CELL_ELAPSED
        }))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            layout
                .text(SAIRA, 16., 22., 600.)
                .text_color(rgb(if focused { ON_ACCENT } else { TEXT }))
                .child(label),
        )
}

fn channel_title(
    layout: Layout,
    hit: &SearchChannelRow,
    focused: bool,
    ink: gpui::Rgba,
    has_icon: bool,
) -> Div {
    let current = hit.channel().id();
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(layout.px(10.))
        .when(has_icon, |name| {
            name.child(
                layout
                    .text(SAIRA, 20., 24., 600.)
                    .flex_none()
                    .text_color(if focused {
                        rgba(ON_ACCENT_DIM)
                    } else {
                        rgba(DIM)
                    })
                    .child(hit.channel().number().to_string()),
            )
        })
        .child(result_title(layout, hit.title(), ink))
        .when(hit.channel().variant().is_some(), |name| {
            name.child(div().flex_none().flex().gap(layout.px(4.)).children(
                hit.variants().iter().filter_map(|variant| {
                    Some(quality_chip(
                        layout,
                        variant.variant()?.quality(),
                        variant.id() == current,
                        focused,
                        false,
                        false,
                    ))
                }),
            ))
        })
}

fn result_title(layout: Layout, title: &str, ink: gpui::Rgba) -> Div {
    layout
        .text(RESULT_TITLE, 21., 24., 650.)
        .min_w_0()
        .truncate()
        .text_color(ink)
        .child(title.to_owned())
}

fn action_icon(layout: Layout, icon: &'static [u8], ink: gpui::Rgba) -> Div {
    div()
        .w(layout.px(56.))
        .flex_none()
        .flex()
        .justify_center()
        .child(layout.icon(icon, 21., ink))
}

fn group_name(source_name: &str) -> &str {
    if source_name.is_empty() {
        "Ungrouped"
    } else {
        source_name
    }
}

fn status_text(status: SearchStatus, view: SearchView) -> Option<&'static str> {
    use SearchStatus::*;
    let desk = view == SearchView::Desk;
    match status {
        Idle if desk => Some("Type a channel name to search."),
        Invalid => Some("That search is too long. Shorten it and try again."),
        Unavailable => Some("Search is ready once the channels have loaded."),
        Loading => Some("Searching…"),
        ReconcileGeneration => Some("The channels changed while you searched."),
        Failed if desk => Some("Search is not available right now."),
        Failed => Some("Search is not available right now. Try again in a moment."),
        Hidden if desk => {
            Some("The only matches are in hidden groups. Choose Include hidden to see them.")
        }
        Hidden => Some("The only matches are in hidden groups."),
        Empty if desk => Some("No channel matches that search."),
        Empty => Some("Nothing matches that search."),
        Idle | Ready => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::DateTime;
    use gpui::{px, size};
    use sparrow_installed_catalog::{InstalledCatalog, SourceConfigurationUpdate};
    use sparrow_tv_guide::search::{SearchState, SearchView};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };

    use crate::guide_view::playback::{FullscreenFrame, picture_rect};

    use super::{
        BAND_TOP, INLINE_POPUP_Y, InlineGeometry, InlineRow, Layout, RowScroll, SearchFocus,
        SearchFrame, SearchHit, SearchPanel, SearchViewport, desk_x, inline_slice,
        search_editor_rect, search_hit,
    };
    use crate::guide_view::{POCKET_GUTTER, PocketClass, Profile};
    use sparrow_guide_session::layout::Pointer;

    #[test]
    fn inline_search_keeps_the_docked_picture_clear_even_on_a_short_viewport() {
        let mut state = SearchState::new(None);
        let _ = state.set_view(SearchView::Inline);
        let rows = [InlineRow::Desk];
        for (viewport, pixel_scale, has_results, idle_editor, docked_editor) in [
            (
                size(px(1920.), px(1080.)),
                1.,
                true,
                [474, 27, 1097, 58],
                [778, 27, 793, 58],
            ),
            (
                size(px(480.), px(20.)),
                2.,
                false,
                [237, 14, 548, 26],
                [389, 14, 396, 26],
            ),
        ] {
            let layout = Layout::new(Profile::Tv, viewport);
            let idle = InlineGeometry::new(layout, false, false);
            let docked = InlineGeometry::new(layout, true, false);
            let idle_with_update = InlineGeometry::new(layout, false, true);
            let [picture_x, _, picture_width, _] =
                picture_rect(layout, pixel_scale, FullscreenFrame::default());
            assert_eq!(idle.x, 420.);
            assert_eq!(docked.x, 724.);
            assert_eq!(idle.x + idle.width, docked.x + docked.width);
            assert_eq!(
                idle.width - idle_with_update.width,
                super::super::band::UPDATE_PILL_RESERVED
            );
            assert!(docked.x * layout.unit * pixel_scale > (picture_x + picture_width) as f32);
            assert_eq!(
                !inline_slice(layout, Some(SearchFocus::Desk), &rows, RowScroll::default())
                    .visible
                    .is_empty(),
                has_results,
            );
            assert_eq!(
                search_editor_rect(layout, pixel_scale, &state, false, false, false),
                idle_editor
            );
            assert_eq!(
                search_editor_rect(layout, pixel_scale, &state, false, true, false),
                docked_editor
            );
            let with_pill_editor =
                search_editor_rect(layout, pixel_scale, &state, false, false, true);
            assert!(with_pill_editor[2] < idle_editor[2]);
        }
    }

    #[test]
    fn pocket_inline_results_take_the_full_content_width() {
        let layout = Layout::new(
            Profile::Pocket(PocketClass::Portrait, Pointer::Coarse),
            size(px(412.), px(915.)),
        );
        assert!(layout.compact_pocket());
        // Without a catalog the popup holds one notice row, which takes the
        // press but focuses nothing; outside the popup the press closes Search.
        let mut state = SearchState::new(None);
        let _ = state.set_view(SearchView::Inline);
        let _ = state.set_term("amber");
        let panel = SearchPanel {
            marker: None,
            state: &state,
            display_term: "amber",
            focus: SearchFocus::Field,
            editing: true,
            has_exclusions: false,
            docked: false,
            update_pill: false,
            families: &[],
            now: chrono::DateTime::UNIX_EPOCH,
        };
        let viewport = SearchViewport::default();
        let hit = |x| search_hit(layout, &panel, &viewport, [x, INLINE_POPUP_Y + 20.]);
        let field = InlineGeometry::new(layout, false, false);
        let right = layout.width - POCKET_GUTTER;
        // The toolbar buttons squeeze the field, not the results under it.
        assert!(field.x + field.width < right - 100.);
        assert_eq!(hit(POCKET_GUTTER + 10.), SearchHit::Empty);
        assert_eq!(hit(right - 10.), SearchHit::Empty);
        assert_eq!(hit(right + 2.), SearchHit::Scrim);
        assert_eq!(
            search_hit(
                layout,
                &panel,
                &viewport,
                [field.x + 1., INLINE_POPUP_Y + 1.]
            ),
            SearchHit::Empty
        );
        // Beside the field, the toolbar row still closes Search.
        assert_eq!(
            search_hit(layout, &panel, &viewport, [right - 10., BAND_TOP + 10.]),
            SearchHit::Scrim
        );
    }

    #[test]
    fn desk_distinguishes_the_close_control_from_the_surrounding_scrim() {
        let layout = Layout::new(Profile::Tv, size(px(1920.), px(1080.)));
        let mut state = SearchState::new(None);
        let _ = state.set_view(SearchView::Desk);
        let panel = SearchPanel {
            marker: None,
            state: &state,
            display_term: "",
            focus: SearchFocus::Field,
            editing: true,
            has_exclusions: false,
            docked: false,
            update_pill: false,
            families: &[],
            now: chrono::DateTime::UNIX_EPOCH,
        };
        let viewport = SearchViewport::default();
        let hit = |point| search_hit(layout, &panel, &viewport, point);
        assert_eq!(hit([desk_x(layout) - 1., 50.]), SearchHit::Scrim);
        assert_eq!(hit([desk_x(layout) + 1., -1.]), SearchHit::Scrim);
        assert_eq!(hit([desk_x(layout) + 1., 50.]), SearchHit::Empty);
        assert_eq!(
            hit([layout.width - 50., 50.]),
            SearchHit::Control(SearchFocus::Close)
        );
    }

    #[test]
    fn inline_icon_requests_stay_inside_the_rendered_clip() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let state = runtime
            .block_on(async {
                timeout(Duration::from_secs(5), async {
                    let playlist = concat!(
                        "#EXTM3U\n",
                        "#EXTINF:-1 tvg-logo=\"https://icons.fixture.invalid/1.png\" group-title=\"News\",Signal One\n",
                        "https://media.fixture.invalid/1.ts\n",
                        "#EXTINF:-1 tvg-logo=\"https://icons.fixture.invalid/2.png\" group-title=\"News\",Signal Two\n",
                        "https://media.fixture.invalid/2.ts\n",
                        "#EXTINF:-1 tvg-logo=\"https://icons.fixture.invalid/3.png\" group-title=\"News\",Signal Three\n",
                        "https://media.fixture.invalid/3.ts\n",
                        "#EXTINF:-1 tvg-logo=\"https://icons.fixture.invalid/4.png\" group-title=\"News\",Signal Four\n",
                        "https://media.fixture.invalid/4.ts\n",
                    );
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let address = listener.local_addr().unwrap();
                    let server = tokio::spawn(async move {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        let mut buffer = [0_u8; 1024];
                        let _ = socket.read(&mut buffer).await.unwrap();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{playlist}",
                            playlist.len()
                        );
                        socket.write_all(response.as_bytes()).await.unwrap();
                    });
                    let root = tempfile::tempdir().unwrap();
                    let catalog = InstalledCatalog::prepare(root.path())
                        .unwrap()
                        .finish_open()
                        .await
                        .unwrap();
                    let status = catalog
                        .replace_configuration(
                            SourceConfigurationUpdate::parse(
                                format!("http://{address}/channels.m3u"),
                                None,
                            )
                            .unwrap(),
                        )
                        .await
                        .unwrap();
                    server.await.unwrap();

                    let mut state = SearchState::new(status.generation());
                    let _ = state.set_view(SearchView::Inline);
                    let ticket = state.set_term("Signal").unwrap();
                    let read = state.finish_debounce(ticket).unwrap();
                    let _ = state.complete(read.run(catalog.core()));
                    state
                })
                .await
            })
            .expect("fixture search setup should finish within deadline");

        let panel = || SearchPanel {
            marker: None,
            state: &state,
            display_term: "Signal",
            focus: SearchFocus::Channel(2),
            editing: false,
            has_exclusions: false,
            docked: false,
            update_pill: false,
            families: &[],
            now: DateTime::UNIX_EPOCH,
        };
        let mut short = Layout::new(Profile::Tv, size(px(1920.), px(1080.)));
        short.geometry.height = INLINE_POPUP_Y + 124.;
        let mut viewport = SearchViewport::default();
        let frame = SearchFrame::new(short, panel(), &mut viewport);
        let visible_urls: Vec<&str> = frame
            .visible_icons()
            .into_iter()
            .map(|icon| icon.as_str())
            .collect();
        assert_eq!(
            visible_urls,
            vec![
                "https://icons.fixture.invalid/2.png",
                "https://icons.fixture.invalid/3.png",
            ]
        );

        let mut clipped = short;
        clipped.geometry.height = INLINE_POPUP_Y;
        let mut clipped_viewport = SearchViewport::default();
        let clipped_frame = SearchFrame::new(clipped, panel(), &mut clipped_viewport);
        assert!(clipped_frame.visible_icons().is_empty());
    }
}
