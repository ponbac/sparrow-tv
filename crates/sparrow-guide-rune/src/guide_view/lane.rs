use super::*;
use rune::{Color, Curve, Drag, Easing, Phase, Tx, el};
use sparrow_tv_guide::guide_screen::{GuideMode, GuideScreen, LaneFocus, ScreenFocus};

pub(crate) fn index(focus: LaneFocus) -> Option<usize> {
    match focus {
        LaneFocus::All => Some(0),
        LaneFocus::Group(i) => Some(i + 1),
        _ => None,
    }
}

/// The group to keep in view: the focused one, or else the selected one.
pub(crate) fn current(screen: &GuideScreen) -> LaneFocus {
    match screen.focus() {
        ScreenFocus::GroupLane(lane) if index(lane).is_some() => lane,
        _ => screen.selected_lane(),
    }
}

/// Scrolls the group lane, or the Timeline's rail, to one of its groups.
pub(crate) fn reveal(screen: &GuideScreen, lane: LaneFocus, tx: &mut Tx) {
    if let Some(i) = index(lane) {
        let prefix = match screen.mode() {
            GuideMode::Now => "lane",
            GuideMode::Timeline => "timeline-group",
        };
        tx.scroll_into_view(format!("{prefix}-{i}"));
    }
}

fn pressed(rect: El, target: LaneFocus) -> El {
    rect.on_press(move |s: &mut Guide, tx: &mut Tx| {
        s.activate_control(ScreenFocus::GroupLane(target), tx);
    })
    .pressable()
}

fn control(rect: El, target: LaneFocus, focused: bool) -> El {
    let rect = pressed(rect, target);
    if focused {
        rect.fill(Color::srgb(ACCENT))
    } else {
        rect.control_hover()
    }
}

pub(crate) fn view_switch(l: Layout, rect: El, mode: GuideMode, focused: bool) -> El {
    let mut switch = control(
        rect.key("view-switch")
            .radius(l.px(25.))
            .center_y()
            .px(l.px(4.))
            .gap(l.px(2.)),
        LaneFocus::Phase,
        focused,
    );
    if !focused {
        switch = switch
            .border(l.px(1.5), Color::srgba(FAINT))
            .hover_border(Color::srgba(HOVER_EDGE));
    }
    for (key, label, icon, active) in [
        ("view-switch-now", NOW, &icons::NOW, mode == GuideMode::Now),
        (
            "view-switch-timeline",
            text("Timeline", "Tablå"),
            &icons::TIMELINE,
            mode == GuideMode::Timeline,
        ),
    ] {
        let ink = match (focused, active) {
            (true, true) => Color::srgb(ACCENT),
            (true, false) => Color::srgb(ON_ACCENT),
            (false, true) => l.guide_text(),
            _ => l.secondary(DIM),
        };
        let mut segment = el()
            .key(key)
            .w(0.)
            .grow(1.)
            .h(l.px(42.))
            .gap(l.px(8.))
            .center()
            .radius(l.px(21.))
            .child(l.icon(icon, 18., ink))
            .child(l.text(label, SAIRA, 18., 26., 600.).color(ink));
        if active {
            segment = segment.fill(if focused {
                Color::srgb(ON_ACCENT)
            } else {
                l.surface(CELL_ELAPSED)
            });
        }
        switch = switch.child(segment);
    }
    switch
}

pub(super) const NOW: Text = text("Now", "Nu");
/// The channels of every group.
pub(super) const ALL: Text = text("All", "Alla");

pub(crate) fn choose_groups(l: Layout, rect: El, focused: bool) -> El {
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    control(
        rect.key("choose-groups")
            .radius(l.px(25.))
            .center()
            .gap(l.px(9.)),
        LaneFocus::ChooseGroups,
        focused,
    )
    .child(l.icon(&icons::CHOOSE_GROUPS, 21., ink))
    .child(l.text(CHOOSE_GROUPS, SAIRA, 20., 28., 600.).color(ink))
}

/// Where a drag has asked the lane to scroll, ahead of its real offset until the
/// next frame, and the furthest it can go.
pub(crate) struct Grab {
    offset: f32,
    max: f32,
}

/// Every pointer event moves the lane by its own travel: a mouse or finger sends
/// several between two frames, and the lane's offset only updates once a frame.
/// The target is clamped so that turning back at an end moves the lane at once.
fn drag(s: &mut Guide, d: &mut Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            tx.stop_scroll("lane");
            tx.read_scroll_offset("lane", |s: &mut Guide, pos, tx| {
                s.lane_grab = pos.map(|pos| Grab {
                    offset: pos.offset[0],
                    max: pos.max[0],
                });
                tx.live_only();
            });
        }
        Phase::Move => {
            if let Some(grab) = &mut s.lane_grab {
                grab.offset = (grab.offset + d.data - d.dx).min(grab.max).max(0.);
                d.data = d.dx;
                tx.scroll_to_instant("lane", grab.offset, 0.);
            }
        }
        Phase::Up => {
            s.lane_grab = None;
            if s.form == sparrow_guide_session::FormFactor::Handheld && d.touch() && !d.cancelled()
            {
                tx.fling("lane", [d.velocity()[0], 0.]);
            }
        }
    }
    tx.live_only();
}

pub(super) fn groups_fingerprint(screen: &GuideScreen) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    screen.generation().hash(&mut hasher);
    screen.groups().len().hash(&mut hasher);
    for g in screen.groups() {
        g.name().hash(&mut hasher);
        g.channel_count().hash(&mut hasher);
    }
    hasher.finish()
}

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let screen = &s.screen;
    let lane_focus = match l.shown_focus(screen.focus()) {
        ScreenFocus::GroupLane(target) => Some(target),
        _ => None,
    };
    let hour_slots = s.hour_focus.map(|_| {
        (
            s.now.offset().local_minus_utc(),
            s.hours()
                .into_iter()
                .map(|h| h.map(|t| t.timestamp()))
                .collect::<Vec<_>>(),
        )
    });
    let version = (
        screen.mode(),
        screen.selected_lane(),
        lane_focus,
        s.hour_focus,
        hour_slots,
        screen.viewing_instant().map(|t| t.timestamp()),
        groups_fingerprint(screen),
        s.band.slide.glides(),
        s.band.slide.is_settled(),
        l.memo_key(),
    );
    rune::memo("group-lane", version, || {
        render_inner(s, l)
            .instant_changes()
            .transition(rune::Transition::identity())
    })
}

fn render_inner(s: &Guide, l: Layout) -> El {
    let screen = &s.screen;
    let focused = |target| l.shown_focus(screen.focus()) == ScreenFocus::GroupLane(target);
    let gutter = l.lane_gutter();
    let y = (l.lane_height() - 50.) / 2.;
    let lane = l.rect(0., l.band_bottom(), l.width, l.lane_height());
    let phase = focused(LaneFocus::Phase);
    // One place for both views, so the switch holds still when pressed.
    let switch = || {
        let rect = l.rect(gutter, y, timeline::RAIL_WIDTH, 50.);
        view_switch(l, rect, screen.mode(), phase)
    };
    if screen.mode() == GuideMode::Timeline {
        return lane.child(switch());
    }
    if let Some(i) = s.hour_focus {
        return pocket::hours(s, l, i);
    }
    let right = l.width
        - gutter
        - if l.compact_pocket() {
            pocket::ACTIONS_WIDTH
        } else {
            215.
        };
    let start = gutter
        + if l.time_chips() {
            175.
        } else {
            timeline::RAIL_WIDTH + 26.
        };
    let available = (right - start).max(0.);
    let mut strip = l
        .rect(start, 0., available, l.lane_height())
        .key("lane")
        .scroll_x()
        .scroll_x_wheel(true)
        .center_y()
        .clip_soft(0.)
        .gap(l.px(4.))
        .claims_drag_axis(true)
        .on_drag(drag);
    for (i, group) in std::iter::once(None)
        .chain(screen.groups().iter().map(Some))
        .enumerate()
    {
        let target = i.checked_sub(1).map_or(LaneFocus::All, LaneFocus::Group);
        let selected = screen.selected_lane() == target;
        let active = focused(target);
        let label = group.map_or(ALL.get(l.language), |g| group_name(g.name(), l.language));
        let rect = el()
            .key(format!("lane-{i}"))
            .h(l.px(50.))
            .max_w(l.px(available))
            .radius(l.px(25.))
            .px(l.px(14.))
            .gap(l.px(8.))
            .center_y();
        let mut pill = if selected && !active {
            pressed(rect, target)
        } else {
            control(rect, target, active)
        };
        if selected && !s.band.slide.is_settled() {
            // The ink passes behind the other labels while gliding between groups.
            pill = pill.paint_order(-1);
        }
        pill = pill.child(ink(
            s,
            selected.then(|| {
                el().absolute(0., 0.)
                    .w_full()
                    .h_full()
                    .radius(l.px(25.))
                    .key(format!("ink-{i}"))
                    .fill(Color::srgb(if active { ACCENT } else { WASH }))
            }),
        ));
        let ink = if active {
            Color::srgb(ON_ACCENT)
        } else if selected {
            l.guide_text()
        } else {
            l.secondary(DIM)
        };
        pill = pill.child(
            l.text(label.to_owned(), SAIRA, 20., 28., 600.)
                .color(ink)
                .shrink()
                .truncate(),
        );
        if let Some(group) = group {
            let ink = if active {
                Color::srgba(ON_ACCENT_DIM)
            } else if selected {
                l.secondary(DIM)
            } else {
                l.secondary(MUTE)
            };
            pill = pill.child(
                l.text(group.channel_count().to_string(), SAIRA, 15., 22., 500.)
                    .color(ink),
            );
        }
        strip = strip.child(pill);
    }
    let switch = if l.time_chips() {
        let chip = control(
            l.rect(gutter, y, 150., 50.)
                .key("time-chip")
                .center()
                .gap(l.px(8.))
                .radius(l.px(25.))
                .border(l.px(1.5), Color::srgba(FAINT)),
            LaneFocus::Phase,
            phase,
        );
        let ink = if phase {
            Color::srgb(ON_ACCENT)
        } else {
            l.guide_text()
        };
        chip.child(
            l.text(
                pocket::hour_label(screen.viewing_instant(), l.language),
                SAIRA,
                20.,
                28.,
                600.,
            )
            .color(ink),
        )
        .child(l.icon(&icons::CHEVRON_DOWN, 16., ink))
    } else {
        switch()
    };
    let lane = lane.child(switch).child(strip);
    if l.compact_pocket() {
        return lane.child(pocket::actions(
            l,
            right,
            y - 2.,
            focused(LaneFocus::ChooseGroups),
        ));
    }
    let roster = choose_groups(
        l,
        l.rect(right + 25., y, 190., 50.),
        focused(LaneFocus::ChooseGroups),
    );
    lane.child(roster)
}

/// The selection's ink flies from the last selected group to this one. Every group
/// needs this layer: without it the old ink is gone before the new one can start there.
pub(super) fn ink(s: &Guide, ink: Option<El>) -> El {
    let layer = stage("ink");
    let Some(ink) = ink else {
        return layer;
    };
    let motion = if s.band.slide.glides() {
        Curve::tween(0.35, Easing::cubic(0.22, 1., 0.36, 1.)).into()
    } else {
        Anim::INSTANT
    };
    layer.child(
        ink.transition(rune::Transition::identity())
            .transition_motion(Anim::INSTANT, Anim::INSTANT)
            .matched("selected-group-ink")
            .matched_in_place()
            .matched_motion(motion),
    )
}
