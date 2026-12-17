use super::*;
use rune::{Beat, Color, Curve, Easing, LoopSpec, Pixels, Sequence, Transition};
use sparrow_tv_guide::{PageStatus, guide_screen::GuideScreen};
use std::sync::LazyLock;
const TRAVEL: f64 = 0.48;
const OUT: Easing = Easing::cubic(0.22, 1., 0.36, 1.);
pub(super) enum Section {
    Poster,
    Toolbar,
    Preview,
}
impl Section {
    /// The Guide's entrance, once per process.
    pub(super) fn enter(self, s: &Guide, rect: El) -> El {
        let rect = rect.instant_changes();
        if s.band.arrival.is_none() {
            return rect;
        }
        let (x, y, delay) = match self {
            Self::Poster => (-36., 0., 0.),
            Self::Toolbar => (0., -21., 0.042),
            Self::Preview => (0., 16., 0.084),
        };
        rect.transition(Transition::asymmetric(
            Transition::offset(x, y).combined(Transition::opacity()),
            Transition::identity(),
        ))
        .transition_motion(Curve::tween(TRAVEL as f32, OUT), Anim::INSTANT)
        .enter_delay(delay)
    }
}
/// A lane control lifts into place on its own beat of the entrance.
pub(super) fn part(s: &Guide, el: El, delay: f64) -> El {
    const LIFT: &[Beat] = &[
        Beat::new(0.).translate(0., 12.).opacity(0.),
        Beat::new(TRAVEL).easing(OUT),
    ];
    if s.band.arrival.is_none() {
        return el;
    }
    el.sequence(Sequence::new(LIFT).delay(delay))
}
/// Cards lift in along the board's diagonals, the last one landing as the entrance ends.
pub(super) fn card(s: &Guide, slot: El, diagonal: usize, last: usize, focused: bool) -> El {
    const LIFT: &[Beat] = &[
        Beat::new(0.).translate(0., 22.).opacity(0.),
        Beat::new(TRAVEL).easing(OUT),
    ];
    const FOCUSED: &[Beat] = &[
        Beat::new(0.).translate(0., 22.).opacity(0.25),
        Beat::new(TRAVEL).easing(OUT),
    ];
    const FIRST: f64 = 0.11;
    if s.band.arrival.is_none() {
        return slot;
    }
    let spread = ARRIVAL_SECONDS - TRAVEL - FIRST;
    let delay = FIRST + spread * diagonal.min(last) as f64 / last.max(1) as f64;
    slot.sequence(Sequence::new(if focused { FOCUSED } else { LIFT }).delay(delay))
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
            "../../../sparrow-guide-session/assets/brand/drawable-nodpi/zippa.png"
        )) else {
            return Pixels::new();
        };
        Pixels::from_rgba(w, h, rgba)
    });
    let status = match s.shown {
        Shown::Home => home::loading_status(&s.home).to_owned(),
        Shown::Guide => loading_status(&s.screen),
    };
    let y = l.height / 2. - 165.;
    l.rect(0., 0., l.width, l.height)
        .fill(Color::srgb(INK))
        .child(
            l.rect((l.width - 360.) / 2., y - 60., 360., 120.)
                .key("opening")
                .pixels(&LOGO)
                // Start solid, where the Android launch screen leaves off.
                .looping(LoopSpec::opacity(1.1, 0., 1., 0.7)),
        )
        .child(
            l.rect(0., y + 56., l.width, 36.).center().child(
                l.text(status, SAIRA, 26., 36., 400.)
                    .color(Color::srgba(DIM)),
            ),
        )
}
