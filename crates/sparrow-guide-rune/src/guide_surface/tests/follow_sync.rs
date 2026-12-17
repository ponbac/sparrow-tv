//! How Follows stand with the saved Hub, as Sources and the diagnostics say it.
//! When a round runs, and what it sends, is tested with the Hub's client.

use super::{
    hub::{
        ACCEPTED, Fake, SAVED, assert_confirming_rows_are_where_drawn, block_on, desktop, down_to,
        focus, in_view, open_catalog, press, save_settings, says, sheet, sheet_with,
    },
    *,
};
use follows_list::FollowsSection;
use guide_view::sources::{CONTROL_LINE_HEIGHT, PADDING, follows_line_height, note};
use hub_flow::{
    CLEAR_SHARED, CONFIRMED, DEVICE_UNKNOWN, SAVE_SYNCS, SHARE_OFF, SHARE_ON, UNCONFIRMED,
};
use source_flow::SourceFocus::{Diagnostics, HubSave, HubSetUp, HubTest, Save, SeeFollows};
use sparrow_core::{FollowState, FollowTarget, FollowText};
use sparrow_hub_client::{FollowsLine, FollowsSync};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

const WIDTHS: [(FormFactor, (f32, f32)); 9] = [
    (FormFactor::Television, (1920., 1080.)),
    (FormFactor::Television, (960., 540.)),
    (FormFactor::Desktop, (1280., 720.)),
    (FormFactor::Desktop, (876., 496.)),
    (FormFactor::Handheld, (412., 915.)),
    (FormFactor::Handheld, (320., 640.)),
    (FormFactor::Handheld, (915., 412.)),
    (FormFactor::Handheld, (600., 960.)),
    (FormFactor::Handheld, (800., 1280.)),
];

fn alpha() -> FollowTarget {
    FollowTarget::Team(FollowText::stored("Alpha FC").unwrap())
}

fn follow_alpha(root: &Path) {
    block_on(async {
        let catalog = open_catalog(root).await;
        catalog.load_follows().await.unwrap();
        let now = Local::now().to_utc();
        let written = catalog.set_follow(alpha(), FollowState::Active, now).await;
        assert!(written.is_ok());
    });
}

fn line(s: &Guide) -> String {
    FollowsSection::of(&s.follows, &s.hub).line()
}

fn a_round_ended(s: &Guide) -> bool {
    (s.hub.follows_sync()).is_some_and(|sync| sync != FollowsSync::default())
}

/// Sources over a Hub that lists its Follows as `answer`, once a round of them
/// has ended.
fn after_a_round(answer: (&str, &str)) -> (Runtime<Guide>, Fake, tempfile::TempDir) {
    let fake = Fake::start(ACCEPTED);
    fake.answer_follows(answer);
    let (mut rt, dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
        save_settings(root, &fake.address);
    });
    assert_eq!(
        line(&rt.state),
        "Nothing followed yet. Waiting to sync with your Hub."
    );
    // A round waits for the first picture.
    rt.state.catalog.guide_presented();
    until(&mut rt, a_round_ended);
    rt.settle_all();
    (rt, fake, dir)
}

#[test]
fn without_a_hub_the_line_says_only_what_is_followed() {
    let (rt, _dir) = sheet_with(FormFactor::Desktop, SIZE, follow_alpha);
    assert!(says(&rt, "1 team followed."));
    assert_eq!(rt.state.catalog.hub_diagnostics(0).follows, "none");
}

#[test]
fn the_line_waits_until_a_round_went_through_and_again_after_a_press() {
    let (mut rt, fake, _dir) = after_a_round(("200 OK", r#"{"follows":[]}"#));
    assert!(says(&rt, "Nothing followed yet. Synced with your Hub."));
    let hub = rt.state.catalog.hub_diagnostics(0);
    assert_eq!(hub.follows, "ok");
    assert!(hub.follows_age_seconds.is_some_and(|age| age < 60));
    let heard = fake.heard();
    assert!(
        heard
            .iter()
            .any(|request| request.starts_with("get /v1/follows "))
    );
    assert!(
        !heard
            .iter()
            .any(|request| request.starts_with("post /v1/follows "))
    );

    // Sent half a minute later.
    let _written = rt.state.catalog.set_follow(alpha(), FollowState::Active);
    until(&mut rt, |s| line(s).starts_with("1 team"));
    rt.settle_all();
    assert!(says(&rt, "1 team followed. Waiting to sync with your Hub."));
    assert_eq!(rt.state.catalog.hub_diagnostics(0).follows, "waiting");
}

/// The list of Follows is drawn in the place of Sources, so what Sources would
/// say of a round draws nothing until the list closes.
#[test]
fn a_round_that_ends_under_the_list_of_follows_draws_nothing() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
        save_settings(root, &fake.address);
    });
    press(&mut rt, SeeFollows);
    assert!(rt.state.open_list().is_some());
    rt.frame(0.);
    let drawn = rt.present_view_commits();
    rt.state.catalog.guide_presented();
    until(&mut rt, a_round_ended);
    assert_eq!(rt.present_view_commits(), drawn);
    key(&mut rt, Key::Escape);
    assert!(says(&rt, "Nothing followed yet. Synced with your Hub."));
}

#[test]
fn a_round_the_hub_failed_says_that_this_device_tries_again() {
    let (rt, _fake, _dir) = after_a_round(("400 Bad Request", "{}"));
    assert!(says(
        &rt,
        "Nothing followed yet. Couldn’t sync with your Hub. This device will try again."
    ));
    assert_eq!(rt.state.catalog.hub_diagnostics(0).follows, "failed");
}

fn listed_team(index: usize) -> String {
    format!(
        r#"{{"kind":"team","value":"Team{index} FC","state":"active","revision":{},"updatedAt":"2026-12-08T10:00:00.000Z"}}"#,
        index + 1
    )
}

#[test]
fn more_follows_than_this_device_keeps_says_that_not_all_were_taken_in() {
    let many: Vec<_> = (0..600).map(listed_team).collect();
    let many = format!(r#"{{"follows":[{}]}}"#, many.join(","));
    let (rt, _fake, _dir) = after_a_round(("200 OK", &many));
    assert_eq!(
        line(&rt.state),
        "500 teams followed. This device couldn’t take in all Follows from your Hub."
    );
}

/// An answer too long to read is never looked into, so the line claims nothing
/// of how many Follows the Hub holds: here it is one.
#[test]
fn an_answer_too_long_to_read_says_the_same() {
    let padding = " ".repeat(2 * 1024 * 1024);
    let long = format!(r#"{{"follows":[{}{padding}]}}"#, listed_team(0));
    let (rt, _fake, _dir) = after_a_round(("200 OK", &long));
    assert_eq!(
        line(&rt.state),
        "Nothing followed yet. This device couldn’t take in all Follows from your Hub."
    );
}

/// What a newer app or a damaged row put on the Hub is counted, never named.
#[test]
fn what_the_hub_lists_and_this_device_cannot_keep_is_counted_and_not_named() {
    let listed = r#"{"follows":[{"kind":"team"},{"kind":"sport","value":"xyz_ball","state":"active","revision":1,"updatedAt":"2026-12-08T10:00:00.000Z"},{"kind":"team","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-08T10:00:00Z"}]}"#;
    let (mut rt, fake, _dir) = after_a_round(("200 OK", listed));
    assert!(says(
        &rt,
        "Nothing followed yet. This device couldn’t read all Follows from your Hub."
    ));
    let hub = rt.state.catalog.hub_diagnostics(0);
    let counts = hub.follows_counts;
    assert_eq!(hub.follows, "over");
    assert_eq!((counts.unreadable, counts.other, counts.unkept), (1, 1, 1));

    press(&mut rt, Diagnostics);
    let copied = rt.state.source.sheet.as_ref().unwrap().diagnostics.clone();
    let copied = copied.unwrap();
    assert!(copied.contains("\nhub.follows=over\n") && copied.contains("\nhub.follows-unkept=1\n"));
    let follows = rt.state.catalog.follows_diagnostics();
    let told = format!(
        "{copied} {} {} {hub:?} {follows:?} {:?}",
        hub.hub_fields(),
        follows.follows_fields(),
        rt.state.hub
    )
    .to_lowercase();
    for private in [
        "alpha",
        "xyz_ball",
        fake.address.trim_start_matches("http://"),
    ] {
        assert!(!told.contains(private), "{private} in {told}");
    }
}

#[test]
fn follows_that_could_not_be_read_are_not_synced_and_the_line_is_as_it_was() {
    let (rt, _dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
        save_settings(root, SAVED);
        let file = root.join("private-v1/follows-v1.json");
        fs::write(&file, "not JSON").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    });
    assert!(says(&rt, follows::FOLLOWS_OFF));
    assert_eq!(rt.state.catalog.hub_diagnostics(0).follows, "follows-off");
}

/// The lines of the sheet that stand in a room of their own: their words, and
/// that room's height. The most that can be followed makes the longest count.
fn notes() -> Vec<(String, f32)> {
    let longest = |hub| FollowsSection::Ready {
        teams: 250,
        titles: 250,
        hub,
    };
    let sentences = [
        FollowsLine::Storage,
        FollowsLine::Unread,
        FollowsLine::Over,
        FollowsLine::Failed,
        FollowsLine::Synced,
        FollowsLine::Waiting,
    ];
    let counted = sentences.map(|line| longest(Some(line)));
    let others = [longest(None), FollowsSection::Loading, FollowsSection::Off];
    let follows = (counted.into_iter().chain(others))
        .map(|section| (section.line(), follows_line_height(section)));
    let controls = [
        SHARE_OFF.to_owned(),
        format!("{UNCONFIRMED} {SHARE_ON}"),
        format!("{CONFIRMED} {SHARE_ON}"),
        DEVICE_UNKNOWN.to_owned(),
        CLEAR_SHARED.to_owned(),
    ];
    let controls = controls.map(|line| (line, CONTROL_LINE_HEIGHT));
    follows.chain(controls).collect()
}

fn draw_notes(l: &Layout, _: &mut rune::Cx<Layout>) -> rune::El {
    let sheet = l.region(l.m.sheet);
    let width = sheet.px(sheet.sheet_width() - 2. * PADDING);
    let notes = notes().into_iter().enumerate().map(|(index, (text, _))| {
        let note = note(sheet, text, false).key(format!("note-{index}"));
        rune::el().w(width).child(note)
    });
    rune::col().children(notes)
}

#[test]
fn every_line_fits_its_room_on_every_width() {
    for (form, size) in WIDTHS {
        let layout = Layout::new(Profile::select(form, size, None), size);
        let spec = AppSpec {
            fonts: sparrow_guide_session::fonts::FONTS,
            families: (guide_view::SAIRA, "ui-monospace"),
            ..AppSpec::without_init("Notes", size, draw_notes)
        };
        let mut rt = (spec.with_state(layout)).headless_runtime(size, Env::default());
        rt.frame(0.);
        for (index, (text, room)) in notes().into_iter().enumerate() {
            let ([.., drawn], _) = rt.presented(&format!("note-{index}")).unwrap();
            let room = layout.px(room);
            assert!(
                drawn <= room + 0.5,
                "{size:?}: {drawn} in {room} for {text}"
            );
        }
    }
}

/// The viewer reads it before the first Save, and before one that replaces the
/// Hub. Focus on the button brings both into view.
#[test]
fn the_hub_form_says_that_saving_syncs_follows() {
    for (form, size) in WIDTHS {
        for saved in [None, Some(SAVED)] {
            let (mut rt, _dir) = sheet(form, size, saved);
            if saved.is_none() {
                down_to(&mut rt, HubSetUp);
                assert!(!says(&rt, SAVE_SYNCS), "it belongs to the form");
                key(&mut rt, Key::Enter);
            }
            // From above and from below.
            down_to(&mut rt, HubSave);
            in_view(&mut rt, "reveal-HubSave");
            down_to(&mut rt, Save);
            while focus(&rt) != HubSave {
                key(&mut rt, Key::Up);
            }
            let [_, top, _, height] = in_view(&mut rt, "reveal-HubSave");
            let [_, button, _, pressed] = in_view(&mut rt, "sources-HubSave");
            let elements = rt.elements();
            let line = elements
                .iter()
                .find(|e| e.text.as_deref() == Some(SAVE_SYNCS));
            let [_, y, _, h] = line.expect("the line is drawn").rect;
            assert!(y >= top - 0.5 && y + h <= button + 0.5, "{size:?}");
            assert!(button + pressed <= top + height + 0.5, "{size:?}");
            assert!(!SAVE_SYNCS.to_lowercase().contains("watch"));
        }
    }
}

/// A saved Hub gives the line a third row, and the controls a key has to bring
/// back are still found where they are drawn.
#[test]
fn the_rows_below_the_line_are_where_they_are_drawn_with_and_without_a_hub() {
    let (mut with, _dir) = desktop(Some(SAVED));
    down_to(&mut with, SeeFollows);
    in_view(&mut with, "reveal-SeeFollows");
    down_to(&mut with, HubTest);
    assert_confirming_rows_are_where_drawn(&mut with);
}
