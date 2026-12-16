use super::{INK, Layout};
use rune::{Beat, Color, Curve, Easing, El, Sequence, Spring, Transition, el};
use sparrow_installed_catalog::GuideBackdrop;

fn hsl(hue: f32, saturation: f32, lightness: f32) -> Color {
    let channel = |offset: f32| {
        let k = (offset + hue * 12.).rem_euclid(12.);
        let c = lightness
            - saturation * lightness.min(1. - lightness) * (k - 3.).min(9. - k).clamp(-1., 1.);
        (c * 255.).round() as u8
    };
    Color::srgb_u8(channel(0.), channel(8.), channel(4.))
}

/// Crossfades when the viewer picks another backdrop. A new channel's tint flows
/// through the same glows.
pub(super) fn render(s: &crate::Guide, l: Layout, still: bool) -> El {
    let choice = s.backdrop();
    let root = el().absolute(0., 0.).w_full().h_full();
    if choice == GuideBackdrop::Flat {
        return root;
    }
    let across = l.width / 1920.;
    let tint = s.band.tint.filter(|_| choice == GuideBackdrop::ChannelTint);
    let (primary, secondary) = match tint {
        Some(h) => (
            hsl(
                h,
                if (0.14..0.25).contains(&h) {
                    0.46
                } else {
                    0.54
                },
                0.37,
            ),
            hsl(h + 1. / 12., 0.42, 0.22),
        ),
        None => (Color::srgb(0x59487d), Color::srgb(0x392c58)),
    };
    let mut layer = l
        .rect(0., 0., l.width, l.height)
        .key(format!("wash-{choice:?}"))
        .fill(Color::srgb(INK))
        .linear_gradient(
            165_f32.to_radians(),
            [(0., Color::srgb(0x221e38)), (1., Color::srgb(0x0d0b19))],
        );
    if !still {
        layer = layer.transition(Transition::opacity()).transition_motion(
            Curve::tween(0.32, Easing::EASE_OUT),
            Curve::tween(0.32, Easing::EASE_OUT),
        );
    }
    const HIGH: &[Beat] = &[
        Beat::new(0.),
        Beat::new(19.).translate(-340., 126.),
        Beat::new(38.),
    ];
    const LOW: &[Beat] = &[
        Beat::new(0.),
        Beat::new(23.).translate(238., -70.),
        Beat::new(46.),
    ];
    const EDGE: &[Beat] = &[
        Beat::new(0.).opacity(0.),
        Beat::new(15.5).translate(168., 0.),
        Beat::new(31.).opacity(0.),
    ];
    let drift = choice == GuideBackdrop::AuroraDrift && !still;
    for (x, y, w, h, color, alpha, beats) in [
        (900., -380., 1300., 720., primary, 0.48, HIGH),
        (-420., l.height - 540., 1100., 700., secondary, 0.55, LOW),
        (
            760.,
            l.height - 180.,
            820.,
            440.,
            Color::srgb(0x554569),
            0.24,
            EDGE,
        ),
    ]
    .into_iter()
    .take(if drift { 3 } else { 2 })
    {
        let w = w * across;
        let mut glow = l
            .rect(x * across - 550., y - 550., w + 1100., h + 1100.)
            .radial_gradient(
                [0.5, 0.5],
                [l.px(w / 2. + 550.), l.px(h / 2. + 550.)],
                [
                    (0., color.alpha(alpha * 0.9)),
                    (0.3, color.alpha(alpha * 0.8)),
                    (0.55, color.alpha(alpha * 0.36)),
                    (0.8, color.alpha(alpha * 0.04)),
                    (1., color.alpha(0.)),
                ],
            );
        if !still {
            glow = glow.motion(Spring::new(1., 0.));
        }
        if drift {
            glow = glow.sequence(Sequence::new(beats).repeating().fps(10.));
        }
        layer = layer.child(glow);
    }
    root.child(layer)
}
