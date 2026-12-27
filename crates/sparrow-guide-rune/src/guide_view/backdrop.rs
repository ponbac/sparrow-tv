use super::{INK, Layout};
use rune::{Beat, Color, Curve, Easing, El, Pixels, Sequence, Transition, el};
use sparrow_installed_catalog::GuideBackdrop;
use std::sync::{LazyLock, Mutex, PoisonError};

/// Pre-baked static backdrop resolution. Because the glows have a 550+ unit soft falloff,
/// GPU bilinear upscaling of a 240x135 dithered texture is visually indistinguishable from
/// 4 full-screen fragment shader passes while cutting backdrop GPU work ~4-6x.
const BAKE_W: u32 = 240;
const BAKE_H: u32 = 135;
const GLOW_SIZE: u32 = 128;

const BAYER4: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

pub(super) fn hsl(hue: f32, saturation: f32, lightness: f32) -> Color {
    let channel = |offset: f32| {
        let k = (offset + hue * 12.).rem_euclid(12.);
        let c = lightness
            - saturation * lightness.min(1. - lightness) * (k - 3.).min(9. - k).clamp(-1., 1.);
        (c * 255.).round() as u8
    };
    Color::srgb_u8(channel(0.), channel(8.), channel(4.))
}

fn radial_falloff(t: f32) -> f32 {
    if t <= 0.3 {
        let u = t / 0.3;
        0.9 + (0.8 - 0.9) * u
    } else if t <= 0.55 {
        let u = (t - 0.3) / 0.25;
        0.8 + (0.36 - 0.8) * u
    } else if t <= 0.8 {
        let u = (t - 0.55) / 0.25;
        0.36 + (0.04 - 0.36) * u
    } else if t < 1.0 {
        let u = (t - 0.8) / 0.2;
        0.04 * (1.0 - u)
    } else {
        0.0
    }
}

fn srgb_rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

fn color_rgb(c: Color) -> [f32; 3] {
    let [r, g, b, _] = c.premul_srgb(1.0);
    [r, g, b]
}

fn bake_backdrop(primary: Color, secondary: Color, with_glows: bool) -> Pixels {
    let top_c = srgb_rgb(0x221e38);
    let bot_c = srgb_rgb(0x0d0b19);
    let ink_c = srgb_rgb(INK);
    let p_rgb = color_rgb(primary);
    let s_rgb = color_rgb(secondary);

    // Match 165-degree linear gradient projection across a 1920x1080 canvas.
    let angle = 165_f32.to_radians();
    let dx = angle.sin();
    let dy = -angle.cos();
    let half_w = 960.0_f32;
    let half_h = 540.0_f32;
    let half_extent = (dx.abs() * half_w + dy.abs() * half_h).max(1.0);

    // Glow centers and radii matching the original 1920x1080 coordinates:
    // Glow 1: rect(900 - 550, -380 - 550, 1300 + 1100, 720 + 1100) -> center (1550, -20), rx=1200, ry=910
    // Glow 2: rect(-420 - 550, 540 - 550, 1100 + 1100, 700 + 1100) -> center (130, 890), rx=1100, ry=900
    // Smoothly settle into solid `INK` by the board top (`y = 526`) so an opaque `INK`
    // board surface blends seamlessly and unlocks GPU ScrollBlit during vertical scrolling.
    let mut rgba = vec![0u8; (BAKE_W * BAKE_H * 4) as usize];
    for py in 0..BAKE_H {
        let cy = (py as f32 + 0.5) / BAKE_H as f32 * 1080.0;
        let wy = cy - half_h;
        let dy1 = (cy - (-20.0)) / 910.0;
        let dy2 = (cy - 890.0) / 900.0;
        let dy1_sq = dy1 * dy1;
        let dy2_sq = dy2 * dy2;
        let board_t = ((cy - 400.0) / (514.0 - 400.0)).clamp(0.0, 1.0);
        let board_blend = board_t * board_t * (3.0 - 2.0 * board_t);
        for px in 0..BAKE_W {
            let cx = (px as f32 + 0.5) / BAKE_W as f32 * 1920.0;
            let wx = cx - half_w;
            let t = ((wx * dx + wy * dy) / (2.0 * half_extent) + 0.5).clamp(0.0, 1.0);
            let mut r = top_c[0] + (bot_c[0] - top_c[0]) * t;
            let mut g = top_c[1] + (bot_c[1] - top_c[1]) * t;
            let mut b = top_c[2] + (bot_c[2] - top_c[2]) * t;
            if with_glows {
                let dx1 = (cx - 1550.0) / 1200.0;
                let d1 = (dx1 * dx1 + dy1_sq).sqrt();
                let a1 = radial_falloff(d1) * 0.48;
                if a1 > 0.0 {
                    let inv = 1.0 - a1;
                    r = p_rgb[0] * a1 + r * inv;
                    g = p_rgb[1] * a1 + g * inv;
                    b = p_rgb[2] * a1 + b * inv;
                }
                let dx2 = (cx - 130.0) / 1100.0;
                let d2 = (dx2 * dx2 + dy2_sq).sqrt();
                let a2 = radial_falloff(d2) * 0.55;
                if a2 > 0.0 {
                    let inv = 1.0 - a2;
                    r = s_rgb[0] * a2 + r * inv;
                    g = s_rgb[1] * a2 + g * inv;
                    b = s_rgb[2] * a2 + b * inv;
                }
                if board_blend > 0.0 {
                    let inv = 1.0 - board_blend;
                    r = ink_c[0] * board_blend + r * inv;
                    g = ink_c[1] * board_blend + g * inv;
                    b = ink_c[2] * board_blend + b * inv;
                }
            }
            let dither = if with_glows && board_blend >= 1.0 {
                0.0
            } else {
                (f32::from(BAYER4[((py & 3) * 4 + (px & 3)) as usize]) / 16.0 - 0.5) / 255.0
            };
            let idx = ((py * BAKE_W + px) * 4) as usize;
            rgba[idx] = ((r + dither).clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 1] = ((g + dither).clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 2] = ((b + dither).clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 3] = 255;
        }
    }
    Pixels::from_rgba(BAKE_W, BAKE_H, rgba)
}

fn bake_glow_mask() -> Pixels {
    let mut rgba = vec![0u8; (GLOW_SIZE * GLOW_SIZE * 4) as usize];
    for py in 0..GLOW_SIZE {
        let ny = ((py as f32 + 0.5) / GLOW_SIZE as f32) * 2.0 - 1.0;
        for px in 0..GLOW_SIZE {
            let nx = ((px as f32 + 0.5) / GLOW_SIZE as f32) * 2.0 - 1.0;
            let d = (nx * nx + ny * ny).sqrt();
            let a = (radial_falloff(d) * 255.0).round().clamp(0.0, 255.0) as u8;
            let idx = ((py * GLOW_SIZE + px) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = a;
        }
    }
    Pixels::from_rgba(GLOW_SIZE, GLOW_SIZE, rgba)
}

static NORDIC_PIXELS: LazyLock<Pixels> =
    LazyLock::new(|| bake_backdrop(Color::srgb(0x59487d), Color::srgb(0x392c58), true));

static LINEAR_PIXELS: LazyLock<Pixels> =
    LazyLock::new(|| bake_backdrop(Color::srgb(0x59487d), Color::srgb(0x392c58), false));

static GLOW_MASK: LazyLock<Pixels> = LazyLock::new(bake_glow_mask);

static TINT_CACHE: LazyLock<Mutex<Option<(u16, Pixels)>>> = LazyLock::new(|| Mutex::new(None));

fn tint_colors(h: f32) -> (Color, Color) {
    (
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
    )
}

fn cached_tint_pixels(h: f32) -> Pixels {
    let bucket = ((h.rem_euclid(1.0) * 360.0).round() as u16) % 360;
    let mut cache = TINT_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((cached, pixels)) = cache.as_ref()
        && *cached == bucket
    {
        return pixels.clone();
    }
    let (primary, secondary) = tint_colors(f32::from(bucket) / 360.0);
    let pixels = bake_backdrop(primary, secondary, true);
    *cache = Some((bucket, pixels.clone()));
    pixels
}

/// Crossfades when the viewer picks another backdrop. A new channel's tint flows
/// through the same glows.
pub(super) fn render(s: &crate::Guide, l: Layout, still: bool) -> El {
    let choice = s.backdrop();
    let tint_bucket = s
        .band
        .tint
        .filter(|_| choice == GuideBackdrop::ChannelTint)
        .map(|h| ((h.rem_euclid(1.0) * 360.0).round() as u16) % 360);
    let key = (choice, tint_bucket, still, l.memo_key());
    rune::memo("backdrop-body", key, move || {
        let root = el().absolute(0., 0.).w_full().h_full();
        if choice == GuideBackdrop::Flat {
            return root;
        }
        let drift = choice == GuideBackdrop::AuroraDrift && !still;
        if !drift {
            let pixels = match tint_bucket {
                Some(bucket) => cached_tint_pixels(f32::from(bucket) / 360.0),
                None => NORDIC_PIXELS.clone(),
            };
            let mut layer = l
                .rect(0., 0., l.width, l.height)
                .key(match tint_bucket {
                    Some(bucket) => format!("wash-tint-{bucket}"),
                    None => format!("wash-{choice:?}"),
                })
                .pixels(&pixels);
            if !still {
                layer = layer.transition(Transition::opacity()).transition_motion(
                    Curve::tween(0.32, Easing::EASE_OUT),
                    Curve::tween(0.32, Easing::EASE_OUT),
                );
            }
            return root.child(layer);
        }

        // AuroraDrift: single pre-baked linear base + 3 pre-baked radial glow textures.
        let across = l.width / 1920.;
        let (primary, secondary) = (Color::srgb(0x59487d), Color::srgb(0x392c58));
        let mut layer = l
            .rect(0., 0., l.width, l.height)
            .key("wash-AuroraDrift")
            .fill(Color::srgb(INK))
            .pixels(&LINEAR_PIXELS)
            .transition(Transition::opacity())
            .transition_motion(
                Curve::tween(0.32, Easing::EASE_OUT),
                Curve::tween(0.32, Easing::EASE_OUT),
            );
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
        ] {
            let w = w * across;
            let glow = l
                .rect(x * across - 550., y - 550., w + 1100., h + 1100.)
                .pixels(&GLOW_MASK)
                .pixels_tint(color.alpha(alpha))
                .sequence(Sequence::new(beats).repeating().fps(10.));
            layer = layer.child(glow);
        }
        root.child(layer)
    })
}
