use super::{
    channel_icon::{Plate, family_icon, plate},
    layout::{BAND_TOP, GUTTER},
    *,
};
use rune::{Color, Tx, el};
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    preview::{PreviewTiming, following_programmes, preview_timing},
    time::elapsed_fraction,
};

pub(super) use super::layout::TOOLBAR_HEIGHT;
const UPDATE_PILL_RESERVED: f32 = 204.;
const TOOLBAR_TRAILING_WIDTH: f32 = 259.4;
const HOME_RESERVED: f32 = 140.;
fn poster_width(l: Layout) -> f32 {
    l.m.dock[2] * 21. / 40.
}
fn panel_bounds(l: Layout, docked: bool) -> (f32, f32) {
    let x = if docked {
        l.dock_preview_x()
    } else {
        GUTTER + poster_width(l) + 44.
    };
    (x, l.width - GUTTER - x)
}
pub(crate) fn fits_update(s: &Guide) -> bool {
    let l = s.layout.region(s.layout.m.guide);
    let home = if s.screen.home_toolbar_visible() {
        HOME_RESERVED
    } else {
        0.
    };
    !l.compact_pocket()
        && panel_bounds(l, s.playback.shown().is_some()).1
            >= TOOLBAR_TRAILING_WIDTH + UPDATE_PILL_RESERVED + 220. + home
}

pub(super) fn render(s: &Guide, l: Layout, still: bool) -> El {
    let docked = s.playback.shown().is_some();
    let (x, w) = panel_bounds(l, docked);
    let toolbar_focus = match l.shown_focus(s.screen.focus()) {
        ScreenFocus::Toolbar(t) => Some(t),
        _ => None,
    };
    let toolbar_version = (
        (
            docked,
            toolbar_focus,
            s.band.refresh,
            s.minute_turn.is_some(),
            s.now.timestamp().div_euclid(60),
            s.now.offset().local_minus_utc(),
        ),
        (
            fits_update(s),
            s.update.toolbar_pill_label(),
            s.update.shows_indicator(),
            s.screen.home_toolbar_visible(),
            still,
            l.memo_key(),
        ),
    );
    let toolbar_el = rune::memo("toolbar-memo", toolbar_version, || {
        l.rect(0., 0., l.width, BAND_TOP + TOOLBAR_HEIGHT)
            .child(toolbar(s, l, x, w, still))
    });

    let family = s.displayed_preview_family();
    let icon_id = family
        .and_then(family_icon)
        .and_then(|i| s.icons.get(i))
        .map(|i| i.id);
    let current = s.displayed_programme();
    let current_key = current.map(|(src, p)| {
        (
            src.channel().id(),
            p.starts_at().timestamp(),
            p.ends_at().timestamp(),
        )
    });
    let preview_version = (
        (
            docked,
            s.screen.generation(),
            family.map(|f| f.number()),
            icon_id,
            current_key,
            std::sync::Arc::as_ptr(s.screen.variant_preferences()) as usize,
        ),
        (
            s.band.revision,
            s.band.description.as_deref(),
            s.minute_turn.is_some(),
            s.now.timestamp().div_euclid(60),
            s.now.offset().local_minus_utc(),
            l.memo_key(),
        ),
    );
    let preview_el = rune::memo("preview-memo", preview_version, || {
        render_preview(s, l, docked, x, w)
    });

    l.rect(0., 0., l.width, l.band_bottom())
        .child(toolbar_el)
        .child(preview_el)
}

fn render_preview(s: &Guide, l: Layout, docked: bool, x: f32, w: f32) -> El {
    let mut band = l.rect(0., 0., l.width, l.band_bottom());
    let family = s.displayed_preview_family();
    let icon = family.and_then(family_icon).and_then(|i| s.icons.get(i));
    if !docked {
        let width = poster_width(l);
        let height = l.m.dock[3] + 44.;
        let bg = rune::memo(
            "poster-bg-memo",
            (l.memo_key(), width.to_bits(), height.to_bits()),
            || {
                l.rect(0., 0., width, height)
                    .radius(l.px(8.))
                    .linear_gradient(
                        160_f32.to_radians(),
                        [(0., l.surface(CELL_ELAPSED)), (1., l.surface(CELL))],
                    )
                    .border(l.px(1.), Color::srgba(FAINT))
                    .child(
                        l.rect(0., 0., width, height)
                            .radius(l.px(8.))
                            .radial_gradient(
                                [1., 0.],
                                [l.px(width * 0.72), l.px(height * 0.54)],
                                [
                                    (0., Color::srgb(ACCENT).alpha(0.14)),
                                    (1., Color::srgb(ACCENT).alpha(0.)),
                                ],
                            ),
                    )
            },
        );
        let mut poster = l
            .rect(GUTTER, BAND_TOP, width, height)
            .key("poster")
            .child(bg);
        let mut art = l;
        art.geometry.unit *= ((width - 48.) / 276.).min(1.);
        if let Some(f) = family {
            poster = poster.child(
                plate(art, Plate::Poster, f.number(), false, icon).absolute(l.px(30.), l.px(30.)),
            );
        }
        let title = family.map_or("Zippa", |f| f.title());
        poster = poster.child(
            l.rect(
                30.,
                if family.is_some() {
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
        band = band.child(poster.instant_changes());
    }
    let Some(f) = family else { return band };
    let dim = l.secondary(DIM);
    let inset = if docked { 144. } else { 0. };
    let mut preview = l
        .rect(x, 101., w, l.band_bottom() - 113.)
        .key("preview")
        .clip_soft(0.);
    if docked {
        preview =
            preview.child(plate(l, Plate::Preview, f.number(), false, icon).absolute(0., l.px(6.)));
    }
    let mut meta = l
        .rect(inset, 0., w - inset, 30.)
        .center_y()
        .gap(l.px(12.))
        .child(
            l.text(f.number().to_string(), SAIRA, 20., 30., 600.)
                .color(dim),
        )
        .child(l.text(f.title(), SAIRA, 20., 30., 600.).truncate().shrink());
    let preferred = f
        .preferred_variant(s.screen.variant_preferences())
        .channel();
    let channels = f.variants().iter().map(|row| row.channel());
    meta = meta.children(board::quality_tags(l, channels, preferred, false));
    if !f.group().is_empty() {
        meta = meta.child(
            l.text(f.group(), SAIRA, 20., 30., 400.)
                .truncate()
                .shrink()
                .color(dim),
        );
    }
    let current = s.displayed_programme();
    let title = current.map_or_else(|| f.title().to_owned(), |(_, p)| programme_title(p));
    preview = preview.child(meta).child(
        l.text(title, SAIRA_PREVIEW, 66., 68.64, 700.)
            .absolute(l.px(inset), l.px(34.))
            .size(l.px((w - inset).max(0.)), l.px(68.64))
            .truncate(),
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
            PreviewTiming::Live { minutes_left, .. } => {
                let frac = elapsed_fraction(p, now) as f32;
                let pw = 264. * frac;
                let r = l.px(3.);
                let right_r = if pw >= 261. { r } else { 0. };
                meter
                    .child(detail(start))
                    .child(
                        el().size(l.px(264.), l.px(6.))
                            .radius(r)
                            .fill(Color::srgba(FAINT))
                            .child(
                                minute::meter(
                                    s,
                                    l.rect(0., 0., pw, 6.)
                                        .key("preview-progress")
                                        .corners([r, right_r, right_r, r]),
                                )
                                .fill(Color::srgb(PROGRESS)),
                            ),
                    )
                    .child(detail(end))
                    .child(l.text(format!("{minutes_left} min left"), SAIRA, 20., 24., 600.))
            }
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
    band.child(preview.child(meter).instant_changes())
}

pub(crate) fn toolbar_action(target: ToolbarFocus) -> &'static str {
    match target {
        ToolbarFocus::Home => "home-open",
        ToolbarFocus::Search => "search-open",
        ToolbarFocus::Sources => "sources-open",
        ToolbarFocus::Update => "update-open",
    }
}

fn toolbar(s: &Guide, l: Layout, x: f32, w: f32, still: bool) -> El {
    let focused = |target| l.shown_focus(s.screen.focus()) == ScreenFocus::Toolbar(target);
    let button = |target, rect: El| {
        rect.key(toolbar_action(target))
            .radius(l.px(29.))
            .center_y()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.activate_control(ScreenFocus::Toolbar(target), tx);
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
        .gap(l.px(20.));
    if s.screen.home_toolbar_visible() {
        let active = focused(ToolbarFocus::Home);
        let ink = if active {
            Color::srgb(ON_ACCENT)
        } else {
            l.guide_text()
        };
        let home = button(
            ToolbarFocus::Home,
            el().h(l.px(48.)).px(l.px(16.)).gap(l.px(9.)),
        )
        .child(l.icon(&icons::HOME, 22., ink))
        .child(l.text("Home", SAIRA, 20., 28., 500.).color(ink));
        bar = bar.child(if active {
            home.fill(Color::srgb(ACCENT))
        } else {
            home.control_hover()
        });
    }
    bar = bar.child(search);
    if fits_update(s)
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
    if !fits_update(s) && s.update.shows_indicator() {
        sources = sources.child(
            l.rect(121., 6., 9., 9.)
                .radius(l.px(4.5))
                .fill(Color::srgb(if active { ON_ACCENT } else { ACCENT })),
        );
    }
    bar.child(sources)
        .child(minute::clock(s, l, 30.))
        .instant_changes()
}
pub(super) fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}
