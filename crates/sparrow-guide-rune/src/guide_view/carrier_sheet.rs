//! The Carrier sheet: an Event's Follow rows, then every service and quality
//! it is on.

use super::{
    home::{generation, heading, start_line},
    layout::{Pointer, Profile},
    *,
};
use rune::{Color, Tx, col, el};
use sparrow_tv_guide::home::{
    CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard, FollowLabel, FollowNote, FollowRow,
    FollowRowState, HomeScreen, Member, SheetFollows,
};

const PADDING: f32 = 30.;
/// The line under the heading. A Follow press's words take it, and two lines
/// end above the list.
const LINE_Y: f32 = 81.;
const LIST_Y: f32 = 130.;
/// Room under the last entry.
const LIST_BOTTOM: f32 = 30.;
/// The height of an entry whose chips fit on one line, or that has none.
const ENTRY_HEIGHT: f32 = 120.;
const ENTRY_GAP: f32 = 12.;
const CHIP_INSET: f32 = 16.;
const CHIPS_TOP: f32 = 68.;
const CHIP_HEIGHT: f32 = 40.;
const CHIP_GAP: f32 = 10.;
const CHIP_WIDTH: f32 = 104.;
/// A chip shows the member's own start when an entry's members start at
/// different times.
const MIXED_CHIP_WIDTH: f32 = 150.;
const FOLLOW_HEIGHT: f32 = 64.;
/// The least a Follow row is tall for a finger, in logical pixels.
const FOLLOW_TOUCH: f32 = 48.;
const FOLLOWS_OFF: &str = "Follows couldn’t be read, so they are off. Nothing was erased.";

fn list_width(l: Layout) -> f32 {
    l.sheet_width() - 2. * PADDING
}

/// How many chips fit on one line of an entry in the sheet region `l`, for the
/// sheet to draw and the remote to move by.
pub(crate) fn chip_lines(l: Layout) -> ChipLines {
    let inner = list_width(l) - 2. * CHIP_INSET;
    let per_line =
        |width: f32| (((inner + CHIP_GAP) / (width.min(inner) + CHIP_GAP)).floor() as usize).max(1);
    ChipLines {
        same_start: per_line(CHIP_WIDTH),
        mixed_starts: per_line(MIXED_CHIP_WIDTH),
    }
}

/// An entry as Rune tells elements apart: by its first Channel, not its place,
/// for the reason [`card_key`](super::home::card_key) gives.
pub(crate) fn entry_key(home: &HomeScreen, entry: &Entry) -> String {
    format!("carrier-{}", channel_key(home, &entry.members()[0]))
}

/// A member's chip, by its Channel.
pub(crate) fn chip_key(home: &HomeScreen, member: &Member) -> String {
    format!("carrier-chip-{}", channel_key(home, member))
}

fn channel_key(home: &HomeScreen, member: &Member) -> String {
    let channel = member.channel().id().as_str();
    format!("{}-{channel}", generation(home))
}

/// The Follow row at `slot`, by the Event, its place there and what a press on
/// it does: a press that began on "Follow" never ends on the "Following" that
/// took its place. An Event's slots are its home side and its away side, or its
/// title, and two sides can read the same.
pub(crate) fn follow_key(card: &EventCard, slot: usize, row: &FollowRow) -> String {
    let state = match row.state {
        FollowRowState::Loading => "loading",
        FollowRowState::CannotFollow => "cannot",
        FollowRowState::Follow(_) => "follow",
        FollowRowState::Following(_) => "following",
    };
    format!("carrier-follow-{}-{slot}-{state}", card.key().as_str())
}

/// What a Follow row says. The title is the sheet's heading and not repeated.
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

/// Brings what has focus into view: a Follow row, or the focused member's whole
/// entry, and its own chip where the entry is taller than the list.
pub(crate) fn reveal(home: &HomeScreen, tx: &mut Tx) {
    let Some((chooser, card)) = home.chooser() else {
        return;
    };
    if let CarrierFocus::Follow(slot) = chooser.focus() {
        let follows = home.sheet_follows();
        if let Some(row) = follows.as_ref().and_then(|all| all.rows().get(*slot)) {
            tx.scroll_into_view(follow_key(card, *slot, row));
        }
    } else if let Some((entry, member)) = chooser.position(card) {
        let entry = &card.entries()[entry];
        tx.scroll_into_view(entry_key(home, entry));
        tx.scroll_into_view(chip_key(home, &entry.members()[member]));
    }
}

fn pressed(control: El, focus: &CarrierFocus) -> El {
    let focus = focus.clone();
    control
        .role("button")
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.activate_carrier(focus.clone(), tx))
}

pub(super) fn render(s: &Guide, l: Layout, chooser: &CarrierChooser, card: &EventCard) -> El {
    let w = l.sheet_width();
    let close = *chooser.focus() == CarrierFocus::Close;
    let ink = Color::srgb(if close { ON_ACCENT } else { TEXT });
    let mut button = pressed(l.rect(w - 78., 30., 48., 48.), &CarrierFocus::Close)
        .key("carrier-close")
        .label("Close")
        .radius(l.px(24.))
        .center()
        .child(l.icon(&icons::CLOSE, 22., ink));
    button = if close {
        button.fill(Color::srgb(ACCENT))
    } else {
        button.fill(Color::srgb(PLATE)).control_hover()
    };
    let line = match s.sheet_words() {
        Some(words) => l
            .rect(PADDING, LINE_Y, list_width(l), LIST_Y - LINE_Y)
            .child(two_lines(l, words).color(Color::srgb(ACCENT))),
        None => {
            let (when, _) = start_line(card.starts_at(), s.now.to_utc());
            l.rect(PADDING, LINE_Y, w - 130., 28.).child(
                l.text(
                    format!("{when} · Choose where to watch"),
                    SAIRA,
                    17.,
                    24.,
                    400.,
                )
                .truncate()
                .shrink()
                .color(Color::srgba(DIM)),
            )
        }
    };
    let sheet = l
        .rect(l.width - w, 0., w, l.height)
        .key("carrier-sheet")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .on_backdrop_press(|_: &mut Guide| {})
        .child(
            l.rect(PADDING, 30., w - 130., 48.).child(
                l.text(heading(card), SAIRA_TITLE, 36., 46., 700.)
                    .truncate()
                    .shrink(),
            ),
        )
        .child(line)
        .child(button);
    let mut list = col()
        .absolute(l.px(PADDING), l.px(LIST_Y))
        .size(l.px(list_width(l)), l.px(l.height - LIST_Y))
        .gap(l.px(ENTRY_GAP))
        .key("carrier-list")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.)
        .children(follow_rows(l, s.home.sheet_follows(), chooser, card));
    let place = chooser.position(card);
    for (index, entry) in card.entries().iter().enumerate() {
        let focused = place.filter(|(at, _)| *at == index);
        let focused = focused.map(|(_, member)| member);
        list = list.child(entry_row(l, &s.home, card, entry, focused));
    }
    let end = el().size(1., l.px(LIST_BOTTOM - ENTRY_GAP));
    l.rect(0., 0., l.width, l.height)
        .key("carriers")
        .fill(Color::srgba(SCRIM << 8 | 0xb3))
        .on_backdrop_press(|s: &mut Guide, tx: &mut Tx| s.close_carriers(tx.clock()))
        .child(sheet.child(list.child(end)))
}

/// The Event's Follow rows with the note under a title's, or the line that says
/// Follows are off.
fn follow_rows(
    l: Layout,
    follows: Option<SheetFollows>,
    chooser: &CarrierChooser,
    card: &EventCard,
) -> Vec<El> {
    let Some(follows) = follows else {
        return Vec::new();
    };
    let rows = follows.rows().iter().enumerate();
    let mut list: Vec<El> = rows
        .map(|(slot, row)| {
            follow_row(l, row, slot, chooser.focus()).key(follow_key(card, slot, row))
        })
        .collect();
    let line = match (&follows, follows.note()) {
        (SheetFollows::Off, _) => FOLLOWS_OFF,
        (_, Some(FollowNote::MatchesAnother)) => "Matches a title you follow.",
        (_, Some(FollowNote::AlsoMatchesAnother)) => "Also matches another title you follow.",
        (_, None) => return list,
    };
    list.push(two_lines(l, line).color(Color::srgba(DIM)));
    list
}

/// A line in the sheet that wraps once where the sheet is narrow.
fn two_lines(l: Layout, line: &'static str) -> El {
    (l.text(line, SAIRA, 17., 24., 400.).w_full()).max_lines(2)
}

/// Led by a check when followed. Dimmed, and not a control, when it takes no
/// press.
fn follow_row(l: Layout, row: &FollowRow, slot: usize, focus: &CarrierFocus) -> El {
    let own = CarrierFocus::Follow(slot);
    let lit = *focus == own;
    let height = match l.profile {
        Profile::Pocket(_, Pointer::Coarse) => FOLLOW_HEIGHT.max(FOLLOW_TOUCH / l.unit),
        _ => FOLLOW_HEIGHT,
    };
    let ink = match (lit, row.focusable()) {
        (true, _) => Color::srgb(ON_ACCENT),
        (false, true) => Color::srgb(TEXT),
        (false, false) => Color::srgba(DIM),
    };
    let line = follow_line(row);
    let check = matches!(row.state, FollowRowState::Following(_));
    let control = rune::row()
        .size(l.px(list_width(l)), l.px(height))
        .center_y()
        .gap(l.px(10.))
        .px(l.px(CHIP_INSET))
        .radius(l.px(8.))
        .fill(Color::srgb(if lit { ACCENT } else { CELL }))
        .children(check.then(|| l.icon(&icons::CHECK, 24., ink)))
        .child(
            l.text(line.clone(), SAIRA, 21., 28., 700.)
                .truncate()
                .shrink()
                .color(ink),
        );
    if !row.focusable() {
        return control;
    }
    let control = pressed(control, &own).label(line);
    if lit {
        control
    } else {
        control.control_hover()
    }
}

/// One service: its name, its Channel Group, and a chip for each quality. A
/// service with one Channel is itself the control.
fn entry_row(
    l: Layout,
    home: &HomeScreen,
    card: &EventCard,
    entry: &Entry,
    focused: Option<usize>,
) -> El {
    let w = list_width(l);
    let members = entry.members();
    let lone = members.len() == 1;
    let lit = lone && focused.is_some();
    // A Channel Number tells apart two entries that would read the same.
    let name = match entry.number() {
        Some(number) => format!("{} · {number}", entry.name()),
        None => entry.name().to_owned(),
    };
    let mut detail = Vec::new();
    if entry.label().is_some() && !entry.group().is_empty() {
        detail.push(entry.group().to_owned());
    }
    if entry.starts_at() != card.starts_at() {
        detail.push(format!("Starts {}", clock_time(entry.starts_at())));
    }
    let (rows, _) = chip_lines(l).place(entry, members.len() - 1);
    let chips = if lone { 0. } else { (rows + 1) as f32 };
    let height =
        (CHIPS_TOP + chips * (CHIP_HEIGHT + CHIP_GAP) - CHIP_GAP + ENTRY_GAP).max(ENTRY_HEIGHT);
    let mut row = el()
        .size(l.px(w), l.px(height))
        .radius(l.px(8.))
        .child(
            l.rect(16., 12., w - 32., 28.).child(
                l.text(name, SAIRA, 21., 28., 700.)
                    .truncate()
                    .shrink()
                    .color(Color::srgb(if lit { ON_ACCENT } else { TEXT })),
            ),
        )
        .child(
            l.rect(16., 40., w - 32., 24.).child(
                l.text(detail.join(" · "), SAIRA, 17., 24., 400.)
                    .truncate()
                    .shrink()
                    .color(Color::srgba(if lit { ON_ACCENT_DIM } else { DIM })),
            ),
        );
    row = if lit {
        row.fill(Color::srgb(ACCENT))
    } else {
        row.fill(Color::srgb(CELL))
    };
    if lone {
        let focus = CarrierFocus::Member(members[0].channel().id().clone());
        row = pressed(row, &focus).label(entry.name().to_owned());
        if !lit {
            row = row.control_hover();
        }
        return row.key(entry_key(home, entry));
    }
    let width = if entry.mixed_starts() {
        MIXED_CHIP_WIDTH
    } else {
        CHIP_WIDTH
    }
    .min(w - 2. * CHIP_INSET);
    for (at, member) in members.iter().enumerate() {
        let (line, column) = chip_lines(l).place(entry, at);
        let active = focused == Some(at);
        let label = if entry.mixed_starts() {
            format!("{} · {}", member.chip(), clock_time(member.starts_at()))
        } else {
            member.chip().to_owned()
        };
        let mut chip = pressed(
            l.rect(
                CHIP_INSET + column as f32 * (width + CHIP_GAP),
                CHIPS_TOP + line as f32 * (CHIP_HEIGHT + CHIP_GAP),
                width,
                CHIP_HEIGHT,
            ),
            &CarrierFocus::Member(member.channel().id().clone()),
        )
        .key(chip_key(home, member))
        .label(format!("{} {label}", entry.name()))
        .radius(l.px(CHIP_HEIGHT / 2.))
        .center()
        .child(
            l.text(label, SAIRA, 18., 24., 700.)
                .color(Color::srgb(if active { ON_ACCENT } else { TEXT })),
        );
        chip = if active {
            chip.fill(Color::srgb(ACCENT))
        } else {
            chip.fill(Color::srgb(PLATE)).control_hover()
        };
        row = row.child(chip);
    }
    row.key(entry_key(home, entry))
}
