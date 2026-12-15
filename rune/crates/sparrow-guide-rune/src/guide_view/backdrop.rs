use super::Layout;
use rune::{Color, El, el};
pub(super) fn render(l: Layout) -> El {
    let across = l.width / 1920.;
    let mut root = el().linear_gradient(
        165_f32.to_radians(),
        [(0., Color::srgb(0x221e38)), (1., Color::srgb(0x0d0b19))],
    );
    for (x, y, w, h, color, alpha) in [
        (900., -380., 1300., 720., 0x59487d, 0.48),
        (-420., l.height - 540., 1100., 700., 0x392c58, 0.55),
    ] {
        let w = w * across;
        let color = Color::srgb(color);
        root = root.child(
            l.rect(x * across - 550., y - 550., w + 1100., h + 1100.)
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
                ),
        );
    }
    root
}
