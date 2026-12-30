use super::*;
use rune::{Tx, col};
use sparrow_installed_playback::tv::TvPlaybackControls;
const HEIGHT: f32 = 144.;
const ROW: f32 = 80.;
pub(super) fn bounds(l: Layout, aspect: f32, dial: bool) -> [f32; 4] {
    let [left, top, w, h] = l.m.safe;
    let margin = if l.pocket().is_some() { 16. } else { 48. };
    let gutter = if l.pocket().is_some() { 16. } else { 56. };
    let bottom = (l.height + l.width / aspect) * 0.5;
    let y = if bottom + HEIGHT + 2. * margin <= top + h {
        bottom + margin
    } else {
        top + margin
    };
    let height = if dial && y + HEIGHT + 128. + margin <= top + h {
        HEIGHT + 128.
    } else {
        HEIGHT
    };
    [
        left + gutter,
        y,
        (w - 2. * gutter).min(if dial { 860. } else { 1040. }),
        height,
    ]
}
pub(super) fn island(l: Layout, s: &Guide, station: &Station, [x, y, w, h]: [f32; 4]) -> El {
    let p = &s.playback;
    let small = w < 740. || l.compact_pocket();
    let stacked = h > HEIGHT;
    let mut panel = l
        .rect(x, y, w, h)
        .key("player-island")
        .instant_changes()
        .fill(Color::srgb(INK).alpha(0.91))
        .clip_rounded(l.px(22.))
        .transition(Transition::opacity())
        .transition_motion(
            Curve::tween(0.28, Easing::EASE_OUT),
            Curve::tween(0.48, Easing::EASE_OUT),
        )
        .on_hover_change(|s: &mut Guide, inside, tx| {
            if !inside {
                s.playback.leave_island(tx.clock());
            }
        })
        .on_backdrop_press(|s: &mut Guide, tx: &mut Tx| s.playback.reveal(tx.clock()));
    if stacked {
        for i in 0..2 {
            panel = panel.child(
                l.rect(44., i as f32 * (64. + HEIGHT), w - 88., 64.)
                    .center_y()
                    .child(zap::neighbour(l, p, i).grow(1.)),
            );
        }
    }
    let stage = p.stage();
    let mut tag = row().center().gap(l.px(9.));
    if stage == Stage::Playing {
        tag = tag.child(signal_mark::dot(l, stage.color()));
    }
    let badge = col()
        .w(l.px(if small { 84. } else { 116. }))
        .center()
        .child(zap::number(
            l,
            p,
            station.number,
            if small { 38. } else { 48. },
            54.,
            Color::srgb(if p.dial { ACCENT } else { TEXT }),
        ))
        .child(
            tag.child(
                l.text(
                    stage.short_label(),
                    SAIRA,
                    if small { 19. } else { 23. },
                    28.,
                    600.,
                )
                .color(if stage == Stage::Failed {
                    stage.color()
                } else {
                    Color::srgb(TEXT)
                }),
            ),
        );
    let mut line = l
        .rect(0., (h - HEIGHT) / 2., w, HEIGHT)
        .center_y()
        .px(l.px(if small { 12. } else { 24. }))
        .gap(l.px(if small { 10. } else { 20. }))
        .child(badge)
        .child(el().size(l.px(2.), l.px(80.)).fill(Color::srgba(FAINT)))
        .child(identity(s, station, small));
    if p.dial {
        line = line
            .fill(Color::srgb(ACCENT).alpha(0.1))
            .child(l.rect(0., 0., 7., HEIGHT).fill(Color::srgb(ACCENT)));
        if !stacked && !small {
            line = line.child(
                col()
                    .w(l.px(240.))
                    .child(zap::neighbour(l, p, 0))
                    .child(zap::neighbour(l, p, 1)),
            );
        }
    } else {
        for control in p.actions() {
            let size = if small { 76. } else { 92. };
            line = line.child(action_button(l, p, control, size, small));
        }
    }
    panel.child(line)
}

pub(super) const RETRY: Text = text("Retry", "Försök igen");
pub(super) const PAUSE_NAME: Text = text("Pause", "Pausa");
pub(super) const RESUME: Text = text("Resume", "Fortsätt");
pub(super) const MORE_NAME: Text = text("More", "Mer");
pub(super) const MUTE: Text = text("Mute", "Stäng av ljudet");
pub(super) const UNMUTE: Text = text("Unmute", "Slå på ljudet");
pub(super) const AUDIO_NAME: Text = text("Audio", "Ljud");
pub(super) const STOP_NAME: Text = text("Stop", "Stoppa");
pub(super) const PICTURE_IN_PICTURE: Text = text("Picture in picture", "Bild i bild");
pub(super) const PREVIOUS: Text = text("Previous", "Föregående");
pub(super) const NEXT: Text = text("Next", "Nästa");

/// The same in every language.
pub(super) fn control_key(name: Text) -> String {
    format!("player-{}", name.get(Language::English))
}

/// Pause, Retry or More.
pub(super) fn action_button(l: Layout, p: &PlaybackUi, c: Control, size: f32, small: bool) -> El {
    let focused =
        (l.focus_visible && p.control == Some(c)) || (c == Control::More && p.menu.is_some());
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let (name, icon) = match c {
        Control::Restart => (RETRY, &RESTART),
        Control::Transport if p.stage() == Stage::Playing => (PAUSE_NAME, &PAUSE),
        Control::Transport => (RESUME, &PLAY),
        _ => (MORE_NAME, &MORE),
    };
    let mut button = row()
        .key(control_key(name))
        .role("button")
        .label(name.get(l.language))
        .center()
        .fill(Color::srgb(if focused { ACCENT } else { CELL_ELAPSED }))
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| {
            s.layout.focus_visible = false;
            s.playback.menu = None;
            s.activate_player(c, tx);
        })
        .child(l.icon(icon, 34., ink));
    if !focused {
        button = button.control_hover();
    }
    if c == Control::Restart && !small {
        button
            .h(l.px(size - 4.))
            .px(l.px(22.))
            .gap(l.px(12.))
            .radius(l.px(16.))
            .child(l.text(name, SAIRA, 30., 34., 600.).color(ink))
    } else {
        button.size(l.px(size), l.px(size)).radius(l.px(size / 2.))
    }
}

/// That the sound is off, or a volume that the viewer has changed.
pub(super) fn volume(l: Layout, p: &PlaybackUi, small: bool) -> Option<El> {
    if p.state.controls.muted {
        return Some(l.icon(&MUTED, 26., Color::srgb(ACCENT)));
    }
    let percent = |volume: f32| (100. * volume).round() as u8;
    let volume = percent(p.volume());
    let changed = volume != percent(TvPlaybackControls::default().volume);
    (!small && changed).then(|| {
        l.text(format!("{volume}%"), SAIRA, 26., 32., 500.)
            .color(Color::srgba(DIM))
    })
}

fn identity(s: &Guide, station: &Station, small: bool) -> El {
    let l = s.layout;
    let p = &s.playback;
    let title = station.programme.unwrap_or(station.name);
    let channel = if title.trim() == station.name.trim() {
        ""
    } else {
        station.name
    };
    let feedback = p.feedback(l.language);
    let detail = feedback.as_deref().unwrap_or(channel);
    let dim = Color::srgba(DIM);
    let mut secondary = row().center_y().gap(l.px(14.)).child(
        l.text(
            detail.to_owned(),
            SAIRA,
            if l.compact_pocket() && feedback.is_some() {
                18.
            } else if small || feedback.is_some() {
                21.
            } else {
                26.
            },
            32.,
            500.,
        )
        .grow(1.)
        .min_w(0.)
        .truncate()
        .color(dim),
    );
    secondary = secondary.children(volume(l, p, small));
    if feedback.is_none() {
        if !small && let Some(left) = &station.remaining {
            secondary = secondary.child(l.text(left.clone(), SAIRA, 26., 32., 500.).color(dim));
        }
        if !small || detail.is_empty() {
            secondary =
                secondary.child(l.text(clock_time(s.now.to_utc()), SAIRA_CLOCK, 26., 32., 600.));
        }
    }
    col()
        .grow(1.)
        .min_w(0.)
        .gap(l.px(4.))
        .child(
            l.text(
                title.to_owned(),
                SAIRA_TITLE,
                if small { 32. } else { 44. },
                50.,
                700.,
            )
            .truncate(),
        )
        .child(secondary)
}
pub(super) struct Entry<'a> {
    pub label: &'a str,
    pub icon: Option<&'a Pixels>,
    pub detail: Option<&'a str>,
    pub slider: bool,
}
impl<'a> Entry<'a> {
    pub fn choice(label: &'a str) -> Self {
        Self {
            label,
            icon: None,
            detail: None,
            slider: false,
        }
    }
    fn action(c: Control, p: &'a PlaybackUi, language: Language) -> Self {
        let (label, icon, detail) = match c {
            Control::PictureInPicture => (PICTURE_IN_PICTURE, &PIP, None),
            Control::Cast => (
                cast::CAST_TO_TV,
                &cast::CAST,
                p.cast.device().map(|device| &*device.name),
            ),
            Control::Fullscreen if !p.fullscreen() => (FULLSCREEN, &EXPAND, None),
            Control::Fullscreen => (text("Back to Guide", "Tillbaka till guiden"), &SHRINK, None),
            Control::Mute if p.state.controls.muted => (UNMUTE, &MUTED, None),
            Control::Mute => (MUTE, &VOLUME, None),
            Control::AudioTrack => (
                AUDIO_NAME,
                &AUDIO,
                p.selected_audio_track().map(|t| t.display_name()),
            ),
            Control::Quality => (
                text("Quality", "Kvalitet"),
                &QUALITY,
                p.shown().and_then(|t| t.quality).map(quality_name),
            ),
            Control::Restart => (text("Restart stream", "Starta om strömmen"), &RESTART, None),
            Control::Stop => (STOP_NAME, &STOP, None),
            Control::CopyDiagnostics => (
                p.copy
                    .label(text("Diagnostics copied", "Diagnostiken är kopierad")),
                &CLIPBOARD,
                None,
            ),
            _ => unreachable!("island control in More menu"),
        };
        Self {
            label: label.get(language),
            icon: Some(icon),
            detail,
            slider: c == Control::Mute,
        }
    }
    fn render(&self, l: Layout, index: usize, focus: bool, volume: f32) -> El {
        let ink = Color::srgb(if focus { ON_ACCENT } else { TEXT });
        let mut item = row()
            .key(format!("player-item-{index}"))
            .role("button")
            .label(self.label)
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.pick_player(index, true, tx))
            .center_y()
            .h(l.px(ROW))
            .px(l.px(16.))
            .gap(l.px(14.))
            .radius(l.px(12.));
        item = if focus {
            item.fill(Color::srgb(ACCENT))
        } else {
            item.control_hover()
        };
        if let Some(icon) = self.icon {
            item = item.child(l.icon(icon, 32., ink));
        }
        item = item.child(
            l.text(self.label.to_owned(), SAIRA, 28., 34., 600.)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .color(ink),
        );
        if let Some(detail) = self.detail {
            item = item.child(
                l.text(detail.to_owned(), SAIRA, 28., 34., 600.)
                    .max_w(l.px(180.))
                    .truncate()
                    .color(ink),
            );
        }
        if self.slider {
            let x = 156. * volume;
            let slider = el()
                .key("player-volume")
                .role("slider")
                .label(text("Volume", "Volym").get(l.language))
                .size(l.px(180.), l.px(76.))
                .group_opacity(0., 1.)
                .on_drag(|s: &mut Guide, drag, _| {
                    let fraction = ((drag.x / drag.w) * 180. - 12.) / 156.;
                    s.set_volume((fraction * 20.).round() / 20.);
                })
                .child(
                    l.rect(12., 35., 156., 6.)
                        .radius(l.px(3.))
                        .fill(ink.alpha(0.3)),
                )
                .child(l.rect(12., 35., x, 6.).radius(l.px(3.)).fill(ink))
                .child(l.rect(x, 26., 24., 24.).radius(l.px(12.)).fill(ink));
            item = item.hover_group_pointer().child(slider);
        }
        item
    }
}

pub(super) fn menu(l: Layout, p: &PlaybackUi, menu: PlayerMenu, [x, y, w, h]: [f32; 4]) -> El {
    let entries: Vec<_> = match menu {
        PlayerMenu::More(_) => p
            .more_actions()
            .into_iter()
            .map(|a| Entry::action(a, p, l.language))
            .collect(),
        PlayerMenu::Audio(_) => p
            .state
            .audio
            .iter()
            .flat_map(|a| &a.tracks)
            .map(|t| Entry::choice(t.display_name()))
            .collect(),
        PlayerMenu::Quality(_) => p
            .shown_subject()
            .into_iter()
            .flat_map(|s| s.family.variants())
            .map(|channel| {
                Entry::choice(
                    channel
                        .variant()
                        .map_or(channel.name(), |v| quality_name(v.quality())),
                )
            })
            .collect(),
        PlayerMenu::Cast(focus) => return cast::sheet(l, p, focus),
    };
    let focused = p.menu_index(menu);
    let [_, top, _, height] = l.m.safe;
    let above = y - top;
    let below = top + height - y - h;
    let rows = ((above.max(below) - 36.) / ROW) as usize;
    let strip = rows < 2;
    let width = if strip { w } else { 544f32.min(w) };
    let capacity = if strip {
        ((width - 164.) / 360.).max(1.) as usize
    } else {
        rows
    };
    let start = focused / capacity * capacity;
    let end = (start + capacity).min(entries.len());
    let height = if strip {
        ROW + 16.
    } else {
        (end - start) as f32 * ROW + 16.
    };
    let my = if strip {
        y + (h - height) / 2.
    } else if below >= above {
        y + h + 12.
    } else {
        y - height - 12.
    };
    let mut panel = l
        .rect(x + w - width, my, width, height)
        .key("player-menu")
        .fill(Color::srgb(INK).alpha(0.98))
        .radius(l.px(16.))
        .padding(l.px(8.))
        .center_y();
    let page = |target: Option<usize>, previous: bool| {
        let mut button = el().size(l.px(64.), l.px(ROW)).center();
        if let Some(i) = target {
            button = button
                .key(if previous {
                    "player-previous-page"
                } else {
                    "player-next-page"
                })
                .label(if previous { PREVIOUS } else { NEXT }.get(l.language))
                .pressable()
                .on_press(move |s: &mut Guide, tx: &mut Tx| s.pick_player(i, false, tx))
                .control_hover()
                .child(l.icon(
                    if previous {
                        &icons::CHEVRON_LEFT
                    } else {
                        &NEXT_PAGE
                    },
                    32.,
                    Color::srgb(ACCENT),
                ));
        }
        button
    };
    if entries.len() > capacity {
        panel = panel.child(page(start.checked_sub(1), true));
    }
    let mut list = if strip { row() } else { col() }.grow(1.).h_full();
    for (i, entry) in entries.iter().enumerate().take(end).skip(start) {
        let item = entry.render(l, i, i == focused, p.volume());
        list = list.child(if strip { item.grow(1.) } else { item.w_full() });
    }
    panel = panel.child(list);
    if entries.len() > capacity {
        panel = panel.child(page((end < entries.len()).then_some(end), false));
    }
    l.rect(0., 0., l.width, l.height)
        .key("player-dismiss")
        .instant_changes()
        .transition(Transition::identity())
        .transition_motion(Anim::INSTANT, Anim::INSTANT)
        .on_backdrop_press(|s: &mut Guide, tx: &mut Tx| {
            s.playback.menu = None;
            s.playback.reveal(tx.clock());
        })
        .child(panel)
}
