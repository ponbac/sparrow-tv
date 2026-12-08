//! The Carrier sheet: the Event's Follow rows, then every service and
//! quality it is on, drawn in the Choose groups sheet's chrome.

use std::ops::Range;

use chrono::{DateTime, Utc};
use gpui::{Div, div, prelude::*, rgb, rgba};
use sparrow_tv_guide::home::{
    CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard, FollowLabel, FollowNote, FollowRow,
    FollowRowState, SheetFollows,
};

use super::{
    CELL, DIM, ICE, Layout, ON_ICE, ON_ICE_DIM, PANEL, PLATE, Pointer, SAIRA, SAIRA_TITLE, TEXT,
    clock_time, close_button,
    home::{heading, start_line},
    layout::SheetViewport,
};

const PADDING: f32 = 30.;
/// The line under the heading: when the Event starts, or a Follow edit's
/// words, which may wrap once, down to the list's top.
const LINE_Y: f32 = 81.;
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
/// A Follow row's height, where a touch profile does not need it taller.
const FOLLOW_HEIGHT: f32 = 64.;
/// The least a Follow row is tall on a touch profile, in logical pixels.
const FOLLOW_TOUCH_PX: f32 = 48.;
/// A dimmed line in the list: two lines of [`dim_line`]'s text, as far as
/// it wraps.
const DIM_LINE_HEIGHT: f32 = 52.;
const CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m20 6-11 11-5-5"/></svg>"#;

/// A control in the sheet: Close, a Follow row by its slot, or a member by
/// entry and member index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum CarrierHit {
    Close,
    Follow(usize),
    Member(usize, usize),
}

impl CarrierHit {
    /// The focus this control takes on `card`. A Follow row that takes no
    /// focus is refused where focus is set.
    pub(in super::super) fn focus(self, card: &EventCard) -> Option<CarrierFocus> {
        match self {
            Self::Close => Some(CarrierFocus::Close),
            Self::Follow(slot) => Some(CarrierFocus::Follow(slot)),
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

/// A Follow row's height: at least [`FOLLOW_TOUCH_PX`] on a touch profile.
fn follow_height(layout: Layout) -> f32 {
    match layout.profile.pointer() {
        Some(Pointer::Coarse) => FOLLOW_HEIGHT.max(FOLLOW_TOUCH_PX / layout.unit),
        _ => FOLLOW_HEIGHT,
    }
}

/// What the sheet's list holds, top to bottom.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Item {
    Follow(usize),
    Note(FollowNote),
    /// The line that says Follows are off.
    Off,
    Entry(usize),
}

/// Every item's top and bottom down the whole list, before scrolling: the
/// Follow rows, the note under a title's row or the line that says Follows
/// are off, then the entries. Drawing, hit testing, the list's height and
/// revealing focus all read this.
fn spans(layout: Layout, card: &EventCard, follows: &SheetFollows) -> Vec<(Item, Range<f32>)> {
    let row_width = row_width(layout);
    let follow = follow_height(layout);
    let items = (0..follows.rows().len())
        .map(|slot| (Item::Follow(slot), follow))
        .chain(
            follows
                .note()
                .map(|note| (Item::Note(note), DIM_LINE_HEIGHT)),
        )
        .chain(matches!(follows, SheetFollows::Off).then_some((Item::Off, DIM_LINE_HEIGHT)))
        .chain(
            (card.entries().iter().enumerate())
                .map(|(index, entry)| (Item::Entry(index), entry_height(row_width, entry))),
        );
    let mut top = 0.;
    items
        .map(|(item, height)| {
            let span = top..top + height;
            top = span.end + ENTRY_GAP;
            (item, span)
        })
        .collect()
}

/// The items the list draws, with their span in the list area, scrolled:
/// those reaching into the area between the list's top and the sheet's
/// bottom.
fn placed(
    layout: Layout,
    card: &EventCard,
    follows: &SheetFollows,
    viewport: &SheetViewport,
) -> Vec<(Item, Range<f32>)> {
    let offset = viewport.scroll.offset() * ENTRY_PITCH;
    let area = layout.height - LIST_Y;
    spans(layout, card, follows)
        .into_iter()
        .map(|(item, span)| (item, span.start - offset..span.end - offset))
        .filter(|(_, span)| span.end > 0. && span.start < area)
        .collect()
}

/// Scrolls the list, in rows of [`ENTRY_PITCH`], so what has focus is in
/// view: a Follow row, or the focused member's entry, or the focused
/// chip's line when the entry is taller than the view. The close button
/// is above the list.
fn reveal(
    layout: Layout,
    card: &EventCard,
    follows: &SheetFollows,
    chooser: &CarrierChooser,
    viewport: &mut SheetViewport,
) {
    let row_width = row_width(layout);
    let spans = spans(layout, card, follows);
    let span_of = |wanted: Item| {
        (spans.iter())
            .find(|(item, _)| *item == wanted)
            .map(|(_, span)| span.clone())
    };
    let view = layout.height - LIST_Y - LIST_BOTTOM;
    let target = match chooser.focus() {
        _ if !viewport.following() => None,
        CarrierFocus::Close => None,
        CarrierFocus::Follow(slot) => span_of(Item::Follow(*slot)),
        CarrierFocus::Member(_) => chooser.position(card).and_then(|(entry, member)| {
            let span = span_of(Item::Entry(entry))?;
            if span.end - span.start <= view {
                return Some(span);
            }
            let chip = chip_rects(row_width, &card.entries()[entry])
                .get(member)
                .copied();
            Some(chip.map_or(span.clone(), |[_, y, _, height]| {
                span.start + y - CHIPS_TOP..span.start + y + height + ENTRY_GAP
            }))
        }),
    };
    let content = spans.last().map_or(0., |(_, span)| span.end);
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

/// The debug selector of a dimmed line's text in the list.
pub(crate) const DIM_LINE_SELECTOR: &str = "carrier-dim-line";

/// The debug selector of a Follow edit's words in the sheet.
pub(crate) const FEEDBACK_SELECTOR: &str = "carrier-feedback";

/// The debug selector of the sheet's panel.
pub(crate) const SHEET_SELECTOR: &str = "carrier-sheet";

/// The debug selector of the sheet's Follow row at `slot`.
pub(crate) fn follow_selector(slot: usize) -> String {
    format!("carrier-follow-{slot}")
}

/// What a Follow row says.
fn follow_line(row: &FollowRow) -> String {
    let name = match &row.label {
        FollowLabel::Side(side) => side.as_str(),
        FollowLabel::Title => "this title",
    };
    match row.state {
        FollowRowState::Loading | FollowRowState::Follow(_) => format!("Follow {name}"),
        FollowRowState::Following(_) => format!("Following {name}"),
        FollowRowState::CannotFollow => format!("Can’t follow {name}."),
    }
}

fn note_line(note: FollowNote) -> &'static str {
    match note {
        FollowNote::MatchesAnother => "Matches a title you follow.",
        FollowNote::AlsoMatchesAnother => "Also matches another title you follow.",
    }
}

const FOLLOWS_OFF: &str = "Follows couldn’t be read, so they are off. Nothing was erased.";

/// The sheet control under a sheet-region point, mirroring `render`. A
/// point in the sheet that is no control is `None`; so is one outside it,
/// which the caller treats as the scrim.
pub(in super::super) fn hit(
    layout: Layout,
    card: &EventCard,
    follows: &SheetFollows,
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
    let (item, span) = placed(layout, card, follows, viewport)
        .into_iter()
        .find(|(_, span)| span.contains(&list_y))?;
    let index = match item {
        // A row that takes no focus takes no press either.
        Item::Follow(slot) => {
            let row = follows.rows().get(slot);
            return row
                .is_some_and(FollowRow::focusable)
                .then_some(CarrierHit::Follow(slot));
        }
        Item::Note(_) | Item::Off => return None,
        Item::Entry(index) => index,
    };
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

/// A Follow row: dimmed when it takes no focus, ice when it has focus,
/// and led by a check when the side or title is followed.
fn follow_row(layout: Layout, row: &FollowRow, focused: bool, rect: Div) -> Div {
    let ink = match (focused, row.focusable()) {
        (true, _) => rgb(ON_ICE),
        (false, true) => rgb(TEXT),
        (false, false) => rgba(DIM),
    };
    let following = matches!(row.state, FollowRowState::Following(_));
    rect.rounded(layout.px(8.))
        .bg(if focused { rgb(ICE) } else { rgb(CELL) })
        .flex()
        .items_center()
        .gap(layout.px(10.))
        .px(layout.px(16.))
        .overflow_hidden()
        .when(following, |row| row.child(layout.icon(CHECK, 24., ink)))
        .child(
            layout
                .text(SAIRA, 21., 28., 700.)
                .min_w_0()
                .truncate()
                .text_color(ink)
                .child(follow_line(row)),
        )
}

/// A dimmed line in the list: a note under a title's row, or what stands
/// for the rows when Follows are off.
fn dim_line(layout: Layout, text: &'static str, rect: Div) -> Div {
    rect.child(
        layout
            .text(SAIRA, 17., 24., 400.)
            .debug_selector(|| DIM_LINE_SELECTOR.into())
            .text_color(rgba(DIM))
            .whitespace_normal()
            .line_clamp(2)
            .child(text),
    )
}

/// Draws the open sheet, with `feedback` in the line under its heading
/// while there is any. Without a sheet the viewport goes back to the top,
/// so the next card's sheet opens on its own focus.
pub(in super::super) fn render(
    layout: Layout,
    open: Option<(&CarrierChooser, &EventCard, &SheetFollows)>,
    viewport: &mut SheetViewport,
    now: DateTime<Utc>,
    feedback: Option<&'static str>,
) -> Option<Div> {
    let Some((chooser, card, follows)) = open else {
        *viewport = SheetViewport::default();
        return None;
    };
    let focus = chooser.focus();
    let position = chooser.position(card);
    reveal(layout, card, follows, chooser, viewport);
    let row_width = row_width(layout);
    let list = layout
        .rect(PADDING, LIST_Y, row_width, layout.height - LIST_Y)
        .overflow_hidden()
        .children(
            placed(layout, card, follows, viewport)
                .into_iter()
                .map(|(item, span)| {
                    let rect = layout.rect(0., span.start, row_width, span.end - span.start);
                    let index = match item {
                        Item::Follow(slot) => {
                            return follow_row(
                                layout,
                                &follows.rows()[slot],
                                *focus == CarrierFocus::Follow(slot),
                                rect.debug_selector(move || follow_selector(slot)),
                            );
                        }
                        Item::Note(note) => return dim_line(layout, note_line(note), rect),
                        Item::Off => return dim_line(layout, FOLLOWS_OFF, rect),
                        Item::Entry(index) => index,
                    };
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
                    rect.debug_selector(move || entry_selector(index))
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
        .debug_selector(|| SHEET_SELECTOR.into())
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .overflow_hidden()
        .child(
            layout
                .rect(PADDING, 30., width(layout) - 130., 48.)
                .debug_selector(|| "carrier-heading".into())
                .child(
                    layout
                        .text(SAIRA_TITLE, 36., 46., 700.)
                        .truncate()
                        .child(heading(card)),
                ),
        )
        .child(match feedback {
            // Two lines at most, so on any width the words stop above the
            // list.
            Some(words) => layout
                .rect(PADDING, LINE_Y, row_width, LIST_Y - LINE_Y)
                .overflow_hidden()
                .child(
                    layout
                        .text(SAIRA, 17., 24., 400.)
                        .debug_selector(|| FEEDBACK_SELECTOR.into())
                        .text_color(rgb(ICE))
                        .whitespace_normal()
                        .line_clamp(2)
                        .child(words),
                ),
            None => layout
                .rect(PADDING, LINE_Y, width(layout) - 130., 28.)
                .child(
                    layout
                        .text(SAIRA, 17., 24., 400.)
                        .text_color(rgba(DIM))
                        .truncate()
                        .child(format!("{when} · Choose where to watch")),
                ),
        })
        .child(close_button(
            layout,
            layout
                .rect(width(layout) + close_x, close_y, close_w, close_h)
                .debug_selector(|| "carrier-close".into()),
            *focus == CarrierFocus::Close,
            PLATE,
        ))
        .child(list);
    Some(div().absolute().inset_0().bg(rgba(0x050910b3)).child(sheet))
}

#[cfg(all(test, target_os = "linux"))]
pub(super) mod tests {
    use gpui::{px, size};

    use super::*;
    use crate::{
        FormFactor, Insets,
        guide_view::{PocketMode, Profile, setup::tests::with_shipped_fonts},
    };

    /// Asserts each of `words`, a Follow edit's, fits the sheet's line in
    /// its two lines, and every dimmed line's text its own two, wrapped in
    /// the shipped fonts on a TV, desktops and phones down to 320 wide, the
    /// narrowest real phone. Narrower sheets, such as the 170 wide the
    /// geometry tests use, cut these lines after two rather than run them
    /// onto a control; no device draws one.
    pub(crate) fn assert_lines_fit(words: &[&str]) {
        // Each size, and the size its window shrank from if that decides
        // the layout: a desktop window keeps its desktop layout a little
        // below the size it would need to get one.
        let sizes = [
            (FormFactor::Television, (1920., 1080.), None),
            (FormFactor::Television, (1280., 720.), None),
            (FormFactor::Desktop, (1280., 720.), None),
            (FormFactor::Desktop, (876., 496.), Some((900., 520.))),
            (FormFactor::Desktop, (876., 496.), None),
            (FormFactor::Handheld, (412., 915.), None),
            (FormFactor::Handheld, (360., 800.), None),
            (FormFactor::Handheld, (320., 640.), None),
            (FormFactor::Handheld, (915., 412.), None),
        ];
        let dimmed = [
            note_line(FollowNote::MatchesAnother),
            note_line(FollowNote::AlsoMatchesAnother),
            FOLLOWS_OFF,
        ];
        with_shipped_fonts(|window| {
            for (form_factor, (width, height), shrank_from) in sizes {
                let before = shrank_from.map(|size| Profile::select(form_factor, size, None));
                let profile = Profile::select(form_factor, (width, height), before);
                if shrank_from.is_some() {
                    assert!(matches!(profile, Profile::Desktop(_)), "{profile:?}");
                }
                let window_layout = Layout::placed(
                    profile,
                    size(px(width), px(height)),
                    Insets::default(),
                    PocketMode::Guide,
                );
                let layout = window_layout.region(window_layout.m.sheet);
                let lines = |text: &str| {
                    let wrapped = window
                        .text_system()
                        .shape_text(
                            text.to_owned().into(),
                            layout.px(17.),
                            &[gpui::TextRun {
                                font: gpui::font(SAIRA),
                                len: text.len(),
                                ..gpui::TextRun::default()
                            }],
                            Some(layout.px(row_width(layout))),
                            None,
                        )
                        .unwrap();
                    wrapped
                        .iter()
                        .map(|line| line.wrap_boundaries.len() + 1)
                        .sum::<usize>()
                };
                for text in words.iter().chain(&dimmed) {
                    let drawn = lines(text);
                    assert!(
                        drawn <= 2,
                        "{form_factor:?} {width}x{height}: {drawn} lines for {text}"
                    );
                }
            }
        });
    }
}
