use super::{
    ACCENT, CELL, CELL_HOVER, DIM, FAINT, INK, Layout, MUTE, ON_ACCENT, ON_ACCENT_DIM, PANEL,
    SAIRA, SCRIM, TEXT, WASH,
    board::quality_chip,
    channel_icon::{Plate, plate},
    clock_time, icons,
    layout::{BAND_TOP, GUTTER, POCKET_GUTTER, RowScroll},
    programme_title,
};
use crate::Guide;
use rune::{Color, El, col, el, row};
use sparrow_core::{ChannelIcon, ProgrammeSearchHit};
use sparrow_guide_session::search_flow::{SearchFlow, SearchFocus};
use sparrow_tv_guide::{
    GuideFamily,
    search::{SearchChannelRow, SearchState, SearchStatus, SearchView},
    time::minutes_left,
};
use std::ops::Range;
const TOOLBAR_HEIGHT: f32 = 58.;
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
pub(crate) struct SearchViewport {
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
    pub(crate) fn scroll(&mut self, view: SearchView, rows: f32) {
        let scroll = match view {
            SearchView::Inline => &mut self.inline_scroll,
            SearchView::Desk => &mut self.desk_scroll,
            SearchView::Closed => return,
        };
        scroll.advance(rows);
        self.follow_focus = false;
    }

    pub(crate) fn follow_focus(&mut self) {
        self.follow_focus = true;
    }
}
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

impl SearchViewport {
    pub(crate) fn sync<'a>(&mut self, l: Layout, flow: &'a SearchFlow) -> Vec<&'a ChannelIcon> {
        let state = flow.state();
        let focus = self.follow_focus.then_some(flow.focus());
        match state.view() {
            SearchView::Inline => {
                let rows = inline_rows(state, flow.term());
                let slice = inline_slice(l, focus, &rows, self.inline_scroll);
                self.inline_scroll = slice.scroll;
                rows[slice.visible]
                    .iter()
                    .filter_map(InlineRow::icon)
                    .collect()
            }
            SearchView::Desk if state.status() == SearchStatus::Ready => {
                let rows = state.channels();
                let slice = desk_slice(l, focus, rows, state.has_more(), self.desk_scroll);
                self.desk_scroll = slice.scroll;
                rows[slice.visible]
                    .iter()
                    .filter_map(|hit| hit.channel().icon())
                    .collect()
            }
            _ => {
                *self = Self::default();
                Vec::new()
            }
        }
    }
}

fn action(e: El, target: SearchFocus, focused: bool) -> El {
    let e = e
        .key(format!("search-{target:?}"))
        .on_press(move |s: &mut Guide, tx: &mut rune::Tx| s.search_action(target, tx))
        .press_brightness(0.86);
    if focused {
        e.fill(Color::srgb(ACCENT))
    } else {
        e.hover_fill(Color::srgb(CELL_HOVER))
    }
}

fn ink(focused: bool) -> Color {
    Color::srgb(if focused { ON_ACCENT } else { TEXT })
}
fn supporting(focused: bool) -> Color {
    Color::srgba(if focused { ON_ACCENT_DIM } else { DIM })
}

fn field(s: &Guide, l: Layout, rect: El, width: f32, desk: bool) -> El {
    let flow = &s.search.flow;
    let focused = flow.focus() == SearchFocus::Field;
    let height = if desk {
        DESK_FILTER_HEIGHT
    } else {
        TOOLBAR_HEIGHT
    };
    let label = if desk {
        "Search channels"
    } else {
        "Search channels and programmes"
    };
    let mut field = rect
        .radius(l.px(height / 2.))
        .fill(Color::srgb(if desk { INK } else { CELL }))
        .border(
            l.px(if focused {
                3.
            } else if desk {
                2.
            } else {
                0.
            }),
            if focused {
                Color::srgb(ACCENT)
            } else {
                Color::srgba(FAINT)
            },
        )
        .on_press(|s: &mut Guide, tx: &mut rune::Tx| s.search_action(SearchFocus::Field, tx))
        .child(
            l.icon(&icons::SEARCH, 22., Color::srgba(DIM))
                .absolute(l.px(20.), l.px((height - 22.) / 2.)),
        )
        .child(
            l.text_field(&s.search.editor, label, if desk { 21. } else { 20. }, 28.)
                .key("search-input")
                .absolute(l.px(INLINE_TEXT_LEFT), l.px((height - 28.) / 2.))
                .w(l.px(
                    (width - INLINE_TEXT_LEFT - if desk { 16. } else { INLINE_CLEAR_INSET })
                        .max(1.),
                ))
                .on_edit(|s: &mut Guide| &mut s.search.editor)
                .on_input_change(Guide::search_changed)
                .on_input_key(Guide::search_key)
                .on_focus_change(|s: &mut Guide, focused, tx| {
                    if focused && s.search.flow.focus() != SearchFocus::Field {
                        s.search_action(SearchFocus::Field, tx)
                    }
                }),
        );
    if !desk && !flow.term().is_empty() {
        let clear = flow.focus() == SearchFocus::Clear;
        field = field.child(
            action(
                l.rect(width - INLINE_CLEAR_INSET, 8., 42., 42.)
                    .radius(l.px(21.))
                    .center()
                    .label("Clear search"),
                SearchFocus::Clear,
                clear,
            )
            .child(l.icon(&icons::CLOSE, 20., supporting(clear))),
        );
    }
    field
}

fn result_title(l: Layout, title: &str, focused: bool) -> El {
    l.text(title, RESULT_TITLE, 21., 24., 650.)
        .color(ink(focused))
        .shrink()
        .truncate()
}

fn channel_title(l: Layout, hit: &SearchChannelRow, focused: bool, has_icon: bool) -> El {
    let mut name = row().center_y().gap(l.px(10.)).w_full();
    if has_icon {
        name = name.child(
            l.text(hit.channel().number().to_string(), SAIRA, 20., 24., 600.)
                .color(supporting(focused)),
        );
    }
    name = name.child(result_title(l, hit.title(), focused));
    if hit.channel().variant().is_some() {
        name = name.child(
            row()
                .gap(l.px(4.))
                .children(hit.variants().iter().filter_map(|v| {
                    Some(quality_chip(
                        l,
                        v.variant()?.quality(),
                        v.id() == hit.channel().id(),
                        focused,
                        false,
                        false,
                    ))
                })),
        );
    }
    name
}

fn channel_row(s: &Guide, l: Layout, hit: &SearchChannelRow, base: El, desk: bool) -> El {
    let number = hit.channel().number();
    let target = SearchFocus::Channel(number);
    let focused = s.search.flow.focus() == target;
    let icon = hit
        .channel()
        .icon()
        .and_then(|location| s.icons.get(location));
    let mut base = base;
    if let Some(marker) = s
        .marker
        .as_ref()
        .filter(|m| hit.variants().iter().any(|v| v.id() == &m.channel))
    {
        let h = if desk {
            DESK_ROW_HEIGHT
        } else {
            INLINE_ROW_HEIGHT
        };
        base = base.fill(Color::srgb(marker.base)).child(
            l.rect(0., 6., 5., h - 12.)
                .radius(l.px(2.5))
                .fill(Color::srgb(marker.edge)),
        );
    }
    let kind = if desk {
        Plate::SearchDesk
    } else {
        Plate::InlineSearch
    };
    let mut body =
        col()
            .grow(1.)
            .shrink()
            .gap(l.px(8.))
            .child(channel_title(l, hit, focused, icon.is_some()));
    let families = s.screen.families();
    let now = s.now.to_utc();
    if desk
        && let Ok(i) = families.binary_search_by_key(&number, GuideFamily::number)
        && let Some(programme) = hit.programme_on_now(&families[i], now)
    {
        body = body.child(
            row()
                .gap(l.px(12.))
                .w_full()
                .child(
                    l.text(programme_title(programme), SAIRA, 16., 19., 400.)
                        .color(supporting(focused))
                        .shrink()
                        .truncate(),
                )
                .child(
                    l.text(
                        format!("·   {} min left", minutes_left(programme, now)),
                        SAIRA,
                        16.,
                        19.,
                        400.,
                    )
                    .color(supporting(focused)),
                ),
        );
    }
    let mut item = action(base, target, focused)
        .child(plate(l, kind, number, focused, icon))
        .child(body);
    if desk && hit.is_hidden() {
        item = item.child(
            l.text("Hidden", SAIRA, 16., 22., 500.)
                .color(supporting(focused)),
        );
    }
    item.child(detail(
        l,
        group_name(hit.channel().group()),
        focused,
        if desk { 172. } else { 336. },
    ))
}

fn detail(l: Layout, text: &str, focused: bool, max: f32) -> El {
    l.text(text, SAIRA, 16., 22., 400.)
        .color(supporting(focused))
        .max_w(l.px(max))
        .truncate()
}

fn inline_row(s: &Guide, l: Layout, base: El, item: &InlineRow<'_>) -> El {
    let focused = item.focus() == Some(s.search.flow.focus());
    let (target, lead, title, extra) = match item {
        InlineRow::Channel(hit) => return channel_row(s, l, hit, base, false),
        InlineRow::Programme(index, hit) => {
            let icon = hit.channel().icon().and_then(|v| s.icons.get(v));
            (
                SearchFocus::Programme(*index),
                plate(
                    l,
                    Plate::InlineSearch,
                    hit.channel().number(),
                    focused,
                    icon,
                ),
                hit.title(),
                format!(
                    "{}, {} to {}",
                    hit.channel().name(),
                    clock_time(hit.starts_at()),
                    clock_time(hit.ends_at())
                ),
            )
        }
        InlineRow::Desk | InlineRow::Retry => {
            let (target, icon, title, detail) = if matches!(item, InlineRow::Desk) {
                (
                    SearchFocus::Desk,
                    &icons::SEARCH,
                    "Open full channel search",
                    "All matches",
                )
            } else {
                (
                    SearchFocus::Retry,
                    &icons::SEARCH_AGAIN,
                    "Search again",
                    "Reload channels",
                )
            };
            (
                target,
                el().w(l.px(56.))
                    .center()
                    .child(l.icon(icon, 21., supporting(focused))),
                title,
                detail.to_owned(),
            )
        }
        InlineRow::Notice(text) => {
            return base.child(
                l.text(*text, SAIRA, 18., 24., 400.)
                    .shrink()
                    .truncate()
                    .color(Color::srgba(DIM)),
            );
        }
    };
    action(base, target, focused)
        .child(lead)
        .child(result_title(l, title, focused).grow(1.))
        .child(detail(l, &extra, focused, 336.))
}

fn inline_bounds(l: Layout, docked: bool) -> (f32, f32, f32) {
    if l.compact_pocket() {
        let w = l.width - 2. * POCKET_GUTTER;
        return (POCKET_GUTTER, (w - 302.).max(150.).min(w), w);
    }
    let left = if docked {
        l.dock_preview_x()
    } else {
        GUTTER + l.m.dock[2] * 21. / 40. + 44.
    };
    let w = l.width - GUTTER - left - INLINE_TRAILING_WIDTH;
    (left, w, w)
}

pub(crate) fn render(s: &Guide) -> El {
    let l = s.layout.region(s.layout.m.sheet);
    let flow = &s.search.flow;
    let (x, width, popup) = inline_bounds(l, s.marker.is_some());
    let rect = l.rect(x, BAND_TOP, width, TOOLBAR_HEIGHT);
    let view = flow.state().view();
    if view == SearchView::Closed {
        use sparrow_tv_guide::guide_screen::{ScreenFocus, ToolbarFocus};
        let focused = l.shown_focus(s.screen.focus()) == ScreenFocus::Toolbar(ToolbarFocus::Search);
        return l.place(
            rect.key("search-open")
                .border(l.px(if focused { 3. } else { 0. }), Color::srgb(ACCENT))
                .radius(l.px(29.))
                .fill(Color::srgb(CELL))
                .hover_fill(Color::srgb(CELL_HOVER))
                .on_press(Guide::open_search)
                .child(
                    l.icon(&icons::SEARCH, 22., Color::srgba(DIM))
                        .absolute(l.px(20.), l.px(18.)),
                )
                .child(
                    l.text("Search channels and programmes", SAIRA, 20., 28., 400.)
                        .color(Color::srgba(DIM))
                        .absolute(l.px(54.), l.px(15.))
                        .w(l.px((width - 70.).max(0.)))
                        .truncate(),
                ),
        );
    }
    let mut overlay = l
        .rect(0., 0., l.width, l.height)
        .key("search-overlay")
        .on_press(Guide::dismiss_search)
        .on_wheel(move |s: &mut Guide, event, tx| {
            let pitch = if view == SearchView::Desk {
                DESK_PITCH
            } else {
                INLINE_PITCH
            };
            s.scroll_search(-event.dy / s.layout.px(pitch), tx);
            true
        });
    if view == SearchView::Desk {
        return l.place(
            overlay
                .fill(Color::srgba(SCRIM << 8 | 0xb3))
                .child(desk(s, l)),
        );
    }
    let rows = inline_rows(flow.state(), flow.term());
    if !rows.is_empty() {
        let slice = inline_slice(l, None, &rows, s.search.viewport.inline_scroll);
        let list = l
            .rect(x, INLINE_POPUP_Y, popup, slice.height)
            .key("search-results")
            .radius(l.px(12.))
            .clip_rounded(l.px(12.))
            .fill(Color::srgb(PANEL))
            .border(l.px(1.), Color::srgba(FAINT))
            .shadow(l.px(24.), l.px(60.), Color::srgba(0x00000073))
            .on_press(|_: &mut Guide| {})
            .children(rows[slice.rendered].iter().enumerate().map(|(i, item)| {
                let y =
                    INLINE_PADDING + i as f32 * INLINE_PITCH - slice.scroll.clipped(INLINE_PITCH);
                let base = l
                    .rect(
                        INLINE_PADDING,
                        y,
                        popup - 2. * INLINE_PADDING,
                        INLINE_ROW_HEIGHT,
                    )
                    .center_y()
                    .radius(l.px(8.))
                    .pl(l.px(7.))
                    .pr(l.px(18.))
                    .gap(l.px(16.));
                inline_row(s, l, base, item)
            }));
        overlay = overlay.fill(Color::srgba(INK << 8 | 0xb8)).child(list);
    }
    l.place(overlay.child(field(s, l, rect, width, false)))
}

fn button(s: &Guide, l: Layout, base: El, target: SearchFocus, label: &str) -> El {
    let focused = s.search.flow.focus() == target;
    let selected = target == SearchFocus::IncludeHidden && s.search.flow.state().include_hidden();
    action(
        base.radius(l.px(22.))
            .fill(Color::srgb(if selected { WASH } else { CELL }))
            .center(),
        target,
        focused,
    )
    .child(l.text(label, SAIRA, 17., 22., 550.).color(ink(focused)))
}

fn desk(s: &Guide, l: Layout) -> El {
    let flow = &s.search.flow;
    let state = flow.state();
    let w = desk_content_width(l);
    let fw = desk_field_width(l, state, flow.has_exclusions());
    let close = flow.focus() == SearchFocus::Close;
    let mut tally = format!("{} found", state.channels().len());
    if state.hidden_count() != 0 {
        tally.push_str(&format!(", {} hidden", state.hidden_count()));
    }
    let mut sheet = l
        .rect(desk_x(l), 0., l.sheet_width(), l.height)
        .key("search-desk")
        .fill(Color::srgb(PANEL))
        .shadow(0., l.px(60.), Color::srgba(0x00000066))
        .on_press(|_: &mut Guide| {})
        .child(
            l.text("Find a channel", DESK_TITLE, 40., 42., 700.)
                .absolute(l.px(DESK_PADDING), l.px(30.)),
        )
        .child(
            l.text(
                "Search every channel by name. Hidden groups are left out.",
                SAIRA,
                18.,
                25.2,
                400.,
            )
            .color(Color::srgba(DIM))
            .absolute(l.px(DESK_PADDING), l.px(80.))
            .w(l.px(w))
            .truncate(),
        )
        .child(
            action(
                l.rect(l.sheet_width() - 78., 30., 48., 48.)
                    .center()
                    .radius(l.px(24.))
                    .fill(Color::srgb(CELL))
                    .label("Close search"),
                SearchFocus::Close,
                close,
            )
            .child(l.icon(&icons::CLOSE, 22., ink(close))),
        )
        .child(field(
            s,
            l,
            l.rect(DESK_PADDING, DESK_FILTER_Y, fw, DESK_FILTER_HEIGHT),
            fw,
            true,
        ))
        .child(
            l.text(tally, SAIRA, 16., 24., 400.)
                .color(Color::srgba(DIM))
                .absolute(l.px(DESK_PADDING + fw + 18.), l.px(DESK_FILTER_Y + 16.)),
        );
    if flow.has_exclusions() {
        sheet = sheet.child(button(
            s,
            l,
            l.rect(
                DESK_PADDING + w - INCLUDE_WIDTH,
                DESK_FILTER_Y + 6.,
                INCLUDE_WIDTH,
                DESK_BUTTON_HEIGHT,
            ),
            SearchFocus::IncludeHidden,
            "Include hidden",
        ));
    }
    sheet.child(desk_list(s, l))
}

fn desk_list(s: &Guide, l: Layout) -> El {
    let state = s.search.flow.state();
    let width = desk_content_width(l);
    let height = (l.height - DESK_LIST_Y).max(0.);
    let mut list = l
        .rect(DESK_PADDING, DESK_LIST_Y, width, height)
        .clip_soft(0.);
    if let Some(message) = status_text(state.status(), SearchView::Desk) {
        list = list.child(
            l.text(message, SAIRA, 17., 24., 500.)
                .w_full()
                .absolute(0., l.px(DESK_NOTICE_TOP))
                .color(Color::srgba(DIM))
                .wrap(),
        );
        if let Some(label) = desk_retry_label(state.status()) {
            list = list.child(button(
                s,
                l,
                l.rect(
                    0.,
                    DESK_NOTICE_TOP + DESK_NOTICE_HEIGHT + 10.,
                    DESK_RETRY_WIDTH,
                    DESK_BUTTON_HEIGHT,
                ),
                SearchFocus::Retry,
                label,
            ));
        }
        return list;
    }
    let rows = state.channels();
    let slice = desk_slice(
        l,
        None,
        rows,
        state.has_more(),
        s.search.viewport.desk_scroll,
    );
    let clipped = slice.scroll.clipped(DESK_PITCH);
    list = list.children(rows[slice.rendered].iter().enumerate().map(|(i, hit)| {
        let base = l
            .rect(0., i as f32 * DESK_PITCH - clipped, width, DESK_ROW_HEIGHT)
            .center_y()
            .pl(l.px(10.))
            .pr(l.px(21.))
            .gap(l.px(14.))
            .radius(l.px(8.))
            .fill(Color::srgb(CELL));
        channel_row(s, l, hit, base, true)
    }));
    let footer = (rows.len() - slice.scroll.first()) as f32 * DESK_PITCH + 8. - clipped;
    if footer < height {
        let base = l.rect(0., footer, width, DESK_BUTTON_HEIGHT);
        list=list.child(if state.has_more(){
            button(s,l,base,SearchFocus::More,if state.loading_more(){"Loading more channels…"}else{"More channels"})
        }else{
            base.child(l.text("That is every channel found. To search again, go up to the search field and press OK.",SAIRA,16.,22.4,400.).w_full().wrap().color(Color::srgba(MUTE)))
        });
    }
    list.child(
        l.rect(0., (height - 84.).max(0.), width, 84.)
            .gradient(Color::srgb(PANEL).alpha(0.), Color::srgb(PANEL)),
    )
}
