use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, Div, Hsla, Rgba, div, hsla, linear_color_stop, linear_gradient,
    prelude::*, px, rgb,
};
use sparrow_installed_catalog::GuideBackdrop;

use super::{INK, Layout};

#[derive(Clone, Copy)]
struct Wash {
    strength: f32,
    drift: [f32; 3],
    primary: Hsla,
    secondary: Hsla,
}

impl Wash {
    fn new(choice: GuideBackdrop, tint: Option<f32>, elapsed: Duration) -> Self {
        let drift = [38., 46., 31.].map(|period| {
            if choice == GuideBackdrop::AuroraDrift {
                (1. - (elapsed.as_secs_f32() * std::f32::consts::TAU / period).cos()) * 0.5
            } else {
                0.
            }
        });
        let (primary, secondary) = if choice == GuideBackdrop::ChannelTint
            && let Some(hue) = tint
        {
            let saturation = if (0.14..0.25).contains(&hue) {
                0.46
            } else {
                0.54
            };
            (
                hsla(hue, saturation, 0.37, 1.),
                hsla((hue + 1. / 12.).fract(), 0.42, 0.22, 1.),
            )
        } else {
            (
                mix(rgb(0x2a6f99), rgb(0x59408b), drift[0]).into(),
                rgb(0x123d4f).into(),
            )
        };
        Self {
            strength: if choice == GuideBackdrop::Flat {
                0.
            } else {
                1.
            },
            drift,
            primary,
            secondary,
        }
    }

    fn blend(self, target: Self, t: f32) -> Self {
        Self {
            strength: self.strength + (target.strength - self.strength) * t,
            drift: std::array::from_fn(|i| self.drift[i] + (target.drift[i] - self.drift[i]) * t),
            primary: mix_hue(self.primary, target.primary, t),
            secondary: mix_hue(self.secondary, target.secondary, t),
        }
    }

    fn paint(self, layout: Layout, layer: Div, sprites: &[super::glow::Glow; 3]) -> Div {
        if self.strength == 0. {
            return layer;
        }
        // The glows keep their places across a canvas wider than television's.
        let across = layout.width / super::layout::CANVAS_WIDTH;
        let glow = |index: usize, x: f32, y, w: f32, h, mut color: Rgba, opacity| {
            color.a = opacity * self.strength;
            sprites[index].paint(layout, [x * across, y, w * across, h], 220., color)
        };
        layer
            .bg(linear_gradient(
                165.,
                linear_color_stop(mix(rgb(INK), rgb(0x13233d), self.strength), 0.),
                linear_color_stop(mix(rgb(INK), rgb(0x070c17), self.strength), 1.),
            ))
            .child(glow(
                0,
                900. - 480. * self.drift[0],
                -380. + 180. * self.drift[0],
                1300.,
                720.,
                self.primary.into(),
                0.48,
            ))
            .child(glow(
                1,
                -420. + 340. * self.drift[1],
                layout.height - 540. - 100. * self.drift[1],
                1100.,
                700.,
                self.secondary.into(),
                0.55,
            ))
            .when(self.drift[2] > 0., |layer| {
                layer.child(glow(
                    2,
                    760. + 240. * self.drift[2],
                    layout.height - 180.,
                    820.,
                    440.,
                    rgb(0x514568),
                    0.24 * self.drift[2],
                ))
            })
    }
}

pub(super) fn mix_hue(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let arc = (b.h - a.h + 0.5).rem_euclid(1.) - 0.5;
    hsla(
        (a.h + t * arc).rem_euclid(1.),
        a.s + (b.s - a.s) * t,
        a.l + (b.l - a.l) * t,
        1.,
    )
}

fn mix(a: Rgba, mut b: Rgba, t: f32) -> Rgba {
    b.a = t;
    a.blend(b)
}

#[derive(Clone, Copy)]
struct Fade {
    choice: GuideBackdrop,
    tint: Option<f32>,
    start: Instant,
    duration: Duration,
    from: Wash,
}

impl Fade {
    fn sample(&self, now: Instant) -> Wash {
        let elapsed = now.duration_since(self.start);
        let target = Wash::new(self.choice, self.tint, elapsed);
        if elapsed >= self.duration {
            target
        } else {
            let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
            self.from.blend(target, 1. - (1. - t).powi(3))
        }
    }
}

#[derive(Default)]
pub(in super::super) struct BackdropMotion {
    fade: Option<Fade>,
    sprites: [super::glow::Glow; 3],
    revision: usize,
}

impl BackdropMotion {
    pub(in super::super) fn render(
        &mut self,
        mut choice: GuideBackdrop,
        tint: Option<f32>,
        defer_tint: bool,
        layout: Layout,
        reduced: bool,
    ) -> impl Fn() -> Div + use<> {
        if reduced && choice == GuideBackdrop::AuroraDrift {
            choice = GuideBackdrop::NordicGradient;
        }
        let tint = if defer_tint {
            self.fade.and_then(|fade| fade.tint)
        } else {
            tint
        };
        let tint = tint.filter(|_| choice == GuideBackdrop::ChannelTint);
        let now = Instant::now();
        let fade = self.fade.get_or_insert_with(|| Fade {
            choice,
            tint,
            start: now,
            duration: Duration::ZERO,
            from: Wash::new(choice, tint, Duration::ZERO),
        });
        if fade.choice != choice || fade.tint != tint {
            let duration = if fade.choice == choice {
                Duration::from_secs(1)
            } else {
                Duration::from_millis(320)
            };
            *fade = Fade {
                choice,
                tint,
                start: now,
                duration,
                from: fade.sample(now),
            };
            self.revision = self.revision.wrapping_add(1);
        }
        if reduced {
            fade.duration = Duration::ZERO;
        }
        let animation = if choice == GuideBackdrop::AuroraDrift {
            Some(
                Animation::new(Duration::from_secs(38))
                    .repeat()
                    .with_max_fps(10.),
            )
        } else if now.duration_since(fade.start) < fade.duration {
            Some(Animation::new(fade.duration))
        } else {
            None
        };
        let fade = *fade;
        let sprites = self.sprites.clone();
        let revision = self.revision;
        let wash = fade.sample(now);
        move || {
            let layer = div().absolute().inset_0();
            if let Some(animation) = animation.clone() {
                let sprites = sprites.clone();
                div().absolute().inset_0().child(layer.with_animation(
                    ("guide-backdrop", revision),
                    animation,
                    move |layer, _| fade.sample(Instant::now()).paint(layout, layer, &sprites),
                ))
            } else {
                wash.paint(layout, layer, &sprites)
            }
        }
    }
}

/// Clip the background to four disjoint strips around Media3. The edges
/// are the same pixel-rounded bounds sent to the native player.
pub(crate) fn around_picture(
    layout: Layout,
    hole: Option<[f32; 4]>,
    paint: impl Fn() -> Div,
) -> Div {
    let Some([x, y, w, h]) = hole else {
        return paint();
    };
    let strip = |id: usize, left: f32, top: f32| {
        div()
            .id(("picture-strip", id))
            .absolute()
            .overflow_hidden()
            .left(px(left))
            .top(px(top))
    };
    let layer = |left: f32, top: f32| {
        paint()
            .left(px(-left))
            .top(px(-top))
            .w(layout.px(layout.width))
            .h(layout.px(layout.height))
    };
    div()
        .absolute()
        .inset_0()
        .child(strip(0, 0., 0.).right_0().h(px(y)).child(layer(0., 0.)))
        .child(
            strip(1, 0., y + h)
                .right_0()
                .bottom_0()
                .child(layer(0., y + h)),
        )
        .child(strip(2, 0., y).w(px(x)).h(px(h)).child(layer(0., y)))
        .child(strip(3, x + w, y).right_0().h(px(h)).child(layer(x + w, y)))
}

/// gpui-mobile skips empty scenes. A transparent outline submits a clear
/// even when the last fullscreen control disappears.
pub(crate) fn clear_surface() -> Div {
    div().absolute().child(
        gpui::canvas(
            |_, _, _| (),
            |bounds, _, window, _| {
                window.paint_quad(gpui::outline(
                    bounds,
                    gpui::transparent_black(),
                    Default::default(),
                ));
            },
        )
        .size(px(1.)),
    )
}
