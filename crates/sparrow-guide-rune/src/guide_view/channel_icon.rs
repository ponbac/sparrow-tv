use super::{DIM, FOCUSED_PLATE, INK, Layout, PLATE, SAIRA_NUMBER, TEXT, layout::blend_over};
use crate::channel_icons::IconImage;
use rune::{Color, El, el};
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
    InlineSearch,
    SearchDesk,
}

impl Plate {
    fn geometry(self) -> (f32, f32, f32, f32, f32) {
        match self {
            Self::Now => (72., 54., 8., 30., 2.6667),
            Self::Timeline => (76., 57., 8., 24., 2.),
            Self::Poster => (276., 207., 10., 132., 0.),
            Self::Preview => (120., 90., 10., 42., 0.),
            Self::InlineSearch => (56., 42., 6., 21., 0.),
            Self::SearchDesk => (72., 54., 8., 30., 0.),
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
            let inner = l
                .rect(1., 1., (w - 2.).max(0.), (h - 2.).max(0.))
                .radius(l.px((r - 1.).max(0.)))
                .pixels_fit(&icon.pixels, rune::SurfaceFit::Fill);
            return plate.fill(Color::WHITE).border(l.px(1.), rim).child(inner);
        }
        let rim = blend_over(Color::srgba(TEXT << 8 | 0x1c), bg);
        let [x, y, iw, ih] = shape.place([w, h], icon.source);
        return plate
            .fill(bg)
            .border(l.px(1.), rim)
            .child(l.rect(x, y, iw, ih).pixels(&icon.pixels));
    }
    let image = if square {
        l.rect(0., 0., w, h)
            .radius(l.px(r))
            .pixels_fit(&icon.pixels, rune::SurfaceFit::Fill)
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
    use super::IconShape;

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
}
