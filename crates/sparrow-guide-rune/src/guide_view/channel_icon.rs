use super::{DIM, FOCUSED_PLATE, INK, Layout, PLATE, SAIRA_NUMBER, TEXT, layout::blend_over};
use crate::channel_icons::IconImage;
use rune::{Color, El, PixelsWrap, el};
use sparrow_core::ChannelIcon;
use sparrow_tv_guide::GuideFamily;
pub(crate) fn family_icon(family: &GuideFamily) -> Option<&ChannelIcon> {
    family.variants().first()?.channel().icon()
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Plate {
    Now,
    Timeline,
    Poster,
    Preview,
    Search,
}

impl Plate {
    fn geometry(self) -> (f32, f32, f32, f32, f32) {
        match self {
            Self::Now => (72., 54., 8., 30., 2.6667),
            Self::Timeline => (76., 57., 8., 24., 2.),
            Self::Poster => (276., 207., 10., 132., 0.),
            Self::Preview => (120., 90., 10., 42., 0.),
            Self::Search => (72., 54., 8., 30., 0.),
        }
    }
}

pub(crate) fn plate(
    l: Layout,
    kind: Plate,
    number: u32,
    focused: bool,
    icon: Option<&IconImage>,
) -> El {
    let (w, h, r, size, pad) = kind.geometry();
    let bg = Color::srgb(if focused { FOCUSED_PLATE } else { PLATE });
    let plate = el().size(l.px(w), l.px(h)).radius(l.px(r));
    let Some(icon) = icon else {
        // A four-digit channel number still needs breathing room inside a small plate.
        let digits = number.checked_ilog10().unwrap_or(0) + 1;
        let size = size.min((w - 8.) / (digits as f32 * 0.62));
        return plate.fill(bg).center().pb(l.px(pad)).child(
            l.text(number.to_string(), SAIRA_NUMBER, size, size, 400.)
                .color(if focused {
                    Color::srgb(TEXT)
                } else {
                    Color::srgba(DIM)
                }),
        );
    };
    let shape = IconShape::from_dimensions(icon.source);
    let square = shape == IconShape::Square;
    let scrolling_tile = matches!(kind, Plate::Now | Plate::Timeline);
    if scrolling_tile {
        // Keep scrolling icon plates strictly opaque (no translucent overlay rect) so
        // every card/row plate stays eligible for Rune's GPU ScrollBlit path.
        if square {
            let rim = blend_over(Color::srgba(INK << 8 | 0x24), Color::srgb(PLATE));
            return plate
                .fill(Color::WHITE)
                .border(l.px(1.), rim)
                .child(square_image(l, kind, 1., icon));
        }
        let rim = blend_over(Color::srgba(TEXT << 8 | 0x1c), bg);
        let [x, y, iw, ih] = shape.place([w, h], icon.source);
        return plate
            .fill(bg)
            .border(l.px(1.), rim)
            .child(l.rect(x, y, iw, ih).pixels(&icon.pixels));
    }
    let image = if square {
        square_image(l, kind, 0., icon)
    } else {
        let [x, y, iw, ih] = shape.place([w, h], icon.source);
        l.rect(x, y, iw, ih).pixels(&icon.pixels)
    };
    let mut rim = l.rect(0., 0., w, h).radius(l.px(r)).border(
        l.px(1.),
        Color::srgba(if square {
            INK << 8 | 0x24
        } else {
            TEXT << 8 | 0x1c
        }),
    );
    if square {
        rim = rim.fill(Color::srgba(PLATE << 8 | 0x21));
    }
    plate
        .fill(if square { Color::WHITE } else { bg })
        .child(image)
        .child(rim)
}

/// Draws a square icon zoomed past the plate's edges. Providers bake a border
/// into square logos, and the zoom keeps it out of view. `pixels_wrap` crops
/// the overflow without an offscreen clip layer.
fn square_image(l: Layout, kind: Plate, inset: f32, icon: &IconImage) -> El {
    let (w, h, r, ..) = kind.geometry();
    let [x, y, iw, ih] = IconShape::Square.place([w, h], icon.source);
    // ScrollBlit redraws a plate whose image origin rounds differently after a
    // scroll. Eighths add exactly at display scales in steps of 1/4, which
    // covers the Shield. Other scales, such as 5/3, still redraw some plates.
    let exact = |length| (l.px(length) * 8.).round() / 8.;
    l.rect(inset, inset, w - 2. * inset, h - 2. * inset)
        .radius(l.px(r - inset))
        .pixels_wrap(
            &icon.pixels,
            [x - inset, y - inset, iw, ih].map(exact),
            PixelsWrap::Extend,
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IconShape {
    Square,
    Wide,
    Tall,
}

impl IconShape {
    fn from_dimensions((width, height): (u32, u32)) -> Self {
        let ratio = f64::from(width) / f64::from(height);
        if ratio > 1.05 {
            Self::Wide
        } else if ratio < 1. / 1.05 {
            Self::Tall
        } else {
            Self::Square
        }
    }

    /// The centered image rectangle before the rounded plate clips it.
    fn place(
        self,
        [width, height]: [f32; 2],
        (source_width, source_height): (u32, u32),
    ) -> [f32; 4] {
        let source_width = source_width as f32;
        let source_height = source_height as f32;
        let scale = match self {
            Self::Square => width * 1.15 / source_width.min(source_height),
            Self::Wide | Self::Tall => {
                let (top, side) = if self == Self::Tall {
                    (0.08, 0.24)
                } else {
                    (0.17, 0.09)
                };
                // CSS percentage padding is relative to the plate's width on both axes.
                let image_width = width * (1. - 2. * side);
                let image_height = height - width * 2. * top;
                (image_width / source_width).min(image_height / source_height)
            }
        };
        let image_width = source_width * scale;
        let image_height = source_height * scale;
        [
            (width - image_width) / 2.,
            (height - image_height) / 2.,
            image_width,
            image_height,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::{DesktopClass, Profile};
    use super::{IconImage, IconShape, Layout, Plate, plate};
    use rune::{Env, Runtime, el};
    use sparrow_guide_session::catalog::StartupIcon;

    #[test]
    fn square_tiles_zoom_and_wordmarks_fit_within_their_padding() {
        fn assert_near(actual: [f32; 4], expected: [f32; 4]) {
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
            }
        }

        let plate = [72., 54.];
        assert_eq!(IconShape::from_dimensions((105, 100)), IconShape::Square);
        assert_eq!(IconShape::from_dimensions((100, 105)), IconShape::Square);
        assert_eq!(IconShape::from_dimensions((106, 100)), IconShape::Wide);
        assert_eq!(IconShape::from_dimensions((100, 106)), IconShape::Tall);
        assert_near(
            IconShape::Square.place(plate, (100, 100)),
            [-5.4, -14.4, 82.8, 82.8],
        );
        assert_near(
            IconShape::Wide.place(plate, (300, 100)),
            [6.48, 17.16, 59.04, 19.68],
        );
        assert_near(
            IconShape::Tall.place(plate, (100, 300)),
            [28.92, 5.76, 14.16, 42.48],
        );
    }

    /// The plate's image element and the larger image it crops, in device pixels.
    fn drawn_image(kind: Plate, y: f32, scale: f32) -> ([f32; 4], [f32; 4]) {
        let icon = IconImage::from_startup(StartupIcon {
            location: "https://logos.invalid/square.png".into(),
            width: 256,
            height: 256,
            source: (320, 320),
            rgba: vec![255; 256 * 256 * 4],
            tint: None,
            stale: false,
        });
        let layout = Layout::new(Profile::Desktop(DesktopClass::Wide), (1280., 720.));
        let mut rt = Runtime::new(
            (layout, kind, icon, y),
            |(layout, kind, icon, y), _| {
                el().child(plate(*layout, *kind, 1, false, Some(icon)).absolute(0., *y))
            },
            (400., 1000.),
            Env::new(true, scale),
        );
        rt.frame(0.);
        let image = rt
            .instances
            .iter()
            .find(|i| i.params[1] == rune::render::KIND_IMAGE)
            .unwrap();
        (image.rect, image.border)
    }

    #[test]
    fn scrolling_moves_the_image_exactly_as_far_as_its_plate() {
        for (kind, scale) in [
            (Plate::Now, 1.),
            (Plate::Now, 2.),
            (Plate::Timeline, 1.),
            (Plate::Timeline, 2.),
        ] {
            let offset = |y| {
                let (element, image) = drawn_image(kind, y, scale);
                element[1] - image[1]
            };
            let at_rest = offset(0.);
            // An inexact origin still matches at some positions, so try many.
            for y in (7..700).step_by(7) {
                let moved = offset(y as f32);
                assert!(
                    moved == at_rest,
                    "{kind:?} at {scale}x, y={y}: {moved} != {at_rest}, so ScrollBlit redraws it"
                );
            }
        }
    }

    #[test]
    fn no_plate_shows_the_border_baked_into_a_square_icon() {
        // Real tiles end their border 12 px into a 256 px frame.
        const BORDER: f32 = 12. / 256.;
        for kind in [
            Plate::Now,
            Plate::Timeline,
            Plate::Poster,
            Plate::Preview,
            Plate::Search,
        ] {
            let (plate, image) = drawn_image(kind, 0., 1.);
            for axis in [0, 1] {
                let start = (plate[axis] - image[axis]) / image[axis + 2];
                let end = 1. - start - plate[axis + 2] / image[axis + 2];
                assert!(
                    start > BORDER && end > BORDER,
                    "{kind:?}, axis {axis}: {start} {end}"
                );
            }
        }
    }
}
