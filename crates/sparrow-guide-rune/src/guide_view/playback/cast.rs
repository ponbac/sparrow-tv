use super::*;
use crate::guide_surface::cast_ui::{CastChoice, NoTvs};
use rune::{ScrollSpec, Tx, col};
use std::sync::Arc;

pub(super) static CAST: LazyLock<Pixels> = icon!(
    r#"<path d="M2 16a5 5 0 0 1 5 5M2 12a9 9 0 0 1 9 9M2 20v.01M2 8V6a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-5"/>"#
);

pub(super) const CAST_TO_TV: Text = text("Cast to a TV", "Casta till en tv");

/// Stands where the picture would be while the TV shows it.
pub(super) fn card(l: Layout, p: &PlaybackUi, w: f32) -> El {
    let name = p.cast.device().map_or("", |device| &*device.name);
    let action = match p.stage() {
        Stage::Playing => text("Playing on", "Spelas på"),
        Stage::Paused => text("Paused on", "Pausad på"),
        Stage::Tuning => text("Starting on", "Startar på"),
        Stage::Reconnecting => text("Reconnecting on", "Återansluter till"),
        Stage::Stopping => text("Stopping on", "Stoppar på"),
        Stage::Failed => text("Couldn’t play on", "Kunde inte spela på"),
    };
    let small = w < 420.;
    let mut words = col().center().max_w(l.px(w - 24.));
    if !small {
        words = words.child(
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
                .child(
                    words.child(
                        l.text(name.to_owned(), SAIRA_TITLE, size, line, 650.)
                            .truncate(),
                    ),
                ),
        )
}

pub(super) fn button(l: Layout, p: &PlaybackUi) -> El {
    let on = p.cast.device().is_some();
    el().key("watch-cast")
        .role("button")
        .label(
            if on {
                text("Casting", "Castar")
            } else {
                CAST_TO_TV
            }
            .get(l.language),
        )
        .size(l.px(64.), l.px(64.))
        .radius(l.px(32.))
        .fill(if on {
            Color::srgb(ACCENT)
        } else {
            l.surface(CELL)
        })
        .center()
        .pressable()
        .on_press(|s: &mut Guide, tx: &mut Tx| {
            s.layout.focus_visible = false;
            s.activate_player(Control::Cast, tx);
        })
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

const PAD: f32 = 28.;
const HEAD: f32 = 104.;
const ROW: f32 = 88.;
const GAP: f32 = 8.;

/// Lists the TVs at the bottom of the screen, near the thumb.
pub(super) fn sheet(l: Layout, p: &PlaybackUi, focus: usize) -> El {
    let [left, top, safe, height] = l.m.safe;
    let choices = p.cast.choices();
    let count = choices.len() as f32;
    let body = if choices.is_empty() {
        MESSAGE
    } else {
        count * ROW + (count - 1.) * GAP
    };
    let foot = l.height - top - height + PAD;
    let w = safe.min(720.);
    let h = (HEAD + body + foot).min(l.height - top - 24.);
    let inner = w - 2. * PAD;
    let mut list = col()
        .absolute(l.px(PAD), l.px(HEAD))
        .size(l.px(inner), l.px(h - HEAD))
        .key("cast-list");
    if choices.is_empty() {
        list = list.child(no_tvs(l, p.cast.no_tvs(), inner));
    } else {
        list = list
            .gap(l.px(GAP))
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .clip_soft(0.);
        let focus = p.menu_index(PlayerMenu::Cast(focus));
        for (index, choice) in choices.into_iter().enumerate() {
            list = list.child(tv(l, choice, l.focus_visible && index == focus));
        }
        list = list.child(el().size(l.px(1.), l.px(foot - GAP)));
    }
    let round = 28.;
    let sheet = l
        // Its lower corners are below the screen.
        .rect(left + (safe - w) / 2., l.height - h, w, h + round)
        .key("cast-sheet")
        .fill(Color::srgb(PANEL))
        .clip_rounded(l.px(round))
        .on_backdrop_press(|_: &mut Guide| {})
        .child(
            l.rect(PAD, 24., inner - 72., 56.)
                .center_y()
                .child(l.text(CAST_TO_TV, SAIRA_TITLE, 36., 44., 700.).truncate()),
        )
        .child(
            l.rect(w - PAD - 60., 22., 60., 60.)
                .key("cast-close")
                .role("button")
                .label(text("Close", "Stäng").get(l.language))
                .radius(l.px(30.))
                .center()
                .fill(Color::srgb(PLATE))
                .control_hover()
                .pressable()
                .on_press(close)
                .child(l.icon(&icons::CLOSE, 26., Color::srgb(TEXT))),
        )
        .child(list);
    l.rect(0., 0., l.width, l.height)
        .key("player-dismiss")
        .instant_changes()
        .fill(Color::srgba(SCRIM << 8 | 0xb3))
        .on_backdrop_press(close)
        .child(sheet)
}

fn close(s: &mut Guide, tx: &mut Tx) {
    s.playback.menu = None;
    s.playback.reveal(tx.clock());
}

fn tv(l: Layout, choice: CastChoice<'_>, focus: bool) -> El {
    // TVs come and go while a finger is down, so a place in the list doesn't
    // name one.
    let (key, label, detail, icon, device) = match choice {
        CastChoice::Stop(device) => (
            "cast-stop".into(),
            text("Stop casting", "Sluta casta").get(l.language),
            Some(&*device.name),
            &STOP,
            None,
        ),
        CastChoice::Play(device) => (
            format!("cast-to-{}", device.id),
            &*device.name,
            None,
            &CAST,
            Some(Arc::clone(&device.id)),
        ),
    };
    let ink = Color::srgb(if focus { ON_ACCENT } else { TEXT });
    let mut row = row()
        .key(key)
        .role("button")
        .label(label)
        .w_full()
        .h(l.px(ROW))
        .px(l.px(22.))
        .gap(l.px(18.))
        .center_y()
        .radius(l.px(16.))
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.pick_cast(device.as_deref(), tx))
        .child(l.icon(icon, 32., ink))
        .child(
            l.text(label.to_owned(), SAIRA, 28., 34., 600.)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .color(ink),
        );
    row = if focus {
        row.fill(Color::srgb(ACCENT))
    } else {
        row.fill(Color::srgb(CELL_ELAPSED)).control_hover()
    };
    if let Some(detail) = detail {
        row = row.child(
            l.text(detail.to_owned(), SAIRA, 24., 34., 500.)
                .max_w(l.px(280.))
                .truncate()
                .color(ink),
        );
    }
    row
}

const MESSAGE: f32 = 214.;

fn no_tvs(l: Layout, reason: NoTvs, w: f32) -> El {
    let (title, hint) = match reason {
        NoTvs::Looking => (
            text("Looking for TVs…", "Söker efter tv-apparater…"),
            text("This takes a few seconds.", "Det tar några sekunder."),
        ),
        NoTvs::NoneFound => (
            text("No TVs found", "Hittade ingen tv"),
            text(
                "Is the TV on, and on the same Wi-Fi as this phone? Guest Wi-Fi often keeps them apart.",
                "Är tv:n på och ansluten till samma wifi som telefonen? På gästnätverk hittar de ofta inte varandra.",
            ),
        ),
        NoTvs::Failed => (
            text(
                "Couldn’t look for TVs",
                "Kunde inte söka efter tv-apparater",
            ),
            text(
                "Is this phone connected to Wi-Fi?",
                "Är telefonen ansluten till wifi?",
            ),
        ),
    };
    let mut head = row()
        .center_y()
        .gap(l.px(16.))
        .child(l.text(title, SAIRA, 28., 36., 600.));
    if reason == NoTvs::Looking {
        head = head.child(
            l.icon(&CAST, 30., Color::srgb(ACCENT))
                .key("cast-looking")
                .looping(LoopSpec::opacity(1.1, 0., 1., 0.3)),
        );
    }
    let mut message = col()
        .key("cast-none")
        .w_full()
        .gap(l.px(10.))
        .child(head)
        .child(
            l.text(hint, SAIRA, 23., 32., 400.)
                .w(l.px(w))
                .wrap()
                .color(Color::srgba(DIM)),
        );
    if reason != NoTvs::Looking {
        message = message.child(el().h(l.px(6.))).child(
            el().key("cast-search-again")
                .role("button")
                .h(l.px(72.))
                .px(l.px(28.))
                .center()
                .radius(l.px(36.))
                .fill(Color::srgb(ACCENT))
                .pressable()
                .on_press(|s: &mut Guide| s.search_again())
                .child(
                    l.text(text("Search again", "Sök igen"), SAIRA, 25., 32., 650.)
                        .color(Color::srgb(ON_ACCENT)),
                ),
        );
    }
    message
}
