//! Home: rows of Event and Channel cards under the band, the notices that
//! stand in for them, and the hit test that mirrors the drawing.

use chrono::{DateTime, Local, Utc};
use gpui::{Div, SharedString, div, prelude::*, rgb, rgba};
use sparrow_core::{ChannelIcon, Sport};
use sparrow_tv_guide::{
    home::{
        ChannelCard, Entry, EventCard, HomeCard, HomeFocus, HomeMetrics, HomeRow, HomeScreen,
        HomeState,
    },
    time::elapsed_fraction,
};

use super::{
    CARD_GAP, CELL, CELL_ELAPSED, DIM, ICE, ICE_ELAPSED, Layout, MUTE, ON_ICE, ON_ICE_DIM, PLATE,
    POCKET_GUTTER, SAIRA, SAIRA_TITLE, TEXT,
    channel_icon::{Plate, family_icon, plate},
    clock_time, hover_rim,
    playing_marker::PlayingMarker,
};
use crate::channel_icons::ChannelIcons;

const ROW_HEADER: f32 = 30.;
const CARD_WIDTH: f32 = 420.;
const CARD_HEIGHT: f32 = 168.;
/// A card sits under its row's header.
const CARD_TOP: f32 = ROW_HEADER + 10.;
pub(crate) const ROW_PITCH: f32 = 234.;
const CARD_PADDING: f32 = 16.;
/// The "+N" chip in a card's top right corner.
const MORE_WIDTH: f32 = 60.;
const MORE_HEIGHT: f32 = 36.;
/// Where the empty and failed notices begin under the band.
const NOTICE_TOP: f32 = 36.;
const BUTTON: [f32; 2] = [240., 56.];
const BUTTON_TOP: f32 = 104.;
/// The band after the last row that holds Open the guide, and where the
/// button sits in it.
const FOOTER: f32 = 104.;
const FOOTER_TOP: f32 = 8.;
/// The mark of a followed Event, leading its card's time line.
const STAR: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z"/></svg>"#;
const STAR_SIZE: f32 = 18.;
const STAR_GAP: f32 = 6.;

fn top(layout: Layout) -> f32 {
    layout.band_bottom()
}

/// Home's region in the Guide region `layout`, under the band: `x, y,
/// width, height`. Nothing of Home is drawn outside it.
pub(crate) fn region(layout: Layout) -> [f32; 4] {
    let top = top(layout);
    [0., top, layout.width, (layout.height - top).max(0.)]
}

fn card_width(layout: Layout) -> f32 {
    if layout.compact_pocket() {
        (layout.width - POCKET_GUTTER - 72.).clamp(200., CARD_WIDTH)
    } else {
        CARD_WIDTH
    }
}

/// Home's geometry for the Guide region `layout`.
pub(crate) fn metrics(layout: Layout) -> HomeMetrics {
    let card_width = card_width(layout);
    HomeMetrics {
        height: (layout.height - top(layout)).max(0.),
        row_pitch: ROW_PITCH,
        width: (layout.width - 2. * layout.lane_gutter()).max(card_width),
        card_width,
        card_pitch: card_width + CARD_GAP,
        footer: FOOTER,
        // The Carrier sheet lays out in its own region: the surface sets
        // its chips from there.
        chips: sparrow_tv_guide::home::ChipLines::ONE_LINE,
    }
}

/// A card's bounds in Home's region, as drawn and as hit: `x, y, width,
/// height`, with `y` from the region's top.
pub(crate) fn card_rect(
    layout: Layout,
    home: &HomeScreen,
    position: usize,
    index: usize,
) -> [f32; 4] {
    let metrics = metrics(layout);
    let first = home.rows()[position].first;
    [
        layout.lane_gutter() + (index as f32 - first) * metrics.card_pitch,
        position as f32 * ROW_PITCH - home.scroll_offset() + CARD_TOP,
        metrics.card_width,
        CARD_HEIGHT,
    ]
}

/// The cards of a row that are drawn, and so can be hit.
fn shown_cards(layout: Layout, home: &HomeScreen, position: usize) -> std::ops::Range<usize> {
    let row = &home.rows()[position];
    let shown = (layout.width / metrics(layout).card_pitch).ceil() as usize + 1;
    let start = (row.first.floor().max(0.) as usize).min(row.cards.len());
    start..(start + shown).min(row.cards.len())
}

/// The rows on screen, by position, and the cards of each that show.
fn visible(
    layout: Layout,
    home: &HomeScreen,
) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + '_ {
    let height = metrics(layout).height;
    (0..home.rows().len())
        .filter(move |position| {
            let y = *position as f32 * ROW_PITCH - home.scroll_offset();
            y + ROW_PITCH > 0. && y < height
        })
        .map(move |position| (position, shown_cards(layout, home, position)))
}

/// The icons of the cards on screen, for the icon cache to fetch.
pub(crate) fn visible_icons<'a>(
    layout: Layout,
    home: &'a HomeScreen,
) -> impl Iterator<Item = &'a ChannelIcon> + 'a {
    visible(layout, home).flat_map(move |(position, cards)| {
        home.rows()[position].cards[cards]
            .iter()
            .filter_map(card_icon)
    })
}

/// The icon a card shows: its shown member's, or its family's as the
/// Guide shows it.
pub(crate) fn card_icon(card: &HomeCard) -> Option<&ChannelIcon> {
    match card {
        HomeCard::Event(card) => card.shown_member().channel().icon(),
        HomeCard::Channel(card) => family_icon(card.family()),
    }
}

/// When a card starts, as its time line reads, and whether it has started.
/// A started Event reads "Started", never "live": the catalog knows a
/// listed start, not whether the Event is on air.
pub(crate) fn start_line(starts: DateTime<Utc>, now: DateTime<Utc>) -> (String, bool) {
    if starts <= now {
        return (format!("Started {}", clock_time(starts)), true);
    }
    let day = |instant: DateTime<Utc>| instant.with_timezone(&Local).date_naive();
    let text = match (day(starts) - day(now)).num_days() {
        0 => format!("Starts {}", clock_time(starts)),
        1 => format!("Tomorrow {}", clock_time(starts)),
        _ => format!(
            "{} {}",
            starts.with_timezone(&Local).format("%a"),
            clock_time(starts)
        ),
    };
    (text, false)
}

/// The two sides, or the title.
pub(crate) fn heading(card: &EventCard) -> String {
    card.sides().map_or_else(
        || card.title().to_owned(),
        |(home, away)| format!("{home} – {away}"),
    )
}

/// What a card names its member by: its entry's name.
fn service(card: &EventCard) -> &str {
    card.shown_entry().name()
}

/// One line in Saira of `font` (size, line height, weight): `value`, then
/// `chip` beside it, and, for an Event the Hub likely named a Sport for,
/// " · likely football" in the same type. `value` is cut before the chip
/// moves; the line wraps after the two and shows its first row only, so
/// the suffix is drawn whole after the chip or not at all, and goes before
/// `value` is cut. With no Sport it is the plain truncated line it always
/// was. `place` names where it is drawn: a card's service line, or the
/// band's kicker. Its debug selectors name the suffix drawn.
pub(super) fn with_sport(
    layout: Layout,
    place: &'static str,
    (size, line, weight): (f32, f32, f32),
    value: String,
    chip: Option<Div>,
    sport: Option<&'static str>,
) -> Div {
    let text = layout.text(SAIRA, size, line, weight).min_w_0();
    let Some(sport) = sport else {
        return match chip {
            None => text.truncate().child(value),
            Some(chip) => text
                .flex()
                .items_center()
                .gap(layout.px(CHIP_GAP))
                .child(div().min_w_0().truncate().child(value))
                .child(chip),
        };
    };
    // A no-break space: the suffix leaves the line whole.
    let suffix = SharedString::from(format!("\u{a0}· likely {sport}"));
    let line_named = suffix.clone();
    let value_named = suffix.clone();
    text.flex()
        .flex_wrap()
        .overflow_hidden()
        .h(layout.px(line))
        .debug_selector(move || format!("{place} line {line_named}"))
        .child(
            div()
                .flex_none()
                .max_w_full()
                .flex()
                .items_center()
                .gap(layout.px(CHIP_GAP))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .debug_selector(move || format!("{place} value {value_named}"))
                        .child(value),
                )
                .children(chip),
        )
        .child(drawn_as(place, suffix).flex_none().whitespace_nowrap())
}

/// `text` drawn, under a debug selector of `place` and that same text: a
/// test that finds the selector has found the text drawn.
fn drawn_as(place: &'static str, text: SharedString) -> Div {
    let named = text.clone();
    div()
        .debug_selector(move || format!("{place} suffix {named}"))
        .child(text)
}

/// The space between a card's service name and its quality chip.
const CHIP_GAP: f32 = 8.;

/// The band's preview of the focused card.
#[derive(Clone, PartialEq)]
pub(crate) struct EventPreview {
    pub(super) kicker: String,
    /// The Sport the Hub likely gave the Event, as its label names it.
    pub(super) sport: Option<&'static str>,
    pub(super) started: bool,
    pub(super) heading: String,
    /// The poster's name: the service, or the Channel Group.
    pub(super) service: String,
    /// The service and its Channel Group.
    pub(super) line: String,
    pub(super) also: Option<String>,
    pub(super) icon: Option<ChannelIcon>,
    pub(super) number: u32,
}

impl EventPreview {
    pub(crate) fn new(card: &EventCard, now: DateTime<Utc>) -> Self {
        let member = card.shown_member();
        let (when, started) = start_line(card.starts_at(), now);
        let minutes = (card.starts_at() - now).num_minutes();
        let kicker = if !started && minutes < 60 {
            format!("{when} · in {} min", minutes.max(1))
        } else {
            when
        };
        let service = service(card).to_owned();
        let group = member.channel().group();
        let line = if service == group || group.is_empty() {
            service.clone()
        } else {
            format!("{service} · {group}")
        };
        let others: Vec<&str> = card.other_entries().map(Entry::name).collect();
        let also = match others.as_slice() {
            [] => None,
            [only] => Some(format!("Also on {only}")),
            [first, rest @ ..] => Some(format!("Also on {first} and {} more", rest.len())),
        };
        Self {
            kicker,
            sport: card.sport().and_then(Sport::label),
            started,
            heading: heading(card),
            service,
            line,
            also,
            icon: member.channel().icon().cloned(),
            number: member.channel().number(),
        }
    }
}

pub(crate) struct HomeView<'a> {
    pub(crate) home: &'a HomeScreen,
    /// The focus to draw: none while the dock or the toolbar holds it, or
    /// while the pointer hides it.
    pub(crate) focus: HomeFocus,
    pub(crate) hover: Option<HomeFocus>,
    pub(crate) marker: Option<&'a PlayingMarker>,
    pub(crate) now: DateTime<Utc>,
}

/// Home's region of the Guide region `layout`.
pub(crate) fn render(layout: Layout, view: HomeView<'_>, icons: &ChannelIcons) -> Div {
    let home = view.home;
    let [x, y, width, height] = region(layout);
    let region = layout.rect(x, y, width, height).overflow_hidden();
    if home.rows().is_empty() {
        return region.child(notice(layout, home, view.focus, view.hover));
    }
    let gutter = layout.lane_gutter();
    let button = button_bounds(layout, home)
        .map(|bounds| open_guide(layout, bounds, view.focus, view.hover));
    region
        .children(button)
        .children(visible(layout, home).map(|(position, cards)| {
            let row = &home.rows()[position];
            let y = position as f32 * ROW_PITCH - home.scroll_offset();
            div()
                .child(
                    layout
                        .rect(gutter, y, layout.width - 2. * gutter, ROW_HEADER)
                        .child(
                            layout
                                .text(SAIRA, 20., ROW_HEADER, 600.)
                                .text_color(layout.secondary(DIM))
                                .child(row.kind.title()),
                        ),
                )
                .children(cards.map(|index| {
                    let [x, y, width, height] = card_rect(layout, home, position, index);
                    let at = |focus: Option<HomeFocus>| match focus {
                        Some(HomeFocus::Card {
                            row: kind,
                            index: i,
                        }) if kind == row.kind && i == index => Some(false),
                        Some(HomeFocus::More {
                            row: kind,
                            index: i,
                        }) if kind == row.kind && i == index => Some(true),
                        _ => None,
                    };
                    let rect = layout
                        .rect(x, y, width, height)
                        .debug_selector(move || card_selector(position, index));
                    let state = CardState {
                        place: (position, index),
                        focus: at(Some(view.focus)),
                        hover: at(view.hover),
                        marker: view.marker,
                        now: view.now,
                    };
                    match &row.cards[index] {
                        HomeCard::Event(event) => card(layout, rect, event, state, icons),
                        HomeCard::Channel(channel) => {
                            channel_card(layout, rect, home, channel, state, icons)
                        }
                    }
                }))
        }))
}

struct CardState<'a> {
    /// The card's row position and index, which name its parts for tests.
    place: (usize, usize),
    /// Focus is on the card (false) or on its "+N" chip (true).
    focus: Option<bool>,
    hover: Option<bool>,
    marker: Option<&'a PlayingMarker>,
    now: DateTime<Utc>,
}

fn card(
    layout: Layout,
    rect: Div,
    card: &EventCard,
    state: CardState<'_>,
    icons: &ChannelIcons,
) -> Div {
    let width = card_width(layout);
    let focused = state.focus == Some(false);
    let tint = state
        .marker
        .and_then(|marker| marker.tint(card.members().map(|member| member.channel())));
    let ink = if focused { rgb(ON_ICE) } else { rgb(TEXT) };
    let secondary = if focused {
        rgba(ON_ICE_DIM)
    } else {
        layout.secondary(DIM)
    };
    let member = card.shown_member();
    let (when, started) = start_line(card.starts_at(), state.now);
    let fill = match (focused, tint) {
        (true, _) => rgb(ICE),
        (false, Some(tint)) => rgb(tint.base),
        (false, None) => layout.surface(CELL),
    };
    let title = match card.sides() {
        Some((home, away)) => div()
            .flex()
            .flex_col()
            .child(div().truncate().child(home.to_owned()))
            .child(div().truncate().child(away.to_owned())),
        None => div()
            .whitespace_normal()
            .line_clamp(2)
            .child(card.title().to_owned()),
    };
    let more_focused = state.focus == Some(true);
    let (position, index) = state.place;
    let more = (card.more() > 0).then(|| {
        let [x, y, more_width, more_height] = more_rect(width);
        layout
            .rect(x, y, more_width, more_height)
            .debug_selector(move || card_part_selector(position, index, "more"))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if more_focused {
                rgb(ICE)
            } else if focused {
                rgba(0x06121c1a)
            } else {
                rgb(PLATE)
            })
            .when(more_focused && !focused, |chip| {
                chip.border(layout.px(2.)).border_color(rgb(ON_ICE))
            })
            .when(!more_focused && state.hover == Some(true), |chip| {
                chip.child(hover_rim(layout, MORE_HEIGHT / 2.))
            })
            .child(
                layout
                    .text(SAIRA, 18., 22., 700.)
                    .text_color(if more_focused { rgb(ON_ICE) } else { ink })
                    .child(format!("+{}", card.more())),
            )
    });
    let trailing = if more.is_some() {
        MORE_WIDTH + CARD_PADDING
    } else {
        0.
    };
    let text_left = CARD_PADDING + 72. + 16.;
    let quality = member.quality().map(|_| {
        let chip = member.chip();
        layout
            .text(SAIRA, 15., 18., 700.)
            .debug_selector(move || format!("card chip {chip}"))
            .flex_none()
            .px(layout.px(6.))
            .rounded(layout.px(5.))
            .border(layout.px(1.5))
            .border_color(secondary)
            .text_color(secondary)
            .child(chip)
    });
    rect.rounded(layout.px(8.))
        .overflow_hidden()
        .bg(fill)
        .text_color(ink)
        .when_some(tint.filter(|_| focused), |card, tint| {
            card.child(
                tint.edge(layout, CARD_HEIGHT)
                    .debug_selector(move || card_part_selector(position, index, "playing")),
            )
        })
        .when(!focused && state.hover == Some(false), |card| {
            card.child(hover_rim(layout, 8.))
        })
        .child(
            plate(
                layout,
                Plate::Now,
                member.channel().number(),
                focused,
                member.channel().icon().and_then(|icon| icons.get(icon)),
            )
            .absolute()
            .left(layout.px(CARD_PADDING))
            .top(layout.px(CARD_PADDING)),
        )
        .child(time_line(
            layout,
            state.place,
            text_left,
            width - text_left - CARD_PADDING - trailing,
            card.followed(),
            when,
            if started && !focused {
                rgb(ICE)
            } else {
                secondary
            },
        ))
        .child(
            layout
                .rect(
                    text_left,
                    CARD_PADDING + 30.,
                    width - text_left - CARD_PADDING - trailing,
                    24.,
                )
                .child(
                    with_sport(
                        layout,
                        "card",
                        (17., 24., 500.),
                        service(card).to_owned(),
                        quality,
                        card.sport().and_then(Sport::label),
                    )
                    .text_color(if focused {
                        rgba(ON_ICE_DIM)
                    } else {
                        layout.secondary(MUTE)
                    }),
                ),
        )
        .children(more)
        .child(
            layout
                .rect(CARD_PADDING, 84., width - 2. * CARD_PADDING, 68.)
                .child(layout.text(SAIRA_TITLE, 26., 32., 700.).child(title)),
        )
}

/// A card's time line, led by the star when the Event is followed, in the
/// line's own colour. The time truncates before the star gives way: where
/// `room` holds the star alone, as on the narrowest card with a "+N" chip,
/// only the star is drawn, in the padding before the chip.
fn time_line(
    layout: Layout,
    (position, index): (usize, usize),
    left: f32,
    room: f32,
    followed: bool,
    when: String,
    ink: gpui::Rgba,
) -> Div {
    let width = if followed { room.max(STAR_SIZE) } else { room };
    let time = (!followed || room >= STAR_SIZE + STAR_GAP).then(|| {
        layout
            .text(SAIRA, 19., 26., 600.)
            .debug_selector(move || card_part_selector(position, index, "time"))
            .min_w_0()
            .truncate()
            .text_color(ink)
            .child(when)
    });
    layout
        .rect(left, CARD_PADDING, width, 26.)
        .flex()
        .items_center()
        .gap(layout.px(STAR_GAP))
        .when(followed, |line| {
            line.child(
                div()
                    .debug_selector(move || card_part_selector(position, index, "star"))
                    .flex_none()
                    .child(layout.icon(STAR, STAR_SIZE, ink)),
            )
        })
        .children(time)
}

/// The debug selector of the elapsed part of the Channel card numbered
/// `number`.
pub(crate) fn elapsed_selector(number: u32) -> String {
    format!("home-elapsed-{number}")
}

/// A Watched before card: the Channel's plate and name, and the Programme
/// airing on it with its elapsed part filled, as the Guide's Now board
/// shows a Channel. Between Programmes it names none.
fn channel_card(
    layout: Layout,
    rect: Div,
    home: &HomeScreen,
    card: &ChannelCard,
    state: CardState<'_>,
    icons: &ChannelIcons,
) -> Div {
    let width = card_width(layout);
    let focused = state.focus == Some(false);
    let family = card.family();
    let tint = state.marker.and_then(|marker| marker.family_tint(family));
    let ink = if focused { rgb(ON_ICE) } else { rgb(TEXT) };
    let secondary = if focused {
        rgba(ON_ICE_DIM)
    } else {
        layout.secondary(DIM)
    };
    let (fill, elapsed_fill) = match (focused, tint) {
        (true, _) => (rgb(ICE), rgb(ICE_ELAPSED)),
        (false, Some(tint)) => (rgb(tint.base), rgb(tint.elapsed)),
        (false, None) => (layout.surface(CELL), layout.surface(CELL_ELAPSED)),
    };
    let programme = card.programme_at(home.variant_preferences(), state.now);
    let elapsed = programme
        .map(|programme| width * elapsed_fraction(programme, state.now) as f32)
        .filter(|elapsed| *elapsed > 0.)
        .map(|elapsed| {
            let number = family.number();
            layout
                .rect(0., 0., elapsed, CARD_HEIGHT)
                .debug_selector(move || elapsed_selector(number))
                .bg(elapsed_fill)
        });
    let until = programme.map(|programme| format!("Until {}", clock_time(programme.ends_at())));
    let title = match programme {
        Some(programme) => super::programme_title(programme),
        None => "No guide data".into(),
    };
    let text_left = CARD_PADDING + 72. + 16.;
    rect.rounded(layout.px(8.))
        .overflow_hidden()
        .bg(fill)
        .text_color(ink)
        .children(elapsed)
        .when_some(tint.filter(|_| focused), |card, tint| {
            card.child(tint.edge(layout, CARD_HEIGHT))
        })
        .when(!focused && state.hover == Some(false), |card| {
            card.child(hover_rim(layout, 8.))
        })
        .child(
            plate(
                layout,
                Plate::Now,
                family.number(),
                focused,
                family_icon(family).and_then(|icon| icons.get(icon)),
            )
            .absolute()
            .left(layout.px(CARD_PADDING))
            .top(layout.px(CARD_PADDING)),
        )
        .child(
            layout
                .rect(
                    text_left,
                    CARD_PADDING,
                    width - text_left - CARD_PADDING,
                    26.,
                )
                .child(
                    layout
                        .text(SAIRA, 19., 26., 600.)
                        .truncate()
                        .text_color(secondary)
                        .children(until),
                ),
        )
        .child(
            layout
                .rect(
                    text_left,
                    CARD_PADDING + 30.,
                    width - text_left - CARD_PADDING,
                    24.,
                )
                .child(
                    layout
                        .text(SAIRA, 17., 24., 500.)
                        .truncate()
                        .text_color(if focused {
                            rgba(ON_ICE_DIM)
                        } else {
                            layout.secondary(MUTE)
                        })
                        .child(family.title().to_owned()),
                ),
        )
        .child(
            layout
                .rect(CARD_PADDING, 84., width - 2. * CARD_PADDING, 68.)
                .child(
                    layout
                        .text(SAIRA_TITLE, 26., 32., 700.)
                        .whitespace_normal()
                        .line_clamp(2)
                        .child(title),
                ),
        )
}

/// What Home's loading notice and the arrival screen say while Home loads.
pub(crate) fn loading_status(home: &HomeScreen) -> &'static str {
    match home.generation() {
        None => "Opening the channel catalog",
        Some(_) => "Getting what’s on",
    }
}

fn notice_copy(home: &HomeScreen) -> (&'static str, Option<&'static str>) {
    match home.state() {
        HomeState::Loading | HomeState::Ready => (loading_status(home), None),
        HomeState::Empty => (
            "Nothing on right now.",
            Some("Sport and channels you watch show up here."),
        ),
        HomeState::ReadFailed => ("Couldn’t load what’s on.", None),
    }
}

/// A card's "+N" chip in a card `card_width` wide, as drawn and as hit:
/// `x, y, width, height` from the card's corner.
fn more_rect(card_width: f32) -> [f32; 4] {
    [
        card_width - CARD_PADDING - MORE_WIDTH,
        CARD_PADDING,
        MORE_WIDTH,
        MORE_HEIGHT,
    ]
}

/// Open the guide's bounds in Home's region, as drawn and as hit: under
/// the empty or failed notice, or after the last row.
pub(crate) fn button_bounds(layout: Layout, home: &HomeScreen) -> Option<[f32; 4]> {
    if !home.offers_open_guide() {
        return None;
    }
    let y = if home.rows().is_empty() {
        NOTICE_TOP + BUTTON_TOP
    } else {
        home.rows().len() as f32 * ROW_PITCH - home.scroll_offset() + FOOTER_TOP
    };
    Some([layout.lane_gutter(), y, BUTTON[0], BUTTON[1]])
}

fn open_guide(
    layout: Layout,
    [x, y, w, h]: [f32; 4],
    focus: HomeFocus,
    hover: Option<HomeFocus>,
) -> Div {
    let focused = focus == HomeFocus::OpenGuide;
    layout
        .rect(x, y, w, h)
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(if focused { ICE } else { PLATE }))
        .when(!focused && hover == Some(HomeFocus::OpenGuide), |button| {
            button.child(hover_rim(layout, h / 2.))
        })
        .child(
            layout
                .text(SAIRA, 20., 26., 600.)
                .text_color(rgb(if focused { ON_ICE } else { TEXT }))
                .child("Open the guide"),
        )
}

fn notice(layout: Layout, home: &HomeScreen, focus: HomeFocus, hover: Option<HomeFocus>) -> Div {
    let (title, detail) = notice_copy(home);
    let gutter = layout.lane_gutter();
    let width = (layout.width - 2. * gutter).max(0.);
    div()
        .child(
            layout.rect(gutter, NOTICE_TOP, width, 44.).child(
                layout
                    .text(SAIRA_TITLE, 34., 42., 700.)
                    .truncate()
                    .child(title),
            ),
        )
        .when_some(detail, |notice, detail| {
            notice.child(
                layout.rect(gutter, NOTICE_TOP + 50., width, 30.).child(
                    layout
                        .text(SAIRA, 20., 28., 400.)
                        .text_color(layout.secondary(DIM))
                        .truncate()
                        .child(detail),
                ),
            )
        })
        .children(
            button_bounds(layout, home).map(|bounds| open_guide(layout, bounds, focus, hover)),
        )
}

/// A Guide-region point as a point in Home's region, if it lies in it:
/// beside it, as in the picture column of a short landscape phone, or under
/// it, as in a bottom inset, nothing of Home is drawn.
fn region_point(layout: Layout, point: [f32; 2]) -> Option<[f32; 2]> {
    let [x, y, width, height] = region(layout);
    super::contains([x, y, width, height], point).then_some([point[0] - x, point[1] - y])
}

/// Whether a Guide-region point lies in Home's region, where drags and
/// wheel travel scroll it.
pub(crate) fn in_region(layout: Layout, point: [f32; 2]) -> bool {
    region_point(layout, point).is_some()
}

/// The debug selector of the card at `index` in the row at `position`.
pub(crate) fn card_selector(position: usize, index: usize) -> String {
    format!("home-card-{position}-{index}")
}

/// The debug selector of a part of a card: its "time" text, its "star"
/// or its "more" chip.
pub(crate) fn card_part_selector(position: usize, index: usize, part: &str) -> String {
    format!("home-card-{position}-{index}-{part}")
}

/// The row band under a Guide-region point: its header, its cards and the
/// gaps between them.
pub(crate) fn row_hit(layout: Layout, home: &HomeScreen, point: [f32; 2]) -> Option<HomeRow> {
    let [_, y] = region_point(layout, point)?;
    let position = ((y + home.scroll_offset()) / ROW_PITCH).floor() as usize;
    home.rows().get(position).map(|row| row.kind)
}

/// The Home control under a Guide-region point, mirroring `render`.
pub(crate) fn hit(layout: Layout, home: &HomeScreen, point: [f32; 2]) -> Option<HomeFocus> {
    let local = region_point(layout, point)?;
    if button_bounds(layout, home).is_some_and(|bounds| super::contains(bounds, local)) {
        return Some(HomeFocus::OpenGuide);
    }
    let kind = row_hit(layout, home, point)?;
    let position = home.rows().iter().position(|row| row.kind == kind)?;
    let row = &home.rows()[position];
    let metrics = metrics(layout);
    let index = shown_cards(layout, home, position)
        .find(|&index| super::contains(card_rect(layout, home, position, index), local))?;
    let card = &row.cards[index];
    let [left, card_top, ..] = card_rect(layout, home, position, index);
    let [x, y] = [local[0] - left, local[1] - card_top];
    let more = card.more() > 0 && super::contains(more_rect(metrics.card_width), [x, y]);
    Some(if more {
        HomeFocus::More { row: kind, index }
    } else {
        HomeFocus::Card { row: kind, index }
    })
}
