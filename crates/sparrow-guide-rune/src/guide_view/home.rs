//! Home: the best match drawn large, above lists with everything else to watch. What
//! plays does so inside the large card. In a window without room for that, one line of
//! cards lies over the picture.

use super::{
    layout::{GUTTER, POCKET_GUTTER},
    playback::TALLY,
    sport_art, *,
};
use crate::guide_surface::{home_visit::HomeSpot, playback_ui::Stage};
use chrono::TimeDelta;
use rune::{
    Anim, Beat, Color, Curve, Easing, ScrollFade, ScrollSpec, Sequence, SurfaceFit, Transition, Tx,
    col, el, row,
};
use sparrow_core::{ChannelIcon, SportsEvent, SportsSide};
use sparrow_guide_session::{FormFactor, playback::channel_title};
use sparrow_tv_guide::{
    home::{
        Home, HomeAction, HomeBlock, HomeCell, HomeChannel, HomeFocus, HomeItem, HomeSection,
        HomeShape, HomeTab,
    },
    interests::Interests,
    time::{minutes_left, timeline_day_label},
};

/// The space between the large items, and between the columns.
pub(super) const GAP: f32 = 24.;
const LINE: f32 = 92.;
/// Below this width a secondary feature can wrap to two lines.
const WRAP_TITLE: f32 = 440.;
const HEADING: f32 = 44.;
const AFTER_HEADING: f32 = 14.;
pub(super) const RADIUS: f32 = 16.;
const TAB: f32 = 48.;
/// Above the large items.
pub(super) const HEAD: f32 = TAB + 28.;
/// The least that is beside the picture in the large card.
const STRIP: f32 = 226.;
/// The choices beside the picture, and those in the sheet, as each scrolls.
pub(crate) const BESIDE: &str = "home-beside";
pub(crate) const SHEET: &str = "home-choices";
/// A page this high has room for the lists below what plays.
const STAGE_HEIGHT: f32 = 740.;
/// Words come and go faster than the tile they are on moves, so they don't lie on others.
const WORDS: [Curve; 2] = [
    Curve::tween(0.3, Easing::EASE_IN),
    Curve::tween(0.12, Easing::EASE_OUT),
];
/// The art of what plays goes when the picture is there, and comes back after it.
const HIDDEN: [Curve; 2] = [
    Curve::tween(0.24, Easing::EASE_OUT),
    Curve::tween(0.24, Easing::EASE_IN),
];
/// Two items trade places in about the time the picture takes to fullscreen.
const TRADE: Spring = Spring::smooth(0.36, 0.);
/// A card over the picture.
const CARD: [f32; 2] = [322., 181.];
const LIST_INSET: f32 = 16.;
const CHIP_HEIGHT: f32 = 60.;
pub(super) const STAR: u32 = 0xffd76a;
/// A match this close to the end that the app guesses is ending.
const ENDING: i64 = 15;
const ENDING_SOON: &str = "Ending soon";
/// How many items around the focus have their images on a television.
const NEAR: usize = 24;

pub(crate) fn card_key(home: &Home, item: HomeItem) -> String {
    match home.find(item) {
        Some((row, index)) => format!("home-{row:?}-{index}"),
        None => "home-playing".into(),
    }
}

/// Scrolls one of the [`choices`] into view. They can be wider than the window.
pub(crate) fn reveal_choice(scope: &str, index: usize, tx: &mut Tx) {
    tx.scroll_into_view_in(scope, format!("home-choice-{index}"));
}

/// The page, drawn larger in windows wider than a television's canvas.
pub(super) fn canvas(l: Layout) -> Layout {
    let mut page = l.region(l.m.safe);
    let scale = (page.width / 2100.).max(1.);
    let geometry = &mut page.geometry;
    geometry.unit *= scale;
    geometry.origin = geometry.origin.map(|length| length / scale);
    geometry.width /= scale;
    geometry.height /= scale;
    page
}

/// How many columns the front page has room for.
pub(crate) fn columns(l: Layout) -> usize {
    if l.compact_pocket() {
        return 1;
    }
    match canvas(l).width {
        1400.0.. => 3,
        760.0.. => 2,
        _ => 1,
    }
}

/// Where the picture plays below Home: as large as fits from the top of the window.
pub(crate) fn dock(l: Layout) -> [f32; 4] {
    let width = l.width.min(l.height * 16. / 9.);
    [(l.width - width) / 2., 0., width, width * 9. / 16.]
}

/// Whether the large card has room for what plays.
pub(crate) fn has_stage(l: Layout) -> bool {
    columns(l) >= 3 && canvas(l).height >= STAGE_HEIGHT
}

/// Where the picture plays inside the large card.
pub(crate) fn stage(l: Layout, home: &Home) -> [f32; 4] {
    let g = canvas(l);
    let Some(lead) = home.cells().first() else {
        return l.m.dock;
    };
    let [x, y, w, h] = picture(Grid::new(g, home).place(lead));
    let scale = g.unit / l.unit;
    [g.origin[0] + x, g.origin[1] + y, w, h].map(|length| length * scale)
}

/// The picture in its true shape, at the right of the card it plays in.
fn picture([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let width = (h * 16. / 9.).min(w - STRIP).floor();
    let height = (width * 9. / 16.).round();
    [x + w - width, y + (h - height) / 2., width, height]
}

/// The images Home shows, those closest to the focus first.
pub(crate) fn icons(home: &Home, form: FormFactor) -> Vec<&str> {
    let focus = match home.focus() {
        HomeFocus::Card(item) => home.cell(item),
        _ => home.cells().first(),
    };
    let mut cells: Vec<_> = home.cells().iter().collect();
    if let Some(focus) = focus {
        let away = |cell: &HomeCell| {
            cell.y.start.abs_diff(focus.y.start) + cell.x.start.abs_diff(focus.x.start)
        };
        cells.sort_by_key(|cell| away(cell));
    }
    if form == FormFactor::Television {
        // The large ones are always in view.
        cells.sort_by_key(|cell| !home.is_at_top(cell));
        cells.truncate(NEAR);
    }
    let opened = home.opened().map(HomeItem::Event);
    cells
        .into_iter()
        .map(|cell| cell.item)
        .chain(opened)
        .flat_map(|item| match item {
            HomeItem::Event(index) => {
                let sides = home.events()[index].sides.iter().flatten();
                sides.filter_map(|side| Some(side.team?.crest())).collect()
            }
            HomeItem::Channel(index) => {
                let icon = home.channels()[index].channel.icon();
                let icon = icon.map(ChannelIcon::as_str);
                icon.into_iter().collect::<Vec<_>>()
            }
            HomeItem::Playing => Vec::new(),
        })
        .collect()
}

pub(super) fn render(s: &Guide) -> El {
    let l = s.layout;
    let layer = match s.home.state.shape() {
        HomeShape::Page { stage: true, .. } => staged_page(s),
        HomeShape::Page { stage: false, .. } => page(s),
        HomeShape::Over => over(s),
    };
    l.rect(0., 0., l.width, l.height).child(layer)
}

/// What lies over the picture too: the ring of the focus around the large items, and the
/// choices for a match that has not started.
pub(super) fn front(s: &Guide, reduced_motion: bool) -> El {
    let l = s.layout;
    let home = &s.home.state;
    let mut front = super::stage("home-focus").motion(TRADE);
    if home.shape().has_stage()
        && let Some(HomeFocus::Card(item)) = shown_focus(s)
        && let Some(cell) = home.cell(item).filter(|cell| home.is_at_top(cell))
    {
        let g = canvas(l);
        let card = Grid::new(g, home).place(cell);
        let plays = home.staged() == Some(item);
        let place = if plays { picture(card) } else { card };
        front = front
            .child(
                g.place(ring(g, place).key(format!("ring-{}", identity(s, item))))
                    .inert(),
            )
            .children(hint(s, g, place, reduced_motion).filter(|_| plays));
    }
    let front = front.children(home.opened().map(|event| choices_sheet(s, event)));
    el().key("home-front")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .child(front)
}

/// The ring of the focus. The dark line keeps the bright one apart from every kit.
fn ring(l: Layout, [x, y, w, h]: [f32; 4]) -> El {
    let line = |inset: f32, line: f32, colour: Color| {
        l.rect(inset, inset, w - 2. * inset, h - 2. * inset)
            .radius(l.px(RADIUS - inset))
            .border(l.px(line), colour)
    };
    l.rect(x, y, w, h)
        .transition(Transition::identity())
        .child(line(6., 4., Color::srgb(INK)))
        .child(line(0., 6., Color::srgb(ACCENT)))
}

/// Says what OK does next, until the viewer has done it once.
fn hint(s: &Guide, l: Layout, [x, y, w, _]: [f32; 4], reduced_motion: bool) -> Option<El> {
    const SHOWN: &[Beat] = &[
        Beat::new(0.).opacity(0.),
        Beat::new(0.6).opacity(0.),
        Beat::new(0.9).opacity(1.).easing(Easing::EASE_OUT),
        Beat::new(4.9).opacity(1.),
        Beat::new(5.4).opacity(0.).easing(Easing::EASE_OUT),
    ];
    let new = s.form == FormFactor::Television && !s.home.knows_fullscreen;
    (new && s.playback.stage() == Stage::Playing).then(|| {
        let badge = badge(l)
            .key("home-hint")
            .child(badge_text(l, "OK for fullscreen".into()));
        l.rect(x + 24., y + 24., w - 48., 36.)
            .justify_end()
            .inert()
            .child(if reduced_motion {
                badge
            } else {
                badge.sequence(Sequence::new(SHOWN))
            })
    })
}

/// What an item is, also when it gets another number.
fn identity(s: &Guide, item: HomeItem) -> String {
    let home = &s.home.state;
    match item {
        HomeItem::Event(index) => {
            let event = &home.events()[index];
            format!("{}-{}", event.starts_at.timestamp(), event.title)
        }
        HomeItem::Channel(index) => home.channels()[index].channel.id().as_str().to_owned(),
        HomeItem::Playing => "playing".into(),
    }
}

trait AtOnce {
    /// Comes and goes without a fade.
    fn at_once(self) -> Self;
}
impl AtOnce for El {
    fn at_once(self) -> Self {
        self.transition(Transition::identity())
            .transition_motion(Anim::INSTANT, Anim::INSTANT)
    }
}

/// The page that plays the largest item. Only its lists scroll.
fn staged_page(s: &Guide) -> El {
    let l = s.layout;
    let g = canvas(l);
    let home = &s.home.state;
    let grid = Grid::new(g, home);
    let mut large = super::stage("home-top").motion(TRADE);
    let mut below = HEAD;
    let top = home.cells().iter().take_while(|cell| cell.shelf == 0);
    for (index, cell) in top.enumerate() {
        let [x, y, w, h] = grid.place(cell);
        below = below.max(y + h);
        // The large one is above the one that it trades places with.
        let size = if index == 0 {
            Size::Large
        } else {
            Size::Medium
        };
        let tile = tile(s, g, cell.item, [w, h], size).at_once();
        let tile = tile.absolute(g.px(x), g.px(y));
        large = large.child(
            el().key(format!("place-{}", identity(s, cell.item)))
                .absolute(0., 0.)
                .paint_order((index == 0).into())
                // One that takes the place of another has its body at once. Only what is
                // on it fades in, so two never show through each other.
                .at_once()
                .child(tile),
        );
    }
    let below = below + GAP;
    let lists = scrolling()
        .scroll_margin(g.px(HEADING))
        .scroll_fade(list_fade(g, 26.))
        .children(all_hidden(s, g))
        .children(shelves(s, g, grid, g.height - below));
    let (lists, marker) =
        scroll_marker(g, "home-page", lists, below, 12., g.width - gutter(g) / 2.);
    background(s).child(
        g.place(
            el().w_full()
                .h_full()
                .child(g.rect(0., below, g.width, g.height - below).child(lists))
                .child(marker)
                .child(toolbar(s, g).absolute(0., 0.))
                .child(large),
        ),
    )
}

fn page(s: &Guide) -> El {
    let l = s.layout;
    let home = &s.home.state;
    let docked = s.playback.shown().is_some();
    let g = if l.compact_pocket() {
        l.region(if docked { l.m.guide } else { l.m.safe })
    } else {
        canvas(l)
    };
    let grid = Grid::new(g, home);
    let top = home.cells().iter().take_while(|cell| cell.shelf == 0);
    let height = top.clone().map(|cell| cell.y.end).max().unwrap_or(0) as f32;
    let top = top.enumerate().map(|(index, cell)| {
        let [x, y, w, h] = grid.place(cell);
        let size = if index == 0 {
            Size::Large
        } else {
            Size::Medium
        };
        tile(s, g, cell.item, [w, h], size).absolute(g.px(x), g.px(y - HEAD))
    });
    let pinned = g.compact_pocket() && g.height >= 700.;
    let inset = if pinned { HEAD + 8. } else { 0. };
    let content = scrolling()
        .scroll_margin(g.px(HEADING))
        .scroll_fade(list_fade(g, 20.))
        .children((!pinned).then(|| toolbar(s, g)))
        .child(
            el().w_full()
                .h(g.px(height * (grid.line + grid.gap) - grid.gap + 26.))
                .children(top),
        )
        .children(all_hidden(s, g))
        .children(shelves(s, g, grid, g.height - inset));
    let (content, marker) = scroll_marker(
        g,
        "home-page",
        content,
        inset,
        12.,
        g.width - gutter(g) / 2.,
    );
    let content = el()
        .w_full()
        .h_full()
        .children(pinned.then(|| toolbar(s, g)))
        .child(g.rect(0., inset, g.width, g.height - inset).child(content))
        .child(marker);
    background(s).child(g.place(content))
}

fn background(s: &Guide) -> El {
    let l = s.layout;
    l.rect(0., 0., l.width, l.height)
        .on_backdrop_press(|_: &mut Guide| {})
        .children(s.home.state.is_empty().then(|| {
            l.rect(0., 0., l.width, l.height).linear_gradient(
                1.9,
                [
                    (0., Color::srgb(0x12353a)),
                    (0.50, Color::srgb(CELL)),
                    (1., Color::srgb(0x32244b)),
                ],
            )
        }))
        .child(glow(s, l))
}

pub(super) fn toolbar(s: &Guide, l: Layout) -> El {
    el().w_full()
        .h(l.px(HEAD))
        .px(l.px(gutter(l)))
        .center_y()
        .child(tabs(s, l))
}

/// Keep the fade beneath a pinned heading inside the first row’s top padding.
fn list_fade(l: Layout, bottom: f32) -> ScrollFade {
    let edge = |width| ScrollFade::strength(l.px(width)).stops(&[(0.65, 0.)]);
    edge(12.).below_sticky().with_end(edge(bottom))
}

/// The thumb follows the actual scroll offset, including pointer and wheel input.
pub(super) fn scroll_marker(
    g: Layout,
    key: &str,
    list: El,
    top: f32,
    inset: f32,
    centre_x: f32,
) -> (El, El) {
    let bounds = rune::Live::new([0.; 4]);
    let indicator = el()
        .key(format!("{key}-position"))
        .absolute(0., 0.)
        .inert()
        .live_rect(&bounds)
        .radius(g.px(3.))
        .fill(Color::srgb(ACCENT).alpha(0.74));
    let list = list.on_scroll_offset(move |pos| {
        let overflow = pos.max[1];
        let track = (pos.viewport[1] - g.px(2. * inset)).max(0.);
        if overflow < 1. || track == 0. {
            bounds.set([0.; 4]);
            return;
        }
        let fraction = pos.viewport[1] / (pos.viewport[1] + overflow);
        let length = (track * fraction).max(g.px(24.)).min(track);
        let progress = (pos.offset[1] / overflow).clamp(0., 1.);
        bounds.set([
            g.px(centre_x - 3.),
            g.px(top + inset) + progress * (track - length),
            g.px(6.),
            length,
        ]);
    });
    (list, indicator)
}

fn scrolling() -> El {
    col().key("home-page").w_full().h_full().scroll(ScrollSpec {
        stick_bottom: false,
    })
}

fn action_chip(l: Layout) -> El {
    row()
        .role("button")
        .h(l.px(CHIP_HEIGHT))
        .px(l.px(26.))
        .gap(l.px(10.))
        .center()
        .radius(l.px(CHIP_HEIGHT / 2.))
        .pressable()
}

/// Why Home has nothing to show, and what to do about it.
fn all_hidden(s: &Guide, l: Layout) -> Option<El> {
    if !s.home.state.is_empty() {
        return None;
    }
    if !s.home.state.shows_interests_button() {
        return Some(
            row().w_full().center().pt(l.px(GAP)).child(
                l.text(
                    "Today’s events are hidden. Open Interests to show them.",
                    SAIRA,
                    26.,
                    32.,
                    500.,
                )
                .color(Color::srgba(DIM)),
            ),
        );
    }
    let width = ((l.width - 2. * gutter(l) - 48.) / 3.)
        .clamp(0., 200.)
        .min(l.height * 0.21);
    let heading = match s.home.state.hidden_events() {
        1 => "1 event is hidden".to_owned(),
        count => format!("{count} events are hidden"),
    };
    let mut hidden = s.home.state.hidden_sports();
    let sports = hidden.by_ref().take(3).map(|(sport, count)| {
        let caption = if width < 160. {
            count.to_string()
        } else if count == 1 {
            "1 event".into()
        } else {
            format!("{count} events")
        };
        col()
            .w(l.px(width))
            .center()
            .gap(l.px(10.))
            .child(sport_art::badge(l, sport, width).opacity(0.75))
            .child(
                l.text(
                    sport.name(),
                    SAIRA,
                    if width < 160. { 22. } else { 28. },
                    32.,
                    650.,
                )
                .w_full()
                .align(rune::Align::Center)
                .wrap_anywhere(),
            )
            .child(
                row()
                    .center_y()
                    .gap(l.px(8.))
                    .child(l.icon(&icons::HIDDEN, 24., Color::srgba(DIM)))
                    .child(
                        l.text(caption, SAIRA, 24., 30., 550.)
                            .color(Color::srgba(DIM)),
                    ),
            )
    });
    let pictures = row().items_start().gap(l.px(24.)).children(sports);
    let more = hidden.count();
    let focus = shown_focus(s) == Some(HomeFocus::ShowInterests);
    let ink = Color::srgb(if focus { ON_ACCENT } else { TEXT });
    let button = action_chip(l)
        .key("home-open-interests")
        .label("Open Interests")
        .on_press(|s: &mut Guide, tx: &mut Tx| s.press_home(HomeFocus::ShowInterests, tx))
        .child(l.icon(&icons::STAR, 24., ink))
        .child(l.text("Open Interests", SAIRA, 26., 32., 600.).color(ink));
    let button = if focus {
        button.fill(Color::srgb(ACCENT))
    } else {
        button.fill(Color::srgb(PLATE)).control_hover()
    };
    Some(
        col()
            .w_full()
            .min_h(l.px((l.height - HEAD - 52.).max(280.)))
            .px(l.px(gutter(l)))
            .center()
            .gap(l.px(16.))
            .child(
                l.text(
                    heading,
                    SAIRA_TITLE,
                    if l.width >= 900. { 60. } else { 36. },
                    if l.width >= 900. { 68. } else { 44. },
                    700.,
                )
                .align(rune::Align::Center)
                .wrap(),
            )
            .child(pictures.mt(l.px(16.)).mb(l.px(16.)))
            .children((more > 0).then(|| {
                let text = if more == 1 {
                    "And 1 more sport".into()
                } else {
                    format!("And {more} more sports")
                };
                l.text(text, SAIRA, 24., 30., 550.).color(Color::srgba(DIM))
            }))
            .child(
                l.text(
                    "Unhide a sport or league to see events on Home.",
                    SAIRA,
                    27.,
                    36.,
                    550.,
                )
                .align(rune::Align::Center)
                .w_full()
                .wrap()
                .color(Color::srgba(SECONDARY)),
            )
            .child(button.mt(l.px(12.))),
    )
}

fn shelves(s: &Guide, l: Layout, grid: Grid, height: f32) -> impl Iterator<Item = El> {
    let shelves = s.home.state.shelves();
    const BETWEEN: f32 = 16.;
    // Let a short upcoming schedule use the remaining height. At the end of
    // the list this keeps a stranded live heading out of the way.
    let future = shelves.iter().rev().take_while(|blocks| {
        blocks.iter().all(|block| {
            matches!(
                block.section,
                HomeSection::Today | HomeSection::Tonight | HomeSection::Tomorrow
            )
        })
    });
    let (mut groups, mut rows) = (0, 0);
    for blocks in future {
        groups += 1;
        rows += blocks.iter().map(HomeBlock::lines).max().unwrap_or(0);
    }
    let room = height - gutter(l) + BETWEEN - groups as f32 * (HEADING + AFTER_HEADING + BETWEEN);

    let roomy = (room / rows.max(1) as f32).clamp(LINE, 116.);
    shelves.iter().enumerate().map(move |(i, blocks)| {
        let line = if i >= shelves.len() - groups {
            roomy
        } else {
            LINE
        };
        let blocks = blocks.iter().map(|block| list(s, l, grid, block, line));
        row()
            .w_full()
            .px(l.px(gutter(l)))
            .pb(l.px(if i + 1 == shelves.len() {
                gutter(l)
            } else {
                BETWEEN
            }))
            .gap(l.px(grid.gap))
            .items_start()
            .children(blocks)
    })
}

/// The columns and lines that [`Home::cells`] counts in.
#[derive(Clone, Copy)]
struct Grid {
    columns: f32,
    left: f32,
    width: f32,
    line: f32,
    gap: f32,
}

impl Grid {
    fn new(l: Layout, home: &Home) -> Self {
        let columns = match home.shape() {
            HomeShape::Page { columns, .. } => columns,
            HomeShape::Over => 1,
        };
        let left = gutter(l);
        Self {
            columns: home.grid() as f32,
            left,
            width: l.width - 2. * left,
            line: match columns {
                // Keep the larger picture during playback. While browsing, leave
                // room for six live rows at 1080p.
                3.. if home.staged().is_some() => ((l.height * 0.49 - GAP) / 2.).clamp(190., 252.),
                3.. => {
                    let schedule = HEADING + AFTER_HEADING + 6. * LINE;
                    ((l.height - HEAD - schedule - 3. * GAP) / 2.).clamp(161., 236.)
                }
                2 => 250.,
                _ => 106.,
            },
            gap: if columns == 1 { 14. } else { GAP },
        }
    }

    fn across(self, columns: usize) -> f32 {
        let column = (self.width - (self.columns - 1.) * self.gap) / self.columns;
        columns as f32 * (column + self.gap) - self.gap
    }

    /// Where an item is on the page.
    fn place(self, cell: &HomeCell) -> [f32; 4] {
        let down = |lines: usize| lines as f32 * (self.line + self.gap);
        [
            self.left + self.across(cell.x.start) + self.gap,
            HEAD + down(cell.y.start),
            self.across(cell.x.len()),
            down(cell.y.len()) - self.gap,
        ]
    }
}

/// The colours of the largest item, behind the whole page. They are opaque, because a
/// television takes long to draw a part of the window more than once.
fn glow(s: &Guide, l: Layout) -> El {
    super::stage("home-glow").children(s.home.state.selected().map(|item| {
        let [first, second] = colours(s, item).map(|colour| blend(colour, 0.72));
        l.rect(0., 0., l.width, l.height)
            .key(identity(s, item))
            .linear_gradient(1.9, [(0., first), (1., second)])
            .transition_motion(
                Curve::tween(0.36, Easing::EASE_OUT),
                Curve::tween(0.36, Easing::EASE_IN),
            )
    }))
}

fn list(s: &Guide, l: Layout, grid: Grid, block: &HomeBlock, height: f32) -> El {
    let name = heading(s, block.section);
    let count = (block.section != HomeSection::Channels).then(|| {
        l.text(block.items.len().to_string(), SAIRA, 24., 30., 600.)
            .color(Color::srgba(DIM))
    });
    let width = grid.across(block.span);
    let each = (width - (block.columns - 1) as f32 * grid.gap) / block.columns as f32;
    let lines = block.items.chunks(block.columns).map(|items| {
        let lines = items
            .iter()
            .map(|&item| list_line(s, l, item, each, height));
        row().gap(l.px(grid.gap)).children(lines)
    });
    col()
        .w(l.px(width))
        .child(
            row()
                .w_full()
                .h(l.px(HEADING))
                .mb(l.px(AFTER_HEADING))
                .px(l.px(LIST_INSET))
                .gap(l.px(12.))
                .center_y()
                .sticky_top(0.)
                .fill(Color::srgb(CELL_ELAPSED))
                .radius(l.px(12.))
                .children((block.section == HomeSection::Now).then(|| dot(l, Color::srgb(TALLY))))
                .child(l.text(name, SAIRA_TITLE, 29., 34., 700.))
                .children(count),
        )
        .children(lines)
}

fn heading(s: &Guide, section: HomeSection) -> &'static str {
    let daytime = (5..17).contains(&s.now.hour());
    match section {
        HomeSection::Now => "On now",
        HomeSection::Today => "Later today",
        HomeSection::Tonight if daytime => "Tonight",
        HomeSection::Tonight => "Later tonight",
        HomeSection::Tomorrow => "Tomorrow",
        HomeSection::Channels => "Your channels",
    }
}

/// The private log hears when this is in view. `on_visible` is silent when it goes away.
fn noted(el: El, spot: HomeSpot) -> El {
    el.on_visible(move |s: &mut Guide, visible, tx| s.home_spot(spot, visible, tx))
        .on_unmount(move |s: &mut Guide, tx| s.home_spot(spot, false, tx))
}

pub(super) fn gutter(l: Layout) -> f32 {
    if l.compact_pocket() {
        POCKET_GUTTER
    } else {
        GUTTER
    }
}

/// The focus to draw.
fn shown_focus(s: &Guide) -> Option<HomeFocus> {
    s.layout.focus_visible.then(|| s.home.state.focus())
}

fn tabs(s: &Guide, l: Layout) -> El {
    let compact = l.width < 900.;
    let pocket = l.width <= 700.;
    let height = if pocket { 66. } else { TAB };
    let page = s.interests();
    let open = match page {
        Some(_) => HomeTab::Interests,
        None => HomeTab::Home,
    };
    let focus = shown_focus(s).filter(|_| page.is_none_or(Interests::on_tabs));
    let mut bar = el()
        .w_full()
        .h(l.px(height))
        .key("home-tabs")
        .center_y()
        .gap(l.px(if compact { 2. } else { 8. }));
    for tab in HomeTab::ALL {
        let active = focus == Some(HomeFocus::Tab(tab));
        let ink = Color::srgb(if active { ON_ACCENT } else { TEXT });
        let layout = if pocket {
            col().w(0.).grow(1.).gap(l.px(2.)).radius(l.px(14.))
        } else {
            row()
                .px(l.px(if compact { 12. } else { 18. }))
                .gap(l.px(8.))
                .radius(l.px(TAB / 2.))
        };
        let mut button = layout
            .key(format!("home-tab-{tab:?}"))
            .label(format!("{tab:?}"))
            .h(l.px(height))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_home(HomeFocus::Tab(tab), tx));
        button = if active {
            button.fill(Color::srgb(ACCENT))
        } else if tab == open {
            button.child(
                el().absolute(0., l.px(height - 3.))
                    .w_full()
                    .h(l.px(3.))
                    .radius(l.px(1.5))
                    .fill(Color::srgb(ACCENT)),
            )
        } else {
            button.control_hover()
        };
        if !pocket && tab == HomeTab::Interests {
            bar = bar.child(el().grow(1.));
        }
        if !compact || pocket {
            let tint = if tab == open && !active {
                Color::srgb(ACCENT)
            } else {
                ink
            };
            button = button.child(match tab {
                HomeTab::Home => l.icon(&icons::HOME, 22., tint),
                HomeTab::Guide => l.icon(&icons::NOW, 22., tint),
                HomeTab::Search => l.icon(&icons::SEARCH, 22., tint),
                HomeTab::Interests => l.icon(&icons::STAR, 22., tint),
                HomeTab::Sources => sources_mark::render(l, tint, s.band.refresh, true),
            });
        }
        let size = if !compact && s.form == FormFactor::Desktop {
            24.
        } else {
            20.
        };
        button = button.child(
            l.text(format!("{tab:?}"), SAIRA, size, 26., 600.)
                .color(ink),
        );
        if tab == HomeTab::Sources && s.update.shows_indicator() {
            let dot = Color::srgb(if active { ON_ACCENT } else { ACCENT });
            let mark = el().size(l.px(9.), l.px(9.)).radius(l.px(4.5)).fill(dot);
            button = button.child(if pocket {
                mark.absolute(l.px(8.), l.px(8.))
            } else {
                mark
            });
        }
        bar = bar.child(button);
    }
    // On an upright phone the tabs need all of the width.
    if l.width > 700. {
        bar = bar.child(el().pl(l.px(14.)).child(minute::clock(s, l, 24.)));
    }
    bar
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    Large,
    Medium,
    Overlay,
    Card,
}

/// What an item is called, and what is said about it below that.
pub(super) fn names(s: &Guide, item: HomeItem) -> (String, String) {
    let home = &s.home.state;
    let programme = |name: &str, programme: Option<&str>| match programme {
        Some(programme) => (programme.to_owned(), name.to_owned()),
        None => (name.to_owned(), "No guide data".into()),
    };
    match item {
        HomeItem::Event(index) => {
            let event = &home.events()[index];
            let below = event.occasion().unwrap_or(&event.ways[0].label);
            (event_name(event), below.to_owned())
        }
        HomeItem::Channel(index) => {
            let channel = &home.channels()[index];
            let on = channel.programme.as_ref().map(|p| p.title());
            programme(channel_title(&channel.channel), on)
        }
        HomeItem::Playing => {
            let Some(station) = s.playback.station() else {
                return Default::default();
            };
            let on = station.current(s.now.to_utc()).map(|slot| slot.title());
            programme(&station.title, on)
        }
    }
}

/// Everything about an item that can be pressed.
fn pressed(s: &Guide, item: HomeItem) -> El {
    let home = &s.home.state;
    let card = el()
        .key(card_key(home, item))
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_home(HomeFocus::Card(item), tx));
    match home.find(item) {
        Some((row, index)) => noted(card, HomeSpot::Card(row, index)),
        None => card,
    }
}

fn tile(s: &Guide, l: Layout, item: HomeItem, [w, h]: [f32; 2], size: Size) -> El {
    let tile = pressed(s, item)
        .size(l.px(w), l.px(h))
        .child(tile_art(s, l, item, [w, h], size));
    if size == Size::Large {
        // It is noted a second time, as the largest.
        tile.child(noted(
            el().key("home-large").absolute(0., 0.).w_full().h_full(),
            HomeSpot::Large,
        ))
    } else {
        tile
    }
}

/// With the ring of the focus, unless [`front`] draws it.
fn tile_art(s: &Guide, l: Layout, item: HomeItem, [w, h]: [f32; 2], size: Size) -> El {
    let focused = shown_focus(s) == Some(HomeFocus::Card(item));
    let plays = s.home.state.staged() == Some(item);
    // A tile that changes its size keeps the parts that have the same name.
    let mut tile = el()
        .at_once()
        .size(l.px(w), l.px(h))
        .radius(l.px(RADIUS))
        .clip_rounded(l.px(RADIUS))
        // It is a whole tile also before its art is in view.
        .fill(blend(colours(s, item)[0], 0.8));
    if plays {
        let width = picture([0., 0., w, h])[0];
        let field = l.rect(0., 0., width, h).fill(colours(s, item)[0]);
        let field = field.key("beside").transition_motion(HIDDEN[0], HIDDEN[1]);
        tile = tile.child(shades(field, size, w, width));
    }
    // A television draws too slowly beside a video to also draw what the picture hides.
    let hidden = plays && playback::pictured(s);
    if !hidden {
        let art = art(s, l, item, [w, h], size).key("art");
        let art = art.transition_motion(HIDDEN[0], HIDDEN[1]);
        tile = tile.child(art);
    }
    // Only a wide one has the crests beside the words.
    let wide = w > 700.;
    let (name, below) = names(s, item);
    let words = match size {
        Size::Large if plays => beside_picture(s, l, item, [w, h]),
        Size::Large => {
            let width = if wide { w * 0.49 - 48. } else { w - 60. };
            let room = (h * if wide { 0.49 } else { 0.4 }).min(240.);
            let words = if wide {
                // Keep descenders clear of the remote prompt, including as focus moves.
                col()
                    .justify_center()
                    .pb(l.px(if s.form == FormFactor::Television {
                        56.
                    } else {
                        32.
                    }))
            } else {
                col().justify_end().pb(l.px(26.))
            };
            words
                .key("words-large")
                .transition_motion(WORDS[0], WORDS[1])
                .instant_changes()
                .absolute(l.px(if wide { 40. } else { 24. }), 0.)
                .h_full()
                .gap(l.px(14.))
                .child(status_line(s, l, item).w(l.px(width)))
                .child(big_name(s, l, item, width, room))
        }
        Size::Medium => col()
            .key("words-medium")
            .transition_motion(WORDS[0], WORDS[1])
            .instant_changes()
            .absolute(l.px(24.), 0.)
            .w(l.px(w - 48.))
            .h_full()
            .justify_end()
            .pb(l.px(20.))
            .child(
                l.text(
                    name,
                    SAIRA_TITLE,
                    if w > WRAP_TITLE { 36. } else { 27. },
                    if w > WRAP_TITLE { 42. } else { 30. },
                    700.,
                )
                .w_full()
                .max_lines(if w > WRAP_TITLE { 1 } else { 2 }),
            )
            .child(
                l.text(below, SAIRA, 24., 28., 500.)
                    .w_full()
                    .truncate()
                    .color(Color::srgba(SECONDARY)),
            ),
        Size::Card | Size::Overlay => col(),
    };
    let progress = progress(s, l, item, [w, h], if focused { 10. } else { 0. });
    // The art is in view until the picture is there. The words beside it say the rest.
    let (left, tagged) = if plays {
        (picture([0., 0., w, h])[0], true)
    } else {
        (0., size != Size::Large)
    };
    let status = tagged.then(|| status(s, l, item)).flatten();
    let tags = l
        .rect(left + 16., 16., w - left - 32., 36.)
        .key("tags")
        .transition_motion(HIDDEN[0], HIDDEN[1])
        .justify_between()
        .child(status.unwrap_or_else(el))
        .children(marks(s, l, item));
    let home = &s.home.state;
    let watch = focused
        && size == Size::Large
        && wide
        && s.form == FormFactor::Television
        && matches!(item, HomeItem::Event(index) if home.playing_item() != Some(item)
            && home.is_live(&home.events()[index]) && !home.events()[index].ways.is_empty());
    tile = tile
        .child(words)
        .children(watch.then(|| {
            l.rect(40., h - 78., w - 80., 44.)
                .center_y()
                .gap(l.px(12.))
                .child(
                    l.text("OK", SAIRA, 23., 36., 700.)
                        .px(l.px(12.))
                        .radius(l.px(9.))
                        .fill(Color::srgb(ACCENT))
                        .color(Color::srgb(ON_ACCENT)),
                )
                .child(l.text("to watch", SAIRA, 26., 32., 600.))
        }))
        .children(progress.filter(|_| !plays))
        .children((!hidden).then_some(tags));
    if focused && !s.home.state.shape().has_stage() {
        tile = tile.child(ring(l, [0., 0., w, h]));
    }
    tile
}

/// Darkens the art of a tile where its words are. `shown` is how much of its width is drawn.
fn shades(art: El, size: Size, width: f32, shown: f32) -> El {
    if matches!(size, Size::Card | Size::Overlay) {
        return art;
    }
    let ink = Color::srgb(INK);
    let shade = |name: &str| el().key(name).absolute(0., 0.).w_full().h_full();
    let side = (size == Size::Large && width > 700.).then(|| {
        let stops = if shown < width {
            vec![
                (0., ink.alpha(0.9)),
                (1., ink.alpha(0.9 - 0.87 * shown / width)),
            ]
        } else {
            vec![
                (0., ink.alpha(0.9)),
                (0.46, ink.alpha(0.5)),
                (0.74, ink.alpha(0.)),
            ]
        };
        shade("shade-side").linear_gradient(std::f32::consts::FRAC_PI_2, stops)
    });
    art.children(side)
        .child(shade("shade-below").linear_gradient(
            std::f32::consts::PI,
            if size == Size::Medium {
                // In a narrow card the title can wrap over the artwork.
                let behind_title = if width <= WRAP_TITLE { 0.47 } else { 0.59 };
                [
                    (0.26, ink.alpha(0.)),
                    (behind_title, ink.alpha(0.82)),
                    (1., ink.alpha(0.97)),
                ]
            } else if width <= 700. {
                [
                    (0.24, ink.alpha(0.)),
                    (0.42, ink.alpha(0.65)),
                    (1., ink.alpha(0.91)),
                ]
            } else {
                [
                    (0.35, ink.alpha(0.)),
                    (0.675, ink.alpha(0.44)),
                    (1., ink.alpha(0.88)),
                ]
            },
        ))
}

fn list_line(s: &Guide, l: Layout, item: HomeItem, width: f32, height: f32) -> El {
    let focused = shown_focus(s) == Some(HomeFocus::Card(item));
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let dim = if focused {
        Color::srgba(ON_ACCENT_DIM)
    } else {
        Color::srgba(SECONDARY)
    };
    let (name, mut below) = names(s, item);
    // A line has no tag, so the more important things are said before the rest.
    if let Some(said) = said_first(s, item) {
        below = format!("{said} · {below}");
    }
    let live = matches!(item, HomeItem::Event(index) if s.home.state.is_live(&s.home.state.events()[index]));
    // Align artwork and titles across live and upcoming sections.
    const TIME_WIDTH: f32 = 112.;
    let time = match item {
        HomeItem::Event(index) => {
            let event = &s.home.state.events()[index];
            let minutes = (s.now.to_utc() - event.starts_at).num_minutes();
            let time = |text: String| l.text(text, SAIRA, 26., 32., 600.).color(ink);
            Some(if live {
                let size = if !(3..600).contains(&minutes) {
                    20.
                } else {
                    24.
                };
                l.text(elapsed(minutes), SAIRA, size, 30., 600.).color(ink)
            } else {
                let start = event.starts_at.with_timezone(&Local);
                let overnight = start.date_naive() != s.now.date_naive() && start.hour() < 5;
                col()
                    .items_end()
                    .children(overnight.then(|| {
                        l.text(start.format("%a %-d").to_string(), SAIRA, 20., 24., 550.)
                            .color(dim)
                    }))
                    .child(time(clock_time(event.starts_at)))
            })
        }
        _ => None,
    };
    let marked = matches!(item, HomeItem::Event(index)
        if s.home.state.follows(&s.home.state.events()[index]));
    let star = marked.then(|| {
        l.icon(
            &icons::STAR_FILLED,
            25.,
            if focused { ink } else { Color::srgb(STAR) },
        )
    });
    const GAP: f32 = 14.;
    let line = pressed(s, item)
        .w(l.px(width))
        .h(l.px(height))
        .px(l.px(LIST_INSET))
        .gap(l.px(GAP))
        .center_y()
        .radius(l.px(14.));
    let line = if focused {
        line.fill(Color::srgb(ACCENT))
    } else if marked {
        line.fill(Color::srgb(STAR).alpha(0.09)).control_hover()
    } else {
        line.control_hover()
    };
    let title = l
        .text(&name, SAIRA_TITLE, 27., 29., 700.)
        .w_full()
        .max_lines(2)
        .color(ink);
    // Keep an opponent together when there is room on a line of its own.
    let thumb = if width < 500. {
        [72., 40.]
    } else {
        [112., 60.]
    };
    let countdown = width > 900. && !live;
    let text_width = width
        - 2. * (LIST_INSET + GAP)
        - TIME_WIDTH
        - thumb[0]
        - if countdown { 240. + GAP } else { 0. };
    let title = match name.rsplit_once(" – ") {
        Some((_, away)) if away.chars().count() as f32 * 13. <= text_width => {
            title.no_wrap_range(name.len() - away.len()..name.len())
        }
        _ => title,
    };
    let thumb = art(s, l, item, thumb, Size::Card)
        .radius(l.px(9.))
        .clip_rounded(l.px(9.))
        .children(progress(s, l, item, thumb, 0.));
    let countdown = match item {
        HomeItem::Event(index) if countdown => {
            let start = s.home.state.events()[index].starts_at;
            let now = s.now.to_utc();
            (start > now).then(|| {
                let minutes = minutes_left(start, now);
                l.text(
                    format!("Starts in {}", short_duration(minutes)),
                    SAIRA,
                    24.,
                    30.,
                    600.,
                )
                .color(ink)
            })
        }
        _ => None,
    };
    let hint = focused
        && s.form == FormFactor::Television
        && !live
        && matches!(item, HomeItem::Event(_) if s.home.state.playing_item() != Some(item));
    let action = || l.text("OK for details", SAIRA, 22., 26., 650.).color(ink);
    let wide = countdown.is_some();
    line.children(time.map(|time| row().w(l.px(TIME_WIDTH)).justify_end().child(time)))
        .child(thumb)
        .child(
            col().grow(1.).min_w(0.).gap(l.px(2.)).child(title).child(
                row()
                    .w_full()
                    .center_y()
                    .gap(l.px(8.))
                    .children(star)
                    .child(
                        l.text(below, SAIRA, 24., 26., 550.)
                            .grow(1.)
                            .min_w(0.)
                            .truncate()
                            .color(dim),
                    )
                    .children((!wide && hint).then(action)),
            ),
        )
        .children(countdown.map(|when| col().items_end().child(when).children(hint.then(action))))
}

/// The crests on their colours, a drawing of the sport, or the logo of a Channel.
fn art(s: &Guide, l: Layout, item: HomeItem, [w, h]: [f32; 2], size: Size) -> El {
    let field = el().size(l.px(w), l.px(h));
    let small = h < 100.;
    let home = &s.home.state;
    // A short secondary tile puts the crests beside the status badge.
    let beside_badge = size == Size::Medium && (w > WRAP_TITLE || h < 216.);
    // Names lie over the lower part of the large ones.
    let halves = [0.27, 0.74];
    let (middle, crest_size, across) = match size {
        Size::Large if w > 700. => (0.50, (h * 0.55).min(w * 0.22).min(270.), [0.6, 0.85]),
        Size::Large => (0.205, h * 0.29, halves),
        Size::Medium if beside_badge => {
            let room = h - if w > WRAP_TITLE { 90. } else { 108. };
            // Keep the padded “Tomorrow 12:51” and 4K + star badges clear,
            // with a gap between the two crests even in the narrowest tile.
            let (left, right) = (216., w - 104.);
            let edge = (room - 12.).min(w * 0.18).min((right - left - 12.) / 2.);
            let home = (w * 0.44).max(left + edge / 2.);
            let away = (w * 0.75).min(right - edge / 2.);
            (room / (2. * h), edge, [home / w, away / w])
        }
        Size::Medium => {
            // Reserve the status badge above the crests and both text lines below.
            let room = h - 58. - 108. - 6.;
            ((58. + room / 2.) / h, room.min(w * 0.36), halves)
        }
        // The overlay has a status badge at the top. The sheet preview does not.
        Size::Overlay => (0.60, h * 0.54, halves),
        Size::Card if small => (0.5, h * 0.82, halves),
        Size::Card => (0.50, h * 0.65, halves),
    };
    let centred = |art: El, x: f32, size: [f32; 2]| {
        let [left, top] = [w * x - size[0] / 2., h * middle - size[1] / 2.];
        art.absolute(l.px(left), l.px(top))
    };
    let event = match item {
        HomeItem::Event(index) => &home.events()[index],
        HomeItem::Channel(_) | HomeItem::Playing => {
            let [colour, _] = colours(s, item);
            let field = field.gradient(colour, blend(colour, 0.45));
            let channel = match item {
                HomeItem::Channel(index) => Some(&home.channels()[index].channel),
                _ => None,
            };
            let icon = channel.and_then(|channel| s.icons.get(channel.icon()?));
            let x = if size == Size::Large && w > 700. {
                0.76
            } else {
                0.5
            };
            return shades(
                field.child(match (icon, channel) {
                    (Some(icon), _) => {
                        let size = [crest_size * 1.6, crest_size];
                        let art = el().size(l.px(size[0]), l.px(size[1]));
                        centred(art.pixels_fit(&icon.pixels, SurfaceFit::Fit), x, size)
                    }
                    (None, channel) => {
                        let shown = s.playback.shown().map(|target| target.number);
                        let number = channel.map(|channel| channel.number()).or(shown);
                        let size = [w, crest_size];
                        let number = number.map_or_else(String::new, |number| number.to_string());
                        let text = l.text(number, SAIRA_NUMBER, crest_size * 0.7, crest_size, 400.);
                        centred(
                            el().size(l.px(w), l.px(crest_size)).center().child(text),
                            x,
                            size,
                        )
                    }
                }),
                size,
                w,
                w,
            );
        }
    };
    let field = |seam| match size {
        Size::Card | Size::Overlay => split(field, event_colours(event), seam),
        // They meet elsewhere in the other size, so one fades into the other.
        Size::Large | Size::Medium => field.fill(event_colours(event)[0]).child(
            split(
                el().key(format!("field-{size:?}")).absolute(0., 0.),
                event_colours(event),
                seam,
            )
            .w_full()
            .h_full()
            .transition_motion(
                Curve::tween(0.2, Easing::EASE_OUT),
                Curve::tween(0.1, Easing::EASE_OUT),
            ),
        ),
    };
    let Some(sides) = sport_art::matchup(event) else {
        // The dartboard is right-aligned on a transparent field. Keep the dart
        // inside wide tiles, centre the board in list thumbnails.
        let drawing = if event.sport == Some(sparrow_core::Sport::Darts) {
            let edge = if size == Size::Medium { 8. } else { 0. };
            let width = h * 16. / 9.;
            let x = if small {
                w / 2. - width * 0.74
            } else {
                w - width - edge
            };
            l.rect(x, 0., width, h)
        } else {
            el().absolute(0., 0.).w_full().h_full()
        };
        let drawing = drawing
            .key("drawing")
            .pixels_fit(sport_art::of(event, small), SurfaceFit::Fill);
        return shades(field(0.5).child(drawing), size, w, w);
    };
    // Each crest lies on the colour of its own side.
    let seam = seam([w, h], [w * (across[0] + across[1]) / 2., h * middle]);
    shades(field(seam), size, w, w).children(sides.iter().zip(across).enumerate().map(
        |(index, (side, x))| {
            let art =
                crest(s, l, side, crest_size).unwrap_or_else(|| initials(l, side, crest_size));
            let art = if small {
                art
            } else {
                let depth = [crest_size / 30., crest_size / 14.].map(|size| l.px(size));
                art.drop_shadow(0., depth[0], depth[1], Color::BLACK.alpha(0.45))
            };
            centred(art, x, [crest_size, crest_size]).key(format!("crest-{index}"))
        },
    ))
}

fn colours(s: &Guide, item: HomeItem) -> [Color; 2] {
    match item {
        HomeItem::Event(index) => event_colours(&s.home.state.events()[index]),
        HomeItem::Channel(index) => [channel_colour(s, &s.home.state.channels()[index]); 2],
        HomeItem::Playing => [Color::srgb(PLATE); 2],
    }
}

/// In the place of a crest. The whole name is below it.
fn initials(l: Layout, side: &SportsSide, size: f32) -> El {
    let words = side.name.split([' ', '-']).filter(|word| {
        let mut letters = word.chars();
        letters.next().is_some_and(char::is_alphabetic)
    });
    let words: Vec<_> = words.collect();
    let letters: String = match &words[..] {
        [only] => only.chars().take(3).collect(),
        words => {
            let first = words.iter().filter_map(|word| word.chars().next());
            first.take(3).collect()
        }
    };
    let letters = letters.to_uppercase();
    el().size(l.px(size), l.px(size))
        .center()
        .radius(l.px(size / 2.))
        .fill(Color::srgb(INK).alpha(0.48))
        .border(l.px((size / 24.).max(1.)), Color::srgb(TEXT).alpha(0.72))
        .child(
            l.text(letters, SAIRA_PREVIEW, size * 0.44, size * 0.55, 700.)
                .color(Color::srgb(TEXT)),
        )
}

/// The crest of a team that Home knows. It is empty until the image is there.
fn crest(s: &Guide, l: Layout, side: &SportsSide, size: f32) -> Option<El> {
    let image = s.icons.at(side.team?.crest());
    Some(team_badge(l, image, size))
}

pub(super) fn team_badge(
    l: Layout,
    image: Option<&crate::channel_icons::IconImage>,
    size: f32,
) -> El {
    let edge = l.px(size);
    let art = el().size(edge, edge);
    let Some(image) = image else { return art };
    if image.dark_only {
        art.center()
            .radius(edge / 2.)
            .fill(Color::srgb(TEXT))
            .child(
                el().size(edge * 0.70, edge * 0.70)
                    .pixels_fit(&image.pixels, SurfaceFit::Fit),
            )
    } else {
        art.pixels_fit(&image.pixels, SurfaceFit::Fit)
    }
}

/// The tag of a tile: what plays, how far a match is, or when it starts.
fn status(s: &Guide, l: Layout, item: HomeItem) -> Option<El> {
    let on = on(s, item);
    let text = match (item, &on) {
        (_, Some(on)) if on.plays => on.word.into(),
        (HomeItem::Event(index), _) => when(s, &s.home.state.events()[index]),
        _ => return None,
    };
    Some(
        badge(l)
            .key("status")
            .children(on.map(|on| dot(l, on.colour).key("dot")))
            .child(badge_text(l, text).key("text")),
    )
}

/// What plays or is on.
struct On {
    colour: Color,
    word: &'static str,
    plays: bool,
}

fn on(s: &Guide, item: HomeItem) -> Option<On> {
    let home = &s.home.state;
    if home.playing_item() == Some(item) {
        let stage = s.playback.stage();
        let word = match stage {
            Stage::Playing => "Playing",
            stage => stage.label(),
        };
        return Some(On {
            colour: stage.color(),
            word,
            plays: true,
        });
    }
    let live = matches!(item, HomeItem::Event(index) if home.is_live(&home.events()[index]));
    live.then(|| On {
        colour: Color::srgb(TALLY),
        word: "Live",
        plays: false,
    })
}

/// What a line in a list says before the competition.
fn said_first(s: &Guide, item: HomeItem) -> Option<&'static str> {
    let on = on(s, item)?;
    if on.plays {
        return Some(on.word);
    }
    let HomeItem::Event(index) = item else {
        return None;
    };
    is_ending(s, &s.home.state.events()[index]).then_some(ENDING_SOON)
}

fn is_ending(s: &Guide, event: &SportsEvent) -> bool {
    (event.ends_at - s.now.to_utc()).num_minutes() <= ENDING
}

/// Compact units keep even long broadcasts in the schedule’s time column.
fn short_duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, _) => format!("{minutes} min"),
        (hours, 0) => format!("{hours}h"),
        (hours, mins) => format!("{hours}h {mins}m"),
    }
}

/// "40 min in", "Ending soon", or the time at which it starts. A match can go on after
/// the end that the app guessed.
fn when(s: &Guide, event: &SportsEvent) -> String {
    let now = s.now.to_utc();
    if now < event.starts_at {
        return start(s, event);
    }
    if is_ending(s, event) {
        return ENDING_SOON.into();
    }
    elapsed((now - event.starts_at).num_minutes())
}

fn elapsed(minutes: i64) -> String {
    match minutes {
        ..3 => "Just started".into(),
        minutes => format!("{} in", short_duration(minutes)),
    }
}

/// 4K, and a star for a followed team.
fn marks(s: &Guide, l: Layout, item: HomeItem) -> Option<El> {
    let HomeItem::Event(index) = item else {
        return None;
    };
    let event = &s.home.state.events()[index];
    let uhd = event.ways.iter().any(|way| way.uhd);
    let followed = s.home.state.follows(event);
    (uhd || followed).then(|| {
        let star = || l.icon(&icons::STAR_FILLED, 20., Color::srgb(STAR));
        badge(l)
            .key("marks")
            .children(uhd.then(|| badge_text(l, "4K".into())))
            .children(followed.then(star))
    })
}

fn badge(l: Layout) -> El {
    row()
        .h(l.px(36.))
        .px(l.px(12.))
        .gap(l.px(9.))
        .center_y()
        .radius(l.px(9.))
        .fill(Color::srgb(INK).alpha(0.8))
}

fn badge_text(l: Layout, text: String) -> El {
    l.text(text, SAIRA, 22., 30., 650.)
}

fn dot(l: Layout, colour: Color) -> El {
    el().size(l.px(12.), l.px(12.))
        .radius(l.px(6.))
        .fill(colour)
}

/// How much of a live match has been played, as far as the app can guess.
fn progress(
    s: &Guide,
    l: Layout,
    item: HomeItem,
    [width, height]: [f32; 2],
    inset: f32,
) -> Option<El> {
    let width = width - 2. * inset;
    let HomeItem::Event(index) = item else {
        return None;
    };
    let event = &s.home.state.events()[index];
    let gone = (s.now.to_utc() - event.starts_at).as_seconds_f32();
    let whole = (event.ends_at - event.starts_at).as_seconds_f32();
    s.home.state.is_live(event).then(|| {
        let thick = if height < 100. { 5. } else { 8. };
        let bar = |width: f32| el().absolute(0., 0.).size(l.px(width), l.px(thick));
        l.rect(inset, height - thick - inset, width, thick)
            .key("progress")
            .fill(Color::BLACK.alpha(0.45))
            .child(bar(width * (gone / whole).clamp(0., 1.)).fill(Color::srgb(TALLY)))
    })
}

/// "● Live  Serie A  40 min in"
pub(super) fn status_line(s: &Guide, l: Layout, item: HomeItem) -> El {
    let home = &s.home.state;
    let size = if (1400.0..1600.).contains(&l.width) {
        24.
    } else {
        28.
    };
    let strong = |text: &str| l.text(text, SAIRA, size, 34., 650.).truncate().shrink();
    let note = |text: String| {
        l.text(text, SAIRA, size, 34., 500.)
            .color(Color::srgba(SECONDARY))
            .truncate()
            .shrink()
    };
    let line = row().center_y().h(l.px(36.)).gap(l.px(16.));
    let on = on(s, item);
    let line = match &on {
        Some(on) if !on.plays => line.child(
            badge(l)
                .child(dot(l, on.colour))
                .child(badge_text(l, on.word.into())),
        ),
        Some(on) => line.child(dot(l, on.colour)).child(strong(on.word)),
        None => line,
    };
    let playing = on.is_some_and(|on| on.plays);
    let feedback = playing.then(|| s.playback.feedback()).flatten();
    if let Some(feedback) = feedback {
        return line.child(note(feedback.into_owned()));
    }
    match item {
        HomeItem::Event(index) => {
            let event = &home.events()[index];
            let now = s.now.to_utc();
            let mut when = when(s, event);
            if now < event.starts_at && event.occasion().is_none() {
                let minutes = minutes_left(event.starts_at, now);
                when = format!("{when} · in {}", short_duration(minutes));
            }
            // Let the occasion yield space before the time.
            line.children(event.occasion().map(strong)).child(
                l.text(when, SAIRA, size, 34., 500.)
                    .color(Color::srgba(SECONDARY)),
            )
        }
        HomeItem::Channel(index) => {
            let channel = &home.channels()[index];
            line.child(strong(channel_title(&channel.channel)))
                .children(left(s, channel).map(note))
        }
        HomeItem::Playing => line.child(note(names(s, item).1)),
    }
}

/// Two sides on a line each, in the size that fits the longer one.
fn big_name(s: &Guide, l: Layout, item: HomeItem, width: f32, room: f32) -> El {
    let sides = match item {
        HomeItem::Event(index) => s.home.state.events()[index].sides.as_ref(),
        _ => None,
    };
    let Some(sides) = sides else {
        return title(l, &names(s, item).0, width, room, 2);
    };
    let longest = sides.iter().max_by_key(|side| side.name.chars().count());
    let widest = title_size(longest.map_or("", |side| &side.name), width);
    let size = widest.min(room / 2. / 0.94).clamp(40., 120.);
    let lines = sides.iter();
    let lines = lines.map(|side| title_line(l, &side.name, size).truncate());
    col().w(l.px(width)).children(lines)
}

/// What is shown over the picture: one line of cards, and more about the one with the focus.
fn over(s: &Guide) -> El {
    let l = s.layout;
    let g = canvas(l);
    let home = &s.home.state;
    let ink = Color::srgb(INK);
    let cards = g.height - 302.;
    let words = cards - 218.;
    // A sideways phone has no room for them. The cards say most of it.
    let described = home.selected().filter(|_| words >= HEAD);
    let dark = if described.is_some() {
        words
    } else {
        cards - 64.
    };
    let gutter = gutter(g);
    // The words must be readable over snow and ice, however low the window is.
    // In a low one no part of the picture is left between them and the tabs.
    let (alpha, [from, to]) = if dark > 280. {
        (0., [150., dark - 130.])
    } else {
        (0.6, [dark + 20.; 2])
    };
    let shade_at = |y: f32, alpha| ((y / g.height).clamp(0., 1.), ink.alpha(alpha));
    let shade = l
        .rect(0., 0., l.width, l.height)
        .linear_gradient(
            std::f32::consts::PI,
            [
                shade_at(0., 0.7),
                shade_at(from, alpha),
                shade_at(to, alpha),
                shade_at(dark + 20., 0.6),
                shade_at(cards, 0.86),
                shade_at(g.height, 1.),
            ],
        )
        .on_backdrop_press(|s: &mut Guide| {
            s.toggle_fullscreen();
        });
    let described = described.map(|item| {
        noted(
            g.rect(gutter, words, g.width - 2. * gutter, 124.)
                .key("home-large"),
            HomeSpot::Large,
        )
        .child(
            col()
                .w_full()
                .gap(g.px(10.))
                .child(status_line(s, g, item))
                .child(title_line(g, &names(s, item).0, 66.).w_full().truncate()),
        )
    });
    let mut last = None;
    let line = home.cells().iter().map(|cell| {
        let section = home.find(cell.item).map(|_| home.section(cell.item));
        let name = section.map_or("Playing", |section| heading(s, section));
        let head = (last.replace(section) != Some(section)).then_some(name);
        let (name, below) = names(s, cell.item);
        col()
            .w(g.px(CARD[0]))
            .child(
                el().h(g.px(44.))
                    .children(head.map(|head| g.text(head, SAIRA, 27., 34., 650.))),
            )
            .child(
                pressed(s, cell.item).w_full().child(
                    col()
                        .w_full()
                        .child(tile_art(s, g, cell.item, CARD, Size::Overlay))
                        .child(
                            g.text(name, SAIRA_TITLE, 28., 34., 700.)
                                .mt(g.px(10.))
                                .w_full()
                                .truncate(),
                        )
                        .child(
                            g.text(below, SAIRA, 23., 28., 500.)
                                .w_full()
                                .truncate()
                                .color(Color::srgba(DIM)),
                        ),
                ),
            )
    });
    let page = el()
        .w_full()
        .h_full()
        .child(toolbar(s, g))
        .children(described)
        .child(
            g.rect(0., cards - 44., g.width, 302.).child(
                strip(g)
                    .key("home-line")
                    .child(row().gap(g.px(18.)).px(g.px(gutter)).children(line)),
            ),
        );
    shade.child(g.place(page))
}

/// What is left of the picture in the large card: the match, its Channels and its teams.
fn beside_picture(s: &Guide, l: Layout, item: HomeItem, [w, h]: [f32; 2]) -> El {
    const LINE: f32 = 46.;
    let home = &s.home.state;
    let [width, ..] = picture([0., 0., w, h]);
    let inner = width - 36.;
    let dim = Color::srgba(DIM);
    let line = |text: &str, size: f32| title_line(l, text, size).w_full().truncate();
    let event = match item {
        HomeItem::Event(index) => Some(index),
        _ => None,
    };
    let sides = event.and_then(|event| sport_art::matchup(&home.events()[event]));
    let head =
        match sides {
            Some(sides) => {
                let crests = sides
                    .iter()
                    .map(|side| crest(s, l, side, 48.).unwrap_or_else(|| initials(l, side, 48.)));
                col()
                    .child(row().gap(l.px(14.)).pb(l.px(12.)).children(crests))
                    .children(sides.iter().map(|side| {
                        line(&side.name, title_size(&side.name, inner).clamp(24., 30.))
                    }))
            }
            None => {
                let name = names(s, item).0;
                let longest = name.split(' ').max_by_key(|word| word.chars().count());
                let size = title_size(longest.unwrap_or_default(), inner).clamp(24., 30.);
                title_line(l, &name, size).w_full().max_lines(3)
            }
        };
    // What else it does is on the picture, or on the art before there is one.
    let on = on(s, item).filter(|_| s.playback.stage() == Stage::Paused);
    let said = match (&on, item) {
        (Some(on), _) => on.word.to_owned(),
        (None, HomeItem::Event(index)) => when(s, &home.events()[index]),
        (None, _) => names(s, item).1,
    };
    let said = row()
        .center_y()
        .gap(l.px(9.))
        .children(on.map(|on| dot(l, on.colour).key("dot")))
        .child(
            l.text(said, SAIRA, 22., 28., 500.)
                .key("said")
                .color(dim)
                .truncate()
                .shrink(),
        );
    let focus = match shown_focus(s) {
        Some(HomeFocus::Choice(index)) if home.opened().is_none() => Some(index),
        _ => None,
    };
    let actions = event.map(|event| home.choices(event)).unwrap_or_default();
    let watch = |action: &HomeAction| matches!(action, HomeAction::Watch { .. });
    let ways = actions.iter().filter(|action| watch(action)).count();
    let mut lines = col().w_full();
    for (index, action) in actions.into_iter().enumerate() {
        if index == ways && ways > 0 {
            let line = el().w_full().h(l.px(1.)).fill(Color::srgb(TEXT).alpha(0.2));
            lines = lines.child(el().w_full().px(l.px(18.)).py(l.px(8.)).child(line));
        }
        let focused = focus == Some(index);
        let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
        let choice = row()
            .key(format!("home-choice-{index}"))
            .role("button")
            .w_full()
            .h(l.px(LINE))
            .px(l.px(10.))
            .gap(l.px(10.))
            .center_y()
            .radius(l.px(10.))
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.press_home(HomeFocus::Choice(index), tx);
            });
        let choice = if focused {
            choice.fill(Color::srgb(ACCENT))
        } else {
            choice.control_hover()
        };
        let label = |text: &str| {
            l.text(text, SAIRA, 23., 30., 600.)
                .color(ink)
                .min_w(0.)
                .shrink()
                .truncate()
        };
        let mark = |mark: Option<El>| el().size(l.px(20.), l.px(20.)).center().children(mark);
        lines = lines.child(match action {
            HomeAction::Watch {
                label: name,
                uhd,
                playing,
                ..
            } => {
                let colour = Color::srgb(if focused { ON_ACCENT } else { TALLY });
                choice
                    .child(mark(playing.then(|| dot(l, colour))))
                    .child(label(&name))
                    .children(uhd.then(|| {
                        l.text("4K", SAIRA, 17., 22., 700.)
                            .px(l.px(6.))
                            .radius(l.px(5.))
                            .fill(ink.alpha(0.18))
                            .color(ink)
                    }))
            }
            HomeAction::Follow { team, followed } => {
                let (star, tint) = match followed {
                    true if focused => (&icons::STAR_FILLED, ink),
                    true => (&icons::STAR_FILLED, Color::srgb(STAR)),
                    false => (&icons::STAR, ink),
                };
                choice
                    .child(mark(Some(l.icon(star, 20., tint))))
                    .child(label(team.name()))
            }
        });
    }
    let strip = el()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_margin(l.px(LINE / 2.));
    let lines = choice_strip(BESIDE, strip, focus, lines);
    col()
        .key("words-beside")
        .transition_motion(WORDS[0], WORDS[1])
        .instant_changes()
        .absolute(0., 0.)
        .w(l.px(width))
        .h_full()
        .pt(l.px(18.))
        .pb(l.px(12.))
        .gap(l.px(10.))
        .child(
            col()
                .w_full()
                .px(l.px(18.))
                .gap(l.px(6.))
                .child(head)
                .child(said),
        )
        .child(el().w_full().grow(1.).min_h(0.).px(l.px(8.)).child(lines))
}

fn match_time(s: &Guide, event: &SportsEvent) -> String {
    // The sheet can stay open through kickoff.
    if s.now.to_utc() >= event.starts_at {
        return format!("Live · {}", when(s, event));
    }
    let today = event.starts_at.with_timezone(&Local).date_naive() == s.now.date_naive();
    let day = if today { "Today " } else { "" };
    let minutes = minutes_left(event.starts_at, s.now.to_utc());
    format!("{day}{} · in {}", start(s, event), short_duration(minutes))
}

/// The choices for a match that has not started.
fn choices_sheet(s: &Guide, event: usize) -> El {
    let l = s.layout;
    let ink = Color::srgb(INK);
    let g = l.region(l.m.safe);
    let gutter = gutter(g);
    let item = HomeItem::Event(event);
    let focus = match shown_focus(s) {
        Some(HomeFocus::Choice(index)) => Some(index),
        _ => None,
    };
    let press = |s: &mut Guide, index, tx: &mut Tx| s.press_home(HomeFocus::Choice(index), tx);
    let opens = s.home.state.opens(&s.home.state.events()[event]);
    let actions = s.home.state.choices(event);
    let some = actions
        .iter()
        .any(|action| matches!(action, HomeAction::Watch { .. }));
    let opens = opens.map(|time| {
        let what = if some {
            "More channels"
        } else {
            "Channels open"
        };
        let text = format!("{what} at {}", clock_time(time));
        g.text(text, SAIRA, 24., 30., 500.)
            .key("home-opens")
            .color(Color::srgba(DIM))
    });
    let name = &names(s, item).0;
    let compact = g.width < 800. || g.height < 550.;
    let sheet_width = if compact {
        g.width
    } else {
        // Estimate the space for each verb, name and pill. The strip scrolls at the limit.
        let widths = actions.iter().map(|action| {
            let name = match action {
                HomeAction::Watch { label, .. } => label.as_str(),
                HomeAction::Follow { team, .. } => team.name(),
            };
            (180. + 14. * name.chars().count() as f32).min(540.)
        });
        let room = (2. * gutter + widths.sum::<f32>()).clamp(684., 1620.);
        (g.width - 2. * gutter).min(room)
    };
    let width = sheet_width - 2. * gutter - if compact { 0. } else { 248. };
    let size = title_size(name, width).clamp(36., 62.);
    let thumb =
        (!compact).then(|| art(s, g, item, [224., 126.], Size::Card).clip_rounded(g.px(RADIUS)));
    let event_info = &s.home.state.events()[event];
    let detail = event_info
        .occasion()
        .or_else(|| event_info.sport.map(|sport| sport.name()));
    let context = detail.map(|name| {
        g.text(name, SAIRA, 24., 30., 650.)
            .color(Color::srgb(ACCENT))
            .w_full()
            .truncate()
    });
    let back = (!compact).then(|| {
        let key = if s.form == FormFactor::Television {
            "Back"
        } else {
            "Esc"
        };
        row()
            .key("home-close-choices")
            .role("button")
            .label("Back")
            .center_y()
            .gap(g.px(8.))
            .px(g.px(18.))
            .py(g.px(8.))
            .radius(g.px(24.))
            .control_hover()
            .pressable()
            .on_press(|s: &mut Guide, _: &mut Tx| {
                s.home.state.close();
            })
            .child(g.icon(&icons::CHEVRON_LEFT, 24., Color::srgb(TEXT)))
            .child(g.text(key, SAIRA, 23., 30., 600.).color(Color::srgb(TEXT)))
    });
    let [first, second] = event_colours(event_info);
    let sheet = col()
        .on_backdrop_press(|_: &mut Guide| {})
        .w(g.px(sheet_width))
        .radius(g.px(if compact { 0. } else { RADIUS }))
        .border(
            g.px(if compact { 0. } else { 2. }),
            Color::srgba(HOVER_EDGE),
        )
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0., blend(first, 0.78)), (1., blend(second, 0.78))],
        )
        .pt(g.px(if compact { 20. } else { 36. }))
        .pb(g.px(20.))
        .gap(g.px(14.))
        .child(
            row()
                .w_full()
                .center_y()
                .px(g.px(gutter))
                .gap(g.px(GAP))
                .children(thumb)
                .child(
                    col()
                        .w(g.px(width))
                        .gap(g.px(8.))
                        .children(context)
                        .child(title_line(g, name, size).max_lines(2).w_full())
                        .child(
                            g.text(match_time(s, event_info), SAIRA, 28., 34., 500.)
                                .color(Color::srgba(SECONDARY))
                                .w_full()
                                .wrap(),
                        )
                        .children(opens),
                ),
        )
        .child(
            choice_strip(
                SHEET,
                strip(g),
                focus,
                choices(s, g, event, focus, press)
                    .px(g.px(gutter))
                    .min_w(g.px(sheet_width))
                    .justify_center(),
            )
            .mt(g.px(16.)),
        )
        .children(back.map(|back| row().w_full().justify_center().child(back)));
    l.rect(0., 0., l.width, l.height)
        .linear_gradient(
            std::f32::consts::PI,
            [(0., ink.alpha(0.92)), (1., ink.alpha(0.96))],
        )
        .on_backdrop_press(|s: &mut Guide| {
            s.home.state.close();
        })
        .child(g.place({
            let panel = col().w_full().h_full();
            let panel = if compact {
                panel.justify_end()
            } else {
                panel.justify_center()
            };
            panel.child(row().w_full().justify_center().child(sheet))
        }))
}

/// The Channels for a match, then its teams with a star for those that are followed.
pub(super) fn choices(
    s: &Guide,
    l: Layout,
    event: usize,
    focus: Option<usize>,
    press: impl Fn(&mut Guide, usize, &mut Tx) + Copy + 'static,
) -> El {
    let home = &s.home.state;
    // The sheet adds an action verb. Leave room for it without losing channel numbers.
    let sheet = home.opened() == Some(event);
    let label_width = if sheet {
        // Allow for padding and the star or 4K badge on a narrow phone.
        (l.width - 2. * gutter(l) - 112.).clamp(0., 420.)
    } else {
        300.
    };
    let actions = home.choices(event);
    let channels = |action: &HomeAction| matches!(action, HomeAction::Watch { .. });
    let ways = actions.iter().filter(|action| channels(action)).count();
    let mut line = row().center_y().gap(l.px(12.));
    for (index, action) in actions.into_iter().enumerate() {
        if !sheet && index == ways && ways > 0 {
            let line_between = el().size(l.px(2.), l.px(36.)).mx(l.px(6.));
            line = line.child(line_between.fill(Color::srgb(TEXT).alpha(0.22)));
        }
        let focused = focus == Some(index);
        let playing = matches!(&action, HomeAction::Watch { playing: true, .. });
        let ink = Color::srgb(if focused || playing { ON_ACCENT } else { TEXT });
        let chip = action_chip(l)
            .key(format!("home-choice-{index}"))
            .on_press(move |s: &mut Guide, tx: &mut Tx| press(s, index, tx));
        let chip = if focused {
            chip.fill(Color::srgb(ACCENT))
        } else if playing {
            chip.fill(Color::srgb(TEXT))
        } else {
            chip.fill(Color::srgb(TEXT).alpha(0.16)).control_hover()
        };
        let label = |text: &str| {
            l.text(text, SAIRA, 26., 32., 600.)
                .max_w(l.px(label_width))
                .truncate()
                .color(ink)
        };
        line = line.child(match action {
            HomeAction::Watch {
                label: name, uhd, ..
            } => {
                let name = if sheet {
                    format!("Watch on {name}")
                } else {
                    name
                };
                chip.child(label(&name)).children(uhd.then(|| {
                    l.text("4K", SAIRA, 19., 24., 700.)
                        .px(l.px(8.))
                        .radius(l.px(5.))
                        .fill(ink.alpha(0.18))
                        .color(ink)
                }))
            }
            HomeAction::Follow { team, followed } => {
                let (star, tint) = match followed {
                    true if focused => (&icons::STAR_FILLED, ink),
                    true => (&icons::STAR_FILLED, Color::srgb(STAR)),
                    false => (&icons::STAR, ink),
                };
                let name = if sheet {
                    let action = if followed { "Unfollow" } else { "Follow" };
                    format!("{action} {}", team.name())
                } else {
                    team.name().to_owned()
                };
                chip.child(l.icon(star, 24., tint)).child(label(&name))
            }
        });
    }
    line
}

/// A row that scrolls sideways from edge to edge.
fn strip(l: Layout) -> El {
    el().w_full().scroll_x().scroll_margin(l.px(gutter(l)))
}

/// The [`choices`] in a row that scrolls. The one with the focus stays in view when there
/// is less room. The surface reveals it when the choices change.
pub(super) fn choice_strip(name: &'static str, strip: El, focus: Option<usize>, choices: El) -> El {
    let strip = strip.key(name).child(choices);
    match focus {
        Some(index) => {
            strip.on_layout_tx(move |_: &mut Guide, _, tx| reveal_choice(name, index, tx))
        }
        None => strip,
    }
}

const SLANT: f32 = 112. / 180. * std::f32::consts::PI;

/// Where [`split`] has to meet to pass through a point.
fn seam([width, height]: [f32; 2], [x, y]: [f32; 2]) -> f32 {
    let (across, down) = (SLANT.sin(), -SLANT.cos());
    0.5 + ((x - width / 2.) * across + (y - height / 2.) * down) / (width * across + height * down)
}

/// Two colours that meet at a slant, like two shirts.
fn split(art: El, [left, right]: [Color; 2], seam: f32) -> El {
    art.linear_gradient(
        SLANT,
        [
            (0., left),
            (seam - 0.001, left),
            (seam + 0.001, right),
            (1., right),
        ],
    )
}

/// The largest size that fits the text in this width.
pub(super) fn title_size(text: &str, width: f32) -> f32 {
    width / text.chars().count().max(1) as f32 / 0.46
}

pub(super) fn title_line(l: Layout, text: &str, size: f32) -> El {
    l.text(text, SAIRA_PREVIEW, size, size * 0.94, 700.)
}

fn title(l: Layout, text: &str, width: f32, height: f32, lines: usize) -> El {
    let half: String = text
        .chars()
        .take(text.chars().count().div_ceil(2) + 4)
        .collect();
    let line = height / lines as f32 / 0.94;
    let size = title_size(&half, width).min(line).clamp(44., 92.);
    title_line(l, text, size).w(l.px(width)).max_lines(lines)
}

/// "21:00" today and "01:05" tonight, but "Tomorrow 12:00".
fn start(s: &Guide, event: &SportsEvent) -> String {
    let time = clock_time(event.starts_at);
    let start = event.starts_at.with_timezone(&Local).fixed_offset();
    match timeline_day_label(start, s.now) {
        "Today" => time,
        _ if start - s.now < TimeDelta::hours(6) => time,
        day => format!("{day} {time}"),
    }
}

/// How long the Programme on a Channel has left.
fn left(s: &Guide, channel: &HomeChannel) -> Option<String> {
    let programme = channel.programme.as_ref()?;
    let minutes = minutes_left(programme.ends_at(), s.now.to_utc());
    Some(format!("{} left", short_duration(minutes)))
}

pub(crate) fn event_name(event: &SportsEvent) -> String {
    match &event.sides {
        Some([a, b]) => format!("{} – {}", a.name, b.name),
        None => event.title.clone(),
    }
}

fn channel_colour(s: &Guide, channel: &HomeChannel) -> Color {
    let icon = channel.channel.icon().and_then(|icon| s.icons.get(icon));
    match icon.and_then(|icon| icon.tint) {
        Some(hue) => backdrop::hsl(hue, 0.45, 0.28),
        None => Color::srgb(PLATE),
    }
}

fn blend(colour: Color, ink: f32) -> Color {
    layout::blend_over(Color::srgb(INK).alpha(ink), colour)
}

/// One colour for each side, dark enough for white text and far enough apart.
fn event_colours(event: &SportsEvent) -> [Color; 2] {
    let Some([home, away]) = &event.sides else {
        let hue = hash(&event.title);
        return [Lch(0.36, 0.07, hue), Lch(0.28, 0.06, hue)].map(Lch::colour);
    };
    let first = shirts(home)[0];
    let [mut second, other] = shirts(away);
    if first.is_near(second) {
        second = other;
    }
    if first.is_near(second) {
        second.0 = if first.0 > 0.4 { 0.3 } else { first.0 + 0.16 };
    }
    [first, second].map(Lch::colour)
}

/// The colours of a side, the one that suits its crest best first.
fn shirts(side: &SportsSide) -> [Lch; 2] {
    let Some(team) = side.team else {
        let hue = hash(&side.name);
        return [Lch(0.38, 0.07, hue); 2];
    };
    let mut shirts = team.colours().map(Lch::of);
    shirts.sort_by_key(|shirt| match shirt {
        // Use the coloured shirt over white or black, with darker amber behind gold crests.
        Lch(_, chroma, _) if *chroma < 0.06 => 2,
        shirt if shirt.is_yellow() => 1,
        _ => 0,
    });
    shirts.map(Lch::shade)
}

fn hash(text: &str) -> f32 {
    let sum = text.bytes().fold(7_u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });
    // From green to red, past the hues that turn to mud when they are dark.
    150. + (sum % 220) as f32
}

/// Oklch: lightness, chroma and hue in degrees.
#[derive(Clone, Copy)]
struct Lch(f32, f32, f32);

impl Lch {
    fn of(rgb: u32) -> Self {
        let [r, g, b] = [16, 8, 0].map(|shift| {
            let c = (rgb >> shift & 0xff) as f32 / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let x = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let y = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        Self(
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            x.hypot(y),
            y.atan2(x).to_degrees().rem_euclid(360.),
        )
    }

    fn colour(self) -> Color {
        let Self(lightness, chroma, hue) = self;
        let (y, x) = hue.to_radians().sin_cos();
        let (a, b) = (chroma * x, chroma * y);
        let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        let [r, g, b] = [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
        .map(|c| {
            let c = c.clamp(0., 1.);
            let c = if c <= 0.003_130_8 {
                12.92 * c
            } else {
                1.055 * c.powf(1. / 2.4) - 0.055
            };
            (c * 255.).round() as u8
        });
        Color::srgb_u8(r, g, b)
    }

    fn is_yellow(self) -> bool {
        self.1 >= 0.04 && (55. ..115.).contains(&self.2)
    }

    /// Dark yellow looks like mud, so the warm hues stay lighter than the others.
    fn shade(self) -> Self {
        let Self(lightness, chroma, hue) = self;
        if chroma < 0.04 {
            // White and black kits turn to slate. Their own hue looks like dirt.
            return Self(lightness.clamp(0.3, 0.42), 0.03, 285.);
        }
        if self.is_yellow() {
            // Amber. A greener yellow turns to olive.
            return Self(lightness.clamp(0.43, 0.50), chroma.min(0.13), hue.min(72.));
        }
        Self(lightness.clamp(0.3, 0.45), chroma.min(0.17), hue)
    }

    fn is_near(self, other: Self) -> bool {
        let turn = (self.2 - other.2).abs();
        let grey = self.1.min(other.1) < 0.04;
        let same_hue = turn.min(360. - turn) < 30.;
        (self.0 - other.0).abs() < 0.1
            && if grey {
                self.1.max(other.1) < 0.06
            } else {
                same_hue
            }
    }
}
