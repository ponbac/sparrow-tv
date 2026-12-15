use super::*;
const RING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 136 136"><path d="M68 1.5 A66.5 66.5 0 0 1 134.5 68" fill="none" stroke="white" stroke-width="2.5" stroke-linecap="round"/></svg>"#;
static ARC: LazyLock<Pixels> = LazyLock::new(|| icons::mask(RING, 192));
pub(super) fn field(l: Layout, p: &PlaybackUi, w: f32, h: f32) -> El {
    let (d, scale, size) = if p.fullscreen() {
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
    let mut field = l
        .rect(0., 0., w, h)
        .key("tuning")
        .center()
        .transition(Transition::asymmetric(
            Transition::identity(),
            Transition::opacity(),
        ))
        .transition_motion(
            Curve::tween(0.16, Easing::EASE_OUT),
            Curve::tween(0.16, Easing::EASE_OUT),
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
    }
    let label = if stage == Stage::Reconnecting {
        field = field.child(
            l.rect(0., 0., w, h * 0.1)
                .gradient(Color::TRANSPARENT, color.alpha(0.16))
                .looping(LoopSpec::slide(period, [0., -1.], [0., 10.])),
        );
        format!("Reconnecting · attempt {}", p.state.recovery_attempts)
    } else {
        stage.label().into()
    };
    field.child(
        rune::col()
            .center()
            .gap(l.px(16.))
            .child(
                el().size(l.px(d), l.px(d))
                    .center()
                    .radius(l.px(d / 2.))
                    .border(l.px(2.5), Color::srgba(FAINT))
                    .child(
                        l.icon(&ARC, d, color)
                            .absolute(0., 0.)
                            .looping(LoopSpec::rotation(period / 3.)),
                    )
                    .child(signal_mark::waves(l, color, scale, true)),
            )
            .child(
                l.text(label, SAIRA, size, size + 6., 500.)
                    .truncate()
                    .max_w(l.px(w)),
            ),
    )
}
