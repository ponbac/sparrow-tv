//! The Follows sheet: every team and title followed, one row each, drawn
//! in the chrome the Choose groups and Sources sheets share.
//!
//! Its rows are of one height, so it places them by index at one pitch, as
//! Choose groups does; the Carrier sheet's `spans` lays out items of
//! different kinds and heights, which this list has none of.

use std::ops::Range;

use gpui::{Div, div, prelude::*, rgb, rgba};
use sparrow_core::Follows;
use sparrow_tv_guide::follows_list::{FollowsList, FollowsListFocus, ListedKind};

use super::{
    CELL, DIM, ICE, Layout, MUTE, ON_ICE, ON_ICE_DIM, PANEL, PLATE, Profile, SAIRA, SAIRA_TITLE,
    TEXT, close_button, contains, layout::SheetViewport,
};

const PADDING: f32 = 30.;
const CLOSE: [f32; 4] = [-78., 30., 48., 48.];
/// The line under the heading: what to do, or a Follow edit's words, which
/// may wrap once, down to the list's top.
const LINE_Y: f32 = 81.;
const LIST_Y: f32 = 130.;
/// Room kept below a row the sheet reveals.
const LIST_BOTTOM: f32 = 30.;
/// A row's height, two lines and their padding, where a touch profile does
/// not need it taller.
const ROW_HEIGHT: f32 = 76.;
const ROW_GAP: f32 = 8.;
/// The line that stands for the rows when nothing is followed: two lines.
const EMPTY_HEIGHT: f32 = 52.;

/// What the heading line says while there is nothing else to say and the
/// list has rows.
pub(in super::super) const HINT: &str = "Press a row to remove it, or to follow it again.";
/// What the list area says when nothing was followed as the sheet opened.
const EMPTY: &str = "Follow a team or a title from an Event on Home.";
/// The same on a television, naming the remote's way to an Event's Follow
/// rows: the Shield may keep the menu key for itself.
const EMPTY_TV: &str = "Hold OK on an Event on Home to follow a team or a title.";

fn empty(layout: Layout) -> &'static str {
    if layout.profile == Profile::Tv {
        EMPTY_TV
    } else {
        EMPTY
    }
}
/// After a removed row's name, never cut.
const REMOVED: &str = " · Removed";
/// A removed row's second line.
const FOLLOW_AGAIN: &str = "Press to follow again";

fn width(layout: Layout) -> f32 {
    layout.sheet_width()
}

fn left(layout: Layout) -> f32 {
    layout.width - layout.sheet_width()
}

fn row_width(layout: Layout) -> f32 {
    width(layout) - 2. * PADDING
}

fn row_height(layout: Layout) -> f32 {
    layout.touch_row(ROW_HEIGHT)
}

/// The distance from one row's top to the next's: the unit the list
/// scrolls in.
pub(in super::super) fn pitch(layout: Layout) -> f32 {
    row_height(layout) + ROW_GAP
}

/// Where row `row` sits down the whole list, before scrolling.
fn span(layout: Layout, row: usize) -> Range<f32> {
    let top = row as f32 * pitch(layout);
    top..top + row_height(layout)
}

/// The height of the list area, between its top and the sheet's bottom.
fn area(layout: Layout) -> f32 {
    layout.height - LIST_Y
}

/// The sheet's parts in sheet coordinates: the heading line, the rows in
/// view with their index, and the line that stands for no rows. Drawing,
/// hit testing and the list's scroll all read this or [`span`].
struct Placement {
    line: [f32; 4],
    rows: Vec<(usize, [f32; 4])>,
    empty: Option<[f32; 4]>,
}

fn place(layout: Layout, rows: usize, viewport: &SheetViewport) -> Placement {
    let offset = viewport.scroll.offset() * pitch(layout);
    let placed = (0..rows)
        .map(|row| (row, span(layout, row)))
        .map(|(row, span)| (row, span.start - offset..span.end - offset))
        .filter(|(_, span)| span.end > 0. && span.start < area(layout))
        .map(|(row, span)| {
            let rect = [
                PADDING,
                LIST_Y + span.start,
                row_width(layout),
                span.end - span.start,
            ];
            (row, rect)
        })
        .collect();
    Placement {
        line: [PADDING, LINE_Y, row_width(layout), LIST_Y - LINE_Y],
        rows: placed,
        empty: (rows == 0).then(|| [PADDING, LIST_Y, row_width(layout), EMPTY_HEIGHT]),
    }
}

/// Scrolls the list, in rows of [`pitch`], so a focused row is in view.
/// Close is above the list.
fn reveal(layout: Layout, list: &FollowsList, viewport: &mut SheetViewport) {
    let pitch = pitch(layout);
    let target = match list.focus() {
        FollowsListFocus::Row(row) if viewport.following() => Some(span(layout, row)),
        FollowsListFocus::Row(_) | FollowsListFocus::Close => None,
    };
    let content = list
        .rows()
        .len()
        .checked_sub(1)
        .map_or(0., |last| span(layout, last).end);
    viewport.scroll.reveal_span(
        content / pitch,
        (area(layout) - LIST_BOTTOM) / pitch,
        target.map(|span| span.start / pitch..span.end / pitch),
    );
}

/// The sheet control under a sheet-region point, mirroring `render`. A
/// point in the sheet that is no control is `None`; so is one outside it,
/// which the caller treats as the scrim.
pub(in super::super) fn hit(
    layout: Layout,
    list: &FollowsList,
    viewport: &SheetViewport,
    [x, y]: [f32; 2],
) -> Option<FollowsListFocus> {
    let [close_x, close_y, close_w, close_h] = CLOSE;
    let x = x - left(layout);
    if x < 0. {
        return None;
    }
    if contains([width(layout) + close_x, close_y, close_w, close_h], [x, y]) {
        return Some(FollowsListFocus::Close);
    }
    if !(LIST_Y..layout.height).contains(&y) {
        return None;
    }
    place(layout, list.rows().len(), viewport)
        .rows
        .into_iter()
        .find(|(_, rect)| contains(*rect, [x, y]))
        .map(|(row, _)| FollowsListFocus::Row(row))
}

/// The debug selector of the sheet's panel.
pub(crate) const SHEET_SELECTOR: &str = "follows-sheet";
/// The debug selector of the heading line's text.
pub(crate) const LINE_SELECTOR: &str = "follows-line";
/// The debug selector of the line that stands for no rows.
pub(crate) const EMPTY_SELECTOR: &str = "follows-empty";
/// The debug selector of the list area rows are clipped to.
pub(crate) const LIST_SELECTOR: &str = "follows-list";

/// The debug selector of row `row`.
pub(crate) fn row_selector(row: usize) -> String {
    format!("follows-row-{row}")
}

/// The debug selector of row `row`'s first line: its name, and that it was
/// removed.
pub(crate) fn name_selector(row: usize) -> String {
    format!("follows-row-name-{row}")
}

/// The debug selector of row `row`'s " · Removed".
pub(crate) fn removed_selector(row: usize) -> String {
    format!("follows-row-removed-{row}")
}

/// The open sheet as it is drawn.
pub(in super::super) struct FollowsSheet<'a> {
    pub(in super::super) list: &'a FollowsList,
    /// The Follows published, which each row reads its state from.
    pub(in super::super) follows: &'a Follows,
    /// A Follow edit's words pressed in this opening of the sheet.
    pub(in super::super) words: Option<&'static str>,
}

/// Draws the open sheet.
pub(in super::super) fn render(
    layout: Layout,
    open: FollowsSheet<'_>,
    viewport: &mut SheetViewport,
) -> Div {
    let FollowsSheet {
        list,
        follows,
        words,
    } = open;
    reveal(layout, list, viewport);
    let placed = place(layout, list.rows().len(), viewport);
    let [close_x, close_y, close_w, close_h] = CLOSE;
    let [x, y, line_width, line_height] = placed.line;
    let line = match words {
        Some(words) => Some((words, rgb(ICE))),
        None if !list.rows().is_empty() => Some((HINT, rgba(DIM))),
        None => None,
    };
    let rows = placed.rows.into_iter().map(|(row, [x, y, width, height])| {
        let listed = &list.rows()[row];
        let focused = list.focus() == FollowsListFocus::Row(row);
        let followed = listed.followed(follows);
        let (ink, secondary) = match (focused, followed) {
            (true, _) => (rgb(ON_ICE), rgba(ON_ICE_DIM)),
            (false, true) => (rgb(TEXT), rgba(DIM)),
            (false, false) => (rgba(MUTE), rgba(DIM)),
        };
        let detail = match (followed, listed.kind()) {
            (false, _) => FOLLOW_AGAIN,
            (true, ListedKind::Team) => "Team",
            (true, ListedKind::Title) => "Title",
        };
        // The name gives way to " · Removed", which is never cut.
        let name = div()
            .flex()
            .min_w_0()
            .debug_selector(move || name_selector(row))
            .child(
                layout
                    .text(SAIRA, 21., 28., 700.)
                    .min_w_0()
                    .truncate()
                    .text_color(ink)
                    .child(listed.text().to_owned()),
            )
            .when(!followed, |name| {
                name.child(
                    layout
                        .text(SAIRA, 21., 28., 700.)
                        .flex_none()
                        .text_color(ink)
                        .debug_selector(move || removed_selector(row))
                        .child(REMOVED),
                )
            });
        layout
            .rect(x - PADDING, y - LIST_Y, width, height)
            .debug_selector(move || row_selector(row))
            .rounded(layout.px(8.))
            .bg(rgb(if focused { ICE } else { CELL }))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .px(layout.px(16.))
            .child(name)
            .child(
                layout
                    .text(SAIRA, 17., 24., 400.)
                    .truncate()
                    .text_color(secondary)
                    .child(detail),
            )
    });
    let list_area = layout
        .rect(PADDING, LIST_Y, row_width(layout), area(layout))
        .debug_selector(|| LIST_SELECTOR.into())
        .overflow_hidden()
        .children(rows);
    let sheet = layout
        .rect(left(layout), 0., width(layout), layout.height)
        .debug_selector(|| SHEET_SELECTOR.into())
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .overflow_hidden()
        .child(
            layout
                .rect(PADDING, 30., width(layout) - 130., 48.)
                .child(layout.text(SAIRA_TITLE, 40., 42., 700.).child("Follows")),
        )
        .children(line.map(|(text, color)| {
            // Two lines at most, so on any width the words stop above the
            // list.
            layout
                .rect(x, y, line_width, line_height)
                .overflow_hidden()
                .child(
                    layout
                        .text(SAIRA, 17., 24., 400.)
                        .debug_selector(|| LINE_SELECTOR.into())
                        .text_color(color)
                        .whitespace_normal()
                        .line_clamp(2)
                        .child(text),
                )
        }))
        .children(placed.empty.map(|[x, y, width, height]| {
            layout.rect(x, y, width, height).child(
                layout
                    .text(SAIRA, 17., 24., 400.)
                    .debug_selector(|| EMPTY_SELECTOR.into())
                    .text_color(rgba(DIM))
                    .whitespace_normal()
                    .line_clamp(2)
                    .child(empty(layout)),
            )
        }))
        .child(close_button(
            layout,
            layout.rect(width(layout) + close_x, close_y, close_w, close_h),
            list.focus() == FollowsListFocus::Close,
            PLATE,
        ))
        .child(list_area);
    div().absolute().inset_0().bg(rgba(0x050910b3)).child(sheet)
}

#[cfg(test)]
pub(super) mod tests {
    use chrono::DateTime;
    use gpui::{px, size};
    use sparrow_core::{FollowState, FollowTarget, FollowText};

    use super::*;
    use crate::{
        FormFactor, Insets,
        guide_view::{PocketMode, Pointer, Profile},
    };

    /// The sizes the sheet is checked at: TV, desktops, a portrait phone
    /// down to the narrowest, a short landscape phone and a tablet.
    pub(crate) const SIZES: [(FormFactor, (f32, f32)); 7] = [
        (FormFactor::Television, (1920., 1080.)),
        (FormFactor::Desktop, (1280., 720.)),
        (FormFactor::Desktop, (876., 496.)),
        (FormFactor::Handheld, (412., 915.)),
        (FormFactor::Handheld, (320., 640.)),
        (FormFactor::Handheld, (915., 412.)),
        (FormFactor::Handheld, (800., 1280.)),
    ];

    fn sheet_layout(form_factor: FormFactor, (width, height): (f32, f32)) -> Layout {
        let profile = Profile::select(form_factor, (width, height), None);
        let window = Layout::placed(
            profile,
            size(px(width), px(height)),
            Insets::default(),
            PocketMode::Guide,
        );
        window.region(window.m.sheet)
    }

    fn list_of(rows: usize) -> FollowsList {
        let mut follows = Follows::default();
        for row in 0..rows {
            let team = FollowTarget::Team(FollowText::stored(&format!("Team{row} FC")).unwrap());
            assert_eq!(
                follows.set(&team, FollowState::Active, DateTime::UNIX_EPOCH),
                Ok(true)
            );
        }
        FollowsList::new(&follows)
    }

    /// Every row in view lies inside the list area, and on a touch profile
    /// is at least 48 logical pixels tall, whatever the list is scrolled to.
    #[test]
    fn every_row_in_view_is_inside_the_list_and_tall_enough_to_touch() {
        for (form_factor, window) in SIZES {
            let layout = sheet_layout(form_factor, window);
            let mut list = list_of(30);
            for row in [0, 12, 29] {
                assert!(list.set_focus(FollowsListFocus::Row(row)));
                let mut viewport = SheetViewport::default();
                reveal(layout, &list, &mut viewport);
                let placed = place(layout, 30, &viewport);
                let list_area = [PADDING, LIST_Y, row_width(layout), area(layout)];
                let [_, _, _, focused] = placed
                    .rows
                    .iter()
                    .find(|(at, _)| *at == row)
                    .map(|(_, rect)| *rect)
                    .expect("the focused row is placed");
                assert!(focused > 0.);
                for (at, [x, y, width, height]) in &placed.rows {
                    let [lx, ly, lw, _] = list_area;
                    assert!(*x >= lx && x + width <= lx + lw, "{form_factor:?} {at}");
                    // A row the list scrolled under its top edge is clipped
                    // there; the focused one is wholly in view.
                    if *at == row {
                        assert!(*y >= ly, "{form_factor:?} {window:?}: row {at} at {y}");
                        assert!(y + height <= layout.height, "{form_factor:?} {at}");
                    }
                    if layout.profile.pointer() == Some(Pointer::Coarse) {
                        assert!(height * layout.unit >= 48., "{form_factor:?} {height}");
                    }
                }
            }
        }
    }

    /// A press lands on the row drawn under it, and Close; a press in the
    /// gap between rows, under the heading or beside the list hits nothing.
    #[test]
    fn a_press_hits_what_is_drawn_under_it() {
        for (form_factor, window) in SIZES {
            let layout = sheet_layout(form_factor, window);
            let mut list = list_of(30);
            assert!(list.set_focus(FollowsListFocus::Row(20)));
            let mut viewport = SheetViewport::default();
            reveal(layout, &list, &mut viewport);
            let placed = place(layout, 30, &viewport);
            let x = left(layout) + PADDING + 10.;
            for (row, [_, y, _, height]) in &placed.rows {
                let y = (y + height / 2.).clamp(LIST_Y + 1., layout.height - 1.);
                assert_eq!(
                    hit(layout, &list, &viewport, [x, y]),
                    Some(FollowsListFocus::Row(*row)),
                    "{form_factor:?}"
                );
            }
            let [_, first, _, height] = placed.rows[1].1;
            let gap = first + height + ROW_GAP / 2.;
            assert_eq!(hit(layout, &list, &viewport, [x, gap]), None);
            assert_eq!(hit(layout, &list, &viewport, [x, LINE_Y + 5.]), None);
            assert_eq!(
                hit(layout, &list, &viewport, [left(layout) + 5., first + 5.]),
                None
            );
            let [close_x, close_y, ..] = CLOSE;
            assert_eq!(
                hit(
                    layout,
                    &list,
                    &viewport,
                    [layout.width + close_x + 10., close_y + 10.]
                ),
                Some(FollowsListFocus::Close)
            );
        }
    }

    /// With nothing followed, a television names holding OK on an Event,
    /// its remote's one sure way to Follow rows. A keyboard, pointer or
    /// touch has its own ways, and is not told about a remote.
    #[test]
    fn only_a_television_is_told_to_hold_ok() {
        for (form_factor, size) in SIZES {
            let words = empty(sheet_layout(form_factor, size));
            assert_eq!(
                words.contains("Hold OK"),
                form_factor == FormFactor::Television,
                "{form_factor:?} {size:?}: {words}"
            );
        }
    }

    /// The list speaks of rows, Follows and Events, never of the sheet it
    /// is drawn in or the file Follows are kept in.
    #[test]
    fn its_words_never_say_sheet_or_file() {
        for words in [
            HINT,
            EMPTY,
            EMPTY_TV,
            REMOVED,
            FOLLOW_AGAIN,
            "Team",
            "Title",
        ] {
            let lower = words.to_lowercase();
            assert!(
                !lower.contains("sheet") && !lower.contains("file"),
                "{words}"
            );
        }
    }

    /// Asserts the heading line's words, and the line that stands for no
    /// rows, each fit their two lines, shaped in the shipped fonts at every
    /// size the sheet is checked at.
    #[cfg(target_os = "linux")]
    pub(crate) fn assert_lines_fit(words: &[&str]) {
        crate::guide_view::setup::tests::with_shipped_fonts(|window| {
            for (form_factor, size) in SIZES {
                let layout = sheet_layout(form_factor, size);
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
                let placed = place(layout, 0, &SheetViewport::default());
                let [_, _, _, line] = placed.line;
                let [_, _, _, empty] = placed.empty.expect("no rows");
                for (text, room) in (words.iter().chain([&HINT]).map(|text| (*text, line)))
                    .chain([(super::empty(layout), empty)])
                {
                    let drawn = lines(text) as f32 * 24.;
                    assert!(
                        drawn <= room,
                        "{form_factor:?} {size:?}: {drawn} > {room} for {text}"
                    );
                }
            }
        });
    }
}
