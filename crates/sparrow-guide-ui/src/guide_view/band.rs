use gpui::{Div, div, linear_color_stop, linear_gradient, prelude::*, rgb, rgba, svg};
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    preview::{PreviewTiming, following_programmes, preview_timing},
};

use crate::channel_icons::ChannelIcons;

use super::{
    CELL, CELL_ELAPSED, DIM, FAINT, GUTTER, GuideBand, ICE, Layout, ON_ICE, PreviewSelection,
    SAIRA, SAIRA_PREVIEW, SAIRA_TITLE,
    board::quality_tags,
    channel_icon::{Plate, family_icon, plate},
    clock_time, programme_title,
    sources_mark::{self, SourcesRefresh},
};

pub(super) use super::BAND_TOP;
pub(super) const TOOLBAR_HEIGHT: f32 = 58.;
const TOOLBAR_GAP: f32 = 20.;
pub(super) const UPDATE_PILL_WIDTH: f32 = 184.;
pub(super) const UPDATE_PILL_RESERVED: f32 = UPDATE_PILL_WIDTH + TOOLBAR_GAP;
/// One width for both of the Switch control's labels.
const SWITCH_WIDTH: f32 = 132.;
const SWITCH_RESERVED: f32 = SWITCH_WIDTH + TOOLBAR_GAP;
const MIN_SEARCH_WIDTH_WITH_PILL: f32 = 220.;
/// The narrowest Search field the Switch control may leave beside it.
const MIN_SEARCH_WIDTH: f32 = 160.;
const PREVIEW_TOP: f32 = 101.;
const NO_GUIDE_DATA: &str = "No guide data. The channel still plays.";
const UPDATE_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="m7 10 5 5 5-5"/><path d="M5 21h14"/></svg>"#;

pub(crate) fn render(
    layout: Layout,
    band: GuideBand<'_>,
    icons: &ChannelIcons,
    wave: super::arrival::Wave,
) -> Div {
    let GuideBand {
        focus,
        hover,
        minute,
        preview: shown,
        description,
        docked,
        inline_search,
        update_pill,
        update_badge,
        refresh,
        home,
        event,
    } = band;
    let subject = match event {
        Some(event) => Some((event.number, event.icon.as_ref(), event.service.as_str())),
        None => shown.map(|preview| {
            let family = &preview.family;
            (family.number(), family_icon(family), family.title())
        }),
    };
    let preview = match (event, shown) {
        (Some(event), _) => Some(event_preview(layout, event, icons, docked)),
        (None, Some(shown)) => Some(preview(layout, shown, minute, description, icons, docked)),
        (None, None) => None,
    };
    div()
        .when(!docked, |band| {
            band.child(wave.enter(layout, poster(layout, subject, icons), 0., -52., 0.))
        })
        .child(wave.enter(
            layout,
            toolbar(
                layout,
                focus,
                hover,
                minute,
                docked,
                inline_search,
                update_pill,
                update_badge,
                refresh,
                if home { "Guide" } else { "Home" },
            ),
            42.,
            0.,
            -30.,
        ))
        .when_some(preview, |band, preview| {
            band.child(wave.enter(layout, preview, 84., 0., 22.))
        })
}

/// The idle poster stands in the dock's footprint.
fn poster_size(layout: Layout) -> (f32, f32) {
    let [_, _, width, height] = layout.m.dock;
    (width * 21. / 40., height + 44.)
}

/// Whether the full-band toolbar draws the Switch control: only where Search
/// keeps a usable width beside it. A narrow tablet's docked toolbar leaves
/// it out, as the compact Pocket toolbar does on the Guide.
pub(crate) fn fits_switch(layout: Layout, docked: bool) -> bool {
    !layout.compact_pocket() && panel_fits_switch(layout.region(layout.m.guide), docked)
}

/// `fits_switch` on the band's own region.
fn panel_fits_switch(region: Layout, docked: bool) -> bool {
    let (_, width) = panel_bounds(region, docked);
    width >= SWITCH_RESERVED + super::search_panel::INLINE_TRAILING_WIDTH + MIN_SEARCH_WIDTH
}

/// The toolbar width the Switch control and its gap take in a band region.
pub(super) fn switch_reserved(region: Layout, docked: bool) -> f32 {
    if panel_fits_switch(region, docked) {
        SWITCH_RESERVED
    } else {
        0.
    }
}

pub(super) fn panel_bounds(layout: Layout, docked: bool) -> (f32, f32) {
    let left = if docked {
        layout.dock_preview_x()
    } else {
        GUTTER + poster_size(layout).0 + 44.
    };
    (left, layout.width - GUTTER - left)
}

/// Returns true when the full-band toolbar has enough horizontal space to display the
/// Update pill without shrinking the Search field below a usable width.
pub(crate) fn fits_update_pill(layout: Layout, docked: bool) -> bool {
    if layout.compact_pocket() {
        return false;
    }
    let guide = layout.region(layout.m.guide);
    let (_, width) = panel_bounds(guide, docked);
    width
        >= SWITCH_RESERVED
            + super::search_panel::INLINE_TRAILING_WIDTH
            + UPDATE_PILL_RESERVED
            + MIN_SEARCH_WIDTH_WITH_PILL
}

/// The toolbar control under a point in layout units, mirroring `toolbar`.
pub(crate) fn toolbar_hit(
    layout: Layout,
    window: &gpui::Window,
    docked: bool,
    update_pill_visible: bool,
    [x, y]: [f32; 2],
) -> Option<ToolbarFocus> {
    let (left, width) = panel_bounds(layout, docked);
    if !(BAND_TOP..BAND_TOP + TOOLBAR_HEIGHT).contains(&y) || !(left..left + width).contains(&x) {
        return None;
    }
    if panel_fits_switch(layout, docked) && x < left + SWITCH_WIDTH {
        return Some(ToolbarFocus::Switch);
    }
    if x < left + switch_reserved(layout, docked) {
        return None;
    }
    let measure = |family, text: &'static str, size, weight| {
        super::lane::measure_in(layout, window, family, &text.into(), size, weight)
    };
    let clock = measure(super::SAIRA_CLOCK, "00:00", 30., 600.) + 6.;
    let sources = 63. + measure(SAIRA, "Sources", 20., 500.);
    let sources_left = left + width - clock - TOOLBAR_GAP - sources;
    if update_pill_visible {
        let update_left = sources_left - TOOLBAR_GAP - UPDATE_PILL_WIDTH;
        if x < update_left - TOOLBAR_GAP {
            return Some(ToolbarFocus::Search);
        }
        if (update_left..update_left + UPDATE_PILL_WIDTH).contains(&x) {
            return Some(ToolbarFocus::Update);
        }
    } else if x < sources_left - TOOLBAR_GAP {
        return Some(ToolbarFocus::Search);
    }
    (sources_left..sources_left + sources)
        .contains(&x)
        .then_some(ToolbarFocus::Sources)
}

#[allow(clippy::too_many_arguments)]
fn toolbar(
    layout: Layout,
    focus: ScreenFocus,
    hover: Option<ToolbarFocus>,
    minute: super::MinuteFrame<'_>,
    docked: bool,
    inline_search: bool,
    update_pill: Option<&str>,
    update_badge: bool,
    refresh: SourcesRefresh,
    switch_label: &'static str,
) -> Div {
    let (left, width) = panel_bounds(layout, docked);
    let switch_focus = focus == ScreenFocus::Toolbar(ToolbarFocus::Switch);
    let switch_ink = if switch_focus {
        rgb(ON_ICE)
    } else {
        layout.guide_text()
    };
    let switch = layout
        .text(SAIRA, 20., 28., 600.)
        .text_color(switch_ink)
        .relative()
        .w(layout.px(SWITCH_WIDTH))
        .h(layout.px(48.))
        .rounded_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .bg(if switch_focus {
            rgb(ICE)
        } else if hover == Some(ToolbarFocus::Switch) {
            super::layout_hover_fill()
        } else {
            layout.surface(CELL)
        })
        .child(switch_label);
    let search_focus = focus == ScreenFocus::Toolbar(ToolbarFocus::Search);
    let update_focus = focus == ScreenFocus::Toolbar(ToolbarFocus::Update);
    let sources_focus = focus == ScreenFocus::Toolbar(ToolbarFocus::Sources);
    let search =
        div()
            .h(layout.px(TOOLBAR_HEIGHT))
            .flex_1()
            .min_w_0()
            .when(!inline_search, |search| {
                search
                    .rounded_full()
                    .bg(layout.surface(CELL))
                    .when(search_focus, |search| {
                        search.border(layout.px(3.)).border_color(rgb(ICE))
                    })
                    .when(
                        !search_focus && hover == Some(ToolbarFocus::Search),
                        |search| search.child(super::hover_rim(layout, TOOLBAR_HEIGHT / 2.)),
                    )
                    .flex()
                    .items_center()
                    .pl(layout.px(if search_focus { 17. } else { 20. }))
                    .pr(layout.px(8.))
                    .gap(layout.px(12.))
                    .child(layout.icon(
                        include_bytes!("../../assets/icons/search.svg"),
                        22.,
                        layout.secondary(DIM),
                    ))
                    .child(
                        layout
                            .text(SAIRA, 20., 28., 400.)
                            .text_color(layout.secondary(DIM))
                            .truncate()
                            .child("Search channels and programmes"),
                    )
            });
    let update = update_pill.map(|label| {
        let ink = if update_focus { rgb(ON_ICE) } else { rgb(ICE) };
        layout
            .text(SAIRA, 19., 26., 600.)
            .text_color(ink)
            .w(layout.px(UPDATE_PILL_WIDTH))
            .h(layout.px(48.))
            .px(layout.px(14.))
            .rounded_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(layout.px(8.))
            .bg(if update_focus {
                rgb(ICE)
            } else if hover == Some(ToolbarFocus::Update) {
                super::layout_hover_fill()
            } else {
                layout.surface(CELL)
            })
            .when(!update_focus, |pill| {
                pill.border(layout.px(1.))
                    .border_color(rgba(super::HOVER_EDGE))
            })
            .child(layout.icon(UPDATE_ICON, 18., ink))
            .child(div().min_w_0().truncate().child(label.to_owned()))
    });
    let sources_ink = if sources_focus {
        rgb(ON_ICE)
    } else if refresh.active() {
        rgb(ICE)
    } else {
        layout.guide_text()
    };
    let sources = layout
        .text(SAIRA, 20., 28., 500.)
        .text_color(sources_ink)
        .relative()
        .h(layout.px(48.))
        .px(layout.px(16.))
        .rounded_full()
        .flex_none()
        .flex()
        .items_center()
        .gap(layout.px(9.))
        .when(sources_focus, |sources| sources.bg(rgb(ICE)))
        .when(
            !sources_focus && hover == Some(ToolbarFocus::Sources),
            |sources| sources.bg(super::layout_hover_fill()),
        )
        .child(sources_mark::render(layout, 22., sources_ink, refresh))
        .child("Sources")
        .when(update_badge, |sources| {
            sources.child(
                div()
                    .absolute()
                    .top(layout.px(6.))
                    .right(layout.px(8.))
                    .w(layout.px(9.))
                    .h(layout.px(9.))
                    .rounded_full()
                    .bg(if sources_focus { rgb(ON_ICE) } else { rgb(ICE) }),
            )
        });
    layout
        .rect(left, BAND_TOP, width, TOOLBAR_HEIGHT)
        .flex()
        .items_center()
        .gap(layout.px(TOOLBAR_GAP))
        .when(panel_fits_switch(layout, docked), |bar| bar.child(switch))
        .child(search)
        .when_some(update, |bar, pill| bar.child(pill))
        .child(sources)
        .child(minute.clock(layout, 30.).ml(layout.px(6.)))
}

/// The idle poster: the previewed Channel Number, icon and name, or the
/// wordmark.
fn poster(
    layout: Layout,
    subject: Option<(u32, Option<&sparrow_core::ChannelIcon>, &str)>,
    icons: &ChannelIcons,
) -> Div {
    let (poster_width, poster_height) = poster_size(layout);
    let poster = layout
        .rect(GUTTER, BAND_TOP, poster_width, poster_height)
        .rounded(layout.px(8.))
        .bg(linear_gradient(
            160.,
            linear_color_stop(layout.surface(CELL_ELAPSED), 0.),
            linear_color_stop(layout.surface(CELL), 1.),
        ))
        .overflow_hidden()
        .child(
            svg()
                .data(include_bytes!("../../assets/poster-flare.svg"))
                .absolute()
                .size_full()
                .text_color(rgb(ICE)),
        )
        .child(
            div()
                .absolute()
                .size_full()
                .rounded(layout.px(8.))
                .border(layout.px(1.))
                .border_color(rgba(FAINT)),
        );
    let Some((number, icon, title)) = subject else {
        return poster.child(
            layout
                .rect(30., poster_height - 114., poster_width - 60., 84.)
                .flex()
                .flex_col()
                .justify_end()
                .gap(layout.px(4.))
                .child(layout.text(SAIRA_TITLE, 36., 52., 700.).child("Sparrow")),
        );
    };
    poster
        .child(
            plate(
                layout,
                Plate::Poster,
                number,
                false,
                icon.and_then(|icon| icons.get(icon)),
            )
            .absolute()
            .left(layout.px(30.))
            .top(layout.px(30.)),
        )
        .child(
            layout
                .rect(30., poster_height - 136., poster_width - 60., 52.)
                .child(
                    layout
                        .text(SAIRA_TITLE, 36., 52., 700.)
                        .truncate()
                        .child(title.to_owned()),
                ),
        )
}

/// The focused Home card: when it starts, its sides or title, where it is
/// on, and where else. It never says the Event is live.
fn event_preview(
    layout: Layout,
    event: &super::home::EventPreview,
    icons: &ChannelIcons,
    docked: bool,
) -> Div {
    let (left, width) = panel_bounds(layout, docked);
    let lines = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            super::home::with_sport(
                layout,
                "band",
                (20., 30., 600.),
                event.kicker.clone(),
                None,
                event.sport,
            )
            .text_color(if event.started {
                rgb(ICE)
            } else {
                layout.secondary(DIM)
            }),
        )
        .child(
            layout
                .text(SAIRA_PREVIEW, 66., 68.64, 700.)
                .mt(layout.px(4.))
                .truncate()
                .child(event.heading.clone()),
        )
        .child(
            layout
                .text(SAIRA, 20., 30., 500.)
                .mt(layout.px(10.))
                .truncate()
                .text_color(layout.secondary(DIM))
                .child(event.line.clone()),
        )
        .children(event.also.clone().map(|also| {
            layout
                .text(SAIRA, 20., 28., 400.)
                .mt(layout.px(4.))
                .truncate()
                .text_color(layout.secondary(super::MUTE))
                .child(also)
        }));
    let preview = layout
        .rect(
            left,
            PREVIEW_TOP,
            width,
            layout.band_bottom() - PREVIEW_TOP - 12.,
        )
        .flex()
        .gap(layout.px(24.))
        .when(layout.profile != super::Profile::Tv, |preview| {
            preview.overflow_hidden()
        });
    if docked {
        preview
            .child(plate(
                layout,
                Plate::Preview,
                event.number,
                false,
                event.icon.as_ref().and_then(|icon| icons.get(icon)),
            ))
            .child(lines)
    } else {
        preview.child(lines)
    }
}

/// The debug selector of the preview's description, on it only while it
/// holds text.
pub(crate) const DESCRIPTION_SELECTOR: &str = "band-description";

/// The debug selector of the band's preview of the Channel numbered
/// `number`.
pub(crate) fn preview_selector(number: u32) -> String {
    format!("band-preview-{number}")
}

fn preview(
    layout: Layout,
    shown: &PreviewSelection,
    minute: super::MinuteFrame<'_>,
    description: Option<&gpui::SharedString>,
    icons: &ChannelIcons,
    docked: bool,
) -> Div {
    let now = minute.now;
    let family = &shown.family;
    let highlighted = shown.programme(now);
    let preferred = shown.preferred_variant();
    let metadata = layout
        .text(SAIRA, 20., 30., 400.)
        .w_full()
        .text_color(layout.secondary(DIM))
        .flex()
        .items_center()
        .gap(layout.px(12.))
        .child(
            div()
                .font_weight(gpui::FontWeight(600.))
                .flex_none()
                .child(family.number().to_string()),
        )
        .child(
            div()
                .font_weight(gpui::FontWeight(600.))
                .text_color(layout.guide_text())
                .min_w_0()
                .truncate()
                .child(family.title().to_owned()),
        )
        .when(family.quality_variants().next().is_some(), |metadata| {
            metadata.child(
                quality_tags(layout, family, preferred.channel().id(), false, None).flex_none(),
            )
        })
        .when(!family.group().is_empty(), |metadata| {
            metadata.child(div().min_w_0().truncate().child(family.group().to_owned()))
        });
    let title = highlighted.map_or_else(
        || family.title().into(),
        |(_, programme)| programme_title(programme),
    );
    let heading = layout
        .text(SAIRA_PREVIEW, 66., 68.64, 700.)
        .mt(layout.px(4.))
        .truncate()
        .child(title);
    let (left, width) = panel_bounds(layout, docked);
    let number = family.number();
    let preview = layout
        .rect(
            left,
            PREVIEW_TOP,
            width,
            layout.band_bottom() - PREVIEW_TOP - 12.,
        )
        .debug_selector(move || preview_selector(number))
        .flex()
        .flex_col()
        // A short Desktop band drops the later rows, then the description.
        .when(layout.profile != super::Profile::Tv, |preview| {
            preview.overflow_hidden()
        });
    let preview = if docked {
        preview.child(
            div()
                .flex()
                .items_center()
                .gap(layout.px(24.))
                .child(plate(
                    layout,
                    Plate::Preview,
                    family.number(),
                    false,
                    family_icon(family).and_then(|icon| icons.get(icon)),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(metadata)
                        .child(heading),
                ),
        )
    } else {
        preview.child(metadata).child(heading)
    };
    let meter = layout
        .text(SAIRA, 20., 24., 400.)
        .h(layout.px(30.))
        .mt(layout.px(10.))
        .text_color(layout.secondary(DIM))
        .flex()
        .items_center()
        .gap(layout.px(14.));
    let Some((source, programme)) = highlighted else {
        return preview.child(meter.child(NO_GUIDE_DATA));
    };
    let starts = programme.starts_at();
    let ends = programme.ends_at();
    let meter = match preview_timing(programme, now.to_utc()) {
        PreviewTiming::Live { minutes_left, .. } => meter
            .child(clock_time(starts))
            .child(
                div()
                    .relative()
                    .w(layout.px(264.))
                    .h(layout.px(6.))
                    .rounded_full()
                    .bg(rgba(FAINT))
                    .child(
                        layout
                            .rect(
                                0.,
                                0.,
                                264. * sparrow_tv_guide::time::elapsed_fraction(
                                    programme,
                                    minute.meter_time(),
                                ) as f32,
                                6.,
                            )
                            .rounded_l(layout.px(3.))
                            .bg(rgb(ICE)),
                    ),
            )
            .child(clock_time(ends))
            .child(
                div()
                    .font_weight(gpui::FontWeight(600.))
                    .text_color(layout.guide_text())
                    .child(format!("{minutes_left} min left")),
            ),
        PreviewTiming::Upcoming {
            in_minutes,
            duration_minutes,
        } => meter
            .child(
                div().flex().gap(layout.px(5.)).child("Starts").child(
                    div()
                        .text_color(layout.guide_text())
                        .child(clock_time(starts)),
                ),
            )
            .child(div().text_color(layout.secondary(super::MUTE)).child("·"))
            .child(
                div()
                    .font_weight(gpui::FontWeight(600.))
                    .text_color(layout.guide_text())
                    .child(format!("in {}", duration(in_minutes))),
            )
            .child(
                div()
                    .text_color(layout.secondary(super::MUTE))
                    .child(format!("· {}", duration(duration_minutes))),
            ),
        PreviewTiming::Ended { duration_minutes } => meter
            .child(
                div().flex().gap(layout.px(5.)).child("Ended").child(
                    div()
                        .text_color(layout.guide_text())
                        .child(clock_time(ends)),
                ),
            )
            .child(
                div()
                    .text_color(layout.secondary(super::MUTE))
                    .child(format!("· {}", duration(duration_minutes))),
            ),
    };
    let later = following_programmes(source, programme).map(|later| {
        layout
            .text(SAIRA, 20., 20., 400.)
            .h(layout.px(34.))
            .border_t(layout.px(1.))
            .border_color(rgba(FAINT))
            .flex()
            .items_center()
            .gap(layout.px(12.))
            .child(
                div()
                    .w(layout.px(72.))
                    .flex_none()
                    .font_weight(gpui::FontWeight(600.))
                    .text_color(rgb(ICE))
                    .child(clock_time(later.starts_at())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight(600.))
                    .child(programme_title(later)),
            )
            .child(div().text_color(layout.secondary(DIM)).child(duration(
                (later.ends_at() - later.starts_at()).num_minutes(),
            )))
    });
    preview
        .child(meter)
        .child(
            layout
                .text(SAIRA, 20., 26., 400.)
                .h(layout.px(52.))
                .w(layout.px(768.))
                .mt(layout.px(12.))
                .text_color(layout.secondary(DIM))
                .whitespace_normal()
                .line_clamp(2)
                .when(description.is_some_and(|text| !text.is_empty()), |line| {
                    line.debug_selector(|| DESCRIPTION_SELECTOR.to_owned())
                })
                .child(description.cloned().unwrap_or_default()),
        )
        .child(div().mt(layout.px(18.)).children(later))
}

fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}
