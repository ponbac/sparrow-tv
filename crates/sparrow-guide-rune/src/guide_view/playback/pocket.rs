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
                .child(l.text("Zippa".to_owned(), SAIRA_TITLE, 30., 36., 700.)),
        )
        .child(
            l.rect(ix, iy, iw, ih.min(h)).center_y().child(
                col()
                    .w_full()
                    .gap(l.px(6.))
                    .child(
                        l.text(
                            text("Pick a channel", "Välj en kanal"),
                            SAIRA_TITLE,
                            28.,
                            34.,
                            650.,
                        )
                        .truncate(),
                    )
                    .child(
                        l.text(
                            text(
                                "Tap a row to start watching.",
                                "Tryck på en rad för att titta.",
                            ),
                            SAIRA,
                            21.,
                            28.,
                            400.,
                        )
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
    let opens_watch = s.portrait(l.profile) && pocket.mode == layout::PocketMode::Guide;
    let mut dock = l
        .rect(x, y - 5., w, h + 5.)
        .key("player-dock")
        .role("button")
        .label(
            if opens_watch {
                text("Watch", "Titta")
            } else {
                FULLSCREEN
            }
            .get(l.language),
        )
        .pressable()
        .on_press(Guide::press_pocket_picture)
        .child(l.rect(0., 0., w, 5.).fill(p.stage().color()));
    if p.dock_focus && l.focus_visible {
        dock = dock.border(l.px(3.), Color::srgb(ACCENT));
    } else {
        dock = dock
            .border(l.px(2.), Color::TRANSPARENT)
            .hover_border(Color::srgb(ACCENT));
    }
    root = root.child(dock);
    if pocket.mode == layout::PocketMode::Watch
        && let Some(stage) = pocket.watch
    {
        return watch(root, s, station, stage);
    }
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
            l.text(station.name.to_owned(), SAIRA, 22., 28., 600.)
                .shrink()
                .truncate(),
        );
    if stage != Stage::Playing {
        line = line.child(
            l.text(
                stage.short_label().get(l.language).to_uppercase(),
                SAIRA,
                15.,
                22.,
                700.,
            )
            .color(stage.color())
            .fill(stage.color().alpha(0.16))
            .px(l.px(6.)),
        );
    }
    l.rect(x, y, w, h)
        .center_y()
        .clip_soft(0.)
        .key("player-info")
        .on_press(Guide::press_pocket_picture)
        .child(
            col()
                .w_full()
                .gap(l.px(8.))
                .child(line)
                .child(
                    l.text(
                        station.programme.unwrap_or(station.name).to_owned(),
                        SAIRA_TITLE,
                        28.,
                        36.,
                        650.,
                    )
                    .truncate(),
                )
                .child(match p.feedback(l.language) {
                    Some(feedback) => l
                        .text(feedback, SAIRA, 19., 26., 500.)
                        .truncate()
                        .color(l.secondary(DIM)),
                    None => meter(s, station, w, false),
                }),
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
            station.remaining.clone().unwrap_or_default(),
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
                    l.text(station.name.to_owned(), SAIRA, 21., 26., 500.)
                        .color(dim)
                        .truncate(),
                )
                .child(
                    l.text(
                        station.programme.unwrap_or(station.name).to_owned(),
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
                    board::quality_chip(l, v.quality(), selected, false)
                        .control_hover()
                        .pressable()
                        .on_press(move |s: &mut Guide| s.tune_quality(id.clone())),
                );
            }
        }
        head = head.child(chips);
    }
    let feedback = p.feedback(l.language);
    let line = if let Some(feedback) = &feedback {
        l.text(feedback.clone(), SAIRA, 21., 28., 500.)
            .truncate()
            .color(if stage == Stage::Failed {
                stage.color()
            } else {
                l.guide_text()
            })
    } else {
        let meta = if stage == Stage::Playing {
            p.station()
                .and_then(|sub| sub.family.variants().first())
                .map_or("", |ch| ch.group())
        } else {
            stage.label().get(l.language)
        };
        let mut line = row().center_y().gap(l.px(10.)).child(
            l.text(meta.to_owned(), SAIRA, 21., 28., 500.)
                .max_w(l.px(w * 0.5))
                .truncate()
                .color(dim),
        );
        if let Some(next) = p.station().and_then(|sub| sub.next(s.now.to_utc())) {
            line = line.child(
                l.text(
                    say!(
                        l.language,
                        "Next {} {}",
                        "Härnäst {} {}",
                        clock_time(next.starts_at()),
                        next.title()
                    ),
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
        line
    };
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
    let actions = p.more_actions();
    let pip = actions.contains(&Control::PictureInPicture);
    let size = if pip {
        ((w - 70.) / 7.).clamp(24., 68.)
    } else {
        ((w - 50.) / 6.).clamp(24., 68.)
    };
    let button = |control, name: Text, icon: &Pixels| {
        let active = matches!(
            (control, p.menu),
            (Control::More, Some(PlayerMenu::More(_)))
                | (Control::AudioTrack, Some(PlayerMenu::Audio(_)))
        );
        let mut b = el()
            .key(corner::control_key(name))
            .role("button")
            .label(name.get(l.language))
            .size(l.px(size), l.px(size))
            .radius(l.px(size / 2.))
            .center()
            .pressable()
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
            b = b.fill(l.surface(CELL_ELAPSED)).control_hover();
        }
        b
    };
    let mut bar = l.rect(x, y, w, h).center_y().gap(l.px(10.));
    if p.actions().contains(&Control::Restart) {
        bar = bar.child(
            button(Control::Restart, corner::RETRY, &RESTART)
                .w(l.px(size + 90.))
                .gap(l.px(8.))
                .child(l.text(corner::RETRY, SAIRA, 21., 26., 600.)),
        );
    }
    if actions.contains(&Control::Mute) {
        bar = bar
            .child(if p.stage() == Stage::Paused {
                button(Control::Transport, corner::RESUME, &PLAY)
            } else {
                button(Control::Transport, corner::PAUSE_NAME, &PAUSE)
            })
            .child(if p.state.controls.muted {
                button(Control::Mute, corner::UNMUTE, &MUTED)
            } else {
                button(Control::Mute, corner::MUTE, &VOLUME)
            });
    }
    if actions.contains(&Control::AudioTrack) {
        bar = bar.child(button(Control::AudioTrack, corner::AUDIO_NAME, &AUDIO));
    }
    let status = p
        .selected_audio_track()
        .map(|t| t.display_name())
        .unwrap_or_default();
    bar = bar.child(
        l.text(status.to_owned(), SAIRA, 19., 24., 400.)
            .grow(1.)
            .min_w(0.)
            .truncate()
            .color(l.secondary(DIM)),
    );
    if pip {
        bar = bar.child(button(
            Control::PictureInPicture,
            corner::PICTURE_IN_PICTURE,
            &PIP,
        ));
    }
    bar = bar
        .child(button(Control::Fullscreen, FULLSCREEN, &EXPAND))
        .child(button(Control::More, corner::MORE_NAME, &MORE));
    if actions.contains(&Control::Stop) {
        bar = bar.child(button(Control::Stop, corner::STOP_NAME, &STOP));
    }
    bar
}

fn watch(mut root: El, s: &Guide, station: &Station, watch: layout::WatchGeometry) -> El {
    use sparrow_core::ChannelDirection::{Next, Previous};
    let l = s.layout;
    let p = &s.playback;
    let inset = |[x, y, w, h]: [f32; 4]| {
        [
            x + layout::POCKET_GUTTER,
            y,
            w - 2. * layout::POCKET_GUTTER,
            h,
        ]
    };
    let [x, y, w, h] = inset(watch.masthead);
    root = root.child(
        l.rect(x, y, w, h)
            .key("watch")
            .center_y()
            .gap(l.px(12.))
            .child(signal_mark::waves(l, Color::srgb(ACCENT), 0.9, false))
            .child(
                l.text("Zippa".to_owned(), SAIRA_TITLE, 32., 36., 700.)
                    .grow(1.),
            )
            .child(
                el().key("watch-search")
                    .role("button")
                    .label(SEARCH.get(l.language))
                    .size(l.px(64.), l.px(64.))
                    .radius(l.px(32.))
                    .fill(l.surface(CELL))
                    .center()
                    .pressable()
                    .on_press(|s: &mut Guide, tx: &mut Tx| {
                        s.leave_watch();
                        s.open_search(tx);
                    })
                    .child(l.icon(&icons::SEARCH, 26., l.guide_text())),
            )
            .children(p.cast.available().then(|| cast::button(l, p)))
            .child(l.text(
                s.now.format("%H:%M").to_string(),
                SAIRA_CLOCK,
                28.,
                36.,
                600.,
            )),
    );
    let controls = inset(watch.controls);
    root = root
        .child(details(s, station, inset(watch.lower_third)))
        .child(bar(l, p, controls));
    let [x, y, w, h] = inset(watch.details);
    let mut list = col()
        .absolute(l.px(x), l.px(y))
        .size(l.px(w), l.px(h))
        .key(format!("watch-details-{}", station.identity))
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.)
        .gap(l.px(14.));
    if let Some(event) = s.home.state.playing_event() {
        let press = |s: &mut Guide, index, tx: &mut Tx| {
            s.activate_player(Control::Choice(index), tx);
        };
        let choices = home::choices(s, l, event, None, press);
        list = list.child(el().w_full().scroll_x().child(choices));
    }
    if let Some(sub) = p.station() {
        let now = s.now.to_utc();
        let current = sub.current(now);
        if let Some(description) = current.and_then(|slot| slot.description()) {
            list = list.child(
                l.text(description.to_owned(), SAIRA, 24., 34., 400.)
                    .w_full()
                    .wrap(),
            );
        } else if current.is_none() {
            list = list.child(
                l.text(NO_GUIDE_DATA, SAIRA, 21., 32., 400.)
                    .color(l.secondary(DIM)),
            );
        }
        let start = current.map_or(now, |slot| slot.ends_at());
        for (i, slot) in sub
            .schedule
            .iter()
            .flat_map(|page| page.items())
            .filter(|slot| slot.starts_at() >= start)
            .take(4)
            .enumerate()
        {
            if i == 0 {
                list = list.child(
                    l.text(text("UP NEXT", "HÄRNÄST"), SAIRA, 18., 24., 700.)
                        .color(l.secondary(DIM)),
                );
            }
            let minutes = (slot.ends_at() - slot.starts_at()).num_minutes();
            list = list.child(
                row()
                    .center_y()
                    .h(l.px(58.))
                    .gap(l.px(16.))
                    .child(
                        l.text(clock_time(slot.starts_at()), SAIRA_CLOCK, 22., 32., 500.)
                            .color(l.secondary(DIM)),
                    )
                    .child(
                        l.text(slot.title().to_owned(), SAIRA, 23., 32., 600.)
                            .grow(1.)
                            .truncate(),
                    )
                    .child(
                        l.text(format!("{minutes} min"), SAIRA, 22., 28., 400.)
                            .color(l.secondary(DIM)),
                    ),
            );
        }
    }
    let neighbour = |i: usize, direction, fallback: Text| {
        let title = p
            .station()
            .and_then(|sub| sub.reel[i].as_ref())
            .map_or_else(
                || fallback.get(l.language).to_owned(),
                |(n, title)| format!("{n}  {title}"),
            );
        let arrow = if i == 0 { "◀" } else { "▶" };
        el().key(format!("watch-{}", fallback.get(Language::English)))
            .role("button")
            .label(fallback.get(l.language))
            .grow(1.)
            .min_w(0.)
            .h(l.px(84.))
            .px(l.px(12.))
            .center_y()
            .gap(l.px(8.))
            .radius(l.px(14.))
            .fill(l.surface(CELL_ELAPSED))
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.zap(direction, false, tx.clock());
            })
            .child(
                l.text(arrow.to_owned(), SAIRA, 22., 28., 700.)
                    .color(Color::srgb(ACCENT)),
            )
            .child(l.text(title, SAIRA, 22., 28., 600.).truncate().shrink())
    };
    let [x, y, w, h] = inset(watch.channel_bar);
    root = root.child(list).child(
        l.rect(x, y, w, h)
            .center_y()
            .gap(l.px(12.))
            .child(neighbour(0, Previous, corner::PREVIOUS))
            .child(
                el().key("watch-guide")
                    .role("button")
                    .label(GUIDE.get(l.language))
                    .h(l.px(84.))
                    .px(l.px(26.))
                    .center()
                    .radius(l.px(42.))
                    .fill(Color::srgb(ACCENT))
                    .pressable()
                    .on_press(|s: &mut Guide, tx: &mut Tx| {
                        s.leave_watch();
                        if s.home_open() {
                            s.show_home(false, tx);
                        }
                    })
                    .child(
                        l.text(GUIDE, SAIRA, 22., 28., 650.)
                            .color(Color::srgb(ON_ACCENT)),
                    ),
            )
            .child(neighbour(1, Next, corner::NEXT)),
    );
    if let Some(menu) = p.menu {
        root = root.child(corner::menu(l, p, menu, controls));
    }
    root
}
