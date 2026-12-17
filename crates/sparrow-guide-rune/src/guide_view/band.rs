use super::{
    channel_icon::{Plate, family_icon, plate},
    layout::{BAND_TOP, GUTTER},
    *,
};
use rune::{Color, Tx, el};
use sparrow_tv_guide::{
    home::HomeCard,
    preview::{PreviewTiming, following_programmes, preview_timing},
    time::elapsed_fraction,
};

pub(super) use super::layout::TOOLBAR_HEIGHT;
const GAP: f32 = 20.;
/// One width for both of the Switch's labels.
const SWITCH_WIDTH: f32 = 132.;
pub(crate) const SWITCH_RESERVED: f32 = SWITCH_WIDTH + GAP;
/// The narrowest Search field the Switch may leave beside it.
const MIN_SEARCH_WIDTH: f32 = 160.;
pub(crate) const UPDATE_PILL_RESERVED: f32 = 204.;
pub(crate) const INLINE_TRAILING_WIDTH: f32 = 259.4;
fn poster_width(l: Layout) -> f32 {
    l.m.dock[2] * 21. / 40.
}
pub(crate) fn panel_bounds(l: Layout, docked: bool) -> (f32, f32) {
    let x = if docked {
        l.dock_preview_x()
    } else {
        GUTTER + poster_width(l) + 44.
    };
    (x, l.width - GUTTER - x)
}
/// Whether the toolbar draws the Switch between Home and the Guide: only where
/// Search keeps a usable width beside it. A narrow tablet's docked toolbar
/// leaves it out.
pub(crate) fn fits_switch(s: &Guide) -> bool {
    let l = s.layout.region(s.layout.m.guide);
    !l.compact_pocket()
        && panel_bounds(l, s.playback.shown().is_some()).1
            >= SWITCH_RESERVED + INLINE_TRAILING_WIDTH + MIN_SEARCH_WIDTH
}
pub(crate) fn fits_update(s: &Guide) -> bool {
    let l = s.layout.region(s.layout.m.guide);
    !l.compact_pocket()
        && panel_bounds(l, s.playback.shown().is_some()).1
            >= SWITCH_RESERVED + INLINE_TRAILING_WIDTH + UPDATE_PILL_RESERVED + 220.
}

pub(super) fn render(s: &Guide, l: Layout, still: bool) -> El {
    let docked = s.playback.shown().is_some();
    let (x, w) = panel_bounds(l, docked);
    let mut band = l
        .rect(0., 0., l.width, l.band_bottom())
        .child(toolbar(s, l, x, w, still));
    let card = (s.home.focused_card())
        .filter(|_| s.shown == Shown::Home)
        .and_then(HomeCard::event);
    let family = s.previewed();
    let icon = match card {
        Some(card) => card.shown_member().channel().icon(),
        None => family.and_then(family_icon),
    }
    .and_then(|i| s.icons.get(i));
    if !docked {
        let subject = match card {
            Some(card) => Some((
                card.shown_member().channel().number(),
                card.shown_entry().name(),
            )),
            None => family.map(|f| (f.number(), f.title())),
        };
        let width = poster_width(l);
        let height = l.m.dock[3] + 44.;
        let mut poster = l
            .rect(GUTTER, BAND_TOP, width, height)
            .key("poster")
            .radius(l.px(8.))
            .clip_rounded(l.px(8.))
            .linear_gradient(
                160_f32.to_radians(),
                [(0., l.surface(CELL_ELAPSED)), (1., l.surface(CELL))],
            )
            .border(l.px(1.), Color::srgba(FAINT))
            .child(l.rect(0., 0., width, height).radial_gradient(
                [1., 0.],
                [l.px(width * 0.72), l.px(height * 0.54)],
                [
                    (0., Color::srgb(ACCENT).alpha(0.14)),
                    (1., Color::srgb(ACCENT).alpha(0.)),
                ],
            ));
        let mut art = l;
        art.geometry.unit *= ((width - 48.) / 276.).min(1.);
        if let Some((number, _)) = subject {
            poster = poster.child(
                plate(art, Plate::Poster, number, false, icon).absolute(l.px(30.), l.px(30.)),
            );
        }
        let title = subject.map_or("Zippa", |(_, title)| title);
        poster = poster.child(
            l.rect(
                30.,
                if subject.is_some() {
                    (height - 136.).max(40. + art.unit / l.unit * 207.)
                } else {
                    height - 82.
                },
                width - 60.,
                52.,
            )
            .child(
                l.text(title, SAIRA_TITLE, 36., 52., 700.)
                    .truncate()
                    .shrink(),
            ),
        );
        band = band.child(arrival::Section::Poster.enter(s, poster));
    }
    let inset = if docked { 144. } else { 0. };
    let pane = |number| {
        let pane = l
            .rect(x, 101., w, l.band_bottom() - 113.)
            .key("preview")
            .clip_soft(0.);
        if docked {
            pane.child(plate(l, Plate::Preview, number, false, icon).absolute(0., l.px(6.)))
        } else {
            pane
        }
    };
    if let Some(card) = card {
        let lines = l.rect(inset, 0., w - inset, l.band_bottom() - 113.);
        let preview = pane(card.shown_member().channel().number()).child(home::preview(
            l,
            card,
            s.now.to_utc(),
            lines,
        ));
        return band.child(arrival::Section::Preview.enter(s, preview));
    }
    let Some(f) = family else { return band };
    let dim = l.secondary(DIM);
    let mut preview = pane(f.number());
    let mut meta = l
        .rect(inset, 0., w - inset, 30.)
        .center_y()
        .gap(l.px(12.))
        .child(
            l.text(f.number().to_string(), SAIRA, 20., 30., 600.)
                .color(dim),
        )
        .child(l.text(f.title(), SAIRA, 20., 30., 600.).truncate().shrink());
    let preferred = f.preferred_variant(s.screen.variant_preferences());
    let lone = f.quality_variants().count() == 1;
    let mut tags = el().gap(l.px(4.));
    for row in f.quality_variants() {
        if let Some(v) = row.channel().variant() {
            tags = tags.child(board::quality_chip(
                l,
                v.quality(),
                row.channel().id() == preferred.channel().id(),
                false,
                false,
                lone,
            ));
        }
    }
    if f.quality_variants().next().is_some() {
        meta = meta.child(tags);
    }
    if !f.group().is_empty() {
        meta = meta.child(
            l.text(f.group(), SAIRA, 20., 30., 400.)
                .truncate()
                .shrink()
                .color(dim),
        );
    }
    let current = s.programme();
    let title = current.map_or_else(|| f.title().to_owned(), |(_, p)| programme_title(p));
    preview = preview.child(meta).child(
        l.rect(inset, 34., w - inset, 68.64).child(
            l.text(title, SAIRA_PREVIEW, 66., 68.64, 700.)
                .shrink()
                .truncate(),
        ),
    );
    let height = l.band_bottom() - 113.;
    let tight = height < 327.;
    let meter_y = if tight { 105. } else { 112.64 };
    let mut meter = l.rect(0., meter_y, w, 30.).center_y().gap(l.px(14.));
    let detail = |text: String| l.text(text, SAIRA, 20., 24., 400.).color(dim);
    if let Some((source, p)) = current {
        let now = s.now.to_utc();
        let start = clock_time(p.starts_at());
        let end = clock_time(p.ends_at());
        meter = match preview_timing(p, now) {
            PreviewTiming::Live { minutes_left, .. } => meter
                .child(detail(start))
                .child(
                    el().size(l.px(264.), l.px(6.))
                        .radius(l.px(3.))
                        .fill(Color::srgba(FAINT))
                        .clip_rounded(l.px(3.))
                        .child(
                            minute::meter(
                                s,
                                l.rect(0., 0., 264. * elapsed_fraction(p, now) as f32, 6.)
                                    .key("preview-progress"),
                            )
                            .fill(Color::srgb(PROGRESS)),
                        ),
                )
                .child(detail(end))
                .child(l.text(format!("{minutes_left} min left"), SAIRA, 20., 24., 600.)),
            PreviewTiming::Upcoming {
                in_minutes,
                duration_minutes,
            } => meter
                .child(detail(format!("Starts  {start}  ·")))
                .child(l.text(
                    format!("in {}", duration(in_minutes)),
                    SAIRA,
                    20.,
                    24.,
                    600.,
                ))
                .child(detail(format!("· {}", duration(duration_minutes)))),
            PreviewTiming::Ended { duration_minutes } => meter.child(detail(format!(
                "Ended  {end}  ·  {}",
                duration(duration_minutes)
            ))),
        };
        if let Some(description) = &s.band.description {
            preview = preview.child(
                l.rect(0., meter_y + 40., w.min(768.), 52.).child(
                    l.text(description, SAIRA, 20., 26., 400.)
                        .w_full()
                        .max_lines(2)
                        .color(dim),
                ),
            );
        }
        let later_y = if l.time_chips() && s.band.description.is_none() {
            meter_y + 40.
        } else if tight {
            210.
        } else {
            224.64
        };
        let capacity = ((height - later_y + 3.) / 34.).floor() as usize;
        for (i, next) in following_programmes(source, p).take(capacity).enumerate() {
            preview = preview.child(
                l.rect(0., later_y + i as f32 * 34., w, 34.)
                    .center_y()
                    .gap(l.px(12.))
                    .child(l.rect(0., 0., w, 1.).fill(Color::srgba(FAINT)))
                    .child(
                        l.text(clock_time(next.starts_at()), SAIRA, 20., 20., 600.)
                            .w(l.px(72.))
                            .color(Color::srgb(ACCENT)),
                    )
                    .child(
                        l.text(programme_title(next), SAIRA, 20., 20., 600.)
                            .grow(1.)
                            .shrink()
                            .truncate(),
                    )
                    .child(detail(duration(
                        (next.ends_at() - next.starts_at()).num_minutes(),
                    ))),
            );
        }
    } else {
        meter = meter.child(detail("No guide data. The channel still plays.".into()));
    }
    band.child(arrival::Section::Preview.enter(s, preview.child(meter)))
}

/// The focused toolbar control, while the keys act on the toolbar and the
/// pointer has not hidden focus.
pub(super) fn drawn_focus(s: &Guide) -> Option<ToolbarFocus> {
    (s.toolbar_focus()).filter(|_| s.layout.focus_visible && !s.playback.dock_focus)
}

pub(crate) fn toolbar_action(target: ToolbarFocus) -> &'static str {
    match target {
        ToolbarFocus::Switch => "screen-switch",
        ToolbarFocus::Search => "search-open",
        ToolbarFocus::Sources => "sources-open",
        ToolbarFocus::Update => "update-open",
    }
}

fn toolbar(s: &Guide, l: Layout, x: f32, w: f32, still: bool) -> El {
    let focus = drawn_focus(s);
    let focused = |target| focus == Some(target);
    let button = |target, rect: El| {
        rect.key(toolbar_action(target))
            .radius(l.px(29.))
            .center_y()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.activate_toolbar(target, tx);
            })
    };
    let dim = l.secondary(DIM);
    let mut search = button(
        ToolbarFocus::Search,
        el().h_full()
            .grow(1.)
            .shrink()
            .gap(l.px(12.))
            .pl(l.px(20.))
            .pr(l.px(8.)),
    )
    .fill(l.surface(CELL))
    .child(l.icon(&icons::SEARCH, 22., dim))
    .child(
        l.text("Search channels and programmes", SAIRA, 20., 28., 400.)
            .color(dim)
            .truncate()
            .shrink(),
    );
    search = if focused(ToolbarFocus::Search) {
        search.border(l.px(3.), Color::srgb(ACCENT))
    } else {
        search
            .border(l.px(1.5), Color::srgba(0))
            .hover_border(Color::srgba(HOVER_EDGE))
    };
    let mut bar = l
        .rect(x, BAND_TOP, w, TOOLBAR_HEIGHT)
        .key("toolbar")
        .center_y()
        .gap(l.px(GAP));
    if s.toolbar().contains(ToolbarFocus::Switch) {
        let active = focused(ToolbarFocus::Switch);
        let label = match s.shown {
            Shown::Home => "Guide",
            Shown::Guide => "Home",
        };
        let switch = button(
            ToolbarFocus::Switch,
            el().size(l.px(SWITCH_WIDTH), l.px(48.)).center(),
        )
        .child(l.text(label, SAIRA, 20., 28., 600.).color(if active {
            Color::srgb(ON_ACCENT)
        } else {
            l.guide_text()
        }));
        bar = bar.child(if active {
            switch.fill(Color::srgb(ACCENT))
        } else {
            switch.fill(l.surface(CELL)).control_hover()
        });
    }
    bar = bar.child(search);
    if s.toolbar().contains(ToolbarFocus::Update)
        && let Some(label) = s.update.toolbar_pill_label()
    {
        let active = focused(ToolbarFocus::Update);
        let ink = Color::srgb(if active { ON_ACCENT } else { ACCENT });
        let mut pill = button(
            ToolbarFocus::Update,
            el().size(l.px(184.), l.px(48.))
                .center()
                .px(l.px(14.))
                .gap(l.px(8.)),
        );
        pill = if active {
            pill.fill(Color::srgb(ACCENT))
        } else {
            pill.fill(l.surface(CELL))
                .border(l.px(1.), Color::srgba(HOVER_EDGE))
                .control_hover()
        };
        bar = bar.child(
            pill.child(l.icon(&sources_mark::UPDATE, 18., ink)).child(
                l.text(label, SAIRA, 19., 26., 600.)
                    .shrink()
                    .truncate()
                    .color(ink),
            ),
        );
    }
    let active = focused(ToolbarFocus::Sources);
    let ink = if active {
        Color::srgb(ON_ACCENT)
    } else if s.band.refresh {
        Color::srgb(ACCENT)
    } else {
        l.guide_text()
    };
    let mut sources = button(
        ToolbarFocus::Sources,
        el().h(l.px(48.)).px(l.px(16.)).gap(l.px(9.)),
    )
    .child(sources_mark::render(l, ink, s.band.refresh, still))
    .child(l.text("Sources", SAIRA, 20., 28., 500.).color(ink));
    sources = if active {
        sources.fill(Color::srgb(ACCENT))
    } else {
        sources.control_hover()
    };
    if !s.toolbar().contains(ToolbarFocus::Update) && s.update.shows_indicator() {
        sources = sources.child(
            l.rect(121., 6., 9., 9.)
                .radius(l.px(4.5))
                .fill(Color::srgb(if active { ON_ACCENT } else { ACCENT })),
        );
    }
    arrival::Section::Toolbar.enter(s, bar.child(sources).child(minute::clock(s, l)))
}
fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}
