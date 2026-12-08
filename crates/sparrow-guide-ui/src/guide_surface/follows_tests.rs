//! Follows on the surface: the sheet's Follow rows, the mark on a card, and
//! how a press on a row is carried to its outcome.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use gpui::{
    AppContext, Bounds, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext, WindowHandle,
};
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState};
use sparrow_installed_playback::tv::{
    TvPlaybackCommand as Command, TvPlaybackPhase, TvPlaybackRunner,
};
use sparrow_tv_guide::{
    guide_screen::ToolbarFocus,
    home::{CarrierFocus, FollowRowState, HomeCard, HomeFocus, HomeFollows, HomeRow},
    now_focus::Direction,
};
use tempfile::TempDir;
use tokio::sync::mpsc::Receiver;

use super::{
    GuideSurface, Layer, Said, Shown,
    home_ui::tests::{
        LINEAR, WATCHED, event, event_at, open_carriers, painted_bounds, watch_orbit,
    },
    home_ui::{FOLLOW_NOT_SAVED, FOLLOW_UNCERTAIN, FOLLOWS_FULL},
    input::tests::{
        find, fixture_catalog, host_event, launch, launch_on, layer, load_m3u, remote, show_catalog,
    },
    playback_ui::tests::{RecordingHost, playing_snapshot, tune_revision},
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
    // As a load publishes: no edit made them.
    edits.publish_pulled(ready(&[]));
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

/// Moves the surface's clock a minute on, which rebuilds Home.
fn next_minute(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
    window
        .update(cx, |view, _, cx| {
            view.minute_boundary(view.now + chrono::TimeDelta::seconds(60));
            view.sync_view(cx);
        })
        .unwrap();
    cx.run_until_parked();
}

fn home_revision(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> u64 {
    window
        .update(cx, |view, _, _| view.home.revision())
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
/// shows, so Home's revision moves once, for the publication, and the
/// surface asks for no frame.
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
    let view = window.root(cx).unwrap();
    let frames = Arc::new(AtomicUsize::new(0));
    let _observing = cx.update(|cx| {
        let frames = frames.clone();
        cx.observe(&view, move |_, _| {
            frames.fetch_add(1, Ordering::Relaxed);
        })
    });
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert_eq!(frames.load(Ordering::Relaxed), 0, "no frame for the reply");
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
        .update(cx, |view, _, _| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 1,
            }));
        })
        .unwrap();
    remote(cx, window, HostKey::Menu);
    assert_eq!(layer(cx, window), Layer::Carriers);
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
    cx.run_until_parked();
    // The viewer's own press: at once, before its reply, not staged.
    assert!(marked_in(cx, window, HomeRow::NextUp));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(marked_in(cx, window, HomeRow::NextUp));
    assert!(marked_in(cx, window, HomeRow::ForYou));
}

/// A change no press of the viewer's made, such as a Hub's, arriving
/// while Follows are ready and nothing is open, moves no card: Home takes
/// it at its next rebuild.
#[gpui::test]
fn a_pulled_change_waits_for_homes_next_rebuild(cx: &mut TestAppContext) {
    let (window, _directory, edits) = answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    let revision = home_revision(cx, window);
    edits.publish_pulled(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(!marked_in(cx, window, HomeRow::NextUp));
    assert_eq!(home_revision(cx, window), revision, "nothing rebuilt");

    next_minute(cx, window);
    assert!(
        marked_in(cx, window, HomeRow::NextUp),
        "the minute takes it"
    );
    // Taken once: the next minute keeps what Home has.
    next_minute(cx, window);
    assert!(marked_in(cx, window, HomeRow::NextUp));
}

/// A change the Hub wrote while an edit of the viewer's is pending waits
/// for Home's next rebuild like any other, and the edit's failed reply,
/// which wakes the surface, does not give it to Home early.
#[gpui::test]
fn a_pulled_change_waits_while_an_edit_is_pending_and_after_it_fails(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    open_carriers(cx, window, 0);
    focus_row(cx, window, 1);
    remote(cx, window, HostKey::Activate);
    let (target, _, answer) = sent_one(&mut edits);
    assert_eq!(target, team("Beta FC"));
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);

    edits.publish_pulled(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(!marked_in(cx, window, HomeRow::NextUp), "staged");
    reply(cx, answer, Err(FollowsError::Unavailable));
    assert!(
        !marked_in(cx, window, HomeRow::NextUp),
        "the failed reply leaves it staged"
    );
    next_minute(cx, window);
    assert!(
        marked_in(cx, window, HomeRow::NextUp),
        "the minute takes it"
    );
}

/// A surface opened after edits were made in this run starts from their
/// count: the Hub's next change is staged like any other.
#[gpui::test]
fn a_surface_opened_after_edits_stages_the_hubs_next_change(cx: &mut TestAppContext) {
    let (catalog, edits) = Catalog::answering_follows();
    edits.publish(ready(&[]));
    let window = launch_on(
        cx,
        RecordingHost::new(FormFactor::Desktop),
        (1280., 720.),
        Arc::new(catalog),
    );
    let _directory = load_m3u(cx, window, &matches(), true);
    edits.publish_pulled(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(!marked_in(cx, window, HomeRow::NextUp), "staged");
    next_minute(cx, window);
    assert!(marked_in(cx, window, HomeRow::NextUp));
}

/// Follows that finish loading apply at once, though no edit made them.
#[gpui::test]
fn follows_leaving_loading_apply_at_once(cx: &mut TestAppContext) {
    let (catalog, edits) = Catalog::answering_follows();
    let window = launch_on(
        cx,
        RecordingHost::new(FormFactor::Desktop),
        (1280., 720.),
        Arc::new(catalog),
    );
    let _directory = load_m3u(cx, window, &matches(), true);
    edits.publish_pulled(ready(&["Alpha FC"]));
    cx.run_until_parked();
    assert!(marked_in(cx, window, HomeRow::NextUp));
}

/// An Event sheet opened over a staged change reads it, so its star is
/// true, and its close gives it to Home.
#[gpui::test]
fn an_event_sheet_opened_over_a_pulled_change_reads_it(cx: &mut TestAppContext) {
    let (window, _directory, edits) =
        answering(cx, FormFactor::Television, (1920., 1080.), &matches());
    edits.publish_pulled(ready(&["Alpha FC"]));
    cx.run_until_parked();
    open_sheet_of(cx, window, 0);
    assert!(
        following(cx, window, 0),
        "the sheet reads the staged change"
    );
    next_minute(cx, window);
    assert!(
        !marked_in(cx, window, HomeRow::NextUp),
        "never under the sheet"
    );
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);
    assert!(marked_in(cx, window, HomeRow::NextUp), "taken as it closes");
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
    // A key with nothing to say, as an arrow in the Guide, leaves an edit's
    // words their time.
    window
        .update(cx, |view, _, cx| view.show_feedback(None, cx))
        .unwrap();
    assert_eq!(said(cx, window), (None, Some(FOLLOW_NOT_SAVED)), "kept");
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

/// Alpha against Delta, started, on one service: Activate on its card
/// tunes at once, with no sheet. No match of [`matches`] has its sides, so
/// beside them it stays its own Event.
fn started() -> Vec<(String, String)> {
    vec![(ORBIT.to_owned(), event("Alpha FC", "Delta FC", -10))]
}

const STARTED: HomeFocus = HomeFocus::Card {
    row: HomeRow::StartedRecently,
    index: 0,
};

/// Home on `channels` whose runner takes the playback commands sent, with
/// Follows ready and `teams` followed.
fn taking_tunes(
    cx: &mut TestAppContext,
    form: FormFactor,
    size: (f32, f32),
    channels: &[(String, String)],
    teams: &[&str],
) -> (WindowHandle<GuideSurface>, TempDir, Receiver<Command>) {
    // A tune's lookup runs on the catalog worker's runtime.
    cx.executor().allow_parking();
    let (directory, installed) = fixture_catalog(channels);
    let (runner, commands) = TvPlaybackRunner::taking_commands();
    let catalog = Arc::new(Catalog::attached(Arc::clone(&installed), runner));
    catalog.follow_edits().publish(ready(teams));
    let window = launch_on(cx, RecordingHost::new(form), size, catalog);
    show_catalog(cx, window, &installed, true);
    window
        .update(cx, |view, _, _| assert!(view.home.set_focus(STARTED)))
        .unwrap();
    (window, directory, commands)
}

/// The desktop's key `key`, unmodified, reaching the window.
fn key_down(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, key: &str, held: bool) {
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    key: key.into(),
                    key_char: None,
                    modifiers: Modifiers::default(),
                },
                is_held: held,
                prefer_character_input: false,
            }),
            cx,
        )
    })
    .unwrap();
    cx.run_until_parked();
}

/// The focus of the open Event sheet, if one is open.
fn sheet_focus(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
) -> Option<CarrierFocus> {
    window
        .update(cx, |view, _, _| {
            view.home
                .chooser()
                .map(|(chooser, _)| chooser.focus().clone())
        })
        .unwrap()
}

fn tunes_started(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> u64 {
    window.update(cx, |view, _, _| tune_revision(view)).unwrap()
}

/// The menu key and the desktop's `I` open a started one-Carrier Event's
/// sheet on its first Follow row; neither tunes, though Activate there
/// would at once.
#[gpui::test]
fn the_menu_key_and_i_open_the_sheet_on_its_first_follow_row_without_tuning(
    cx: &mut TestAppContext,
) {
    let (window, _directory, mut commands) =
        taking_tunes(cx, FormFactor::Desktop, (1280., 720.), &started(), &[]);
    let before = tunes_started(cx, window);
    for name in ["the menu key", "I"] {
        match name {
            "I" => key_down(cx, window, "i", false),
            _ => remote(cx, window, HostKey::Menu),
        }
        assert_eq!(layer(cx, window), Layer::Carriers, "{name}");
        assert_eq!(
            sheet_focus(cx, window),
            Some(CarrierFocus::Follow(0)),
            "{name}"
        );
        assert_eq!(tunes_started(cx, window), before, "{name} tunes nothing");
        assert!(commands.try_recv().is_err(), "{name} sends nothing");
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
    }

    remote(cx, window, HostKey::Activate);
    assert_ne!(
        tunes_started(cx, window),
        before,
        "Activate on the card tunes"
    );
    assert_eq!(layer(cx, window), Layer::Screen);
}

/// Each place the keys must not reach: the sheet stays shut and nothing
/// else moves.
#[gpui::test]
fn the_keys_do_nothing_off_homes_own_cards(cx: &mut TestAppContext) {
    let mut channels = started();
    channels.extend(
        [(LINEAR, "Orbit One HD"), (LINEAR, "Orbit One 4K")]
            .map(|(group, name)| (group.to_owned(), name.to_owned())),
    );
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Desktop, (1280., 720.), &channels, &[]);
    watch_orbit(cx, window);
    let shut = |cx: &mut TestAppContext, what: &str| {
        remote(cx, window, HostKey::Menu);
        key_down(cx, window, "i", false);
        assert_eq!(sheet_focus(cx, window), None, "{what}");
        assert_ne!(layer(cx, window), Layer::Carriers, "{what}");
    };
    let focus = |cx: &mut TestAppContext, focus: HomeFocus| {
        window
            .update(cx, |view, _, cx| {
                assert!(view.home.set_focus(focus));
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    };

    host_event(
        cx,
        window,
        HostEvent::Key {
            key: HostKey::Menu,
            held: true,
        },
    );
    key_down(cx, window, "i", true);
    assert_eq!(sheet_focus(cx, window), None, "a held key");

    focus(cx, WATCHED);
    shut(cx, "a Channel card");

    focus(cx, HomeFocus::Toolbar(ToolbarFocus::Search));
    shut(cx, "the toolbar");

    focus(cx, STARTED);
    window
        .update(cx, |view, _, cx| view.show(Shown::Guide, cx))
        .unwrap();
    shut(cx, "the Guide");
    window
        .update(cx, |view, _, cx| view.show(Shown::Home, cx))
        .unwrap();

    window
        .update(cx, |view, _, cx| {
            view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(layer(cx, window), Layer::Fullscreen);
    shut(cx, "fullscreen");

    // The dock takes focus from the Switch; Home's focus is put back on
    // the card behind its back.
    window
        .update(cx, |view, _, cx| {
            view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
            assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "left");
    focus(cx, STARTED);
    let docked = window
        .update(cx, |view, _, _| view.playback.dock_focused())
        .unwrap();
    assert!(docked);
    shut(cx, "the focused dock");
    cx.simulate_keystrokes(window.into(), "right");

    // No test host opens an editor, so one is set open over Home's own
    // screen, as the Android host's field stands while it is up. It holds
    // the menu key as it holds every key a screen takes.
    window
        .update(cx, |view, _, _| {
            view.active_editor = Some(super::ActiveEditor {
                generation: 1,
                target: super::TextTarget::Search,
                rect: [0; 4],
            });
        })
        .unwrap();
    assert_eq!(layer(cx, window), Layer::Screen);
    shut(cx, "an open editor");
    remote(cx, window, HostKey::Arrow(Direction::Up));
    let held = window.update(cx, |view, _, _| view.home.focus()).unwrap();
    assert_eq!(held, STARTED, "an arrow is held too");
}

/// A followed Event that is playing keeps its playing look and its tune on
/// Activate; the menu key opens its sheet and leaves playback alone.
#[gpui::test]
fn a_followed_playing_event_keeps_its_look_and_its_tune(cx: &mut TestAppContext) {
    let (window, _directory, mut commands) = taking_tunes(
        cx,
        FormFactor::Television,
        (1920., 1080.),
        &started(),
        &["Alpha FC"],
    );
    let channel = window
        .update(cx, |view, _, cx| {
            let card = view.home.card(HomeRow::StartedRecently, 0).unwrap();
            let card = card.event().unwrap();
            assert!(card.followed());
            let channel = card.entries()[0].members()[0].channel().id().clone();
            let mut snapshot = playing_snapshot(false, TvPlaybackPhase::Playing);
            snapshot.selected.as_mut().unwrap().channel = channel.clone();
            view.playback_update(snapshot, cx);
            channel
        })
        .unwrap();
    cx.run_until_parked();
    // Following puts the Event in For you too; the focused card is the
    // one in Started recently.
    let position = window
        .update(cx, |view, _, _| {
            (view.home.rows().iter())
                .position(|row| row.kind == HomeRow::StartedRecently)
                .unwrap()
        })
        .unwrap();
    let part = |part| guide_view::home::card_part_selector(position, 0, part);
    // Debug builds record every bound, and `painted_bounds` fails if one is
    // missing; only a release build skips this.
    let card = painted_bounds(cx, window, guide_view::home::card_selector(position, 0));
    if let Some(card) = card {
        let playing = painted_bounds(cx, window, part("playing")).unwrap();
        let star = painted_bounds(cx, window, part("star")).unwrap();
        let time = painted_bounds(cx, window, part("time")).unwrap();
        assert!(inside(card, playing) && inside(card, star));
        assert_time_fits(card, star, None, time, (1920., 1080.));
    }

    let before = tunes_started(cx, window);
    remote(cx, window, HostKey::Menu);
    assert_eq!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));
    assert!(following(cx, window, 0));
    assert_eq!(tunes_started(cx, window), before);
    assert!(commands.try_recv().is_err(), "playback is left alone");
    host_event(cx, window, HostEvent::Back);

    remote(cx, window, HostKey::Activate);
    let executor = cx.foreground_executor().clone();
    match executor.block_test(commands.recv()) {
        Some(Command::Tune { target, .. }) => assert_eq!(target.channel, channel),
        _ => panic!("Activate tunes the card's Channel"),
    }
    assert_eq!(layer(cx, window), Layer::Screen);
}

/// The Activity dump and the Follows’ own diagnostics
/// count Follows and marked cards, and never name a followed side or title.
#[gpui::test]
fn diagnostics_count_follows_and_never_name_one(cx: &mut TestAppContext) {
    let (window, _directory, edits) = answering(cx, FormFactor::Desktop, (1280., 720.), &matches());
    // A Sport Follow is kept, though this build matches nothing on it.
    let mut kept = follows(&["Alpha FC"]);
    let now = chrono::Utc::now();
    let phrase = FollowTarget::Phrase(FollowText::stored("Orbit Cup").unwrap());
    let sport = FollowTarget::Sport(sparrow_core::SportId::new("xyz_ball").unwrap());
    for target in [phrase, sport] {
        assert_eq!(kept.set(&target, FollowState::Active, now), Ok(true));
    }
    edits.publish_pulled(FollowsState::Ready(Arc::new(kept)));
    cx.run_until_parked();
    // Staged, as a Hub's change is: the minute takes it.
    next_minute(cx, window);
    cx.refresh().unwrap();
    cx.run_until_parked();

    let (guide, follows, marked) = window
        .update(cx, |view, _, _| {
            let marked = (view.home.rows().iter())
                .flat_map(|row| &row.cards)
                .filter_map(HomeCard::event)
                .filter(|card| card.followed())
                .count();
            let (guide, _) = view.catalog.guide_diagnostics();
            (guide, view.catalog.follows_diagnostics(), marked)
        })
        .unwrap();
    assert!(marked > 0);
    assert_eq!(usize::from(guide.home.followed), marked);
    assert_eq!(
        follows,
        crate::FollowsDiagnostics {
            state: "ready",
            teams: 1,
            phrases: 1,
            records: 3,
            // The team and the title; this build sends no Sport.
            waiting: 2,
        }
    );
    let dump = format!("{} {}", guide.home_fields(), follows.follows_fields());
    assert!(
        dump.ends_with(&format!(
            " home_followed={marked} follows=ready follows_teams=1 follows_phrases=1 \
             follows_records=3 follows_waiting=2"
        )),
        "{dump}"
    );

    // Copy diagnostics carries the same counts: see
    // `diagnostics_name_the_hubs_state_and_never_its_address_or_token`.
    let text = format!("{dump}\n{follows:?}").to_lowercase();
    for name in ["alpha", "beta", "gamma", "orbit cup", "xyz_ball"] {
        assert!(!text.contains(name), "{name} in {text}");
    }
}

/// A secondary press and its release at `at`, as the desktop sends them.
fn right_click(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, at: Point<Pixels>) {
    for event in [
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
    ] {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_event(event, cx);
        })
        .unwrap();
    }
    cx.run_until_parked();
}

/// Where a press lands on Home's `focus`.
fn at_home(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    focus: HomeFocus,
) -> Point<Pixels> {
    find(cx, window, |hit| hit == Some(HitTarget::Home(focus)))
}

const NEXT: HomeFocus = HomeFocus::Card {
    row: HomeRow::NextUp,
    index: 0,
};

/// [`started`], [`matches`] and an ordinary Channel, on the desktop, with
/// the started card focused and nothing followed.
fn right_clickable(
    cx: &mut TestAppContext,
    size: (f32, f32),
) -> (WindowHandle<GuideSurface>, TempDir, Receiver<Command>) {
    let mut channels = started();
    channels.extend(matches());
    channels.extend(
        [(LINEAR, "Orbit One HD"), (LINEAR, "Orbit One 4K")]
            .map(|(group, name)| (group.to_owned(), name.to_owned())),
    );
    taking_tunes(cx, FormFactor::Desktop, size, &channels, &[])
}

/// A secondary press on an Event card other than the focused one opens
/// that card's sheet on its first Follow row and tunes nothing, also with
/// the dock focused, and also in a desktop window narrow enough for the
/// Pocket layout.
#[gpui::test]
fn a_right_press_on_an_event_card_opens_its_sheet_on_its_follow_rows(cx: &mut TestAppContext) {
    for size in [(1280., 720.), (412., 860.)] {
        let (window, _directory, mut commands) = right_clickable(cx, size);
        let before = tunes_started(cx, window);
        let at = at_home(cx, window, NEXT);
        right_click(cx, window, at);
        assert_eq!(layer(cx, window), Layer::Carriers, "{size:?}");
        assert_eq!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));
        let (focus, opened) = window
            .update(cx, |view, _, _| {
                let card = view.home.card(HomeRow::NextUp, 0).unwrap().event().unwrap();
                let opened = view.home.chooser().unwrap().0.event() == card.key();
                (view.home.focus(), opened)
            })
            .unwrap();
        assert_eq!(focus, NEXT, "{size:?}");
        assert!(opened, "{size:?}: that card's sheet");
        assert_eq!(tunes_started(cx, window), before, "{size:?}: no tune");
        assert!(commands.try_recv().is_err(), "{size:?}: no command");
        host_event(cx, window, HostEvent::Back);

        // The dock takes focus from the Switch.
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "left");
        let docked = window
            .update(cx, |view, _, _| view.playback.dock_focused())
            .unwrap();
        if !docked {
            assert!(size.0 < 600., "only the Pocket layout has no dock to focus");
            continue;
        }
        let at = at_home(cx, window, STARTED);
        right_click(cx, window, at);
        assert_eq!(
            layer(cx, window),
            Layer::Carriers,
            "{size:?}: from the dock"
        );
        let docked = window
            .update(cx, |view, _, _| view.playback.dock_focused())
            .unwrap();
        assert!(!docked, "{size:?}: the card took focus from the dock");
        assert_eq!(tunes_started(cx, window), before, "{size:?}: no tune");
    }
}

/// Everything a press turned down leaves as it was.
#[derive(Debug, PartialEq)]
struct Still {
    layer: Layer,
    focus: HomeFocus,
    sheet: Option<CarrierFocus>,
    docked: bool,
    tunes: u64,
}

fn still(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Still {
    window
        .update(cx, |view, _, _| Still {
            layer: view.top_layer(),
            focus: view.home.focus(),
            sheet: view
                .home
                .chooser()
                .map(|(chooser, _)| chooser.focus().clone()),
            docked: view.playback.dock_focused(),
            tunes: tune_revision(view),
        })
        .unwrap()
}

/// A secondary press anywhere but on an Event card on Home's own screen
/// changes nothing, focus included, and never tunes. A card from an older
/// generation is turned down by `HomeScreen::open_follow_sheet_at`, in
/// `sparrow-tv-guide`'s Follows tests: a surface draws its next frame from
/// the new generation's read before a press could land on one.
#[gpui::test]
fn a_right_press_anywhere_else_changes_nothing(cx: &mut TestAppContext) {
    // Each place from the dock and from a focused Event card, which a
    // press must neither leave nor open the sheet of.
    let places = [
        "a Channel card",
        "the +N chip",
        "the toolbar",
        "an open sheet",
        "the Guide",
        "fullscreen",
        "a phone",
    ];
    let places = places
        .into_iter()
        .flat_map(|place| [(place, true), (place, false)]);
    for (place, from_dock) in places {
        if place == "a phone" {
            if from_dock {
                continue;
            }
            let (window, _directory, _edits) =
                answering(cx, FormFactor::Handheld, (412., 915.), &matches());
            let before = still(cx, window);
            let at = at_home(cx, window, NEXT);
            right_click(cx, window, at);
            assert_eq!(still(cx, window), before, "{place}");
            continue;
        }
        let (window, _directory, mut commands) = right_clickable(cx, (1280., 720.));
        watch_orbit(cx, window);
        if from_dock {
            window
                .update(cx, |view, _, cx| {
                    view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                    assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
                })
                .unwrap();
            cx.simulate_keystrokes(window.into(), "left");
        }
        let mut at = at_home(cx, window, NEXT);
        match place {
            "a Channel card" => at = at_home(cx, window, WATCHED),
            "the +N chip" => {
                at = find(cx, window, |hit| {
                    matches!(hit, Some(HitTarget::Home(HomeFocus::More { .. })))
                });
            }
            "the toolbar" => {
                at = find(cx, window, |hit| {
                    matches!(
                        hit,
                        Some(HitTarget::Toolbar(_) | HitTarget::Home(HomeFocus::Toolbar(_)))
                    )
                });
            }
            "an open sheet" => {
                window
                    .update(cx, |view, _, cx| view.open_sources(cx))
                    .unwrap();
            }
            "the Guide" => {
                window
                    .update(cx, |view, _, cx| view.show(Shown::Guide, cx))
                    .unwrap();
            }
            _ => {
                window
                    .update(cx, |view, _, cx| {
                        view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert_eq!(layer(cx, window), Layer::Fullscreen);
            }
        }
        cx.run_until_parked();
        while commands.try_recv().is_ok() {}
        let before = still(cx, window);
        // Fullscreen and the Guide take focus from the dock themselves.
        let undocks = ["fullscreen", "the Guide"].contains(&place);
        assert!(before.docked == from_dock || undocks, "{place}: {before:?}");
        assert!(
            from_dock || before.focus == STARTED || place == "the Guide",
            "{place}: {before:?}"
        );
        right_click(cx, window, at);
        assert_eq!(still(cx, window), before, "{place}");
        assert!(commands.try_recv().is_err(), "{place}: no command");
    }
}

/// The remote's OK going down, or repeating while it is held.
fn ok_down(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, held: bool) {
    let key = HostKey::Activate;
    host_event(cx, window, HostEvent::Key { key, held });
}

/// The remote's OK coming back up.
fn ok_up(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, canceled: bool) {
    let key = HostKey::Activate;
    host_event(cx, window, HostEvent::KeyUp { key, canceled });
}

fn focus_home(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, focus: HomeFocus) {
    window
        .update(cx, |view, _, cx| {
            assert!(view.home.set_focus(focus));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
}

/// A tap of OK on an Event card tunes it once, at its release.
#[gpui::test]
fn a_tap_of_ok_on_an_event_card_tunes_at_its_release(cx: &mut TestAppContext) {
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &started(), &[]);
    let before = tunes_started(cx, window);
    ok_down(cx, window, false);
    assert_eq!(tunes_started(cx, window), before, "the press waits");
    ok_up(cx, window, false);
    let tuned = tunes_started(cx, window);
    assert_ne!(tuned, before, "the release tunes");
    ok_up(cx, window, false);
    assert_eq!(tunes_started(cx, window), tuned, "once");
    assert_eq!(layer(cx, window), Layer::Screen);
}

/// Holding OK on an Event card opens its sheet on the first Follow row, as
/// the menu key does, and tunes nothing. The rest of that hold, its repeats
/// and its release, presses nothing in the sheet; the next press does.
#[gpui::test]
fn holding_ok_on_an_event_card_opens_its_follow_rows_and_nothing_else(cx: &mut TestAppContext) {
    let (window, _directory, mut commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &started(), &[]);
    let before = tunes_started(cx, window);
    ok_down(cx, window, false);
    ok_down(cx, window, true);
    assert_eq!(layer(cx, window), Layer::Carriers);
    assert_eq!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));

    for _ in 0..3 {
        ok_down(cx, window, true);
    }
    ok_up(cx, window, false);
    assert_eq!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));
    // This catalog's edits reach no worker, so a press on a Follow row says
    // it saved nothing: words only a press makes.
    assert_eq!(feedback(cx, window), None, "no row was pressed");
    assert_eq!(tunes_started(cx, window), before);
    assert!(commands.try_recv().is_err(), "playback is left alone");

    remote(cx, window, HostKey::Activate);
    assert_eq!(
        feedback(cx, window),
        Some(FOLLOW_NOT_SAVED),
        "the next press is the row's"
    );
}

/// A press of OK acts only on what it went down on. Focus moving, a layer
/// over Home, a new catalog generation with the same Event, another key or
/// a canceled release each leave its release and its hold doing nothing.
/// The Shield sends that canceled release when the window loses focus, the
/// Activity pauses or stops, or a key it does not route goes down: a TV
/// surface does not watch its window's activation.
#[gpui::test]
fn a_press_of_ok_does_nothing_once_its_card_is_not_held(cx: &mut TestAppContext) {
    let channels = started();
    let (window, _directory, mut commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &channels, &[]);
    let before = tunes_started(cx, window);
    let nothing = |cx: &mut TestAppContext, what: &str| {
        assert_eq!(tunes_started(cx, window), before, "{what} tunes nothing");
        assert_eq!(sheet_focus(cx, window), None, "{what} opens no sheet");
    };

    for hold in [false, true] {
        let end = |cx: &mut TestAppContext| match hold {
            true => ok_down(cx, window, true),
            false => ok_up(cx, window, false),
        };

        ok_down(cx, window, false);
        focus_home(cx, window, HomeFocus::Toolbar(ToolbarFocus::Search));
        end(cx);
        nothing(cx, "focus moving");
        assert_eq!(layer(cx, window), Layer::Screen, "the toolbar takes none");
        focus_home(cx, window, STARTED);

        ok_down(cx, window, false);
        window
            .update(cx, |view, _, cx| view.open_sources(cx))
            .unwrap();
        end(cx);
        nothing(cx, "a layer");
        assert_eq!(layer(cx, window), Layer::Sources);
        host_event(cx, window, HostEvent::Back);
        focus_home(cx, window, STARTED);

        ok_down(cx, window, false);
        remote(cx, window, HostKey::Other);
        end(cx);
        nothing(cx, "another key");

        ok_down(cx, window, false);
        ok_up(cx, window, true);
        end(cx);
        nothing(cx, "a canceled release");
    }

    // The same Event, on the same focus, in another generation.
    let (_refreshed, installed) = fixture_catalog(&channels);
    let card = |cx: &mut TestAppContext| {
        window
            .update(cx, |view, _, _| {
                let card = view.home.card(HomeRow::StartedRecently, 0).unwrap();
                (card.event().unwrap().key().clone(), view.home.generation())
            })
            .unwrap()
    };
    let pressed = card(cx);
    ok_down(cx, window, false);
    show_catalog(cx, window, &installed, true);
    focus_home(cx, window, STARTED);
    let now = card(cx);
    assert_eq!(pressed.0, now.0, "the same Event");
    assert_ne!(pressed.1, now.1, "a new generation");
    ok_up(cx, window, false);
    nothing(cx, "a new generation");
    assert!(commands.try_recv().is_err(), "playback is left alone");

    remote(cx, window, HostKey::Activate);
    assert_ne!(tunes_started(cx, window), before, "a new press tunes");
}

/// Off an Event card OK acts at its press, as before: on a Channel card,
/// the "+N" chip, the toolbar, the Guide and in a sheet. A hold there opens
/// no Follow rows, and the release does nothing more.
#[gpui::test]
fn ok_off_an_event_card_acts_at_its_press(cx: &mut TestAppContext) {
    let mut channels = vec![
        (ORBIT.to_owned(), event("Alpha FC", "Beta FC", -10)),
        (TIDE.to_owned(), event("Alpha FC", "Beta FC", -10)),
    ];
    channels.extend(
        [(LINEAR, "Orbit One HD"), (LINEAR, "Orbit One 4K")]
            .map(|(group, name)| (group.to_owned(), name.to_owned())),
    );
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &channels, &[]);
    watch_orbit(cx, window);
    // Whether the press alone tuned, and the layer it left.
    let press = |cx: &mut TestAppContext| {
        let before = tunes_started(cx, window);
        ok_down(cx, window, false);
        let acted = (tunes_started(cx, window), layer(cx, window));
        ok_down(cx, window, true);
        ok_up(cx, window, false);
        let after = (tunes_started(cx, window), layer(cx, window));
        assert_eq!(acted, after, "the hold and the release do nothing more");
        (acted.0 != before, acted.1)
    };

    focus_home(cx, window, WATCHED);
    assert_eq!(press(cx), (true, Layer::Screen), "a Channel card");

    focus_home(
        cx,
        window,
        HomeFocus::More {
            row: HomeRow::StartedRecently,
            index: 0,
        },
    );
    assert_eq!(press(cx), (false, Layer::Carriers), "the +N chip");
    assert_ne!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));
    host_event(cx, window, HostEvent::Back);

    focus_home(cx, window, HomeFocus::Toolbar(ToolbarFocus::Search));
    assert_eq!(press(cx).1, Layer::Search, "the toolbar");
    host_event(cx, window, HostEvent::Back);

    window
        .update(cx, |view, _, cx| view.show(Shown::Guide, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(press(cx), (true, Layer::Screen), "the Guide");
    window
        .update(cx, |view, _, cx| view.show(Shown::Home, cx))
        .unwrap();

    focus_home(cx, window, STARTED);
    remote(cx, window, HostKey::Menu);
    assert_eq!(sheet_focus(cx, window), Some(CarrierFocus::Follow(0)));
    ok_down(cx, window, false);
    assert_eq!(
        feedback(cx, window),
        Some(FOLLOW_NOT_SAVED),
        "a sheet's row"
    );
}

/// The desktop's Enter tunes an Event card at its press, as before; a held
/// Enter does nothing more. The desktop has `I` and the secondary click for
/// Follow rows.
#[gpui::test]
fn the_desktops_enter_tunes_an_event_card_at_its_press(cx: &mut TestAppContext) {
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Desktop, (1280., 720.), &started(), &[]);
    let before = tunes_started(cx, window);
    key_down(cx, window, "enter", false);
    let tuned = tunes_started(cx, window);
    assert_ne!(tuned, before);
    key_down(cx, window, "enter", true);
    assert_eq!(tunes_started(cx, window), tuned);
    assert_eq!(sheet_focus(cx, window), None);
}

/// OK with no press waiting, a repeat or a release whose press ended or
/// was never seen, does nothing.
#[gpui::test]
fn ok_with_no_press_waiting_does_nothing(cx: &mut TestAppContext) {
    let (window, _directory, mut commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &started(), &[]);
    let before = tunes_started(cx, window);
    ok_down(cx, window, true);
    ok_up(cx, window, false);
    assert_eq!(tunes_started(cx, window), before);
    assert_eq!(sheet_focus(cx, window), None);
    assert_eq!(layer(cx, window), Layer::Screen);
    assert!(commands.try_recv().is_err(), "playback is left alone");
}

/// A second press of OK before the first's release takes over from it, and
/// its release tunes once. An arrow rolled into OK, its release coming
/// while OK is down, leaves the press to tune the card OK went down on.
#[gpui::test]
fn a_new_press_of_ok_takes_over_and_a_rolled_arrow_leaves_it(cx: &mut TestAppContext) {
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Television, (1920., 1080.), &started(), &[]);
    let before = tunes_started(cx, window);
    ok_down(cx, window, false);
    ok_down(cx, window, false);
    assert_eq!(tunes_started(cx, window), before, "both presses wait");
    ok_up(cx, window, false);
    let tuned = tunes_started(cx, window);
    assert_ne!(tuned, before, "the release tunes");
    ok_up(cx, window, false);
    assert_eq!(tunes_started(cx, window), tuned, "once");

    focus_home(cx, window, HomeFocus::Toolbar(ToolbarFocus::Search));
    let down = HostKey::Arrow(Direction::Down);
    host_event(
        cx,
        window,
        HostEvent::Key {
            key: down,
            held: false,
        },
    );
    let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
    assert_eq!(focus, STARTED, "the arrow reaches the card");
    ok_down(cx, window, false);
    host_event(
        cx,
        window,
        HostEvent::KeyUp {
            key: down,
            canceled: false,
        },
    );
    assert_eq!(tunes_started(cx, window), tuned, "the press waits");
    ok_up(cx, window, false);
    assert_ne!(tunes_started(cx, window), tuned, "and tunes");
}

/// Only a television waits for OK's release. On a phone a keyboard's Enter
/// on an Event card tunes at its press, as it always has; a hold opens no
/// Follow rows and the release does nothing more.
#[gpui::test]
fn on_a_phone_ok_on_an_event_card_tunes_at_its_press(cx: &mut TestAppContext) {
    let (window, _directory, _commands) =
        taking_tunes(cx, FormFactor::Handheld, (412., 915.), &started(), &[]);
    let before = tunes_started(cx, window);
    ok_down(cx, window, false);
    let tuned = tunes_started(cx, window);
    assert_ne!(tuned, before, "the press tunes");
    ok_down(cx, window, true);
    ok_up(cx, window, false);
    assert_eq!(tunes_started(cx, window), tuned);
    assert_eq!(sheet_focus(cx, window), None);
}
