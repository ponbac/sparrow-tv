use super::*;
use rune::{Color, Curve, Easing, LoopSpec, Pixels, Transition};
use sparrow_tv_guide::{PageStatus, guide_screen::GuideScreen};
use std::sync::LazyLock;
pub(super) enum Section {
    Poster,
    Toolbar,
    Preview,
    Lane,
    Board,
}
impl Section {
    pub(super) fn enter(self, rect: El) -> El {
        let (x, y, delay) = match self {
            Self::Poster => (-36., 0., 0.),
            Self::Toolbar => (0., -21., 0.042),
            Self::Preview => (0., 16., 0.084),
            Self::Lane => (0., 12., 0.11),
            Self::Board => (0., 22., 0.16),
        };
        rect.transition(Transition::asymmetric(
            Transition::offset(x, y).combined(Transition::opacity()),
            Transition::identity(),
        ))
        .transition_motion(
            Curve::tween(0.48, Easing::EASE_OUT),
            Curve::tween(0., Easing::EASE_OUT),
        )
        .enter_delay(delay)
    }
}
fn loading_status(screen: &GuideScreen) -> String {
    if screen.group_roster_status() == Some(PageStatus::Complete) {
        let channels: usize = screen
            .group_roster()
            .iter()
            .map(|group| group.channel_count() as usize)
            .sum();
        format!("{channels} channels · Opening the guide")
    } else if screen.generation().is_some() {
        "Opening the guide".into()
    } else {
        "Opening the channel catalog".into()
    }
}
pub(super) fn loading(s: &Guide, l: Layout) -> El {
    static LOGO: LazyLock<Pixels> = LazyLock::new(|| {
        let Some((w, h, rgba)) = rune::image::png_rgba_bytes(include_bytes!(
            "../../../../../crates/sparrow-guide-session/assets/brand/drawable-nodpi/zippa.png"
        )) else {
            return Pixels::new();
        };
        Pixels::from_rgba(w, h, rgba)
    });
    let y = l.height / 2. - 165.;
    l.rect(0., 0., l.width, l.height)
        .fill(Color::srgb(INK))
        .child(
            l.rect((l.width - 360.) / 2., y - 60., 360., 120.)
                .key("opening")
                .pixels(&LOGO)
                .looping(LoopSpec::opacity(1.1, 0., 0.7, 1.)),
        )
        .child(
            l.rect(0., y + 56., l.width, 36.).center().child(
                l.text(loading_status(&s.screen), SAIRA, 26., 36., 400.)
                    .color(Color::srgba(DIM)),
            ),
        )
}
