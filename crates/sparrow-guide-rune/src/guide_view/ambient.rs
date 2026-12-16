//! The player's three edge samples feed presentation bindings directly.
use super::Layout;
use crate::guide_surface::playback_ui::Stage;
use rune::{Color, Curve, Easing, El, Live};

#[derive(Clone, Debug)]
pub struct Ambient([Live<Color>; 3]);
impl Default for Ambient {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Live::new(Color::TRANSPARENT)))
    }
}
impl Ambient {
    pub(crate) fn sample_frame(&self, frame: &sparrow_installed_playback::tv::TvRecoveryFrame) {
        let w = frame.width as usize;
        let h = frame.height as usize;
        let average = |cells: &[usize]| {
            let mut rgb = 0;
            for component in (0..3).rev() {
                let sum: u32 = cells
                    .iter()
                    .map(|i| {
                        let x = (2 * (i % 4) + 1) * w / 8;
                        let y = (2 * (i / 4) + 1) * h / 6;
                        u32::from(frame.bgra[4 * (y * w + x) + component])
                    })
                    .sum();
                rgb = (rgb << 8) | (sum / cells.len() as u32);
            }
            rgb
        };
        self.sample([
            average(&[0, 1, 4]),
            average(&[2, 3, 7]),
            average(&[5, 6, 9, 10]),
        ]);
    }

    pub fn sample(&self, colors: [u32; 3]) {
        for (live, rgb) in self.0.iter().zip(colors) {
            let [light, a, b, _] = Color::srgb(rgb).to_oklab();
            let alpha = ((light - 0.1) / 0.22).clamp(0., 1.) * 0.48;
            let next = Color::from_oklab_mapped([
                light.clamp(0.48, 0.68),
                a * 1.15,
                b * 1.15 - 0.01,
                alpha,
            ]);
            let prev = live.get();
            if (next.r - prev.r)
                .abs()
                .max((next.g - prev.g).abs())
                .max((next.b - prev.b).abs())
                .max((next.a - prev.a).abs())
                >= 0.05
            {
                live.set(next);
            }
        }
    }
    pub(super) fn paint(&self, mut root: El, l: Layout, stage: Stage) -> El {
        let [x, y, w, h] = l.m.dock;
        let bounds = [
            [x - 200., y - 180., 620., 400.],
            [x + w - 160., y - 120., 600., 500.],
            [x - 80., y + h - 80., 760., 340.],
        ];
        let curve = Curve::tween(0.45, Easing::EASE_OUT);
        for (i, ([x, y, w, h], live)) in bounds.into_iter().zip(&self.0).enumerate() {
            let glow = l.rect(x - 200., y - 200., w + 400., h + 400.).clip_fade(
                l.px(400.),
                l.px(360.),
                l.px(400.),
                l.px(360.),
            );
            let fill = rune::el()
                .w_full()
                .h_full()
                .key(match stage {
                    Stage::Tuning => "tuning",
                    Stage::Reconnecting => "reconnecting",
                    _ => "video",
                })
                .transition(rune::Transition::opacity())
                .transition_motion(curve, curve);
            let fill = match stage {
                Stage::Tuning => fill.fill(Color::srgb(0x9075cc).alpha(0.35)),
                Stage::Reconnecting => fill.fill(Color::srgb(0x636974).alpha(0.35)),
                Stage::Playing | Stage::Paused => fill.live_fill(live.smooth_with(curve)),
                _ => return root,
            };
            root = root.child(
                glow.key(format!("ambient-{i}"))
                    .transition(rune::Transition::opacity())
                    .transition_motion(curve, curve)
                    .child(fill),
            );
        }
        root
    }
}
