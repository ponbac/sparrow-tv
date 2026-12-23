use super::*;
use crate::guide_surface::cast_ui::CastChoice;
use rune::{Tx, col};
use std::sync::Arc;

pub(super) static CAST: LazyLock<Pixels> = icon!(
    r#"<path d="M2 16a5 5 0 0 1 5 5M2 12a9 9 0 0 1 9 9M2 20v.01M2 8V6a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-5"/>"#
);

/// Stands where the picture would be while the TV shows it.
pub(super) fn card(l: Layout, p: &PlaybackUi, w: f32) -> El {
    let name = p.cast.device().map_or("", |device| &*device.name);
    let action = match p.stage() {
        Stage::Playing => "Playing on",
        Stage::Paused => "Paused on",
        Stage::Tuning => "Starting on",
        Stage::Reconnecting => "Reconnecting on",
        Stage::Stopping => "Stopping on",
        Stage::Failed => "Couldn’t play on",
    };
    let small = w < 420.;
    let mut text = col().center().max_w(l.px(w - 24.));
    if !small {
        text = text.child(
            l.text(action, SAIRA, 22., 28., 500.)
                .color(l.secondary(DIM)),
        );
    }
    let (size, line) = if small { (21., 26.) } else { (34., 42.) };
    el().key("cast-card")
        .w_full()
        .h_full()
        .center()
        .fill(Color::srgb(PANEL))
        .child(
            col()
                .center()
                .gap(l.px(if small { 6. } else { 12. }))
                .child(l.icon(&CAST, if small { 36. } else { 64. }, Color::srgb(ACCENT)))
                .child(text.child(l.text(name, SAIRA_TITLE, size, line, 650.).truncate())),
        )
}

pub(super) fn button(l: Layout, p: &PlaybackUi) -> El {
    let on = p.cast.device().is_some();
    el().key("watch-cast")
        .role("button")
        .label(if on { "Casting" } else { "Cast to a TV" })
        .size(l.px(64.), l.px(64.))
        .radius(l.px(32.))
        .fill(if on {
            Color::srgb(ACCENT)
        } else {
            l.surface(CELL)
        })
        .center()
        .pressable()
        .on_press(|s: &mut Guide, tx: &mut Tx| s.activate_player(Control::Cast, tx))
        .child(l.icon(
            &CAST,
            28.,
            if on {
                Color::srgb(ON_ACCENT)
            } else {
                l.guide_text()
            },
        ))
}

pub(super) fn entries(p: &PlaybackUi) -> Vec<corner::Entry<'_>> {
    let choices = p.cast.choices();
    if choices.is_empty() {
        return vec![corner::Entry {
            press: corner::Press::Nothing,
            ..corner::Entry::choice("Looking for TVs on this Wi-Fi…")
        }];
    }
    choices
        .into_iter()
        .map(|choice| match choice {
            CastChoice::Stop(device) => corner::Entry {
                detail: Some(&device.name),
                icon: Some(&STOP),
                press: corner::Press::Cast(None),
                ..corner::Entry::choice("Stop casting")
            },
            CastChoice::Play(device) => corner::Entry {
                icon: Some(&CAST),
                press: corner::Press::Cast(Some(Arc::clone(&device.id))),
                ..corner::Entry::choice(&device.name)
            },
        })
        .collect()
}
