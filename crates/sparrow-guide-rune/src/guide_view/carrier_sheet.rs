//! The Carrier sheet: every service and quality an Event is on.

use super::{
    home::{generation, heading, start_line},
    *,
};
use rune::{Color, Tx, col, el};
use sparrow_tv_guide::home::{
    CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard, HomeScreen, Member,
};

const PADDING: f32 = 30.;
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

/// Brings the focused member into view: its whole entry, and its own chip where
/// the entry is taller than the list.
pub(crate) fn reveal(home: &HomeScreen, tx: &mut Tx) {
    if let Some((chooser, card)) = home.chooser()
        && let Some((entry, member)) = chooser.position(card)
    {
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
    let (when, _) = start_line(card.starts_at(), s.now.to_utc());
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
        .child(
            l.rect(PADDING, 81., w - 130., 28.).child(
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
            ),
        )
        .child(button);
    let mut list = col()
        .absolute(l.px(PADDING), l.px(LIST_Y))
        .size(l.px(list_width(l)), l.px(l.height - LIST_Y))
        .gap(l.px(ENTRY_GAP))
        .key("carrier-list")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.);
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
