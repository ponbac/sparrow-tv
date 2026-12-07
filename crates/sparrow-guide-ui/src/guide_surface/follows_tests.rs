//! Follows on the surface: the sheet's Follow rows, the mark on a card, and
//! how a press on a row is carried to its outcome.

use std::sync::Arc;

use gpui::{AppContext, Bounds, Modifiers, Pixels, PlatformInput, TestAppContext, WindowHandle};
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState};
use sparrow_tv_guide::{
    home::{CarrierFocus, FollowRowState, HomeCard, HomeFocus, HomeFollows, HomeRow},
    now_focus::Direction,
};
use tempfile::TempDir;

use super::{
    GuideSurface, Layer, Said,
    home_ui::tests::{event, event_at, open_carriers, painted_bounds},
    home_ui::{FOLLOW_NOT_SAVED, FOLLOW_UNCERTAIN, FOLLOWS_FULL},
    input::tests::{
        fixture_catalog, host_event, launch, launch_on, layer, load_m3u, remote, show_catalog,
    },
    playback_ui::tests::RecordingHost,
    pointer_ui::HitTarget,
};
use crate::{
    Catalog, FormFactor, HostEvent, HostKey,
    catalog::{FollowEdits, FollowReply},
    guide_view::{self, CarrierHit},
};

const ORBIT: &str = "Orbit Play XYZ SE";
const TIDE: &str = "Tidecast XYZ SE";

fn team(text: &str) -> FollowTarget {
    FollowTarget::Team(FollowText::stored(text).unwrap())
}

fn follows(teams: &[&str]) -> Follows {
    let mut follows = Follows::default();
    for side in teams {
        assert_eq!(
            follows.set(&team(side), FollowState::Active, chrono::Utc::now()),
            Ok(true)
        );
    }
    follows
}

fn ready(teams: &[&str]) -> FollowsState {
    FollowsState::Ready(Arc::new(follows(teams)))
}

/// Next up: Alpha against Beta on two services, then Alpha against Gamma.
fn matches() -> Vec<(String, String)> {
    [
        (ORBIT, event("Alpha FC", "Beta FC", 5)),
        (TIDE, event("Alpha FC", "Beta FC", 5)),
        (ORBIT, event("Alpha FC", "Gamma FC", 10)),
    ]
    .map(|(group, name)| (group.to_owned(), name))
    .to_vec()
}

/// Home on [`matches`], whose Follow edits the test answers, with
/// Follows ready and empty.
fn answering(
    cx: &mut TestAppContext,
    form: FormFactor,
    size: (f32, f32),
    channels: &[(String, String)],
) -> (WindowHandle<GuideSurface>, TempDir, FollowEdits) {
    let (catalog, edits) = Catalog::answering_follows();
    let window = launch_on(cx, RecordingHost::new(form), size, Arc::new(catalog));
    let directory = load_m3u(cx, window, channels, true);
    edits.publish(ready(&[]));
    cx.run_until_parked();
    (window, directory, edits)
}

/// Focuses the open sheet's Follow row at `slot`.
fn focus_row(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, slot: usize) {
    window
        .update(cx, |view, _, cx| {
            assert!(view.home.set_chooser_focus(CarrierFocus::Follow(slot)));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
}

/// The one edit sent since the last look, with its reply.
fn sent_one(edits: &mut FollowEdits) -> (FollowTarget, FollowState, FollowReply) {
    let mut sent = edits.sent();
    assert_eq!(sent.len(), 1, "one edit sent");
    sent.pop().unwrap()
}

fn pending(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> bool {
    window
        .update(cx, |view, _, _| view.follow_edit.is_some())
        .unwrap()
}

/// Whether the open sheet's row at `slot` reads Following.
fn following(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, slot: usize) -> bool {
    window
        .update(cx, |view, _, _| {
            let sheet = view.home.sheet_follows().expect("the sheet is open");
            matches!(sheet.rows()[slot].state, FollowRowState::Following(_))
        })
        .unwrap()
}

/// The Follow words showing, wherever they show.
fn feedback(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Option<&'static str> {
    window
        .update(cx, |view, _, _| match view.feedback {
            Some(Said::Follow(words, _)) => Some(words),
            _ => None,
        })
        .unwrap()
}

/// What the open sheet's line says, and what the toast says.
fn said(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
) -> (Option<&'static str>, Option<&'static str>) {
    window
        .update(cx, |view, _, _| (view.sheet_words(), view.toast()))
        .unwrap()
}

/// Opens the sheet of Next up's card at `index` on its first Follow row.
fn open_sheet_of(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, index: usize) {
    window
        .update(cx, |view, _, cx| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index,
            }));
            assert!(view.home.open_follow_sheet());
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(layer(cx, window), Layer::Carriers);
    cx.refresh().unwrap();
    cx.run_until_parked();
}

/// Whether Home draws a followed card in `row`.
fn marked_in(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, row: HomeRow) -> bool {
    window
        .update(cx, |view, _, _| {
            (view.home.rows().iter())
                .filter(|view| view.kind == row)
                .flat_map(|view| &view.cards)
                .filter_map(HomeCard::event)
                .any(|card| card.followed())
        })
        .unwrap()
}

fn reply(cx: &mut TestAppContext, reply: FollowReply, outcome: Result<Durability, FollowsError>) {
    reply.send(outcome).unwrap();
    cx.run_until_parked();
}

/// Where a debug selector was painted, if it was.
fn drawn(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    selector: String,
) -> Option<Bounds<Pixels>> {
    gpui::VisualTestContext::from_window(window.into(), cx).debug_bounds(selector.leak())
}

fn inside(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

#[gpui::test]
fn a_click_placed_on_a_follow_row_writes_it_and_the_sheet_stays(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    open_carriers(cx, window, 0);
    let Some(row) = painted_bounds(cx, window, guide_view::carrier_follow_selector(0)) else {
        return;
    };
    let center = row.center();
    let hit = window
        .update(cx, |view, window, _| view.hit_test(window, center))
        .unwrap();
    assert_eq!(hit, Some(HitTarget::Carrier(CarrierHit::Follow(0))));
    super::input::tests::click(cx, window, center);
    let (target, want, answer) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Alpha FC"), FollowState::Active));
    assert_eq!(layer(cx, window), Layer::Carriers, "the sheet stays open");
    assert!(!following(cx, window, 0), "never ahead of the store");

    edits.publish(ready(&["Alpha FC"]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(following(cx, window, 0));
    assert_eq!(feedback(cx, window), None, "success says nothing");
}

/// The reply that follows an edit's publication changes nothing Home
/// shows, so Home's revision moves once, for the publication.
#[gpui::test]
fn a_reply_after_its_publication_costs_home_no_pass(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    let revision = |cx: &mut TestAppContext| {
        window
            .update(cx, |view, _, _| view.home.revision())
            .unwrap()
    };
    let pressed = revision(cx);
    edits.publish(ready(&["Alpha FC"]));
    cx.run_until_parked();
    let published = revision(cx);
    assert_ne!(published, pressed, "the row changed");
    reply(cx, answer, Ok(Durability::Durable));
    assert_eq!(revision(cx), published);
    assert!(following(cx, window, 0));
}

/// While an edit is pending every Follow row ignores presses: the same
/// row, the other side's, and a row of another card's sheet opened since.
#[gpui::test]
fn a_second_press_while_one_is_pending_is_ignored(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    assert!(pending(cx, window));

    remote(cx, window, HostKey::Activate);
    remote(cx, window, HostKey::Arrow(Direction::Down));
    remote(cx, window, HostKey::Activate);
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);
    window
        .update(cx, |view, _, cx| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 1,
            }));
            assert!(view.home.open_follow_sheet());
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    remote(cx, window, HostKey::Activate);
    assert!(
        edits.sent().is_empty(),
        "every press while pending is ignored"
    );

    edits.publish(ready(&["Alpha FC"]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert!(following(cx, window, 0));
    remote(cx, window, HostKey::Activate);
    let (target, want, _) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Alpha FC"), FollowState::Removed));
}

#[gpui::test]
fn the_reply_and_the_publication_end_an_edit_in_either_order(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);

    // The publication first: the row changes, and the edit waits for its
    // reply.
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    edits.publish(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(following(cx, window, 0));
    assert!(pending(cx, window));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));

    // The reply first: it finds the publication the surface has not woken
    // for, and the late wake changes nothing.
    focus_row(cx, window, 1);
    remote(cx, window, HostKey::Activate);
    let (target, _, answer) = sent_one(&mut edits);
    assert_eq!(target, team("Beta FC"));
    edits.publish_unseen(ready(&["Alpha FC", "Beta FC"]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert!(following(cx, window, 1));
    edits.wake();
    cx.run_until_parked();
    assert!(following(cx, window, 0) && following(cx, window, 1));
    assert_eq!(feedback(cx, window), None);
}

#[gpui::test]
fn back_right_after_a_press_then_the_edit_landing_changes_home_at_once(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);
    assert!(!marked_in(cx, window, HomeRow::NextUp));

    edits.publish(ready(&["Alpha FC"]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(marked_in(cx, window, HomeRow::NextUp));
    assert!(marked_in(cx, window, HomeRow::ForYou));
}

#[gpui::test]
fn a_catalog_refresh_while_an_edit_is_pending_leaves_it_to_finish(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);

    let refreshed = [(ORBIT.to_owned(), event("Alpha FC", "Delta FC", 15))];
    let (_refreshed_directory, catalog) = fixture_catalog(&refreshed);
    show_catalog(cx, window, &catalog, true);
    assert_eq!(layer(cx, window), Layer::Screen, "the generation closed it");
    assert!(pending(cx, window));

    edits.publish(ready(&["Alpha FC"]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert!(marked_in(cx, window, HomeRow::NextUp));
}

/// Each way a write ends says what is true, and only the two that
/// replaced the file change the row.
#[gpui::test]
fn each_write_outcome_says_its_own_words(cx: &mut TestAppContext) {
    let outcomes: [(Result<Durability, FollowsError>, Option<&str>, bool); 4] = [
        (Ok(Durability::Durable), None, true),
        (
            Ok(Durability::Uncertain),
            Some("Changed for now. It may be lost after a restart."),
            true,
        ),
        (
            Err(FollowsError::Unavailable),
            Some("Couldn’t save that. Nothing changed."),
            false,
        ),
        (
            Err(FollowsError::Full),
            Some("This device’s Follows list is full."),
            false,
        ),
    ];
    for (outcome, words, changed) in outcomes {
        let (window, _directory, mut edits) =
            answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
        open_carriers(cx, window, 0);
        focus_row(cx, window, 0);
        remote(cx, window, HostKey::Activate);
        let (_, _, answer) = sent_one(&mut edits);
        if changed {
            edits.publish(ready(&["Alpha FC"]));
        }
        reply(cx, answer, outcome);
        assert_eq!(feedback(cx, window), words, "{outcome:?}");
        assert_eq!(following(cx, window, 0), changed, "{outcome:?}");
        assert!(!pending(cx, window));
    }
}

/// A new press clears the words a failed edit left, and leaves other
/// feedback alone; a reply the stopping worker dropped says nothing: the
/// row shows what was published.
#[gpui::test]
fn feedback_never_says_nothing_changed_beside_a_row_that_did(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    reply(cx, answer, Err(FollowsError::Unavailable));
    assert_eq!(feedback(cx, window), Some(FOLLOW_NOT_SAVED));

    // Within the feedback's time, a retry is pressed: its words go at once,
    // before the edit is published or answered.
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    assert_eq!(feedback(cx, window), None);
    edits.publish(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(following(cx, window, 0));
    assert_eq!(feedback(cx, window), None);
    reply(cx, answer, Ok(Durability::Durable));
    assert_eq!(feedback(cx, window), None);

    // Other words stay through a press. It is published, then its reply is
    // dropped.
    const OTHER: &str = "This action is unavailable.";
    window
        .update(cx, |view, _, cx| view.show_feedback(Some(OTHER), cx))
        .unwrap();
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    assert_eq!(said(cx, window), (None, Some(OTHER)), "other words stay");
    edits.publish(ready(&[]));
    drop(answer);
    cx.run_until_parked();
    assert!(!pending(cx, window));
    assert!(!following(cx, window, 0));
    assert_eq!(said(cx, window), (None, Some(OTHER)));
}

/// An edit's words belong to the Event whose sheet it was pressed in:
/// they show in that sheet's line, in the toast once it closes and while
/// another Event's sheet is open, and back in the line when its own sheet
/// opens again.
#[gpui::test]
fn follow_words_show_in_their_own_events_sheet_and_no_other(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    reply(cx, answer, Err(FollowsError::Unavailable));
    assert_eq!(said(cx, window), (Some(FOLLOW_NOT_SAVED), None));

    host_event(cx, window, HostEvent::Back);
    assert_eq!(said(cx, window), (None, Some(FOLLOW_NOT_SAVED)), "closed");

    // The next card's sheet, within the feedback's time.
    open_sheet_of(cx, window, 1);
    assert_eq!(
        said(cx, window),
        (None, Some(FOLLOW_NOT_SAVED)),
        "another Event's sheet"
    );
    assert!(drawn(cx, window, guide_view::CARRIER_FEEDBACK.to_owned()).is_none());

    host_event(cx, window, HostEvent::Back);
    open_carriers(cx, window, 0);
    assert_eq!(said(cx, window), (Some(FOLLOW_NOT_SAVED), None), "its own");
}

/// The toast shows the newest words: an edit's words replace an older
/// message there, and a later message replaces them.
#[gpui::test]
fn the_toast_shows_the_newest_words(cx: &mut TestAppContext) {
    const OTHER: &str = "This action is unavailable.";
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    let other = |cx: &mut TestAppContext| {
        window
            .update(cx, |view, _, cx| view.show_feedback(Some(OTHER), cx))
            .unwrap();
    };
    other(cx);
    assert_eq!(said(cx, window), (None, Some(OTHER)));
    reply(cx, answer, Err(FollowsError::Unavailable));
    assert_eq!(said(cx, window), (None, Some(FOLLOW_NOT_SAVED)), "newer");
    other(cx);
    assert_eq!(said(cx, window), (None, Some(OTHER)), "newer again");
    assert_eq!(feedback(cx, window), None);
}

/// A row that cannot be followed is no pointer target: a click there does
/// nothing and keeps the sheet, and the wheel over it still scrolls.
#[gpui::test]
fn a_dimmed_row_takes_no_click_and_lets_the_wheel_scroll(cx: &mut TestAppContext) {
    let many: Vec<_> = (0..20)
        .map(|service| {
            (
                format!("Service{service} XYZ SE"),
                event("Gamma FC", "www.gamma.invalid", 5),
            )
        })
        .collect();
    let (window, _directory, mut edits) = answering(cx, FormFactor::Desktop, (1280., 720.), &many);
    open_carriers(cx, window, 0);
    let Some(row) = painted_bounds(cx, window, guide_view::carrier_follow_selector(1)) else {
        return;
    };
    let hit = window
        .update(cx, |view, window, _| view.hit_test(window, row.center()))
        .unwrap();
    assert_eq!(hit, None);
    super::input::tests::click(cx, window, row.center());
    assert_eq!(layer(cx, window), Layer::Carriers, "the sheet stays");
    assert!(edits.sent().is_empty());

    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_event(
            PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                position: row.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-200.))),
                modifiers: Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
            }),
            cx,
        );
    })
    .unwrap();
    cx.refresh().unwrap();
    cx.run_until_parked();
    let moved = drawn(cx, window, guide_view::carrier_follow_selector(1));
    assert!(
        moved.is_none_or(|moved| moved.top() < row.top()),
        "{moved:?}"
    );
}

/// A surface whose catalog never started cannot take an edit, and says so.
#[gpui::test]
fn a_press_with_no_catalog_worker_saves_nothing_and_says_so(cx: &mut TestAppContext) {
    let window = launch(cx, RecordingHost::new(FormFactor::Desktop), (1280., 720.));
    let _directory = load_m3u(cx, window, &matches(), true);
    window
        .update(cx, |view, _, _| {
            view.home.set_follows(HomeFollows::ready(&follows(&[])));
        })
        .unwrap();
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    assert_eq!(
        feedback(cx, window),
        Some("Couldn’t save that. Nothing changed.")
    );
    assert!(!pending(cx, window));
}

/// While the sheet is open, an edit's words take the line under its
/// heading, not the toast: on every profile they stay inside the heading's
/// block and the sheet's edges, clear of the heading and Close, and the
/// list does not move. Where they are wider than the line, as on the
/// narrowest phone, they are drawn wrapped, as many lines as they shape
/// to; on a sheet narrower than any device's (170 wide), they are cut
/// after two lines rather than run onto the first row.
#[gpui::test]
fn follow_words_take_the_sheets_line_and_cover_nothing(cx: &mut TestAppContext) {
    let mut wrapped = false;
    for (form, size) in [
        (FormFactor::Television, (1920., 1080.)),
        (FormFactor::Television, (1280., 720.)),
        (FormFactor::Desktop, (1280., 720.)),
        (FormFactor::Handheld, (412., 915.)),
        (FormFactor::Handheld, (320., 640.)),
        (FormFactor::Handheld, (170., 700.)),
        (FormFactor::Handheld, (915., 412.)),
        (FormFactor::Handheld, (800., 1280.)),
    ] {
        let (window, _directory, mut edits) = answering(cx, form, size, &matches());
        open_carriers(cx, window, 0);
        focus_row(cx, window, 0);
        let row = guide_view::carrier_follow_selector(0);
        let Some(before) = painted_bounds(cx, window, row.clone()) else {
            // GPUI records no bounds in this build.
            return;
        };
        remote(cx, window, HostKey::Activate);
        let (_, _, answer) = sent_one(&mut edits);
        // The longest words an edit says.
        reply(cx, answer, Ok(Durability::Uncertain));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let case = format!("{form:?} {size:?}");
        assert!(
            drawn(cx, window, "feedback".to_owned()).is_none(),
            "{case}: no toast"
        );
        let words = painted_bounds(cx, window, guide_view::CARRIER_FEEDBACK.to_owned()).unwrap();
        let heading = painted_bounds(cx, window, "carrier-heading".to_owned()).unwrap();
        let close = painted_bounds(cx, window, "carrier-close".to_owned()).unwrap();
        let after = painted_bounds(cx, window, row.clone()).unwrap();
        assert_eq!(after, before, "{case}: the list stays");
        assert!(
            !words.intersects(&heading) && !words.intersects(&close),
            "{case}"
        );
        assert!(
            words.bottom() <= after.top(),
            "{case}: {words:?} above {after:?}"
        );
        assert!(words.left() >= heading.left(), "{case}");
        let sheet = painted_bounds(cx, window, guide_view::CARRIER_SHEET.to_owned()).unwrap();
        assert!(
            words.left() >= sheet.left() && words.right() <= sheet.right(),
            "{case}: {words:?} inside {sheet:?}"
        );
        // The words as the text system shapes them in the line's width.
        let (lines, line) = window
            .update(cx, |view, window, _| {
                let unit = view.sheet_layout(window).unit;
                let shaped = window
                    .text_system()
                    .shape_text(
                        FOLLOW_UNCERTAIN.into(),
                        gpui::px(17. * unit),
                        &[gpui::TextRun {
                            font: gpui::font(guide_view::SAIRA),
                            len: FOLLOW_UNCERTAIN.len(),
                            ..gpui::TextRun::default()
                        }],
                        Some(words.size.width),
                        None,
                    )
                    .unwrap();
                let lines: usize = shaped.iter().map(|l| l.wrap_boundaries.len() + 1).sum();
                (lines, 24. * unit)
            })
            .unwrap();
        wrapped |= lines > 1;
        let drawn = lines.min(2) as f32 * line;
        assert!(
            (f32::from(words.size.height) - drawn).abs() < 1.,
            "{case}: {lines} lines shaped, {words:?} drawn"
        );
    }
    assert!(wrapped, "some size makes the words wrap");
}

/// Every Follow edit's words fit the sheet's line, and every dimmed line
/// its own, in the shipped fonts.
#[cfg(target_os = "linux")]
#[test]
fn the_sheets_lines_show_their_whole_text() {
    guide_view::assert_carrier_lines_fit(&[FOLLOW_NOT_SAVED, FOLLOW_UNCERTAIN, FOLLOWS_FULL]);
}

/// With no sheet open, as after Back, an edit's words take the toast, which
/// fits a phone's width less its margins.
#[gpui::test]
fn follow_words_take_the_toast_once_the_sheet_is_closed(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Handheld, (412., 915.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 0);
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);
    reply(cx, answer, Ok(Durability::Uncertain));
    cx.refresh().unwrap();
    cx.run_until_parked();
    let Some(toast) = painted_bounds(cx, window, "feedback".to_owned()) else {
        return;
    };
    assert!(
        toast.left() >= gpui::px(20.) && toast.right() <= gpui::px(392.),
        "{toast:?}"
    );
}

/// On the narrowest sheet a title's note wraps to two lines, and the list
/// gives it the room: the first entry starts below it.
#[gpui::test]
fn a_note_that_wraps_keeps_clear_of_the_first_entry(cx: &mut TestAppContext) {
    // A titled Event, in the time-first shape.
    let starts = (chrono::Utc::now() + chrono::TimeDelta::minutes(5))
        .with_timezone(&chrono_tz::Europe::Stockholm);
    let title = format!(
        "{} Orbit Cup Final {} XYZSE",
        starts.format("%H:%M"),
        starts.format("%-d/%-m")
    );
    let window = launch(cx, RecordingHost::new(FormFactor::Handheld), (170., 700.));
    let services = [ORBIT, TIDE].map(|group| (group.to_owned(), title.clone()));
    let _directory = load_m3u(cx, window, &services, true);
    let phrase = |text| FollowTarget::Phrase(FollowText::stored(text).unwrap());
    let mut kept = Follows::default();
    for target in [phrase("Orbit Cup Final"), phrase("Orbit Cup")] {
        assert_eq!(
            kept.set(&target, FollowState::Active, chrono::Utc::now()),
            Ok(true)
        );
    }
    window
        .update(cx, |view, _, _| {
            view.home.set_follows(HomeFollows::ready(&kept))
        })
        .unwrap();
    open_carriers(cx, window, 0);
    cx.refresh().unwrap();
    cx.run_until_parked();
    let Some(note) = painted_bounds(cx, window, guide_view::CARRIER_DIM_LINE.to_owned()) else {
        return;
    };
    let entry = painted_bounds(cx, window, guide_view::carrier_entry_selector(0)).unwrap();
    // One line of the note's text is 24 units tall.
    let line = window
        .update(cx, |view, window, _| 24. * view.sheet_layout(window).unit)
        .unwrap();
    assert!(note.size.height > gpui::px(line), "it wraps here: {note:?}");
    assert!(note.bottom() <= entry.top(), "{note:?} above {entry:?}");
}

#[gpui::test]
fn follow_rows_are_tall_enough_to_touch(cx: &mut TestAppContext) {
    for size in [(412., 915.), (915., 412.), (800., 1280.)] {
        let (window, _directory, _edits) = answering(cx, FormFactor::Handheld, size, &matches());
        open_carriers(cx, window, 0);
        for slot in 0..2 {
            let Some(row) = painted_bounds(cx, window, guide_view::carrier_follow_selector(slot))
            else {
                return;
            };
            assert!(f32::from(row.size.height) >= 48., "{size:?} {row:?}");
        }
    }
}

/// Focus reaching a Follow row brings it into view on a sheet scrolled
/// away from it.
#[gpui::test]
fn reveal_brings_a_follow_row_into_view_on_a_scrolled_sheet(cx: &mut TestAppContext) {
    let many: Vec<_> = (0..20)
        .map(|service| {
            (
                format!("Service{service} XYZ SE"),
                event("Alpha FC", "Rival FC", 5),
            )
        })
        .collect();
    let (window, _directory, _edits) = answering(cx, FormFactor::Handheld, (915., 412.), &many);
    open_carriers(cx, window, 0);
    window
        .update(cx, |view, _, cx| {
            view.carrier_viewport.scroll(8.);
            cx.notify();
        })
        .unwrap();
    cx.refresh().unwrap();
    cx.run_until_parked();
    assert!(
        drawn(cx, window, guide_view::carrier_follow_selector(1)).is_none(),
        "scrolled out of sight"
    );
    // From the first entry, Up reaches the last Follow row.
    window
        .update(cx, |view, _, _| {
            let (chooser, card) = view.home.chooser().unwrap();
            assert_eq!(chooser.position(card), Some((0, 0)));
        })
        .unwrap();
    remote(cx, window, HostKey::Arrow(Direction::Up));
    cx.refresh().unwrap();
    cx.run_until_parked();
    let Some(row) = painted_bounds(cx, window, guide_view::carrier_follow_selector(1)) else {
        return;
    };
    let hit = window
        .update(cx, |view, window, _| view.hit_test(window, row.center()))
        .unwrap();
    assert_eq!(hit, Some(HitTarget::Carrier(CarrierHit::Follow(1))));
}

/// The star leads the time line of a followed card, in the card, before
/// its "+N" chip, on every profile down to the narrowest card a phone
/// gives; the time gives way before the star does. The longest line,
/// "Tomorrow HH:MM", is among them, beside a "+N" chip.
#[gpui::test]
fn the_star_leads_the_time_line_inside_every_followed_card(cx: &mut TestAppContext) {
    // One instant for the fixture and every surface's clock, so midnight
    // passing while the test runs changes nothing.
    let now = chrono::Local::now().fixed_offset();
    let noon = (now.with_timezone(&chrono::Local).date_naive() + chrono::Days::new(1))
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_local_timezone(chrono::Local)
        .earliest()
        .unwrap();
    let mut channels = matches();
    for group in [ORBIT, TIDE] {
        channels.push((
            group.to_owned(),
            event_at("Beta FC", "Delta FC", noon.to_utc()),
        ));
    }
    for (form, size, narrowest) in [
        (FormFactor::Television, (1920., 1080.), false),
        (FormFactor::Desktop, (1280., 720.), false),
        (FormFactor::Handheld, (800., 1280.), false),
        (FormFactor::Handheld, (170., 700.), true),
        (FormFactor::Handheld, (915., 412.), false),
    ] {
        let window = launch(cx, RecordingHost::new(form), size);
        window
            .update(cx, |view, _, _| {
                view.set_clock(now);
            })
            .unwrap();
        let _directory = load_m3u(cx, window, &channels, true);
        let places = window
            .update(cx, |view, window, cx| {
                view.home
                    .set_follows(HomeFollows::ready(&follows(&["Beta FC"])));
                let metrics = guide_view::home::metrics(view.guide_layout(window));
                assert_eq!(metrics.card_width == 200., narrowest, "{size:?}");
                cx.notify();
                let now = view.now.to_utc();
                (view.home.rows().iter().enumerate())
                    .flat_map(|(position, row)| {
                        (row.cards.iter().enumerate()).filter_map(move |(index, card)| {
                            let card = card.event().filter(|card| card.followed())?;
                            let (when, _) = guide_view::home::start_line(card.starts_at(), now);
                            Some((position, index, card.more() > 0, when))
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap();
        cx.refresh().unwrap();
        cx.run_until_parked();
        let mut checked = 0;
        let mut tomorrow_with_more = 0;
        for (position, index, more, when) in places {
            let part = |part| guide_view::home::card_part_selector(position, index, part);
            let Some(card) = drawn(cx, window, guide_view::home::card_selector(position, index))
            else {
                // Off screen, or GPUI records no bounds in this build.
                continue;
            };
            let star = drawn(cx, window, part("star")).expect("a followed card's star");
            assert!(inside(card, star), "{size:?} {star:?} in {card:?}");
            let chip = more.then(|| drawn(cx, window, part("more")).unwrap());
            if let Some(chip) = chip {
                assert!(star.right() <= chip.left(), "{size:?}");
            }
            match drawn(cx, window, part("time")) {
                Some(time) => assert_time_fits(card, star, chip, time, size),
                None => assert!(narrowest && more, "{size:?}: the time gives way only there"),
            }
            checked += 1;
            tomorrow_with_more += usize::from(more && when.starts_with("Tomorrow "));
        }
        assert!(
            checked > 0 || !cfg!(debug_assertions),
            "{size:?}: a star is drawn"
        );
        assert!(
            tomorrow_with_more > 0 || !cfg!(debug_assertions),
            "{size:?}: a card reading Tomorrow with +N is drawn"
        );
    }
}

/// The time line sits after the star and ends before the "+N" chip, or the
/// card's edge.
fn assert_time_fits(
    card: Bounds<Pixels>,
    star: Bounds<Pixels>,
    chip: Option<Bounds<Pixels>>,
    time: Bounds<Pixels>,
    size: (f32, f32),
) {
    assert!(time.left() >= star.right(), "{size:?}");
    let end = chip.map_or(card.right(), |chip| chip.left());
    assert!(time.right() <= end, "{size:?} {time:?}");
}
