use super::{
    channel_icon::{Plate, family_icon, plate},
    layout::GUTTER,
    *,
};
use rune::{Color, el};
use sparrow_tv_guide::{
    preview::{PreviewTiming, following_programmes, preview_timing},
    time::elapsed_fraction,
};

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let docked = s.playback.shown().is_some();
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
        render_preview(s, l, docked)
    });

    l.rect(0., 0., l.width, l.band_bottom()).child(preview_el)
}

fn render_preview(s: &Guide, l: Layout, docked: bool) -> El {
    let top = l.m.dock[1] - l.origin[1];
    let height = l.m.dock[3] - if docked { layout::DOCK_CAPTION } else { 0. };
    let left = if docked { l.dock_preview_x() } else { GUTTER };
    let width = l.width - GUTTER - left;
    let padding = if height < 220. { 12. } else { page::GAP };
    let mut band = l
        .rect(left, top, width, height)
        .radius(l.px(page::RADIUS))
        .linear_gradient(
            1.9,
            [
                (0., l.surface(0x243650)),
                (0.65, l.surface(CELL)),
                (1., l.surface(0x312645)),
            ],
        );
    let Some(f) = s.displayed_preview_family() else {
        return el();
    };
    let icon = family_icon(f).and_then(|i| s.icons.get(i));
    let mut x = padding;
    if !docked {
        let scale = ((height - 2. * padding) / 207.).min(1.);
        let mut art = l;
        art.geometry.unit *= scale;
        band = band.child(
            plate(art, Plate::Poster, f.number(), false, icon)
                .key("poster")
                .absolute(l.px(x), l.px((height - scale * 207.) / 2.)),
        );
        x += scale * 276. + padding;
    }
    let w = width - x - padding;
    let current = s.displayed_programme();
    let y = if let Some((source, programme)) = current {
        let lines = following_programmes(source, programme).take(6).count();
        let description = if s.band.description.is_some() {
            65.
        } else {
            0.
        };
        ((height - 145. - description - 34. * lines as f32) / 2.).max(padding)
    } else {
        (height - 144.) / 2.
    };
    let height = height - y - 12.;
    let dim = l.secondary(DIM);
    let inset = if docked && w >= 620. { 144. } else { 0. };
    let mut preview = l.rect(x, y, w, height).key("preview").clip_soft(0.);
    if inset > 0. {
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
        .children(current.map(|_| {
            l.text(f.title().to_owned(), SAIRA, 22., 30., 600.)
                .truncate()
                .shrink()
        }));
    let preferred = f
        .preferred_variant(s.screen.variant_preferences())
        .channel();
    let channels = f.variants().iter().map(|row| row.channel());
    meta = meta.children(board::quality_tags(l, channels, preferred, false));
    if !f.group().is_empty() {
        meta = meta.child(
            l.text(f.group().to_owned(), SAIRA, 20., 30., 400.)
                .truncate()
                .shrink()
                .color(dim),
        );
    }
    let title = current.map_or_else(|| f.title().to_owned(), |(_, p)| programme_title(p));
    preview = preview.child(meta).child(
        l.text(title, SAIRA_PREVIEW, 66., 68.64, 700.)
            .absolute(l.px(inset), l.px(34.))
            .size(l.px((w - inset).max(0.)), l.px(68.64))
            .truncate(),
    );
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
                let length = (w - 260.).clamp(44., 264.);
                let pw = length * frac;
                let r = l.px(3.);
                let right_r = if pw >= length - 3. { r } else { 0. };
                meter
                    .child(detail(start))
                    .child(
                        el().size(l.px(length), l.px(6.))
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
                    .child(l.text(
                        board::minutes_left_label(minutes_left, l.language),
                        SAIRA,
                        20.,
                        24.,
                        600.,
                    ))
            }
            PreviewTiming::Upcoming {
                in_minutes,
                duration_minutes,
            } => meter
                .child(detail(say!(
                    l.language,
                    "Starts  {start}  ·",
                    "Börjar  {start}  ·"
                )))
                .child(l.text(
                    say!(l.language, "in {}", "om {}", duration(in_minutes)),
                    SAIRA,
                    20.,
                    24.,
                    600.,
                ))
                .child(detail(format!("· {}", duration(duration_minutes)))),
            PreviewTiming::Ended { duration_minutes } => meter.child(detail(say!(
                l.language,
                "Ended  {end}  ·  {}",
                "Slutade  {end}  ·  {}",
                duration(duration_minutes)
            ))),
        };
        if let Some(description) = &s.band.description
            && height >= meter_y + 66.
        {
            preview = preview.child(
                l.rect(0., meter_y + 40., w.min(768.), 52.).child(
                    l.text(description.clone(), SAIRA, 20., 26., 400.)
                        .w_full()
                        .max_lines(if height >= meter_y + 92. { 2 } else { 1 })
                        .color(dim),
                ),
            );
        }
        let later_y = if s.band.description.is_none() {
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
        meter = meter.child(detail(NO_GUIDE_DATA.get(l.language).to_owned()));
    }
    band.child(preview.child(meter).instant_changes())
}

pub(super) fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}
