use super::*;
use sparrow_guide_session::icons::TUNE_RING as RING;
static ARC: LazyLock<Pixels> = LazyLock::new(|| icons::mask(RING, 192));
/// Its mark is in the middle of the part that is `clear`, from the top.
pub(super) fn field(l: Layout, p: &PlaybackUi, w: f32, h: f32, clear: f32) -> El {
    // Follow the size on screen: the field stays up while the player grows and shrinks.
    let (d, scale, size) = if h >= 540. {
        (196., 3.2, 28.)
    } else if h < 190. {
        (78., 1.2, 17.)
    } else {
        (136., 2.2, 22.)
    };
    let stage = p.stage();
    let color = stage.color();
    let period = if stage == Stage::Reconnecting {
        1.7
    } else {
        4.8
    };
    let reveal = if l.profile == layout::Profile::Tv {
        0.24
    } else {
        0.16
    };
    let mut field = l
        .rect(0., 0., w, h)
        .key("tuning")
        .instant_changes()
        .center()
        .pb(l.px(h - clear))
        .transition(Transition::asymmetric(
            Transition::identity(),
            Transition::opacity(),
        ))
        .transition_motion(
            Curve::tween(0.16, Easing::EASE_OUT),
            Curve::tween(reveal, Easing::EASE_OUT),
        );
    if p.recovery.is_none() || p.state.pending_zap.is_some() {
        field = field.linear_gradient(
            std::f32::consts::PI,
            [
                (0., Color::srgb(INK)),
                (0.46, Color::srgb(CELL_ELAPSED)),
                (1., Color::srgb(INK)),
            ],
        );
    } else if stage == Stage::Failed {
        field = field.fill(Color::srgb(INK).alpha(0.45));
    }
    let label = if stage == Stage::Reconnecting {
        field = field.child(
            l.rect(0., 0., w, h * 0.1)
                .gradient(Color::TRANSPARENT, color.alpha(0.16))
                .looping(LoopSpec::slide(period, [0., -1.], [0., 10.])),
        );
        say!(
            l.language,
            "Reconnecting · attempt {}",
            "Återansluter · försök {}",
            p.state.recovery_attempts
        )
    } else if stage == Stage::Failed
        && !p.fullscreen()
        && !l.compact_pocket()
        && let Some(reason) = p.feedback(l.language)
    {
        // Only here is the reason not already beside the picture.
        reason
    } else {
        stage.label().get(l.language).to_owned()
    };
    let mut mark = el()
        .size(l.px(d), l.px(d))
        .center()
        .radius(l.px(d / 2.))
        .border(l.px(2.5), Color::srgba(FAINT));
    mark = if stage == Stage::Failed {
        mark.child(signal_mark::lost(l, scale))
    } else {
        mark.child(
            l.icon(&ARC, d, color)
                .absolute(0., 0.)
                .looping(LoopSpec::rotation(period / 3.)),
        )
        .child(signal_mark::waves(l, color, scale, true))
    };
    field.child(
        rune::col().center().gap(l.px(16.)).child(mark).child(
            l.text(label, SAIRA, size, size + 6., 500.)
                .max_lines(2)
                .align(rune::Align::Center)
                .max_w(l.px(w - 40.)),
        ),
    )
}

/// The dock glows once when its first picture arrives.
pub(super) fn lock(l: Layout, p: &PlaybackUi) -> Option<El> {
    const GLOW: &[Beat] = &[
        Beat::new(0.),
        Beat::new(0.8)
            .opacity(0.)
            .easing(Easing::cubic(0.25, 0.46, 0.45, 0.94)),
    ];
    p.landing.as_ref()?;
    let [x, y, w, h] = l.m.dock;
    Some(
        l.rect(x, y, w, h)
            .key("dock-lock")
            .radius(l.px(picture_radius(l)))
            .fill(Color::srgb(INK))
            .shadow(0., l.px(44.), Color::srgb(ACCENT).alpha(0.43))
            .sequence(Sequence::new(GLOW)),
    )
}
