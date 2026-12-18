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
        let [dx, dy, dw, dh] = l.m.dock;
        let band_bottom = l.band_bottom();
        // Keep the ambient halo tightly around the docked picture (strictly within the dock
        // column and upper band, <16% viewport area) so ambient shifts never overlap the
        // preview text, never touch the channel board, and never trigger full-scene scroll scans.
        let right_limit = (l.dock_preview_x() - 18.).max(dx + dw);
        let rects = [
            [
                (dx - 80.).max(0.),
                (dy - 60.).max(0.),
                (dw * 0.72).min(right_limit),
                (dh * 0.85).min(band_bottom),
            ],
            [
                (dx + dw * 0.42).min(right_limit),
                (dy - 60.).max(0.),
                (right_limit - (dx + dw * 0.42)).max(1.),
                (dh * 0.92).min(band_bottom),
            ],
            [
                (dx - 60.).max(0.),
                (dy + dh * 0.52).min(band_bottom),
                (right_limit - (dx - 60.).max(0.)).max(1.),
                (band_bottom - (dy + dh * 0.52)).max(1.),
            ],
        ];
        let curve = Curve::tween(0.45, Easing::EASE_OUT);
        for (i, ([gx, gy, gw, gh], live)) in rects.into_iter().zip(&self.0).enumerate() {
            let glow =
                l.rect(gx, gy, gw, gh)
                    .clip_fade(l.px(140.), l.px(110.), l.px(140.), l.px(110.));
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
