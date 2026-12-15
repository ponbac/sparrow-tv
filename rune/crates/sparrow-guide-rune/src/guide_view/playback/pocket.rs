use super::*;
use layout::PocketClass;
use rune::{Tx, col};

pub(in crate::guide_view) fn idle(l: Layout) -> El {
    let [x, y, w, h] = l.m.dock;
    let Some([ix, iy, iw, ih]) = l.pocket().and_then(|p| p.info) else {
        return el();
    };
    el().w_full()
        .h_full()
        .child(
            l.rect(x, y, w, h)
                .center()
                .gap(l.px(10.))
                .radius(l.px(8.))
                .border(l.px(1.), Color::srgba(FAINT))
                .gradient(l.surface(CELL_ELAPSED), l.surface(CELL))
                .child(signal_mark::waves(l, Color::srgb(ACCENT), 0.9, false))
                .child(l.text("Zippa", SAIRA_TITLE, 30., 36., 700.)),
        )
        .child(
            l.rect(ix, iy, iw, ih.min(h)).center_y().child(
                col()
                    .w_full()
                    .gap(l.px(6.))
                    .child(
                        l.text("Pick a channel", SAIRA_TITLE, 28., 34., 650.)
                            .truncate(),
                    )
                    .child(
                        l.text("Tap a row to start watching.", SAIRA, 21., 28., 400.)
                            .color(l.secondary(DIM)),
                    ),
            ),
        )
}

pub(super) fn render(mut root: El, s: &Guide, station: &Station) -> El {
    let l = s.layout;
    let p = &s.playback;
    let [x, y, w, h] = l.m.dock;
    let Some(pocket) = l.pocket() else {
        return root;
    };
    let Some(info @ [ix, iy, iw, ih]) = pocket.info else {
        return root;
    };
    let mut dock = l
        .rect(x, y - 5., w, h + 5.)
        .key("player-dock")
        .role("button")
        .label("Fullscreen")
        .on_press(|s: &mut Guide| {
            s.toggle_fullscreen();
        })
        .child(l.rect(0., 0., w, 5.).fill(p.stage().color()));
    if p.dock_focus && l.focus_visible {
        dock = dock.border(l.px(3.), Color::srgb(ACCENT));
    } else {
        dock = dock
            .border(l.px(2.), Color::TRANSPARENT)
            .hover_border(Color::srgb(ACCENT));
    }
    root = root.child(dock);
    if pocket.class == PocketClass::Portrait {
        return root.child(portrait(s, station, info));
    }
    let controls = [ix, iy + 170., iw, (ih - 170.).clamp(0., 96.)];
    root = root
        .child(details(s, station, info))
        .child(bar(l, p, controls));
    if let Some(menu) = p.menu {
        root = root.child(corner::menu(
            l,
            p,
            menu,
            [ix, controls[1], iw.max(480.), controls[3]],
        ));
    }
    root
}

fn portrait(s: &Guide, station: &Station, [x, y, w, h]: [f32; 4]) -> El {
    let l = s.layout;
    let p = &s.playback;
    let stage = p.stage();
    let mut line = row()
        .center_y()
        .gap(l.px(10.))
        .child(signal_mark::dot(l, stage.color()))
        .child(zap::number(
            l,
            p,
            station.number,
            22.,
            28.,
            l.secondary(DIM),
        ))
        .child(
            l.text(station.name, SAIRA, 22., 28., 600.)
                .shrink()
                .truncate(),
        );
    if stage != Stage::Playing {
        line = line.child(
            l.text(stage.label().to_uppercase(), SAIRA, 15., 22., 700.)
                .color(stage.color())
                .fill(stage.color().alpha(0.16))
                .px(l.px(6.)),
        );
    }
    l.rect(x, y, w, h)
        .center_y()
        .clip_soft(0.)
        .on_press(|s: &mut Guide| {
            s.toggle_fullscreen();
        })
        .child(
            col()
                .w_full()
                .gap(l.px(8.))
                .child(line)
                .child(
                    l.text(
                        station.programme.unwrap_or(station.name),
                        SAIRA_TITLE,
                        28.,
                        36.,
                        650.,
                    )
                    .truncate(),
                )
                .child(meter(s, station, w, false)),
        )
}

fn meter(s: &Guide, station: &Station, w: f32, times: bool) -> El {
    let l = s.layout;
    let now = s.now.to_utc();
    let Some(slot) = s.playback.station().and_then(|sub| sub.current(now)) else {
        return el();
    };
    let dim = l.secondary(DIM);
    let elapsed = (now - slot.starts_at()).as_seconds_f64()
        / (slot.ends_at() - slot.starts_at()).as_seconds_f64();
    let times = times && w >= 350.;
    let width = (w - if times { 228. } else { 90. }).max(0.);
    let time = |instant| {
        l.text(clock_time(instant), SAIRA_CLOCK, 19., 26., 500.)
            .color(dim)
    };
    let mut line = row().center_y().gap(l.px(10.));
    if times {
        line = line.child(time(slot.starts_at()));
    }
    line = line.child(
        el().size(l.px(width), l.px(5.))
            .radius(l.px(2.5))
            .fill(Color::srgba(FAINT))
            .child(
                l.rect(0., 0., width * elapsed as f32, 5.)
                    .radius(l.px(2.5))
                    .fill(Color::srgb(PROGRESS)),
            ),
    );
    if times {
        line = line.child(time(slot.ends_at()));
    }
    line.child(
        l.text(
            station.remaining.as_deref().unwrap_or_default(),
            SAIRA,
            19.,
            26.,
            500.,
        )
        .color(dim),
    )
}

fn details(s: &Guide, station: &Station, [x, y, w, _]: [f32; 4]) -> El {
    let l = s.layout;
    let p = &s.playback;
    let stage = p.stage();
    let dim = l.secondary(DIM);
    let mut head = row()
        .center_y()
        .gap(l.px(12.))
        .child(
            el().size(l.px(60.), l.px(60.))
                .radius(l.px(8.))
                .center()
                .fill(Color::srgb(TALLY))
                .child(zap::number(
                    l,
                    p,
                    station.number,
                    30.,
                    32.,
                    Color::srgb(TEXT),
                )),
        )
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .child(
                    l.text(station.name, SAIRA, 21., 26., 500.)
                        .color(dim)
                        .truncate(),
                )
                .child(
                    l.text(
                        station.programme.unwrap_or(station.name),
                        SAIRA_TITLE,
                        30.,
                        36.,
                        650.,
                    )
                    .truncate(),
                ),
        )
        .child(signal_mark::dot(l, stage.color()));
    if let Some(sub) = p
        .shown_subject()
        .filter(|sub| w >= 400. && sub.family.variants().len() > 1)
    {
        let mut chips = row().gap(l.px(4.));
        for channel in sub.family.variants() {
            if let Some(v) = channel.variant() {
                let id = channel.id().clone();
                let selected = p.shown().is_some_and(|target| target.channel == id);
                chips = chips.child(
                    board::quality_chip(l, v.quality(), selected, false, false, false)
                        .hover_fill(Color::srgb(WASH))
                        .press_scale(0.94)
                        .on_press(move |s: &mut Guide| s.tune_channel(id.clone(), true)),
                );
            }
        }
        head = head.child(chips);
    }
    let meta = if stage == Stage::Playing {
        p.station()
            .and_then(|sub| sub.family.variants().first())
            .map_or("", |ch| ch.group())
    } else {
        p.feedback().unwrap_or(stage.label())
    };
    let mut line = row().center_y().gap(l.px(10.)).child(
        l.text(meta, SAIRA, 21., 28., 500.)
            .max_w(l.px(if stage == Stage::Playing { w * 0.5 } else { w }))
            .truncate()
            .color(if stage == Stage::Failed {
                stage.color()
            } else {
                dim
            }),
    );
    if stage != Stage::Failed
        && let Some(next) = p.station().and_then(|sub| sub.next(s.now.to_utc()))
    {
        line = line.child(
            l.text(
                format!("Next {} {}", clock_time(next.starts_at()), next.title()),
                SAIRA,
                21.,
                28.,
                400.,
            )
            .shrink()
            .truncate()
            .color(dim),
        );
    }
    l.rect(x, y + 14., w, 156.).child(
        col()
            .w_full()
            .gap(l.px(10.))
            .child(head)
            .child(line)
            .child(meter(s, station, w, true)),
    )
}

fn bar(l: Layout, p: &PlaybackUi, [x, y, w, h]: [f32; 4]) -> El {
    let size = ((w - 50.) / 6.).clamp(24., 68.);
    let button = |control, name: &'static str, icon: &Pixels| {
        let active = matches!(
            (control, p.menu),
            (Control::More, Some(PlayerMenu::More(_)))
                | (Control::AudioTrack, Some(PlayerMenu::Audio(_)))
        );
        let mut b = el()
            .key(format!("player-{name}"))
            .role("button")
            .label(name)
            .size(l.px(size), l.px(size))
            .radius(l.px(size / 2.))
            .center()
            .press_scale(0.93)
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.layout.focus_visible = false;
                s.activate_player(control, tx);
            })
            .child(l.icon(
                icon,
                32f32.min(size * 0.55),
                Color::srgb(if active { ON_ACCENT } else { TEXT }),
            ));
        if active {
            b = b.fill(Color::srgb(ACCENT));
        } else {
            b = b
                .fill(l.surface(CELL_ELAPSED))
                .hover_fill(Color::srgb(CELL_HOVER));
        }
        b
    };
    let mut bar = l.rect(x, y, w, h).center_y().gap(l.px(10.));
    let actions = p.more_actions();
    if p.actions().contains(&Control::Restart) {
        bar = bar.child(
            button(Control::Restart, "Retry", &RESTART)
                .w(l.px(size + 70.))
                .gap(l.px(8.))
                .child(l.text("Retry", SAIRA, 21., 26., 600.)),
        );
    }
    if actions.contains(&Control::Mute) {
        bar = bar
            .child(if p.stage() == Stage::Paused {
                button(Control::Transport, "Resume", &PLAY)
            } else {
                button(Control::Transport, "Pause", &PAUSE)
            })
            .child(if p.state.controls.muted {
                button(Control::Mute, "Unmute", &MUTED)
            } else {
                button(Control::Mute, "Mute", &VOLUME)
            });
    }
    if actions.contains(&Control::AudioTrack) {
        bar = bar.child(button(Control::AudioTrack, "Audio", &AUDIO));
    }
    let feedback = p
        .feedback()
        .filter(|_| p.stage() == Stage::Playing)
        .or_else(|| p.selected_audio_track().map(|t| t.display_name()))
        .unwrap_or_default();
    bar = bar
        .child(
            l.text(feedback, SAIRA, 19., 24., 400.)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .color(l.secondary(DIM)),
        )
        .child(button(Control::Fullscreen, "Fullscreen", &EXPAND))
        .child(button(Control::More, "More", &MORE));
    if actions.contains(&Control::Stop) {
        bar = bar.child(button(Control::Stop, "Stop", &STOP));
    }
    bar
}
