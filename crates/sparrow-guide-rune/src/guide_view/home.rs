//! Home: the selected match drawn large, above rows with everything else to watch.

use super::{
    band::duration,
    layout::{BAND_TOP, GUTTER, POCKET_GUTTER, TOOLBAR_HEIGHT},
    playback::{PLAY, TALLY},
    *,
};
use crate::guide_surface::home_visit::HomeSpot;
use chrono::TimeDelta;
use rune::{Color, ScrollSpec, SurfaceFit, Tx, col, el, row};
use sparrow_core::{ChannelIcon, SportsEvent, SportsSide};
use sparrow_guide_session::{FormFactor, playback::channel_title};
use sparrow_tv_guide::{
    home::{Home, HomeAction, HomeChannel, HomeFocus, HomeItem, HomeRow, HomeTab},
    time::{minutes_left, timeline_day_label},
};

const CARD: [f32; 2] = [308., 154.];
const CARD_GAP: f32 = 16.;
const CARD_RADIUS: f32 = 12.;
const HEADING: f32 = 32.;
const CHIP_HEIGHT: f32 = 56.;
/// The cards of one row that a television shows at once, and one more.
const VISIBLE_CARDS: usize = 7;
const STAR: u32 = 0xffd76a;
/// A card has room for a name of this many words in the place of a crest.
const NAME_LINES: usize = 3;

pub(crate) fn card_key(row: HomeRow, index: usize) -> String {
    format!("home-{row:?}-{index}")
}

/// The heading of a row with its cards.
pub(crate) fn row_key(row: HomeRow) -> String {
    format!("home-row-{row:?}")
}

/// The page, drawn larger in windows wider than a television's canvas.
fn canvas(l: Layout) -> Layout {
    let mut page = l.region(l.m.safe);
    let scale = (page.width / 2100.).max(1.);
    let geometry = &mut page.geometry;
    geometry.unit *= scale;
    geometry.origin = geometry.origin.map(|length| length / scale);
    geometry.width /= scale;
    geometry.height /= scale;
    page
}

/// It leaves room for two whole rows on a television.
fn hero_height(l: Layout) -> f32 {
    (l.height * 0.54).clamp(400., 520.)
}

/// Where the picture plays while Home is open. Phones keep it above the page.
pub(crate) fn dock(l: Layout) -> Option<[f32; 4]> {
    if l.compact_pocket() {
        return None;
    }
    let page = canvas(l);
    let top = BAND_TOP + TOOLBAR_HEIGHT + 25.;
    let height = (hero_height(page) - top - 80. - 44.).min(330.);
    let width = height * 16. / 9.;
    let [x, y] = page.origin;
    let dock = [x + page.width - GUTTER - width, y + top, width, height];
    Some(dock.map(|length| length * page.unit / l.unit))
}

/// The images Home shows, the large ones first.
pub(crate) fn icons(home: &Home, form: FormFactor) -> Vec<&str> {
    let cards = home.rows().flat_map(|row| {
        let first = match form {
            FormFactor::Television => home.resting(row).saturating_sub(1),
            _ => 0,
        };
        let count = match form {
            FormFactor::Television => VISIBLE_CARDS + 1,
            _ => home.len(row),
        };
        (first..first + count).filter_map(move |index| home.item(row, index))
    });
    home.selected()
        .into_iter()
        .chain(cards)
        .flat_map(|item| match item {
            HomeItem::Event(index) => {
                let sides = home.events()[index].sides.iter().flatten();
                sides.filter_map(|side| side.team?.crest()).collect()
            }
            HomeItem::Channel(index) => {
                let icon = home.channels()[index].channel.icon();
                icon.map(ChannelIcon::as_str)
                    .into_iter()
                    .collect::<Vec<_>>()
            }
        })
        .collect()
}

pub(super) fn render(s: &Guide) -> El {
    let l = s.layout;
    let docked = s.playback.shown().is_some();
    let background = l
        .rect(0., 0., l.width, l.height)
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {});
    let page = if l.compact_pocket() {
        let g = l.region(if docked { l.m.guide } else { l.m.safe });
        g.place(
            col()
                .key("home-page")
                .w_full()
                .h_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(tall_hero(s, g, docked))
                .children(rows(s, g))
                .child(el().h(g.px(BAND_TOP))),
        )
    } else {
        let g = canvas(l);
        let top = hero_height(g);
        g.place(
            el().w_full().h_full().child(wide_hero(s, g, docked)).child(
                g.rect(0., top, g.width, g.height - top).child(
                    col()
                        .key("home-rows")
                        .w_full()
                        .h_full()
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .scroll_edge_fade(g.px(24.))
                        .children(rows(s, g)),
                ),
            ),
        )
    };
    background.child(page)
}

/// The private log hears when this is in view. `on_visible` is silent when it goes away.
fn noted(el: El, spot: HomeSpot) -> El {
    el.on_visible(move |s: &mut Guide, visible, tx| s.home_spot(spot, visible, tx))
        .on_unmount(move |s: &mut Guide, tx| s.home_spot(spot, false, tx))
}

fn gutter(l: Layout) -> f32 {
    if l.compact_pocket() {
        POCKET_GUTTER
    } else {
        GUTTER
    }
}

/// The focus to draw. The docked picture can have it instead.
fn shown_focus(s: &Guide) -> Option<HomeFocus> {
    (s.layout.focus_visible && !s.playback.dock_focus).then(|| s.home.state.focus())
}

fn tabs(s: &Guide, l: Layout) -> El {
    let compact = l.compact_pocket();
    let mut bar = el()
        .w_full()
        .h(l.px(TOOLBAR_HEIGHT))
        .key("home-tabs")
        .center_y()
        .gap(l.px(if compact { 2. } else { 8. }));
    for tab in HomeTab::ALL {
        let active = shown_focus(s) == Some(HomeFocus::Tab(tab));
        let ink = Color::srgb(if active { ON_ACCENT } else { TEXT });
        let mut button = el()
            .key(format!("home-tab-{tab:?}"))
            .h(l.px(48.))
            .px(l.px(if compact { 16. } else { 22. }))
            .gap(l.px(9.))
            .radius(l.px(24.))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_home(HomeFocus::Tab(tab), tx));
        button = if active {
            button.fill(Color::srgb(ACCENT))
        } else if tab == HomeTab::Home {
            button.fill(Color::srgb(TEXT).alpha(0.16))
        } else {
            button.control_hover()
        };
        if tab == HomeTab::Sources {
            bar = bar.child(el().grow(1.));
            if s.update.shows_indicator() {
                let dot = Color::srgb(if active { ON_ACCENT } else { ACCENT });
                button = button.child(el().size(l.px(9.), l.px(9.)).radius(l.px(4.5)).fill(dot));
            }
        }
        bar = bar.child(button.child(l.text(format!("{tab:?}"), SAIRA, 20., 28., 600.).color(ink)));
    }
    if l.width > 600. {
        bar = bar.child(el().pl(l.px(14.)).child(minute::clock(s, l)));
    }
    bar
}

fn wide_hero(s: &Guide, l: Layout, docked: bool) -> El {
    let height = hero_height(l);
    let hero = l.rect(0., 0., l.width, height + 60.);
    let top = BAND_TOP + TOOLBAR_HEIGHT + 22.;
    let art = (height - 280.).clamp(190., 300.);
    let room = match dock(s.layout).filter(|_| docked) {
        Some([x, ..]) => x * s.layout.unit / l.unit - l.origin[0] - GUTTER - 40.,
        None => l.width - 2. * GUTTER - 3. * art,
    };
    let roomy = height > 500.;
    let lines = height - top - 30. - 24. - 82. - if roomy { 84. } else { 0. };
    let words = col()
        .absolute(l.px(GUTTER), l.px(top))
        .w(l.px(room))
        .gap(l.px(12.))
        .children(words(s, l, room, lines, roomy));
    // Each crest lies on the colour of its own side.
    let wide = 2.6 * art;
    let left = l.width - GUTTER - 40. - wide;
    let middle = [left + wide / 2., top + 6. + art / 2.];
    let mut hero = hero.child(backdrop(s, l, seam([l.width, height + 60.], middle)));
    if !docked {
        hero = hero.children(crests(s, l, art).map(|crests| {
            crests
                .absolute(l.px(left), l.px(top + 6.))
                .size(l.px(wide), l.px(art))
        }));
    }
    noted(hero.key("home-hero"), HomeSpot::Large)
        .child(
            l.rect(GUTTER, BAND_TOP, l.width - 2. * GUTTER, TOOLBAR_HEIGHT)
                .child(tabs(s, l)),
        )
        .child(words)
        .child(
            l.rect(GUTTER, height - 82., l.width - 2. * GUTTER, CHIP_HEIGHT)
                .gap(l.px(20.))
                .children(actions(s, l)),
        )
}

fn tall_hero(s: &Guide, l: Layout, docked: bool) -> El {
    let width = l.width - 2. * POCKET_GUTTER;
    let mut above = col()
        .w_full()
        .px(l.px(POCKET_GUTTER))
        .pb(l.px(6.))
        .gap(l.px(14.))
        .child(tabs(s, l));
    if !docked {
        let art = (width * 0.27).min(170.);
        above = above
            .children(crests(s, l, art).map(|crests| crests.w_full().h(l.px(art)).my(l.px(10.))));
    }
    noted(col().key("home-hero"), HomeSpot::Large)
        .w_full()
        .pt(l.px(12.))
        .pb(l.px(26.))
        .gap(l.px(14.))
        .child(backdrop(s, l, 0.5))
        .child(above.children(words(s, l, width, 150., true)))
        .children(actions(s, l).into_iter().map(|actions| strip(l, actions)))
}

/// A row that scrolls sideways from edge to edge.
fn strip(l: Layout, items: El) -> El {
    let gutter = l.px(gutter(l));
    let strip = el().w_full().scroll_x().scroll_margin(gutter);
    strip.child(items.px(gutter))
}

/// The colours of the selected item, fading into the page below.
fn backdrop(s: &Guide, l: Layout, seam: f32) -> El {
    let colours = match s.home.state.selected() {
        Some(HomeItem::Event(index)) => event_colours(&s.home.state.events()[index]),
        Some(HomeItem::Channel(index)) => [channel_colour(s, &s.home.state.channels()[index]); 2],
        None => [Color::srgb(CELL); 2],
    };
    let ink = Color::srgb(INK);
    let fill = || el().absolute(0., 0.).w_full().h_full();
    fill()
        .child(split(fill(), colours, seam))
        .child(fill().linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0., ink.alpha(0.6)),
                (0.6, ink.alpha(0.1)),
                (1., ink.alpha(0.)),
            ],
        ))
        .child(fill().linear_gradient(
            std::f32::consts::PI,
            [
                (0., ink.alpha(0.25)),
                (0.2, ink.alpha(0.)),
                (0.55, ink.alpha(0.05)),
                (if l.compact_pocket() { 1. } else { 0.92 }, ink),
                (1., ink),
            ],
        ))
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

fn crests(s: &Guide, l: Layout, size: f32) -> Option<El> {
    let pair = row().center_y().justify_around();
    match s.home.state.selected()? {
        HomeItem::Event(index) => {
            let sides = s.home.state.events()[index].sides.as_ref()?;
            let art = sides.each_ref().map(|side| crest(s, l, side, size));
            art.iter().any(Option::is_some).then(|| {
                pair.children(art.into_iter().map(|crest| {
                    let none = || el().size(l.px(size), l.px(size));
                    crest.unwrap_or_else(none).drop_shadow(
                        0.,
                        l.px(size / 30.),
                        l.px(size / 14.),
                        Color::BLACK.alpha(0.45),
                    )
                }))
            })
        }
        HomeItem::Channel(index) => {
            let icon = s.home.state.channels()[index].channel.icon()?;
            let image = s.icons.get(icon)?;
            Some(
                pair.child(
                    el().size(l.px(size * 1.5), l.px(size))
                        .pixels_fit(&image.pixels, SurfaceFit::Fit),
                ),
            )
        }
    }
}

/// The crest of a team that has one. It is empty until the image is there.
fn crest(s: &Guide, l: Layout, side: &SportsSide, size: f32) -> Option<El> {
    let image = s.icons.at(side.team?.crest()?);
    let art = el().size(l.px(size), l.px(size));
    Some(match image {
        Some(image) => art.pixels_fit(&image.pixels, SurfaceFit::Fit),
        None => art,
    })
}

/// A name in the place of a crest, one word on each line.
fn nameplate(l: Layout, name: &str) -> El {
    const WIDTH: f32 = 128.;
    let words: Vec<_> = name.split(' ').take(NAME_LINES).collect();
    let longest = words.iter().max_by_key(|word| word.chars().count());
    let size = title_size(longest.copied().unwrap_or_default(), WIDTH).min(32.);
    col()
        .w(l.px(WIDTH))
        .items_center()
        .children(words.into_iter().map(|word| title_line(l, word, size)))
}

/// What the selected item is: when, what, and more about it.
fn words(s: &Guide, l: Layout, width: f32, lines: f32, described: bool) -> Vec<El> {
    let home = &s.home.state;
    let dim = Color::srgba(DIM);
    let note = |text: String| l.text(text, SAIRA, 25., 30., 500.).color(dim);
    let strong = |text: &str| l.text(text, SAIRA, 25., 30., 650.);
    let mut above = row().center_y().h(l.px(30.)).gap(l.px(14.));
    let (names, description) = match home.selected() {
        None => return Vec::new(),
        Some(HomeItem::Event(index)) => {
            let event = &home.events()[index];
            if home.is_live(event) {
                above = above.child(live(l)).child(strong("Live"));
            }
            above = above
                .children(event.competition.map(strong))
                .child(note(when(s, event)));
            let names = match &event.sides {
                Some(sides) => sides.iter().map(|side| side.name.clone()).collect(),
                None => vec![event.title.clone()],
            };
            (names, event.description.clone())
        }
        Some(HomeItem::Channel(index)) => {
            let channel = &home.channels()[index];
            above = above.child(strong(channel_title(&channel.channel)));
            let Some(programme) = &channel.programme else {
                return vec![
                    above,
                    title(l, channel_title(&channel.channel), width, lines, 2),
                ];
            };
            above = above.child(note(left(s, channel).unwrap_or_default()));
            let description = programme.description().map(str::to_owned);
            (vec![programme.title().to_owned()], description)
        }
    };
    let mut words = vec![above];
    words.push(match &names[..] {
        [only] => title(l, only, width, lines, 2),
        names => {
            // Both names get the size that fits the longer one.
            let longest = names.iter().max_by_key(|name| name.chars().count());
            let widest = title_size(longest.map_or("", String::as_str), width);
            let size = widest.min(lines / 2. / 0.94).clamp(44., 112.);
            col().children(
                names
                    .iter()
                    .map(|name| title_line(l, name, size).truncate()),
            )
        }
    });
    if let Some(description) = description.filter(|_| described) {
        words.push(
            l.text(description, SAIRA, 23., 31., 400.)
                .w(l.px(width.min(880.)))
                .max_lines(2)
                .color(dim),
        );
    }
    words
}

/// The largest size that fits the text in this width.
fn title_size(text: &str, width: f32) -> f32 {
    width / text.chars().count().max(1) as f32 / 0.46
}

fn title_line(l: Layout, text: &str, size: f32) -> El {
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

fn live(l: Layout) -> El {
    el().size(l.px(13.), l.px(13.))
        .radius(l.px(6.5))
        .fill(Color::srgb(TALLY))
}

fn when(s: &Guide, event: &SportsEvent) -> String {
    let minutes = (event.starts_at - s.now.to_utc()).num_minutes();
    if minutes <= 0 {
        return since(-minutes);
    }
    format!("{} · in {}", start(s, event), duration(minutes))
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

fn since(minutes: i64) -> String {
    match minutes {
        ..3 => "Just started".into(),
        minutes => format!("{} in", duration(minutes)),
    }
}

/// How long the Programme on a Channel has left.
fn left(s: &Guide, channel: &HomeChannel) -> Option<String> {
    let programme = channel.programme.as_ref()?;
    let minutes = minutes_left(programme.ends_at(), s.now.to_utc());
    Some(format!("{} left", duration(minutes)))
}

/// The services in one row, and the teams to follow in another.
fn actions(s: &Guide, l: Layout) -> Vec<El> {
    let focus = shown_focus(s);
    let playing = s.playback.shown().map(|target| &target.channel);
    let chip = |(index, action): (usize, HomeAction)| {
        let target = HomeFocus::Action(index);
        // Under a pointer nothing has the focus, so the first one stands out by itself.
        let bright = focus.map_or(index == 0, |focus| focus == target);
        let ink = Color::srgb(if bright { ON_ACCENT } else { TEXT });
        let mut chip = el()
            .key(format!("home-action-{index}"))
            .h(l.px(CHIP_HEIGHT))
            .px(l.px(24.))
            .gap(l.px(10.))
            .radius(l.px(CHIP_HEIGHT / 2.))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_home(target, tx));
        let label = |text: &str| {
            l.text(text, SAIRA, 21., 28., 600.)
                .max_w(l.px(260.))
                .truncate()
                .color(ink)
        };
        chip = if bright {
            chip.fill(Color::srgb(ACCENT))
        } else if matches!(action, HomeAction::Follow { .. }) {
            chip.border(l.px(1.5), Color::srgb(TEXT).alpha(0.18))
                .control_hover()
        } else {
            chip.fill(Color::srgb(TEXT).alpha(0.16)).control_hover()
        };
        match action {
            HomeAction::Watch {
                channel,
                label: name,
                uhd,
            } => {
                if playing == Some(&channel) {
                    chip = chip.child(live(l));
                } else if index == 0 {
                    chip = chip.child(l.icon(&PLAY, 22., ink));
                }
                chip.child(label(&name)).children(uhd.then(|| {
                    l.text("4K", SAIRA, 17., 22., 700.)
                        .px(l.px(7.))
                        .radius(l.px(5.))
                        .fill(ink.alpha(0.18))
                        .color(ink)
                }))
            }
            HomeAction::Follow { team, followed } => {
                let star = if followed {
                    &icons::STAR_FILLED
                } else {
                    &icons::STAR
                };
                let tint = if followed && !bright {
                    Color::srgb(STAR)
                } else {
                    ink
                };
                chip.child(l.icon(star, 21., tint))
                    .child(label(team.name()))
            }
        }
    };
    let actions = s.home.state.actions().into_iter().enumerate();
    let (ways, teams): (Vec<_>, Vec<_>) =
        actions.partition(|(_, action)| matches!(action, HomeAction::Watch { .. }));
    let filled = [ways, teams].into_iter().filter(|row| !row.is_empty());
    filled
        .map(|actions| {
            let chips = actions.into_iter().map(chip);
            row().gap(l.px(12.)).children(chips)
        })
        .collect()
}

fn rows<'a>(s: &'a Guide, l: Layout) -> impl Iterator<Item = El> + 'a {
    s.home.state.rows().map(move |row| card_row(s, l, row))
}

fn card_row(s: &Guide, l: Layout, row: HomeRow) -> El {
    let home = &s.home.state;
    let name = match row {
        HomeRow::Live => "On now",
        HomeRow::Later => "Coming up",
        HomeRow::Channels => "Your channels",
    };
    let cards = (0..home.len(row)).map(|index| card(s, l, row, index));
    col()
        .key(row_key(row))
        .w_full()
        .pt(l.px(8.))
        .pb(l.px(18.))
        .gap(l.px(10.))
        .child(
            el().h(l.px(HEADING))
                .px(l.px(gutter(l)))
                .center_y()
                .child(l.text(name, SAIRA, 23., 30., 650.)),
        )
        .child(strip(l, rune::row().gap(l.px(CARD_GAP)).children(cards)))
}

fn card(s: &Guide, l: Layout, row: HomeRow, index: usize) -> El {
    let home = &s.home.state;
    let target = HomeFocus::Card(row, index);
    let Some(item) = home.item(row, index) else {
        return el();
    };
    let [width, height] = CARD;
    let art = el()
        .size(l.px(width), l.px(height))
        .radius(l.px(CARD_RADIUS));
    let (mut art, name, below) = match item {
        HomeItem::Event(index) => {
            let event = &home.events()[index];
            let name = event_name(event);
            let below = event.competition.map(str::to_owned);
            let below = below.unwrap_or_else(|| home.ways(event)[0].label.clone());
            (event_art(s, l, art, event), name, below)
        }
        HomeItem::Channel(index) => {
            let channel = &home.channels()[index];
            let programme = channel.programme.as_ref().map(|p| p.title());
            let title = channel_title(&channel.channel).to_owned();
            let below = programme.map_or_else(|| "No guide data".into(), str::to_owned);
            (channel_art(s, l, art, channel), title, below)
        }
    };
    let ring = |inset: f32, line: f32, colour: Color| {
        l.rect(inset, inset, width - 2. * inset, height - 2. * inset)
            .radius(l.px(CARD_RADIUS - inset))
            .border(l.px(line), colour)
    };
    if shown_focus(s) == Some(target) {
        // The dark line keeps the bright one apart from every kit.
        art = art
            .child(ring(5., 3., Color::srgb(INK)))
            .child(ring(0., 5., Color::srgb(ACCENT)));
    } else if !s.layout.focus_visible && home.selected() == Some(item) {
        // Under a pointer, the one shown large.
        art = art.child(ring(0., 2.5, Color::srgb(TEXT).alpha(0.8)));
    }
    noted(col().key(card_key(row, index)), HomeSpot::Card(row, index))
        .w(l.px(width))
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_home(target, tx))
        .child(art)
        .child(
            l.text(name, SAIRA_TITLE, 23., 29., 700.)
                .mt(l.px(9.))
                .w_full()
                .truncate(),
        )
        .child(
            l.text(below, SAIRA, 20., 26., 450.)
                .w_full()
                .truncate()
                .color(Color::srgba(DIM)),
        )
}

fn event_name(event: &SportsEvent) -> String {
    match &event.sides {
        Some([a, b]) => format!("{} – {}", a.name, b.name),
        None => event.title.clone(),
    }
}

fn event_art(s: &Guide, l: Layout, art: El, event: &SportsEvent) -> El {
    let live = s.home.state.is_live(event);
    let mut art = split(art, event_colours(event), 0.5);
    // A longer name is no team, and it reads better as a title.
    let fits =
        |side: &SportsSide| side.team.is_some() || side.name.split(' ').count() <= NAME_LINES;
    let sides = event.sides.as_ref().filter(|sides| sides.iter().all(fits));
    art = match sides {
        Some(sides) => art.child(
            l.rect(0., 14., CARD[0], CARD[1] - 14.)
                .center_y()
                .justify_around()
                .px(l.px(12.))
                .children(sides.iter().map(|side| {
                    crest(s, l, side, 96.).unwrap_or_else(|| nameplate(l, &side.name))
                })),
        ),
        None => art.child(
            l.rect(16., 44., CARD[0] - 32., CARD[1] - 54.)
                .items_end()
                .child(
                    l.text(event_name(event), SAIRA_PREVIEW, 32., 32., 700.)
                        .w_full()
                        .max_lines(3),
                ),
        ),
    };
    let badge = || {
        row()
            .h(l.px(28.))
            .px(l.px(9.))
            .gap(l.px(7.))
            .center_y()
            .radius(l.px(7.))
            .fill(Color::srgb(INK).alpha(0.75))
    };
    let label = |text: String| l.text(text, SAIRA, 18., 26., 700.).color(Color::srgb(TEXT));
    let minutes = (s.now.to_utc() - event.starts_at).num_minutes();
    let status = if live {
        let dot = el().size(l.px(10.), l.px(10.)).radius(l.px(5.));
        let dot = dot.fill(Color::srgb(TALLY));
        badge().child(dot).child(label(since(minutes)))
    } else {
        badge().child(label(start(s, event)))
    };
    let uhd = event.ways.iter().any(|way| way.uhd);
    let followed = s.home.state.follows(event);
    let about = (uhd || followed).then(|| {
        let star = || l.icon(&icons::STAR_FILLED, 18., Color::srgb(STAR));
        badge()
            .children(uhd.then(|| label("4K".into())))
            .children(followed.then(star))
    });
    art.child(
        l.rect(10., 10., CARD[0] - 20., 28.)
            .justify_between()
            .child(status)
            .children(about),
    )
}

fn channel_art(s: &Guide, l: Layout, art: El, channel: &HomeChannel) -> El {
    let colour = channel_colour(s, channel);
    let art = art.gradient(colour, blend(colour, 0.45)).center();
    let icon = channel.channel.icon().and_then(|icon| s.icons.get(icon));
    art.child(match icon {
        Some(icon) => el()
            .size(l.px(150.), l.px(90.))
            .pixels_fit(&icon.pixels, SurfaceFit::Fit),
        None => l.text(
            channel.channel.number().to_string(),
            SAIRA_NUMBER,
            64.,
            64.,
            400.,
        ),
    })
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
        // Yellow teams have yellow crests, which are lost on it.
        shirt if shirt.is_yellow() => 2,
        Lch(_, chroma, _) if *chroma < 0.06 => 1,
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
            return Self(lightness.clamp(0.55, 0.66), chroma.min(0.17), hue.min(82.));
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
