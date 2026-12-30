use super::*;
use rune::{Color, LoopSpec, Pixels};
use sparrow_tv_guide::{PageStatus, guide_screen::GuideScreen};
use std::sync::LazyLock;

pub(super) const OPENING: Text = text("Opening the guide", "Öppnar guiden");

fn loading_status(screen: &GuideScreen, language: Language) -> String {
    if screen.group_roster_status() == Some(PageStatus::Complete) {
        let channels: usize = screen
            .group_roster()
            .iter()
            .map(|group| group.channel_count() as usize)
            .sum();
        let opening = OPENING.get(language);
        if channels == 1 {
            say!(language, "1 channel · {opening}", "1 kanal · {opening}")
        } else {
            say!(
                language,
                "{channels} channels · {opening}",
                "{channels} kanaler · {opening}"
            )
        }
    } else if screen.generation().is_some() {
        OPENING.get(language).to_owned()
    } else {
        text("Opening the channel catalog", "Öppnar kanallistan")
            .get(language)
            .to_owned()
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
                l.text(loading_status(&s.screen, l.language), SAIRA, 26., 36., 400.)
                    .color(Color::srgba(DIM)),
            ),
        )
}
