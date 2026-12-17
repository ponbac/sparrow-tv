//! Home: rows of Event and Channel cards under the band, the notices that stand
//! in for them, and the focused Event's preview in the band.

use super::{
    channel_icon::{Plate, plate},
    layout::{CARD_GAP, POCKET_GUTTER},
    *,
};
use crate::guide_surface::pocket_ui::Scrolls;
use rune::{Color, Tx, col, el, row};
use sparrow_core::{ChannelIcon, Sport};
use sparrow_tv_guide::{
    home::{
        ChipLines, Entry, EventCard, HomeCard, HomeFocus, HomeMetrics, HomeRow, HomeScreen,
        HomeState,
    },
    time::elapsed_fraction,
};

const ROW_HEADER: f32 = 30.;
const ROW_PITCH: f32 = 234.;
const CARD_WIDTH: f32 = 420.;
const CARD_HEIGHT: f32 = 168.;
/// A card sits under its row's header.
const CARD_TOP: f32 = ROW_HEADER + 10.;
const CARD_PADDING: f32 = 16.;
/// The "+N" chip in a card's top right corner.
const MORE: [f32; 2] = [60., 36.];
/// Where the empty and failed notices begin under the band.
const NOTICE_TOP: f32 = 36.;
const BUTTON: [f32; 2] = [240., 56.];
const BUTTON_TOP: f32 = 104.;
/// The band after the last row that holds Open the guide, and where the button
/// sits in it.
const FOOTER: f32 = 104.;
const FOOTER_TOP: f32 = 8.;
/// The mark of a followed Event, which leads its card's time line.
const STAR_SIZE: f32 = 18.;
const STAR_GAP: f32 = 6.;

/// Home's geometry for the Guide region `l`.
pub(crate) fn metrics(l: Layout) -> HomeMetrics {
    let card_width = if l.compact_pocket() {
        // The next card shows its edge, so the row reads as one that scrolls.
        (l.width - POCKET_GUTTER - 72.).clamp(200., CARD_WIDTH)
    } else {
        CARD_WIDTH
    };
    HomeMetrics {
        height: (l.height - l.band_bottom()).max(0.),
        row_pitch: ROW_PITCH,
        width: (l.width - 2. * l.lane_gutter()).max(card_width),
        card_width,
        card_pitch: card_width + CARD_GAP,
        footer: FOOTER,
        // The Carrier sheet lays out in its own region: the surface sets its
        // chips from there.
        chips: ChipLines::ONE_LINE,
    }
}

/// The rows on screen, by position, and the cards of each that show.
fn visible(
    l: Layout,
    home: &HomeScreen,
) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + '_ {
    let metrics = metrics(l);
    let shown = (l.width / metrics.card_pitch).ceil() as usize + 1;
    (0..home.rows().len())
        .filter(move |position| {
            let y = row_top(home, *position);
            y + ROW_PITCH > 0. && y < metrics.height
        })
        .map(move |position| {
            let row = &home.rows()[position];
            let start = (row.first.floor().max(0.) as usize).min(row.cards.len());
            (position, start..(start + shown).min(row.cards.len()))
        })
}

fn row_top(home: &HomeScreen, position: usize) -> f32 {
    position as f32 * ROW_PITCH - home.scroll_offset()
}

/// The icons Home draws on its cards and in its preview.
pub(crate) fn visible_icons<'a>(
    l: Layout,
    home: &'a HomeScreen,
) -> impl Iterator<Item = &'a ChannelIcon> + 'a {
    visible(l, home)
        .flat_map(|(position, cards)| &home.rows()[position].cards[cards])
        .chain(home.focused_card())
        .filter_map(|card| card.shown_channel().icon())
}

/// When a card starts, as its time line reads, and whether it has started. A
/// started Event reads "Started", never "live": the catalog knows a listed
/// start, not whether the Event is on air.
pub(super) fn start_line(starts: DateTime<Utc>, now: DateTime<Utc>) -> (String, bool) {
    let time = clock_time(starts);
    if starts <= now {
        return (format!("Started {time}"), true);
    }
    let day = |instant: DateTime<Utc>| instant.with_timezone(&Local).date_naive();
    let line = match (day(starts) - day(now)).num_days() {
        0 => format!("Starts {time}"),
        1 => format!("Tomorrow {time}"),
        _ => format!("{} {time}", starts.with_timezone(&Local).format("%a")),
    };
    (line, false)
}

/// The two sides, or the title.
pub(super) fn heading(card: &EventCard) -> String {
    card.sides().map_or_else(
        || card.title().to_owned(),
        |(home, away)| format!("{home} – {away}"),
    )
}

/// The card at its place in the catalog, as Rune tells elements apart. A press
/// ends on the element it began on, so one whose card left, or whose catalog
/// was replaced, before the release activates nothing. A Channel's card is of
/// the generation it was found in, which Home keeps on screen until it has read
/// the newest one.
pub(crate) fn card_key(home: &HomeScreen, card: &HomeCard) -> String {
    let (generation, subject) = match card {
        HomeCard::Event(card) => (generation(home), card.key().as_str()),
        HomeCard::Channel(found) => (found.generation().get(), card.shown_channel().id().as_str()),
    };
    format!("home-card-{generation}-{subject}")
}

/// The catalog Home's elements come from, as their keys hold it.
pub(super) fn generation(home: &HomeScreen) -> u64 {
    home.generation().map_or(0, |generation| generation.get())
}

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let home = &s.home;
    let metrics = metrics(l);
    let region = l
        .rect(0., l.band_bottom(), l.width, metrics.height)
        .key("home")
        .clip_soft(0.)
        .on_wheel(|s: &mut Guide, event, tx| s.scroll_home(None, 0., wheel_travel(&event).1, tx))
        .claims_drag_axis(false)
        .on_drag(|s: &mut Guide, drag, tx| s.drag(Scrolls::Home, drag, tx));
    let focus = if l.focus_visible && !s.playback.dock_focus {
        home.focus()
    } else {
        HomeFocus::None
    };
    if home.rows().is_empty() {
        return region.child(notice(l, home, focus));
    }
    let gutter = l.lane_gutter();
    let rows = (metrics.height / ROW_PITCH).ceil() as usize;
    let columns = (l.width / metrics.card_pitch).ceil() as usize;
    visible(l, home).fold(
        region.children(open_guide(
            l,
            home,
            row_top(home, home.rows().len()) + FOOTER_TOP,
            focus,
        )),
        |region, (position, cards)| {
            let row = &home.rows()[position];
            let kind = row.kind;
            let mut lane = l
                .rect(0., row_top(home, position), l.width, ROW_PITCH)
                .key(format!("home-row-{}", kind.name()))
                .on_wheel(move |s: &mut Guide, event, tx| {
                    let (dx, dy) = wheel_travel(&event);
                    s.scroll_home(Some(kind), dx, dy, tx)
                })
                .claims_drag_axis(true)
                .on_drag(move |s: &mut Guide, drag, tx| s.drag(Scrolls::HomeRow(kind), drag, tx))
                .child(
                    l.rect(gutter, 0., l.width - 2. * gutter, ROW_HEADER).child(
                        l.text(kind.title(), SAIRA, 20., ROW_HEADER, 600.)
                            .color(l.secondary(DIM)),
                    ),
                );
            for index in cards {
                let x = gutter + (index as f32 - row.first) * metrics.card_pitch;
                let rect = l.rect(x, CARD_TOP, metrics.card_width, CARD_HEIGHT);
                let focused = [
                    HomeFocus::Card { row: kind, index },
                    HomeFocus::More { row: kind, index },
                ]
                .map(|target| target == focus);
                let card = home_card(s, l, rect, (kind, index), &row.cards[index], focused);
                let diagonal = row_top(home, position).max(0.) as usize / ROW_PITCH as usize
                    + (index - row.first.floor().max(0.) as usize);
                lane = lane.child(arrival::card(s, card, diagonal, rows + columns, focused[0]));
            }
            region.child(lane)
        },
    )
}

fn pressed(control: El, focus: HomeFocus) -> El {
    control
        .role("button")
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.activate_home(focus, tx))
}

/// A card: `focused` says whether focus is on the card, and on its "+N" chip. A
/// Channel's shows what is on it now with the elapsed part filled, as the
/// Guide's Now board does, and between Programmes names none.
fn home_card(
    s: &Guide,
    l: Layout,
    rect: El,
    (row, index): (HomeRow, usize),
    card: &HomeCard,
    [focused, more_focused]: [bool; 2],
) -> El {
    let width = metrics(l).card_width;
    let tint = (s.marker.as_ref()).filter(|marker| card.holds(&marker.channel));
    let now = s.now.to_utc();
    let programme =
        (card.channel()).and_then(|card| card.programme_at(s.home.variant_preferences(), now));
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let faded = |color| {
        if focused {
            Color::srgba(ON_ACCENT_DIM)
        } else {
            l.secondary(color)
        }
    };
    let (label, station, (when, started), title) = match card {
        HomeCard::Event(card) => (
            heading(card),
            card.shown_entry().name(),
            start_line(card.starts_at(), now),
            card.title().to_owned(),
        ),
        HomeCard::Channel(card) => {
            let station = card.family().title();
            let until = programme.map(|p| format!("Until {}", clock_time(p.ends_at())));
            (
                station.to_owned(),
                station,
                (until.unwrap_or_default(), false),
                programme.map_or_else(|| "No guide data".into(), programme_title),
            )
        }
    };
    let quality = (card.event())
        .map(EventCard::shown_member)
        .filter(|member| member.quality().is_some());
    let channel = card.shown_channel();
    let icon = channel.icon().and_then(|icon| s.icons.get(icon));
    let key = card_key(&s.home, card);
    let own = HomeFocus::Card { row, index };
    let desktop = s.form == sparrow_guide_session::FormFactor::Desktop;
    let mut body = pressed(rect, own)
        .label(label)
        .radius(l.px(8.))
        .clip_rounded(l.px(8.))
        .on_hover_change(|s: &mut Guide, inside, tx| {
            if inside && s.layout.focus_visible {
                s.layout.focus_visible = false;
            } else {
                tx.live_only();
            }
        });
    if desktop {
        body = body.on_secondary_press(move |s: &mut Guide, _, tx| s.open_follow_sheet_at(own, tx));
    }
    body = match tint {
        _ if focused => body.fill(Color::srgb(ACCENT)),
        Some(tint) => body.fill(l.surface(tint.base)),
        None => body.fill(l.surface(CELL)).hover_fill(l.surface(CARD_HOVER)),
    };
    if let Some(programme) = programme {
        let elapsed = width * elapsed_fraction(programme, now) as f32;
        let fill = l.rect(0., 0., elapsed, CARD_HEIGHT);
        let fill = minute::meter(s, fill.key(format!("{key}-progress")));
        body = body.child(fill.fill(l.surface(match tint {
            _ if focused => ACCENT_ELAPSED,
            Some(tint) => tint.elapsed,
            None => CELL_ELAPSED,
        })));
    }
    if focused && let Some(tint) = tint {
        body = body.child(l.rect(0., 0., 5., CARD_HEIGHT).fill(Color::srgb(tint.edge)));
    }
    let text_left = CARD_PADDING + 72. + 16.;
    let mut text_width = width - text_left - CARD_PADDING;
    if card.more() > 0 {
        text_width -= MORE[0] + CARD_PADDING;
        let x = width - CARD_PADDING - MORE[0];
        let mut more = pressed(
            l.rect(x, CARD_PADDING, MORE[0], MORE[1]),
            HomeFocus::More { row, index },
        )
        .key(format!("{key}-more"))
        .label(format!("{} more ways to watch", card.more()))
        // Not the card's: only its face follows.
        .on_secondary_press(|_: &mut Guide, _, _| {})
        .radius(l.px(MORE[1] / 2.))
        .center();
        more = if more_focused {
            more.fill(Color::srgb(ACCENT))
        } else if focused {
            more.fill(Color::srgba(ON_ACCENT << 8 | 0x1a))
        } else {
            more.fill(Color::srgb(PLATE)).control_hover()
        };
        body = body.child(
            more.child(
                l.text(format!("+{}", card.more()), SAIRA, 18., 22., 700.)
                    .color(if more_focused {
                        Color::srgb(ON_ACCENT)
                    } else {
                        ink
                    }),
            ),
        );
    }
    let chip = quality.map(|member| {
        el().px(l.px(6.))
            .radius(l.px(5.))
            .border(l.px(1.5), faded(MUTE))
            .child(
                l.text(member.chip(), SAIRA, 15., 18., 700.)
                    .color(faded(DIM)),
            )
    });
    let service = l
        .rect(text_left, CARD_PADDING + 30., text_width, 24.)
        .child(with_sport(
            l,
            24.,
            |value| l.text(value, SAIRA, 17., 24., 500.).color(faded(MUTE)),
            station.to_owned(),
            chip,
            card.event().and_then(EventCard::sport),
        ));
    let name = |name: &str| l.text(name, SAIRA_TITLE, 26., 32., 700.).color(ink);
    let lines = match card.event().and_then(EventCard::sides) {
        Some((home, away)) => col()
            .w_full()
            .child(name(home).truncate())
            .child(name(away).truncate()),
        None => name(&title).w_full().max_lines(2),
    };
    let title = l
        .rect(CARD_PADDING, 84., width - 2. * CARD_PADDING, 68.)
        .child(lines);
    body.key(key)
        .child(
            plate(l, Plate::Now, channel.number(), focused, icon)
                .absolute(l.px(CARD_PADDING), l.px(CARD_PADDING)),
        )
        .child(time_line(
            l,
            [text_left, text_width],
            card.event().is_some_and(EventCard::followed),
            when,
            if started && !focused {
                Color::srgb(ACCENT)
            } else {
                faded(DIM)
            },
        ))
        .child(service)
        .child(title)
}

/// A card's time line, led by the star when the Event is followed, in the line's
/// own colour. The time is cut before the star: where only the star fits, as on
/// the narrowest card with a "+N" chip, it stands alone in the padding before
/// the chip.
fn time_line(l: Layout, [left, width]: [f32; 2], followed: bool, when: String, ink: Color) -> El {
    let text = |when: String| {
        l.text(when, SAIRA, 19., 26., 600.)
            .truncate()
            .shrink()
            .color(ink)
    };
    if !followed {
        return l.rect(left, CARD_PADDING, width, 26.).child(text(when));
    }
    let time = (width >= STAR_SIZE + STAR_GAP).then(|| text(when));
    l.rect(left, CARD_PADDING, width.max(STAR_SIZE), 26.).child(
        row()
            .w_full()
            .h_full()
            .center_y()
            .gap(l.px(STAR_GAP))
            .child(l.icon(&icons::STAR, STAR_SIZE, ink).label("Followed"))
            .children(time),
    )
}

/// A line of `height`: `value`, then `chip`, then for an Event whose Sport the
/// Hub guessed " · likely football" in the same type. The row wraps and shows
/// only its first line, so the guess is drawn whole or not at all, and `value`
/// is cut only where it would be without one.
fn with_sport(
    l: Layout,
    height: f32,
    text: impl Fn(String) -> El,
    value: String,
    chip: Option<El>,
    sport: Option<Sport>,
) -> El {
    let named = row()
        .center_y()
        .max_w_full()
        .gap(l.px(8.))
        .child(text(value).min_w(0.).shrink().truncate())
        .children(chip);
    row()
        .w_full()
        .h(l.px(height))
        .flex_wrap()
        .clip_soft(0.)
        .child(named)
        .children(
            sport
                .and_then(Sport::label)
                // A no-break space keeps the guess off the value's end.
                .map(|sport| text(format!("\u{a0}· likely {sport}"))),
        )
}

/// What the loading notice and the arrival screen say while Home loads.
pub(super) fn loading_status(home: &HomeScreen) -> &'static str {
    if home.generation().is_some() {
        "Getting what’s on"
    } else {
        "Opening the channel catalog"
    }
}

/// What stands in for the rows while there are none.
fn notice(l: Layout, home: &HomeScreen, focus: HomeFocus) -> El {
    let (title, detail) = match home.state() {
        HomeState::Loading | HomeState::Ready => (loading_status(home), None),
        HomeState::Empty => (
            "Nothing on right now.",
            Some("Sport and channels you watch show up here."),
        ),
        HomeState::ReadFailed => ("Couldn’t load what’s on.", None),
    };
    let gutter = l.lane_gutter();
    let width = l.width - 2. * gutter;
    let line = |y, height, text: El| {
        l.rect(gutter, y, width, height)
            .child(text.truncate().shrink())
    };
    let mut notice = stage("home-notice").child(line(
        NOTICE_TOP,
        44.,
        l.text(title, SAIRA_TITLE, 34., 42., 700.),
    ));
    if let Some(detail) = detail {
        let detail = l
            .text(detail, SAIRA, 20., 28., 400.)
            .color(l.secondary(DIM));
        notice = notice.child(line(NOTICE_TOP + 50., 30., detail));
    }
    notice.children(open_guide(l, home, NOTICE_TOP + BUTTON_TOP, focus))
}

fn open_guide(l: Layout, home: &HomeScreen, y: f32, focus: HomeFocus) -> Option<El> {
    if !home.offers_open_guide() {
        return None;
    }
    let focused = focus == HomeFocus::OpenGuide;
    let button = pressed(
        l.rect(l.lane_gutter(), y, BUTTON[0], BUTTON[1]),
        HomeFocus::OpenGuide,
    )
    .key("open-guide")
    .radius(l.px(BUTTON[1] / 2.))
    .center()
    .child(
        l.text("Open the guide", SAIRA, 20., 26., 600.)
            .color(Color::srgb(if focused { ON_ACCENT } else { TEXT })),
    );
    Some(if focused {
        button.fill(Color::srgb(ACCENT))
    } else {
        button.fill(Color::srgb(PLATE)).control_hover()
    })
}

/// The focused card in the band: when it starts, its sides or title, where it
/// is on, and where else. It never says the Event is live.
pub(super) fn preview(l: Layout, card: &EventCard, now: DateTime<Utc>, lines: El) -> El {
    let (mut kicker, started) = start_line(card.starts_at(), now);
    let minutes = (card.starts_at() - now).num_minutes();
    if !started && minutes < 60 {
        kicker = format!("{kicker} · in {} min", minutes.max(1));
    }
    let service = card.shown_entry().name();
    let group = card.shown_member().channel().group();
    let on = if service == group || group.is_empty() {
        service.to_owned()
    } else {
        format!("{service} · {group}")
    };
    let others: Vec<&str> = card.other_entries().map(Entry::name).collect();
    let also = match others.as_slice() {
        [] => None,
        [only] => Some(format!("Also on {only}")),
        [first, rest @ ..] => Some(format!("Also on {first} and {} more", rest.len())),
    };
    let line = |text: String, size, height, weight, color| {
        l.text(text, SAIRA, size, height, weight)
            .truncate()
            .color(color)
    };
    let kicker_color = if started {
        Color::srgb(ACCENT)
    } else {
        l.secondary(DIM)
    };
    let mut column = col()
        .w_full()
        .child(with_sport(
            l,
            30.,
            |value| l.text(value, SAIRA, 20., 30., 600.).color(kicker_color),
            kicker,
            None,
            card.sport(),
        ))
        .child(
            l.text(heading(card), SAIRA_PREVIEW, 66., 68.64, 700.)
                .mt(l.px(4.))
                .truncate(),
        )
        .child(line(on, 20., 30., 500., l.secondary(DIM)).mt(l.px(10.)));
    if let Some(also) = also {
        column = column.child(line(also, 20., 28., 400., l.secondary(MUTE)).mt(l.px(4.)));
    }
    lines.child(column)
}
