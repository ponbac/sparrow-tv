//! The list of Follows: one row for each team and title followed when it
//! opened.

use super::*;
use crate::guide_surface::follows_list::OpenFollows;
use rune::{Color, Tx, col, el};
use sparrow_core::Follows;
use sparrow_guide_session::FormFactor;
use sparrow_tv_guide::follows_list::{FollowsListFocus, ListedFollow, ListedKind};

const PADDING: f32 = 30.;
/// What to do, or what became of a press. Two lines end above the list.
const LINE_Y: f32 = 81.;
const LIST_Y: f32 = 130.;
/// Room under the last row.
const LIST_BOTTOM: f32 = 30.;
const ROW_HEIGHT: f32 = 76.;
const ROW_GAP: f32 = 8.;

const HINT: &str = "Press a row to remove it, or to follow it again.";
const EMPTY: &str = "Follow a team or a title from an Event on Home.";
/// The same on a television, naming the remote's way to an Event's Follow rows:
/// the Shield may keep the menu key for itself.
const EMPTY_TV: &str = "Hold OK on an Event on Home to follow a team or a title.";

/// A new opening starts at the top, so each has its own scrolled element.
fn list_key(open: &OpenFollows) -> String {
    format!("follows-list-{}", open.opening)
}

/// A row as Rune tells elements apart: by its place, which it keeps for the
/// whole opening, and by what a press on it does, so a press that began on a
/// followed row never ends on the removed one that took its place. A key is
/// seen in the element tree, so it holds nothing of what is followed.
pub(crate) fn row_key(open: &OpenFollows, row: usize, follows: &Follows) -> String {
    let state = if open.list.rows()[row].followed(follows) {
        "following"
    } else {
        "removed"
    };
    format!("follows-{}-{row}-{state}", open.opening)
}

/// The top and bottom of a row in the list, in logical pixels.
pub(crate) fn row_at(l: Layout, row: usize) -> [f32; 2] {
    let l = l.region(l.m.sheet);
    let height = l.px(l.touch_row(ROW_HEIGHT));
    let top = row as f32 * (height + l.px(ROW_GAP));
    [top, top + height]
}

/// Brings the focused row into view. Close is above the list, which then shows
/// its top.
pub(crate) fn reveal(open: &OpenFollows, follows: &Follows, tx: &mut Tx) {
    match open.list.focus() {
        FollowsListFocus::Close => tx.scroll_to_y(list_key(open), 0.),
        FollowsListFocus::Row(row) => tx.scroll_into_view(row_key(open, row, follows)),
    }
}

fn pressed(control: El, focus: FollowsListFocus, focused: bool, base: u32) -> El {
    let control = control
        .role("button")
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_listed(focus, tx));
    if focused {
        control.fill(Color::srgb(ACCENT))
    } else {
        control.fill(Color::srgb(base)).control_hover()
    }
}

pub(super) fn render(s: &Guide, open: &OpenFollows, follows: &Follows) -> El {
    let l = s.layout.region(s.layout.m.sheet);
    let width = l.sheet_width();
    let w = width - 2. * PADDING;
    let rows = open.list.rows();
    let focus = open.list.focus();
    let close = focus == FollowsListFocus::Close;
    let (line, color) = match s.list_words() {
        Some(words) => (words, Color::srgb(ACCENT)),
        None if rows.is_empty() => ("", Color::srgba(DIM)),
        None => (HINT, Color::srgba(DIM)),
    };
    let empty = match s.form {
        FormFactor::Television => EMPTY_TV,
        FormFactor::Desktop | FormFactor::Handheld => EMPTY,
    };
    let list = col()
        .absolute(l.px(PADDING), l.px(LIST_Y))
        .size(l.px(w), l.px(l.height - LIST_Y))
        .gap(l.px(ROW_GAP))
        .key(list_key(open))
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(open.scrolled())
        .clip_soft(0.)
        .children(rows.iter().enumerate().map(|(index, listed)| {
            let focus_here = FollowsListFocus::Row(index);
            let followed = listed.followed(follows);
            row(l, w, listed, followed, focus_here, focus == focus_here)
                .key(row_key(open, index, follows))
        }))
        .children(
            rows.is_empty()
                .then(|| l.two_lines(empty).color(Color::srgba(DIM))),
        )
        .child(el().size(1., l.px(LIST_BOTTOM - ROW_GAP)));
    let panel = l
        .rect(l.width - width, 0., width, l.height)
        .key("follows")
        .label("Follows")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .modal_tx(true, Guide::close_follows)
        .on_backdrop_press(|_: &mut Guide| {})
        .child(l.rect(PADDING, 30., width - 130., 48.).child(l.text(
            "Follows",
            SAIRA_TITLE,
            40.,
            42.,
            700.,
        )))
        .child(
            l.rect(PADDING, LINE_Y, w, LIST_Y - LINE_Y)
                .child(l.two_lines(line).color(color)),
        )
        .child(
            pressed(
                l.rect(width - 78., 30., 48., 48.),
                FollowsListFocus::Close,
                close,
                PLATE,
            )
            .key("follows-close")
            .label("Close Follows")
            .radius(l.px(24.))
            .center()
            .child(l.icon(
                &icons::CLOSE,
                22.,
                Color::srgb(if close { ON_ACCENT } else { TEXT }),
            )),
        )
        .child(list);
    l.place(
        el().w_full()
            .h_full()
            .fill(Color::srgba(SCRIM << 8 | 0xb3))
            .child(panel),
    )
}

/// The name gives way to " · Removed", which is never cut.
fn row(
    l: Layout,
    w: f32,
    listed: &ListedFollow,
    followed: bool,
    focus: FollowsListFocus,
    focused: bool,
) -> El {
    let (ink, secondary) = match (focused, followed) {
        (true, _) => (Color::srgb(ON_ACCENT), Color::srgba(ON_ACCENT_DIM)),
        (false, true) => (Color::srgb(TEXT), Color::srgba(DIM)),
        (false, false) => (Color::srgba(MUTE), Color::srgba(DIM)),
    };
    let detail = match (followed, listed.kind()) {
        (false, _) => "Press to follow again",
        (true, ListedKind::Team) => "Team",
        (true, ListedKind::Title) => "Title",
    };
    let name = |text: &str| l.text(text, SAIRA, 21., 28., 700.).color(ink);
    let control = col()
        .size(l.px(w), l.px(l.touch_row(ROW_HEIGHT)))
        .justify_center()
        .px(l.px(16.))
        .radius(l.px(8.))
        .child(
            rune::row()
                .w_full()
                .child(name(listed.text()).truncate().shrink())
                .children((!followed).then(|| name(" · Removed"))),
        )
        .child(l.text(detail, SAIRA, 17., 24., 400.).color(secondary));
    pressed(control, focus, focused, CELL).label(format!("{}, {detail}", listed.text()))
}
