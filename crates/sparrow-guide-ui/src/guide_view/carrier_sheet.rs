//! The Carrier sheet: every service and quality an Event is on, drawn in the
//! Choose groups sheet's chrome.

use std::ops::Range;

use chrono::{DateTime, Utc};
use gpui::{Div, div, prelude::*, rgb, rgba};
use sparrow_tv_guide::home::{CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard};

use super::{
    CELL, DIM, ICE, Layout, ON_ICE, ON_ICE_DIM, PANEL, PLATE, SAIRA, SAIRA_TITLE, TEXT, clock_time,
    close_button,
    home::{heading, start_line},
    layout::SheetViewport,
};

const PADDING: f32 = 30.;
const LIST_Y: f32 = 130.;
/// Room kept below an entry the sheet reveals.
const LIST_BOTTOM: f32 = 30.;
/// The height of an entry whose chips fit on one line, or that has none.
const ENTRY_HEIGHT: f32 = 120.;
const ENTRY_GAP: f32 = 12.;
/// The list scrolls in rows of this pitch, though an entry whose chips wrap
/// is taller.
pub(in super::super) const ENTRY_PITCH: f32 = ENTRY_HEIGHT + ENTRY_GAP;
const CHIP_INSET: f32 = 16.;
const CHIPS_TOP: f32 = 68.;
const CHIP_HEIGHT: f32 = 40.;
const CHIP_GAP: f32 = 10.;
const CLOSE: [f32; 4] = [-78., 30., 48., 48.];

/// A control in the sheet: Close, or a member by entry and member index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum CarrierHit {
    Close,
    Member(usize, usize),
}

impl CarrierHit {
    /// The focus this control takes on `card`.
    pub(in super::super) fn focus(self, card: &EventCard) -> Option<CarrierFocus> {
        match self {
            Self::Close => Some(CarrierFocus::Close),
            Self::Member(entry, member) => {
                let member = card.entries().get(entry)?.members().get(member)?;
                Some(CarrierFocus::Member(member.channel().id().clone()))
            }
        }
    }
}

fn width(layout: Layout) -> f32 {
    layout.sheet_width()
}

fn left(layout: Layout) -> f32 {
    layout.width - layout.sheet_width()
}

fn row_width(layout: Layout) -> f32 {
    width(layout) - 2. * PADDING
}

const CHIP_WIDTH: f32 = 104.;
/// A chip shows the member's own start when an entry's members start at
/// different times.
const MIXED_CHIP_WIDTH: f32 = 150.;

fn chip_width(entry: &Entry) -> f32 {
    if entry.mixed_starts() {
        MIXED_CHIP_WIDTH
    } else {
        CHIP_WIDTH
    }
}

/// How many chips fit on one line of an entry `row_width` wide.
fn chip_lines(row_width: f32) -> ChipLines {
    let inner = row_width - 2. * CHIP_INSET;
    let per_line =
        |width: f32| (((inner + CHIP_GAP) / (width.min(inner) + CHIP_GAP)).floor() as usize).max(1);
    ChipLines {
        same_start: per_line(CHIP_WIDTH),
        mixed_starts: per_line(MIXED_CHIP_WIDTH),
    }
}

/// How the sheet drawn in the sheet region `layout` wraps chips, for the
/// remote to move by.
pub(in super::super) fn sheet_chip_lines(layout: Layout) -> ChipLines {
    chip_lines(row_width(layout))
}

fn chip_label(entry: &Entry, index: usize) -> String {
    let member = &entry.members()[index];
    if entry.mixed_starts() {
        format!("{} · {}", member.chip(), clock_time(member.starts_at()))
    } else {
        member.chip().to_owned()
    }
}

/// Where each chip of an entry sits inside the entry, an entry of one
/// member having none. Chips wrap onto further lines rather than run past
/// the entry's edge, so every member the remote can focus is drawn and can
/// be tapped. Drawing, hit testing, the entry's height and revealing focus
/// all read this.
fn chip_rects(row_width: f32, entry: &Entry) -> Vec<[f32; 4]> {
    let members = entry.members().len();
    if members == 1 {
        return Vec::new();
    }
    let width = chip_width(entry).min(row_width - 2. * CHIP_INSET);
    let lines = chip_lines(row_width);
    (0..members)
        .map(|member| {
            let (line, column) = lines.place(entry, member);
            [
                CHIP_INSET + column as f32 * (width + CHIP_GAP),
                CHIPS_TOP + line as f32 * (CHIP_HEIGHT + CHIP_GAP),
                width,
                CHIP_HEIGHT,
            ]
        })
        .collect()
}

fn entry_height(row_width: f32, entry: &Entry) -> f32 {
    chip_rects(row_width, entry)
        .last()
        .map_or(ENTRY_HEIGHT, |[_, y, _, height]| {
            (y + height + ENTRY_GAP).max(ENTRY_HEIGHT)
        })
}

/// Each entry's top and bottom down the whole list, before scrolling.
fn spans(row_width: f32, card: &EventCard) -> Vec<Range<f32>> {
    let mut top = 0.;
    card.entries()
        .iter()
        .map(|entry| {
            let span = top..top + entry_height(row_width, entry);
            top = span.end + ENTRY_GAP;
            span
        })
        .collect()
}

/// The entries the list draws, by index with their span in the list area,
/// scrolled: those reaching into the area between the list's top and the
/// sheet's bottom.
fn placed(layout: Layout, card: &EventCard, viewport: &SheetViewport) -> Vec<(usize, Range<f32>)> {
    let offset = viewport.scroll.offset() * ENTRY_PITCH;
    let area = layout.height - LIST_Y;
    spans(row_width(layout), card)
        .into_iter()
        .enumerate()
        .map(|(index, span)| (index, span.start - offset..span.end - offset))
        .filter(|(_, span)| span.end > 0. && span.start < area)
        .collect()
}

/// Scrolls the list, in rows of [`ENTRY_PITCH`], so the focused member's
/// entry is in view, or the focused chip's line when the entry is taller
/// than the view.
fn reveal(
    layout: Layout,
    card: &EventCard,
    focus: Option<(usize, usize)>,
    viewport: &mut SheetViewport,
) {
    let row_width = row_width(layout);
    let spans = spans(row_width, card);
    let view = layout.height - LIST_Y - LIST_BOTTOM;
    let target = focus
        .filter(|_| viewport.following())
        .and_then(|(entry, member)| {
            let span = spans.get(entry)?.clone();
            if span.end - span.start <= view {
                return Some(span);
            }
            let chip = chip_rects(row_width, &card.entries()[entry])
                .get(member)
                .copied();
            Some(chip.map_or(span.clone(), |[_, y, _, height]| {
                span.start + y - CHIPS_TOP..span.start + y + height + ENTRY_GAP
            }))
        });
    let content = spans.last().map_or(0., |span| span.end);
    viewport.scroll.reveal_span(
        content / ENTRY_PITCH,
        view / ENTRY_PITCH,
        target.map(|span| span.start / ENTRY_PITCH..span.end / ENTRY_PITCH),
    );
}

/// An entry's first line: its Service Label, else its Channel Group, with a
/// Channel Number when two entries would read the same.
fn entry_name(entry: &Entry) -> String {
    let name = entry.name();
    match entry.number() {
        Some(number) => format!("{name} · {number}"),
        None => name.to_owned(),
    }
}

/// The debug selector of the sheet's entry at `index`, as tests find it.
pub(crate) fn entry_selector(index: usize) -> String {
    format!("carrier-entry-{index}")
}

/// The sheet control under a sheet-region point, mirroring `render`. A
/// point in the sheet that is no control is `None`; so is one outside it,
/// which the caller treats as the scrim.
pub(in super::super) fn hit(
    layout: Layout,
    card: &EventCard,
    viewport: &SheetViewport,
    [x, y]: [f32; 2],
) -> Option<CarrierHit> {
    let x = x - left(layout);
    if x < 0. {
        return None;
    }
    let [close_x, close_y, close_w, close_h] = CLOSE;
    if super::contains([width(layout) + close_x, close_y, close_w, close_h], [x, y]) {
        return Some(CarrierHit::Close);
    }
    let list_y = y - LIST_Y;
    let row_width = row_width(layout);
    if !(0. ..layout.height - LIST_Y).contains(&list_y)
        || !(PADDING..PADDING + row_width).contains(&x)
    {
        return None;
    }
    let (index, span) = placed(layout, card, viewport)
        .into_iter()
        .find(|(_, span)| span.contains(&list_y))?;
    let entry = &card.entries()[index];
    let point = [x - PADDING, list_y - span.start];
    let member = if entry.members().len() == 1 {
        0
    } else {
        chip_rects(row_width, entry)
            .into_iter()
            .position(|chip| super::contains(chip, point))?
    };
    Some(CarrierHit::Member(index, member))
}

/// Draws the open sheet. Without one the viewport goes back to the top, so
/// the next card's sheet opens on its own focus.
pub(in super::super) fn render(
    layout: Layout,
    open: Option<(&CarrierChooser, &EventCard)>,
    viewport: &mut SheetViewport,
    now: DateTime<Utc>,
) -> Option<Div> {
    let Some((chooser, card)) = open else {
        *viewport = SheetViewport::default();
        return None;
    };
    let focus = chooser.focus();
    let position = chooser.position(card);
    reveal(layout, card, position, viewport);
    let row_width = row_width(layout);
    let list = layout
        .rect(PADDING, LIST_Y, row_width, layout.height - LIST_Y)
        .overflow_hidden()
        .children(
            placed(layout, card, viewport)
                .into_iter()
                .map(|(index, span)| {
                    let entry = &card.entries()[index];
                    let focused_member = position
                        .filter(|(at, _)| *at == index)
                        .map(|(_, member)| member);
                    let lone = entry.members().len() == 1;
                    let row_focused = lone && focused_member.is_some();
                    let ink = if row_focused { rgb(ON_ICE) } else { rgb(TEXT) };
                    let secondary = if row_focused {
                        rgba(ON_ICE_DIM)
                    } else {
                        rgba(DIM)
                    };
                    let mut detail = Vec::new();
                    if entry.label().is_some() && !entry.group().is_empty() {
                        detail.push(entry.group().to_owned());
                    }
                    if entry.starts_at() != card.starts_at() {
                        detail.push(format!("Starts {}", clock_time(entry.starts_at())));
                    }
                    let chips = chip_rects(row_width, entry);
                    layout
                        .rect(0., span.start, row_width, span.end - span.start)
                        .debug_selector(move || entry_selector(index))
                        .rounded(layout.px(8.))
                        .bg(if row_focused { rgb(ICE) } else { rgb(CELL) })
                        .text_color(ink)
                        .overflow_hidden()
                        .child(
                            layout.rect(16., 12., row_width - 32., 28.).child(
                                layout
                                    .text(SAIRA, 21., 28., 700.)
                                    .truncate()
                                    .child(entry_name(entry)),
                            ),
                        )
                        .child(
                            layout.rect(16., 40., row_width - 32., 24.).child(
                                layout
                                    .text(SAIRA, 17., 24., 400.)
                                    .truncate()
                                    .text_color(secondary)
                                    .child(detail.join(" · ")),
                            ),
                        )
                        .children(chips.into_iter().enumerate().map(
                            |(member, [x, y, width, height])| {
                                let focused = focused_member == Some(member);
                                layout
                                    .rect(x, y, width, height)
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(if focused { ICE } else { PLATE }))
                                    .child(
                                        layout
                                            .text(SAIRA, 18., 24., 700.)
                                            .text_color(rgb(if focused { ON_ICE } else { TEXT }))
                                            .child(chip_label(entry, member)),
                                    )
                            },
                        ))
                }),
        );
    let (when, _) = start_line(card.starts_at(), now);
    let [close_x, close_y, close_w, close_h] = CLOSE;
    let sheet = layout
        .rect(left(layout), 0., width(layout), layout.height)
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .overflow_hidden()
        .child(
            layout.rect(PADDING, 30., width(layout) - 130., 48.).child(
                layout
                    .text(SAIRA_TITLE, 36., 46., 700.)
                    .truncate()
                    .child(heading(card)),
            ),
        )
        .child(
            layout.rect(PADDING, 81., width(layout) - 130., 28.).child(
                layout
                    .text(SAIRA, 17., 24., 400.)
                    .text_color(rgba(DIM))
                    .truncate()
                    .child(format!("{when} · Choose where to watch")),
            ),
        )
        .child(close_button(
            layout,
            layout.rect(width(layout) + close_x, close_y, close_w, close_h),
            *focus == CarrierFocus::Close,
            PLATE,
        ))
        .child(list);
    Some(div().absolute().inset_0().bg(rgba(0x050910b3)).child(sheet))
}
