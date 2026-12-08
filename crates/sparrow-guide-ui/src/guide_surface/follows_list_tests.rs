//! The list of Follows on the surface: the Sources sheet's Follows section,
//! See Follows, and the list it opens over the Sources sheet.

use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use chrono::{DateTime, DurationRound as _, TimeDelta, Utc};
use gpui::{
    AppContext as _, Bounds, KeyDownEvent, Keystroke, Modifiers, Pixels, PlatformInput, Point,
    ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase, VisualTestContext, WindowHandle,
    point, px,
};
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};
use sparrow_installed_catalog::{
    Durability, FollowsError, FollowsState, WatchHistory, WatchHistoryState,
};
use sparrow_installed_playback::tv::TvPlaybackPhase;
use sparrow_tv_guide::{
    follows_list::FollowsListFocus,
    home::{HomeCard, HomeFocus, HomeRow},
    now_focus::Direction,
};
use tempfile::TempDir;

use super::{
    GuideSurface, Layer,
    home_ui::tests::event_at,
    home_ui::{FOLLOW_NOT_SAVED, FOLLOW_UNCERTAIN, FOLLOWS_FULL},
    input::tests::{click, find, fixture_catalog, host_event, launch_on, layer, load_m3u, remote},
    playback_ui::tests::{RecordingHost, playing_snapshot},
    pointer_ui::HitTarget,
    source_flow::Presentation,
};
use crate::{
    Catalog, FormFactor, HostEvent, HostKey, Phase,
    catalog::{FollowEdits, FollowReply},
    guide_view::{self, FollowsSection, SourceFocus},
};

fn team(text: &str) -> FollowTarget {
    FollowTarget::Team(FollowText::stored(text).unwrap())
}

fn phrase(text: &str) -> FollowTarget {
    FollowTarget::Phrase(FollowText::stored(text).unwrap())
}

/// One instant, to the minute, for the fixture's Events, the Follows and
/// the surface's clock: read once, so a minute passing while a test runs
/// changes nothing. It stays near the real time, as listings name no year
/// and the catalog reads theirs from the time it loads them.
fn fixture_now() -> DateTime<Utc> {
    static NOW: LazyLock<DateTime<Utc>> = LazyLock::new(|| {
        Utc::now()
            .duration_trunc(TimeDelta::minutes(1))
            .expect("a minute fits")
    });
    *NOW
}

/// An Event Channel's name for a match `minutes` after [`fixture_now`].
fn event(home: &str, away: &str, minutes: i64) -> String {
    event_at(home, away, fixture_now() + TimeDelta::minutes(minutes))
}

fn follows(targets: &[FollowTarget]) -> Follows {
    let mut follows = Follows::default();
    for target in targets {
        assert_eq!(
            follows.set(target, FollowState::Active, fixture_now()),
            Ok(true)
        );
    }
    follows
}

fn ready(targets: &[FollowTarget]) -> FollowsState {
    FollowsState::Ready(Arc::new(follows(targets)))
}

/// A surface whose Follow edits the test answers, with Watch History ready
/// and `published` Follows, and the Sources sheet open on Close. Home has
/// no catalog, so it shows that it could not read one rather than wait.
fn sources(
    cx: &mut TestAppContext,
    form: FormFactor,
    size: (f32, f32),
    published: Option<FollowsState>,
) -> (WindowHandle<GuideSurface>, FollowEdits) {
    let (catalog, edits) = Catalog::answering_follows();
    let window = launch_on(cx, RecordingHost::new(form), size, Arc::new(catalog));
    if let Some(published) = published {
        edits.publish(published);
    }
    window
        .update(cx, |view, _, cx| {
            view.home.catalog_open_failed();
            view.watch_history = WatchHistoryState::Ready(Arc::new(WatchHistory::default()));
            view.open_sources(cx);
        })
        .unwrap();
    cx.run_until_parked();
    (window, edits)
}

fn source_focus(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> SourceFocus {
    window
        .update(cx, |view, _, _| view.source_focus())
        .unwrap()
        .expect("the Sources sheet is open")
}

fn section(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> FollowsSection {
    window
        .update(cx, |view, _, _| {
            FollowsSection::of(&view.follows, &view.hub)
        })
        .unwrap()
}

/// Where a debug selector was painted in the last frame, if it was.
fn drawn(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    selector: impl Into<String>,
) -> Option<Bounds<Pixels>> {
    cx.refresh().unwrap();
    cx.run_until_parked();
    VisualTestContext::from_window(window.into(), cx).debug_bounds(selector.into().leak())
}

/// [`drawn`], for what a test needs drawn: a debug build draws every
/// selector, a release build none, so there the test ends early.
fn painted(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    selector: impl Into<String>,
    what: &str,
) -> Option<Bounds<Pixels>> {
    let bounds = drawn(cx, window, selector);
    assert!(bounds.is_some() || !cfg!(debug_assertions), "{what}");
    bounds
}

fn row_drawn(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    row: usize,
) -> Option<Bounds<Pixels>> {
    drawn(cx, window, guide_view::follows_row_selector(row))
}

/// How many times the surface asks for a frame while `act` runs.
fn frames(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    act: impl FnOnce(&mut TestAppContext),
) -> usize {
    let view = window.root(cx).unwrap();
    let frames = Arc::new(AtomicUsize::new(0));
    let _observing = cx.update(|cx| {
        let frames = frames.clone();
        cx.observe(&view, move |_, _| {
            frames.fetch_add(1, Ordering::Relaxed);
        })
    });
    act(cx);
    cx.run_until_parked();
    frames.load(Ordering::Relaxed)
}

/// The section says what was published, and See Follows is drawn while
/// there is something to open, or Follows are still being read.
#[gpui::test]
fn the_follows_section_says_what_is_followed(cx: &mut TestAppContext) {
    let cases = [
        (None, FollowsSection::Loading, true),
        (Some(FollowsState::Off), FollowsSection::Off, false),
        (
            Some(ready(&[])),
            FollowsSection::Ready {
                teams: 0,
                titles: 0,
                hub: None,
            },
            true,
        ),
        (
            Some(ready(&[team("Alpha FC")])),
            FollowsSection::Ready {
                teams: 1,
                titles: 0,
                hub: None,
            },
            true,
        ),
        (
            Some(ready(&[
                team("Alpha FC"),
                phrase("Orbit Cup"),
                team("Beta FC"),
                phrase("Orbit Play"),
            ])),
            FollowsSection::Ready {
                teams: 2,
                titles: 2,
                hub: None,
            },
            true,
        ),
    ];
    for (published, expected, button) in cases {
        let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), published);
        assert_eq!(section(cx, window), expected);
        let line = drawn(cx, window, guide_view::FOLLOWS_LINE_SELECTOR);
        // GPUI records where only with its debug assertions.
        assert!(
            line.is_some() || !cfg!(debug_assertions),
            "the line is drawn"
        );
        if line.is_none() {
            return;
        }
        let see = drawn(cx, window, guide_view::SEE_FOLLOWS_SELECTOR);
        assert_eq!(see.is_some(), button, "{expected:?}");
    }
}

/// Follows that finish loading while the sheet is open, to an empty list
/// or to off, redraw the section though Home ranks alike before and after.
#[gpui::test]
fn the_section_repaints_when_loading_follows_land(cx: &mut TestAppContext) {
    for landed in [ready(&[]), FollowsState::Off] {
        let (window, edits) = sources(cx, FormFactor::Desktop, (1280., 720.), None);
        assert_eq!(section(cx, window), FollowsSection::Loading);
        let revision = window
            .update(cx, |view, _, _| view.home.revision())
            .unwrap();
        let expected = FollowsSection::of(&landed, &sparrow_hub_client::HubState::OFF);
        let asked = frames(cx, window, |cx| {
            edits.publish(landed);
            cx.run_until_parked();
        });
        assert!(asked > 0, "{expected:?}: a frame");
        assert_eq!(section(cx, window), expected);
        assert_eq!(
            window
                .update(cx, |view, _, _| view.home.revision())
                .unwrap(),
            revision,
            "Home ranks alike"
        );
    }
}

/// See Follows sits between Clear watch history and the Hub in the order
/// the remote moves through, and takes no focus until Follows are read.
#[gpui::test]
fn see_follows_is_between_clear_and_the_hub_once_follows_are_read(cx: &mut TestAppContext) {
    let (window, edits) = sources(cx, FormFactor::Television, (1920., 1080.), None);
    let down = |cx: &mut TestAppContext| {
        remote(cx, window, HostKey::Arrow(Direction::Down));
        source_focus(cx, window)
    };
    for _ in 0..3 {
        down(cx);
    }
    assert_eq!(source_focus(cx, window), SourceFocus::ClearHistory);
    let past_loading = down(cx);
    assert_ne!(
        past_loading,
        SourceFocus::SeeFollows,
        "dimmed while loading"
    );
    remote(cx, window, HostKey::Arrow(Direction::Up));
    assert_eq!(source_focus(cx, window), SourceFocus::ClearHistory);

    edits.publish(ready(&[]));
    cx.run_until_parked();
    assert_eq!(down(cx), SourceFocus::SeeFollows);
    assert_eq!(down(cx), past_loading, "then the Hub");
    remote(cx, window, HostKey::Arrow(Direction::Up));
    assert_eq!(source_focus(cx, window), SourceFocus::SeeFollows);
    remote(cx, window, HostKey::Arrow(Direction::Up));
    assert_eq!(source_focus(cx, window), SourceFocus::ClearHistory);
}

/// Opens the list from See Follows with the remote.
fn open_list(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
    window
        .update(cx, |view, _, _| view.focus_source(SourceFocus::SeeFollows))
        .unwrap();
    remote(cx, window, HostKey::Activate);
    assert_eq!(layer(cx, window), Layer::Follows);
}

fn list_focus(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> FollowsListFocus {
    window
        .update(cx, |view, _, _| {
            view.follows_list().map(|list| list.focus())
        })
        .unwrap()
        .expect("the list is open")
}

fn key_down(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, key: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    key: key.into(),
                    key_char: None,
                    modifiers: Modifiers::default(),
                },
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        )
    })
    .unwrap();
    cx.run_until_parked();
}

fn wheel(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, at: Point<Pixels>, dy: f32) {
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_event(
            PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
            }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
}

/// Whether See Follows is drawn whole: a press at its top and at its
/// bottom both land on it.
fn see_follows_whole(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> bool {
    let Some(see) = drawn(cx, window, guide_view::SEE_FOLLOWS_SELECTOR) else {
        return false;
    };
    window
        .update(cx, |view, window, _| {
            [see.top() + px(1.), see.bottom() - px(1.)]
                .into_iter()
                .all(|y| {
                    view.hit_test(window, point(see.center().x, y))
                        == Some(HitTarget::Source(SourceFocus::SeeFollows))
                })
        })
        .unwrap()
}

/// The Sources sheet is back on See Follows, drawn whole.
fn back_on_see_follows(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
    assert_eq!(layer(cx, window), Layer::Sources);
    assert_eq!(source_focus(cx, window), SourceFocus::SeeFollows);
    assert!(
        see_follows_whole(cx, window) || !cfg!(debug_assertions),
        "See Follows is in view"
    );
}

/// A list of `rows` teams, Team0 FC on.
fn teams(rows: usize) -> Vec<FollowTarget> {
    (0..rows)
        .map(|row| team(&format!("Team{row} FC")))
        .collect()
}

/// See Follows opens the list on its first row, drawn in place of the
/// Sources sheet. Back returns to that same Sources session on See Follows,
/// and a second Back closes Sources.
#[gpui::test]
fn see_follows_opens_the_list_and_back_returns_to_the_same_sources(cx: &mut TestAppContext) {
    let published = ready(&[phrase("Orbit Cup"), team("Alpha FC")]);
    let (window, _edits) = sources(cx, FormFactor::Television, (1920., 1080.), Some(published));
    let session = window
        .update(cx, |view, _, _| {
            view.source.as_ref().map(|source| source.sheet)
        })
        .unwrap();
    open_list(cx, window);
    assert_eq!(list_focus(cx, window), FollowsListFocus::Row(0));
    let texts = window
        .update(cx, |view, _, _| {
            let list = view.follows_list().unwrap();
            list.rows()
                .iter()
                .map(|row| row.text().to_owned())
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(texts, ["Alpha FC", "Orbit Cup"], "teams first");
    if drawn(cx, window, guide_view::FOLLOWS_SHEET).is_some() {
        assert!(
            drawn(cx, window, guide_view::SEE_FOLLOWS_SELECTOR).is_none(),
            "the Sources sheet is not drawn under the list"
        );
        assert!(drawn(cx, window, guide_view::FOLLOWS_SHEET_LINE).is_some());
    }

    host_event(cx, window, HostEvent::Back);
    back_on_see_follows(cx, window);
    let same = window
        .update(cx, |view, _, _| {
            view.source.as_ref().map(|source| source.sheet)
        })
        .unwrap();
    assert_eq!(same, session, "the same Sources session");
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);
}

/// With nothing followed the list still opens, on Close, with one line in
/// place of the rows and none under the heading.
#[gpui::test]
fn an_empty_list_opens_on_close_and_says_how_to_follow(cx: &mut TestAppContext) {
    let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(ready(&[])));
    open_list(cx, window);
    assert_eq!(list_focus(cx, window), FollowsListFocus::Close);
    if painted(cx, window, guide_view::FOLLOWS_SHEET, "the sheet is drawn").is_some() {
        assert!(drawn(cx, window, guide_view::FOLLOWS_EMPTY_LINE).is_some());
        assert!(drawn(cx, window, guide_view::FOLLOWS_SHEET_LINE).is_none());
    }
    remote(cx, window, HostKey::Arrow(Direction::Down));
    assert_eq!(list_focus(cx, window), FollowsListFocus::Close);
    remote(cx, window, HostKey::Activate);
    back_on_see_follows(cx, window);
}

/// Escape, Close by key or by click, and a press on the scrim each close
/// only the list. A press on blank space inside its panel leaves it open.
#[gpui::test]
fn each_way_out_returns_to_sources_and_blank_space_keeps_the_list(cx: &mut TestAppContext) {
    let published = ready(&[team("Alpha FC")]);
    for way in ["escape", "close key", "close click", "scrim"] {
        let (window, _edits) = sources(
            cx,
            FormFactor::Desktop,
            (1280., 720.),
            Some(published.clone()),
        );
        open_list(cx, window);
        let blank = find(cx, window, |hit| hit.is_none());
        click(cx, window, blank);
        assert_eq!(layer(cx, window), Layer::Follows, "{way}: blank space");
        match way {
            "escape" => key_down(cx, window, "escape"),
            "close key" => {
                remote(cx, window, HostKey::Arrow(Direction::Up));
                assert_eq!(list_focus(cx, window), FollowsListFocus::Close);
                remote(cx, window, HostKey::Activate);
            }
            "close click" => {
                let close = find(cx, window, |hit| {
                    hit == Some(HitTarget::Follows(FollowsListFocus::Close))
                });
                click(cx, window, close);
            }
            _ => {
                let scrim = find(cx, window, |hit| hit == Some(HitTarget::Scrim));
                click(cx, window, scrim);
            }
        }
        back_on_see_follows(cx, window);
    }
}

/// Up from the first row reaches Close, Down stops at the last row, and
/// Left and Right do nothing. The menu key and I are held to doing nothing
/// with an Event card under the list, in
/// `the_minute_and_a_new_generation_leave_the_list_and_home_held`.
#[gpui::test]
fn the_arrows_move_through_close_and_the_rows(cx: &mut TestAppContext) {
    let published = ready(&[team("Alpha FC"), team("Beta FC")]);
    let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
    open_list(cx, window);
    let press = |cx: &mut TestAppContext, key| {
        remote(cx, window, HostKey::Arrow(key));
        list_focus(cx, window)
    };
    assert_eq!(press(cx, Direction::Down), FollowsListFocus::Row(1));
    assert_eq!(press(cx, Direction::Down), FollowsListFocus::Row(1));
    assert_eq!(press(cx, Direction::Left), FollowsListFocus::Row(1));
    assert_eq!(press(cx, Direction::Right), FollowsListFocus::Row(1));
    assert_eq!(press(cx, Direction::Up), FollowsListFocus::Row(0));
    assert_eq!(press(cx, Direction::Up), FollowsListFocus::Close);
    assert_eq!(press(cx, Direction::Down), FollowsListFocus::Row(0));
}

/// The list stills what moves under it, as every sheet does.
#[gpui::test]
fn an_open_list_holds_the_minute_the_toolbar_and_the_backdrop(cx: &mut TestAppContext) {
    let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(ready(&[])));
    open_list(cx, window);
    window
        .update(cx, |view, _, cx| {
            assert!(view.top_layer().is_sheet());
            assert!(view.toolbar_covered());
            assert!(view.backdrop_paused());
            // Even on Backdrop, which nothing focuses under the list.
            view.focus_source(SourceFocus::Backdrop);
            assert!(!view.backdrop_preview_focused());
            let clock = view.now + TimeDelta::seconds(60);
            view.minute_boundary(clock);
            assert!(view.minute_tick.is_none(), "no minute animation under it");
            view.close_follows(cx);
            assert_eq!(view.top_layer(), Layer::Sources);
            view.close_sources(cx);
            assert!(!view.toolbar_covered());
            view.minute_boundary(clock + TimeDelta::seconds(60));
            assert!(view.minute_tick.is_some());
        })
        .unwrap();
}

/// Down through a list longer than the view keeps the focused row whole
/// in view, and Up back to Close returns to the top.
#[gpui::test]
fn the_keys_bring_the_focused_row_into_view(cx: &mut TestAppContext) {
    let (window, _edits) = sources(
        cx,
        FormFactor::Desktop,
        (1280., 720.),
        Some(ready(&teams(30))),
    );
    open_list(cx, window);
    let Some(list) = painted(cx, window, guide_view::FOLLOWS_LIST, "the list") else {
        return;
    };
    for row in 1..30 {
        remote(cx, window, HostKey::Arrow(Direction::Down));
        let bounds = row_drawn(cx, window, row).expect("the focused row is drawn");
        assert!(
            bounds.top() >= list.top() && bounds.bottom() <= list.bottom(),
            "row {row}: {bounds:?} in {list:?}"
        );
    }
    for _ in 0..30 {
        remote(cx, window, HostKey::Arrow(Direction::Up));
    }
    assert_eq!(list_focus(cx, window), FollowsListFocus::Close);
    let first = row_drawn(cx, window, 0).expect("the first row is drawn");
    assert!(first.top() >= list.top(), "{first:?}");
}

/// A press on a row the list's edge cuts focuses that row where it is
/// drawn: the list does not move, so a second press lands on it again.
/// The wheel then scrolls the list.
#[gpui::test]
fn a_click_acts_where_the_row_is_drawn_and_the_wheel_scrolls(cx: &mut TestAppContext) {
    let (window, _edits) = sources(
        cx,
        FormFactor::Desktop,
        (1280., 720.),
        Some(ready(&teams(30))),
    );
    open_list(cx, window);
    let Some(list) = painted(cx, window, guide_view::FOLLOWS_LIST, "the list is drawn") else {
        return;
    };
    // The lowest row drawn, cut by the list's bottom edge.
    let (row, bounds) = (0..30)
        .filter_map(|row| Some((row, row_drawn(cx, window, row)?)))
        .find(|(_, bounds)| bounds.bottom() > list.bottom())
        .expect("a row is cut by the list's edge");
    assert!(bounds.top() < list.bottom(), "{bounds:?} shows in {list:?}");
    let at = point(bounds.center().x, (bounds.top() + list.bottom()) / 2.);
    click(cx, window, at);
    assert_eq!(list_focus(cx, window), FollowsListFocus::Row(row));
    assert_eq!(row_drawn(cx, window, row), Some(bounds), "the list stayed");
    let hit = window
        .update(cx, |view, window, _| view.hit_test(window, at))
        .unwrap();
    assert_eq!(hit, Some(HitTarget::Follows(FollowsListFocus::Row(row))));

    let first = row_drawn(cx, window, 0).unwrap();
    wheel(cx, window, first.center(), -100.);
    let moved = row_drawn(cx, window, 0);
    assert!(
        moved.is_none_or(|moved| moved.top() < first.top()),
        "{moved:?}"
    );
}

/// A press on See Follows that the Sources sheet scrolled half out of view
/// leaves that sheet where it is. Closing the list brings it back with See
/// Follows in view.
#[gpui::test]
fn closing_the_list_reveals_a_see_follows_pressed_half_in_view(cx: &mut TestAppContext) {
    let (window, _edits) = sources(
        cx,
        FormFactor::Desktop,
        (960., 480.),
        Some(ready(&[team("Alpha FC")])),
    );
    let whole = see_follows_rows(cx, window).len();
    assert!(whole > 0, "See Follows takes a press");
    let at = loop {
        let rows = see_follows_rows(cx, window);
        if !rows.is_empty() && rows.len() < whole {
            break rows[rows.len() / 2];
        }
        let moved = window
            .update(cx, |view, window, _| {
                let sheet = view.sheet_layout(window);
                view.scroll_sources(sheet, 0.25)
            })
            .unwrap();
        assert!(moved, "the sheet scrolls until the header cuts See Follows");
    };
    click(cx, window, at);
    assert_eq!(layer(cx, window), Layer::Follows);
    host_event(cx, window, HostEvent::Back);
    back_on_see_follows(cx, window);
    assert_eq!(see_follows_rows(cx, window).len(), whole, "whole again");
}

/// Where a press down the middle of the Sources sheet lands on See
/// Follows, by the surface's own hit test, so a release build finds it.
fn see_follows_rows(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
) -> Vec<Point<Pixels>> {
    window
        .update(cx, |view, window, _| {
            let layout = view.layout(window);
            let sheet = layout.region(layout.m.sheet);
            let x = px((sheet.origin[0] + sheet.width - sheet.sheet_width() / 2.) * layout.unit);
            let height = f32::from(window.viewport_size().height) as u32;
            (0..height)
                .map(|y| point(x, px(y as f32)))
                .filter(|&at| {
                    view.hit_test(window, at) == Some(HitTarget::Source(SourceFocus::SeeFollows))
                })
                .collect()
        })
        .unwrap()
}

/// On a phone the list draws in the region the other sheets use: a tap
/// on a row focuses it, and a tap above the sheet, on what it covers,
/// closes only the list.
#[gpui::test]
fn on_a_phone_the_list_fills_the_sheet_region(cx: &mut TestAppContext) {
    let (window, _edits) = sources(
        cx,
        FormFactor::Handheld,
        (412., 915.),
        Some(ready(&teams(3))),
    );
    open_list(cx, window);
    let Some(sheet) = painted(cx, window, guide_view::FOLLOWS_SHEET, "the sheet is drawn") else {
        return;
    };
    let region = window
        .update(cx, |view, window, _| {
            let layout = view.layout(window);
            let [_, top, _, height] = layout.m.sheet;
            (top * layout.unit, (top + height) * layout.unit)
        })
        .unwrap();
    assert!(
        f32::from(sheet.top()) >= region.0 - 0.5 && f32::from(sheet.bottom()) <= region.1 + 0.5,
        "{sheet:?} in {region:?}"
    );
    let row = row_drawn(cx, window, 1).unwrap();
    assert!(f32::from(row.size.height) >= 48.);
    click(cx, window, row.center());
    assert_eq!(list_focus(cx, window), FollowsListFocus::Row(1));
    click(cx, window, point(sheet.center().x, sheet.top() - px(4.)));
    back_on_see_follows(cx, window);
}

/// The heading line's words, the line that stands for no rows and every
/// Follow edit's words fit their lines in the shipped fonts.
#[cfg(target_os = "linux")]
#[test]
fn the_lists_lines_show_their_whole_text() {
    guide_view::assert_follows_lines_fit(&[FOLLOW_NOT_SAVED, FOLLOW_UNCERTAIN, FOLLOWS_FULL]);
}

// Pressing rows, their words, and Home held while the list is open.

const ORBIT: &str = "Orbit Play XYZ SE";
const TIDE: &str = "Tidecast XYZ SE";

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

/// Home on [`matches`] with `published` Follows, and the list open over
/// the Sources sheet.
fn home_and_list(
    cx: &mut TestAppContext,
    published: FollowsState,
) -> (WindowHandle<GuideSurface>, TempDir, FollowEdits) {
    home_and_list_with(cx, published, &[])
}

/// [`home_and_list`], with `more` Channels beside [`matches`], on a
/// surface whose clock is [`fixture_now`].
fn home_and_list_with(
    cx: &mut TestAppContext,
    published: FollowsState,
    more: &[(String, String)],
) -> (WindowHandle<GuideSurface>, TempDir, FollowEdits) {
    let (catalog, edits) = Catalog::answering_follows();
    let host = RecordingHost::new(FormFactor::Desktop);
    let window = launch_on(cx, host, (1280., 720.), Arc::new(catalog));
    window
        .update(cx, |view, _, _| {
            view.set_clock(fixture_now().fixed_offset())
        })
        .unwrap();
    let channels = [matches(), more.to_vec()].concat();
    let directory = load_m3u(cx, window, &channels, true);
    edits.publish(published);
    cx.run_until_parked();
    window
        .update(cx, |view, _, cx| {
            view.watch_history = WatchHistoryState::Ready(Arc::new(WatchHistory::default()));
            view.open_sources(cx);
        })
        .unwrap();
    cx.run_until_parked();
    open_list(cx, window);
    (window, directory, edits)
}

/// Which of Next up's cards Home draws as followed.
fn marks(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Vec<bool> {
    window
        .update(cx, |view, _, _| {
            (view.home.rows().iter())
                .filter(|view| view.kind == HomeRow::NextUp)
                .flat_map(|view| &view.cards)
                .filter_map(HomeCard::event)
                .map(|card| card.followed())
                .collect()
        })
        .unwrap()
}

fn revision(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> u64 {
    window
        .update(cx, |view, _, _| view.home.revision())
        .unwrap()
}

/// Whether the list draws row `row` as followed: what it reads from the
/// Follows the surface took.
fn row_followed(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, row: usize) -> bool {
    window
        .update(cx, |view, _, _| {
            let FollowsState::Ready(follows) = &view.follows else {
                panic!("the list reads ready Follows");
            };
            view.follows_list().expect("the list is open").rows()[row].followed(follows)
        })
        .unwrap()
}

/// The rows' text, in order.
fn row_texts(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Vec<String> {
    window
        .update(cx, |view, _, _| {
            let list = view.follows_list().expect("the list is open");
            list.rows()
                .iter()
                .map(|row| row.text().to_owned())
                .collect()
        })
        .unwrap()
}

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

fn reply(cx: &mut TestAppContext, reply: FollowReply, outcome: Result<Durability, FollowsError>) {
    reply.send(outcome).unwrap();
    cx.run_until_parked();
}

/// What the list's line, the Event sheet's line and the toast say.
fn said(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> [Option<&'static str>; 3] {
    window
        .update(cx, |view, _, _| {
            [view.follows_words(), view.sheet_words(), view.toast()]
        })
        .unwrap()
}

/// A press removes a row's Follow and the same press brings it back. The
/// row waits for the store each time, and stays where it is.
#[gpui::test]
fn a_press_removes_a_follow_and_a_second_press_brings_it_back(cx: &mut TestAppContext) {
    let published = ready(&[phrase("Orbit Cup"), team("Alpha FC")]);
    let (window, mut edits) = sources(cx, FormFactor::Television, (1920., 1080.), Some(published));
    open_list(cx, window);
    remote(cx, window, HostKey::Activate);
    let (target, want, answer) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Alpha FC"), FollowState::Removed));
    assert!(row_followed(cx, window, 0), "never ahead of the store");

    edits.publish(ready(&[phrase("Orbit Cup")]));
    cx.run_until_parked();
    assert!(!row_followed(cx, window, 0));
    assert!(row_followed(cx, window, 1));
    assert_eq!(row_texts(cx, window), ["Alpha FC", "Orbit Cup"]);
    assert_eq!(list_focus(cx, window), FollowsListFocus::Row(0));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert_eq!(said(cx, window), [None, None, None]);

    remote(cx, window, HostKey::Activate);
    let (target, want, answer) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Alpha FC"), FollowState::Active));
    edits.publish(ready(&[phrase("Orbit Cup"), team("Alpha FC")]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(row_followed(cx, window, 0));
    assert_eq!(row_texts(cx, window), ["Alpha FC", "Orbit Cup"]);
}

/// A removal pulled from the Hub while the list is open redraws its row as
/// removed, and a Follow the same pull brought adds no row: the list keeps
/// the rows it opened with.
#[gpui::test]
#[expect(
    clippy::disallowed_methods,
    reason = "builds the publication the store's merge would write"
)]
fn a_pulled_removal_redraws_its_row_and_adds_none(cx: &mut TestAppContext) {
    use sparrow_core::HubFollow;

    let item = |value: &str, state: &str, revision: u64| {
        HubFollow::read(&format!(
            r#"{{"kind":"team","value":"{value}","state":"{state}","revision":{revision},"updatedAt":"2026-12-08T10:00:00.000Z"}}"#
        ))
    };
    // Alpha FC as a Hub holds it: offered, and taken by the Hub.
    let mut held = follows(&[phrase("Orbit Cup"), team("Alpha FC")]);
    held.merge_hub(&[item("Alpha FC", "active", 1)]);
    let mut pulled = held.clone();
    let (window, edits) = sources(
        cx,
        FormFactor::Television,
        (1920., 1080.),
        Some(FollowsState::Ready(Arc::new(held))),
    );
    open_list(cx, window);
    pulled.merge_hub(&[item("Alpha FC", "removed", 2), item("Beta FC", "active", 1)]);
    assert!(!pulled.is_active(&team("Alpha FC")) && pulled.is_active(&team("Beta FC")));
    let redrawn = frames(cx, window, |cx| {
        edits.publish_pulled(FollowsState::Ready(Arc::new(pulled)));
        cx.run_until_parked();
    });
    assert!(redrawn > 0, "the row redraws");
    assert!(!row_followed(cx, window, 0), "Alpha FC reads removed");
    assert!(row_followed(cx, window, 1));
    assert_eq!(row_texts(cx, window), ["Alpha FC", "Orbit Cup"]);
}

/// One edit is pending at a time across the list and an Event's sheet:
/// presses in either are ignored meanwhile, while moving, Close and See
/// Follows still work.
#[gpui::test]
fn a_press_while_one_is_pending_is_ignored_in_the_list_and_in_an_event_sheet(
    cx: &mut TestAppContext,
) {
    let (window, _directory, mut edits) = home_and_list(cx, ready(&[team("Alpha FC")]));
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    remote(cx, window, HostKey::Activate);
    assert!(edits.sent().is_empty(), "a second press in the list");

    remote(cx, window, HostKey::Arrow(Direction::Up));
    assert_eq!(list_focus(cx, window), FollowsListFocus::Close);
    remote(cx, window, HostKey::Activate);
    assert_eq!(layer(cx, window), Layer::Sources);
    remote(cx, window, HostKey::Activate);
    assert_eq!(layer(cx, window), Layer::Follows, "See Follows still opens");
    host_event(cx, window, HostEvent::Back);
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Screen);

    window
        .update(cx, |view, _, _| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 0,
            }));
        })
        .unwrap();
    remote(cx, window, HostKey::Menu);
    assert_eq!(layer(cx, window), Layer::Carriers);
    remote(cx, window, HostKey::Activate);
    assert!(edits.sent().is_empty(), "a press in an Event's sheet");

    edits.publish(ready(&[]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    remote(cx, window, HostKey::Activate);
    let (target, want, _) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Alpha FC"), FollowState::Active));
}

/// Each write outcome's words show in the list's own line while that
/// opening of it is open, then in the toast: over Sources once it closed,
/// and over the list opened again.
#[gpui::test]
fn the_lists_words_show_in_its_line_and_then_in_the_toast(cx: &mut TestAppContext) {
    let outcomes = [
        (Ok(Durability::Uncertain), FOLLOW_UNCERTAIN, true),
        (Err(FollowsError::Unavailable), FOLLOW_NOT_SAVED, false),
        (Err(FollowsError::Full), FOLLOWS_FULL, false),
    ];
    for (outcome, words, changed) in outcomes {
        let published = ready(&[team("Alpha FC")]);
        let (window, mut edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
        open_list(cx, window);
        remote(cx, window, HostKey::Activate);
        let (_, _, answer) = sent_one(&mut edits);
        if changed {
            edits.publish(ready(&[]));
        }
        reply(cx, answer, outcome);
        assert_eq!(said(cx, window), [Some(words), None, None], "{words}");
        assert_eq!(row_followed(cx, window, 0), !changed, "{words}");
        if let Some(line) = painted(cx, window, guide_view::FOLLOWS_SHEET_LINE, "the line") {
            let list = drawn(cx, window, guide_view::FOLLOWS_LIST).unwrap();
            assert!(line.bottom() <= list.top(), "{words}: above the rows");
        }

        host_event(cx, window, HostEvent::Back);
        assert_eq!(said(cx, window), [None, None, Some(words)], "{words}");
        remote(cx, window, HostKey::Activate);
        assert_eq!(layer(cx, window), Layer::Follows);
        assert_eq!(
            said(cx, window),
            [None, None, Some(words)],
            "{words}: not in a later opening's line"
        );
    }
}

/// Words from a press in the list never show in an Event sheet's line,
/// and words from a press in an Event's sheet never in the list's.
#[gpui::test]
fn words_never_cross_between_the_list_and_an_event_sheet(cx: &mut TestAppContext) {
    let (window, _directory, mut edits) = home_and_list(cx, ready(&[team("Alpha FC")]));
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    host_event(cx, window, HostEvent::Back);
    window
        .update(cx, |view, _, _| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 0,
            }));
        })
        .unwrap();
    remote(cx, window, HostKey::Menu);
    assert_eq!(layer(cx, window), Layer::Carriers);
    reply(cx, answer, Err(FollowsError::Unavailable));
    assert_eq!(said(cx, window), [None, None, Some(FOLLOW_NOT_SAVED)]);

    // The reverse: pressed in the Event's sheet, answered over the list.
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    window
        .update(cx, |view, _, cx| view.open_sources(cx))
        .unwrap();
    open_list(cx, window);
    reply(cx, answer, Err(FollowsError::Full));
    assert_eq!(said(cx, window), [None, None, Some(FOLLOWS_FULL)]);
}

/// A reply that comes once the list closed says its words in the toast
/// and in no sheet's line, and the reply and the publication end the edit
/// in either order.
#[gpui::test]
fn a_late_reply_says_its_words_in_the_toast_and_ends_the_edit_either_way(cx: &mut TestAppContext) {
    let published = ready(&[team("Alpha FC"), team("Beta FC")]);
    let (window, mut edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
    open_list(cx, window);

    // The publication, then the reply.
    remote(cx, window, HostKey::Activate);
    let (_, _, answer) = sent_one(&mut edits);
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Sources);
    edits.publish(ready(&[team("Beta FC")]));
    cx.run_until_parked();
    assert!(pending(cx, window));
    reply(cx, answer, Ok(Durability::Uncertain));
    assert!(!pending(cx, window));
    assert_eq!(said(cx, window), [None, None, Some(FOLLOW_UNCERTAIN)]);

    // The reply first: it finds the publication the surface has not woken
    // for, and the late wake changes nothing.
    remote(cx, window, HostKey::Activate);
    assert_eq!(row_texts(cx, window), ["Beta FC"]);
    remote(cx, window, HostKey::Activate);
    let (target, want, answer) = sent_one(&mut edits);
    assert_eq!((target, want), (team("Beta FC"), FollowState::Removed));
    edits.publish_unseen(ready(&[]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!pending(cx, window));
    assert!(!row_followed(cx, window, 0));
    let woken = frames(cx, window, |_| edits.wake());
    assert_eq!(woken, 0, "the late wake changes nothing");
}

/// The same text followed as a team and as a title is two rows that act
/// on their own targets, and a row followed again under another spelling
/// of its target is still that row, in its place, with its spelling.
#[gpui::test]
fn a_row_is_its_target_whatever_its_text(cx: &mut TestAppContext) {
    let published = ready(&[phrase("Orbit Cup"), team("Orbit Cup"), team("Beta FC")]);
    let (window, mut edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
    open_list(cx, window);
    assert_eq!(row_texts(cx, window), ["Orbit Cup", "Beta FC", "Orbit Cup"]);
    remote(cx, window, HostKey::Activate);
    let (target, _, answer) = sent_one(&mut edits);
    assert_eq!(target, team("Orbit Cup"));
    edits.publish(ready(&[phrase("Orbit Cup"), team("Beta FC")]));
    reply(cx, answer, Ok(Durability::Durable));
    assert!(!row_followed(cx, window, 0));
    assert!(row_followed(cx, window, 2), "the title is still followed");

    remote(cx, window, HostKey::Arrow(Direction::Down));
    remote(cx, window, HostKey::Arrow(Direction::Down));
    remote(cx, window, HostKey::Activate);
    let (target, want, answer) = sent_one(&mut edits);
    assert_eq!((target, want), (phrase("Orbit Cup"), FollowState::Removed));
    reply(cx, answer, Err(FollowsError::Unavailable));

    // Followed again elsewhere in the store, in capitals.
    edits.publish(ready(&[
        team("Beta FC"),
        phrase("Orbit Cup"),
        team("ORBIT CUP"),
    ]));
    cx.run_until_parked();
    assert!(row_followed(cx, window, 0));
    assert_eq!(row_texts(cx, window), ["Orbit Cup", "Beta FC", "Orbit Cup"]);
}

/// While the list is open Home keeps the Follows it had, and the list
/// repaints for a publication that changes a row and only then. Every way
/// out gives Home the newest Follows in that same step, one whose
/// notification has not run included, and a change the Hub wrote after it
/// waits for Home's next rebuild.
#[gpui::test]
fn home_holds_still_under_the_list_and_takes_the_newest_follows_on_each_way_out(
    cx: &mut TestAppContext,
) {
    let ways = [
        "back",
        "escape",
        "close",
        "scrim",
        "close sources",
        "restart sources",
        "fullscreen",
    ];
    for way in ways {
        let (window, _directory, edits) = home_and_list(cx, ready(&[team("Alpha FC")]));
        assert_eq!(marks(cx, window), [true, true], "{way}");
        let held = revision(cx, window);
        let repainted = frames(cx, window, |_| edits.publish(ready(&[])));
        assert!(repainted > 0, "{way}: the row repaints");
        assert!(!row_followed(cx, window, 0), "{way}");
        assert_eq!(marks(cx, window), [true, true], "{way}: Home held");
        assert_eq!(revision(cx, window), held, "{way}");
        let unlisted = frames(cx, window, |_| edits.publish(ready(&[team("Delta FC")])));
        assert_eq!(unlisted, 0, "{way}: no row reads otherwise");

        edits.publish_unseen(ready(&[team("Gamma FC")]));
        let taken = window
            .update(cx, |view, window, cx| {
                match way {
                    "back" => view.host_event(HostEvent::Back, window, cx),
                    "escape" | "close" | "scrim" => return None,
                    "close sources" => view.close_sources(cx),
                    "restart sources" => view.begin_source_draft(Presentation::Setup, cx),
                    _ => view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx),
                }
                Some(view.follows_list().is_none())
            })
            .unwrap();
        match (way, taken) {
            (_, Some(closed)) => assert!(closed, "{way}"),
            ("escape", _) => key_down(cx, window, "escape"),
            ("close", _) => {
                remote(cx, window, HostKey::Arrow(Direction::Up));
                remote(cx, window, HostKey::Activate);
            }
            _ => {
                let scrim = find(cx, window, |hit| hit == Some(HitTarget::Scrim));
                click(cx, window, scrim);
            }
        }
        assert!(
            window
                .update(cx, |view, _, _| view.follows_list().is_none())
                .unwrap(),
            "{way}"
        );
        assert_eq!(marks(cx, window), [false, true], "{way}: in the same step");
        // A change the Hub wrote after the list closed waits for Home's
        // next rebuild.
        edits.publish_pulled(ready(&[team("Beta FC")]));
        cx.run_until_parked();
        assert_eq!(marks(cx, window), [false, true], "{way}: staged");
        window
            .update(cx, |view, _, cx| {
                view.minute_boundary(view.now + TimeDelta::seconds(60));
                view.sync_view(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(marks(cx, window), [true, false], "{way}: at the minute");
    }
}

/// The Home row of the card whose title names `side`.
fn row_of(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, side: &str) -> HomeRow {
    window
        .update(cx, |view, _, _| {
            (view.home.rows().iter())
                .find(|row| {
                    (row.cards.iter())
                        .filter_map(HomeCard::event)
                        .any(|card| card.title().contains(side))
                })
                .map(|row| row.kind)
        })
        .unwrap()
        .unwrap_or_else(|| panic!("a card names {side}"))
}

/// Home still rebuilds for the minute with the Follows it held: an Event
/// that starts on the minute moves from Next up to Started, and the marks
/// stay. A new catalog generation leaves the list open on the same rows,
/// and the menu key and I open no Event's sheet over it.
#[gpui::test]
fn the_minute_and_a_new_generation_leave_the_list_and_home_held(cx: &mut TestAppContext) {
    // Kappa against Lambda starts on the next minute.
    let starting = [(ORBIT.to_owned(), event("Kappa FC", "Lambda FC", 1))];
    let (window, _directory, edits) = home_and_list_with(cx, ready(&[team("Alpha FC")]), &starting);
    assert_eq!(row_of(cx, window, "Kappa FC"), HomeRow::NextUp);
    assert_eq!(marks(cx, window), [false, true, true]);
    window
        .update(cx, |view, _, _| {
            assert!(view.home.set_focus(HomeFocus::Card {
                row: HomeRow::NextUp,
                index: 0,
            }));
        })
        .unwrap();
    for key in ["menu", "i"] {
        match key {
            "menu" => remote(cx, window, HostKey::Menu),
            _ => key_down(cx, window, key),
        }
        assert_eq!(layer(cx, window), Layer::Follows, "{key}");
        let under = window
            .update(cx, |view, _, _| view.home.chooser().is_some())
            .unwrap();
        assert!(!under, "{key} opens no Event's sheet under the list");
    }

    edits.publish(ready(&[]));
    cx.run_until_parked();
    window
        .update(cx, |view, _, cx| {
            view.minute_boundary(view.now + TimeDelta::seconds(60));
            view.sync_view(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        row_of(cx, window, "Kappa FC"),
        HomeRow::StartedRecently,
        "Home rebuilt for the minute"
    );
    assert_eq!(marks(cx, window), [true, true], "the minute's Home is held");

    let refreshed = [(ORBIT.to_owned(), event("Alpha FC", "Delta FC", 15))];
    let (_refreshed_directory, catalog) = fixture_catalog(&refreshed);
    let status = catalog.core().status();
    let generations = window
        .update(cx, |view, _, cx| {
            let before = view.screen.generation();
            let revision = view.status_revision.map_or(1, |revision| revision + 1);
            view.catalog_update(
                view.activation,
                Phase::Ready,
                revision,
                Some(&status),
                false,
                cx,
            );
            (before, view.screen.generation())
        })
        .unwrap();
    assert_ne!(generations.0, generations.1, "a new generation");
    cx.run_until_parked();
    assert_eq!(
        layer(cx, window),
        Layer::Follows,
        "the generation left it open"
    );
    assert_eq!(row_texts(cx, window), ["Alpha FC"]);
    assert!(!row_followed(cx, window, 0));
}

/// A ready list never goes back to loading or off. Were it to, the list
/// closes by its one way out, and See Follows, which no longer opens
/// anything, hands focus on, as it does under a Sources sheet with no
/// list open.
#[gpui::test]
fn follows_that_are_no_longer_ready_close_the_list_and_retire_focus(cx: &mut TestAppContext) {
    for list_open in [true, false] {
        let published = ready(&[team("Alpha FC")]);
        let (window, edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
        if list_open {
            open_list(cx, window);
        } else {
            window
                .update(cx, |view, _, _| view.focus_source(SourceFocus::SeeFollows))
                .unwrap();
        }
        edits.publish(FollowsState::Off);
        cx.run_until_parked();
        assert_eq!(layer(cx, window), Layer::Sources, "{list_open}");
        assert_eq!(
            source_focus(cx, window),
            SourceFocus::Ambient,
            "{list_open}"
        );
        remote(cx, window, HostKey::Activate);
        assert_eq!(
            layer(cx, window),
            Layer::Sources,
            "{list_open}: nothing opens"
        );
    }
}

/// Where a press down the middle of the list lands, by window row: the
/// surface's own hit test, so a release build finds it too.
fn list_hits(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
) -> Vec<(Point<Pixels>, FollowsListFocus)> {
    window
        .update(cx, |view, window, _| {
            let layout = view.layout(window);
            let sheet = layout.region(layout.m.sheet);
            let x = px((sheet.origin[0] + sheet.width - sheet.sheet_width() / 2.) * layout.unit);
            let height = f32::from(window.viewport_size().height) as u32;
            (0..height)
                .map(|y| point(x, px(y as f32)))
                .filter_map(|at| match view.hit_test(window, at) {
                    Some(HitTarget::Follows(focus)) => Some((at, focus)),
                    _ => None,
                })
                .collect()
        })
        .unwrap()
}

/// Closing puts the list back at its top, so an opening right after,
/// before any frame, starts there too.
#[gpui::test]
fn the_list_opens_at_its_top_after_a_close_with_no_frame_between(cx: &mut TestAppContext) {
    let (window, _edits) = sources(
        cx,
        FormFactor::Desktop,
        (1280., 720.),
        Some(ready(&teams(30))),
    );
    open_list(cx, window);
    let first = |hits: Vec<(Point<Pixels>, FollowsListFocus)>| {
        hits.into_iter()
            .find(|(_, focus)| *focus == FollowsListFocus::Row(0))
            .map(|(at, _)| at)
    };
    let at = first(list_hits(cx, window)).expect("the first row takes a press");
    wheel(cx, window, at, -100.);
    assert_eq!(
        first(list_hits(cx, window)),
        None,
        "the wheel scrolled it away"
    );
    window
        .update(cx, |view, _, cx| {
            view.close_follows(cx);
            view.focus_source(SourceFocus::SeeFollows);
            view.open_follows(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(layer(cx, window), Layer::Follows);
    assert_eq!(first(list_hits(cx, window)), Some(at));
}

/// On a phone a swipe through a long list sends no edit, and a tap on a
/// row it scrolled to sends exactly one, for that row.
#[gpui::test]
fn a_swipe_sends_nothing_and_a_tap_on_a_scrolled_row_sends_one(cx: &mut TestAppContext) {
    let (window, mut edits) = sources(
        cx,
        FormFactor::Handheld,
        (412., 915.),
        Some(ready(&teams(30))),
    );
    open_list(cx, window);
    let Some(list) = painted(cx, window, guide_view::FOLLOWS_LIST, "the list") else {
        return;
    };
    wheel(cx, window, list.center(), -600.);
    assert!(edits.sent().is_empty(), "a swipe");
    let (row, bounds) = (1..30)
        .filter_map(|row| Some((row, row_drawn(cx, window, row)?)))
        .find(|(_, bounds)| bounds.top() >= list.top() && bounds.bottom() <= list.bottom())
        .expect("a whole row in view");
    assert!(row > 3, "the list scrolled");
    click(cx, window, bounds.center());
    let (target, want, _) = sent_one(&mut edits);
    assert_eq!(
        (target, want),
        (team(&format!("Team{row} FC")), FollowState::Removed)
    );
    assert_eq!(list_focus(cx, window), FollowsListFocus::Row(row));
}

/// A long name gives way to " · Removed": both are drawn inside the row,
/// and the mark is as wide as beside a short name, on a television and on
/// a phone.
#[gpui::test]
fn a_removed_rows_mark_is_never_cut_by_its_name(cx: &mut TestAppContext) {
    let long = "Alpha Football Club of the Northern Orbit Harbour District";
    for (form, size) in [
        (FormFactor::Television, (1920., 1080.)),
        (FormFactor::Handheld, (412., 915.)),
    ] {
        let published = ready(&[team(long), team("Beta FC")]);
        let (window, edits) = sources(cx, form, size, Some(published));
        open_list(cx, window);
        edits.publish(ready(&[]));
        cx.run_until_parked();
        let Some(row) = painted(cx, window, guide_view::follows_row_selector(0), "the row") else {
            return;
        };
        let name = drawn(cx, window, guide_view::follows_name_selector(0)).unwrap();
        let mark = drawn(cx, window, guide_view::follows_removed_selector(0)).unwrap();
        let short = drawn(cx, window, guide_view::follows_removed_selector(1)).unwrap();
        let within = |inner: Bounds<Pixels>| {
            inner.left() >= row.left() && inner.right() <= row.right() + px(0.5)
        };
        assert!(
            within(name) && within(mark),
            "{form:?}: {name:?} {mark:?} in {row:?}"
        );
        assert!(
            (mark.size.width - short.size.width).abs() < px(0.5),
            "{form:?}: {mark:?} beside {short:?}"
        );
    }
}

/// Diagnostics say the list is open and where its focus is, by index, and
/// never what a row names.
#[gpui::test]
fn diagnostics_name_the_lists_focus_and_never_a_row(cx: &mut TestAppContext) {
    let published = ready(&[team("Marker FC"), phrase("Marker Gala")]);
    let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
    let shown = |cx: &mut TestAppContext| {
        cx.refresh().unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                let (guide, workflows) = view.catalog.guide_diagnostics();
                let list = format!("{:?}", view.follows_list());
                (guide.focus_name(), workflows.follows_open, list, guide)
            })
            .unwrap()
    };
    let (focus, open, ..) = shown(cx);
    assert!(!open && !focus.starts_with("follows:"), "{focus}");

    open_list(cx, window);
    remote(cx, window, HostKey::Arrow(Direction::Down));
    let (focus, open, list, guide) = shown(cx);
    assert_eq!((focus.as_str(), open), ("follows:row:1", true));
    let text = format!("{} {focus} {list} {:?}", guide.home_fields(), guide.follows).to_lowercase();
    assert!(!text.contains("marker"), "{text}");

    remote(cx, window, HostKey::Arrow(Direction::Up));
    remote(cx, window, HostKey::Arrow(Direction::Up));
    assert_eq!(shown(cx).0, "follows:close");
    host_event(cx, window, HostEvent::Back);
    let (focus, open, ..) = shown(cx);
    assert!(!open && !focus.starts_with("follows:"), "{focus}");
}

/// The fullscreen picture closes the list as it arrives; the Sources sheet
/// under it keeps the keys on See Follows, and two presses of OK there
/// neither open the list under the picture nor remove a Follow.
#[gpui::test]
fn ok_under_the_fullscreen_picture_opens_no_list_and_removes_nothing(cx: &mut TestAppContext) {
    let published = ready(&[team("Alpha FC")]);
    let (window, mut edits) = sources(cx, FormFactor::Television, (1920., 1080.), Some(published));
    open_list(cx, window);
    window
        .update(cx, |view, _, cx| {
            view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(source_focus(cx, window), SourceFocus::SeeFollows);
    remote(cx, window, HostKey::Activate);
    remote(cx, window, HostKey::Activate);
    let open = window
        .update(cx, |view, _, _| view.follows_list().is_some())
        .unwrap();
    assert!(!open, "no list under the picture");
    assert!(edits.sent().is_empty(), "no Follow removed");
}

/// The list swallows Channel keys, the desktop's Ctrl+Up and Ctrl+Down as
/// the remote's, as every sheet does.
#[gpui::test]
fn the_list_swallows_channel_keys(cx: &mut TestAppContext) {
    use sparrow_core::ChannelDirection;
    let (window, _edits) = sources(
        cx,
        FormFactor::Desktop,
        (1280., 720.),
        Some(ready(&[team("Alpha FC")])),
    );
    window
        .update(cx, |view, _, cx| {
            view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
        })
        .unwrap();
    cx.run_until_parked();
    open_list(cx, window);
    remote(cx, window, HostKey::Channel(ChannelDirection::Next));
    for keys in ["ctrl-down", "ctrl-up"] {
        cx.simulate_keystrokes(window.into(), keys);
        let zapped = window
            .update(cx, |view, _, _| view.playback.zapped())
            .unwrap();
        assert!(!zapped, "{keys}");
        assert_eq!(layer(cx, window), Layer::Follows, "{keys}");
    }
}

/// Opening takes the newest Follows first: one published while Sources
/// showed, whose notification has not run, is in the list, and in the
/// Sources line and Home's marks with it.
#[gpui::test]
fn opening_lists_a_publication_not_yet_seen(cx: &mut TestAppContext) {
    let (window, _directory, edits) = home_and_list(cx, ready(&[]));
    host_event(cx, window, HostEvent::Back);
    assert_eq!(layer(cx, window), Layer::Sources);
    assert_eq!(marks(cx, window), [false, false]);
    edits.publish_unseen(ready(&[team("Alpha FC"), phrase("Orbit Cup")]));
    open_list(cx, window);
    assert_eq!(row_texts(cx, window), ["Alpha FC", "Orbit Cup"]);
    assert_eq!(
        marks(cx, window),
        [true, true],
        "Home took it as the list opened"
    );
    let section = section(cx, window);
    assert_eq!(
        section,
        FollowsSection::Ready {
            teams: 1,
            titles: 1,
            hub: None,
        }
    );
}

/// The list opens only over Sources shown as a sheet, never over the
/// draft Setup shows.
#[gpui::test]
fn the_list_opens_only_over_the_sources_sheet(cx: &mut TestAppContext) {
    let published = ready(&[team("Alpha FC")]);
    let (window, _edits) = sources(cx, FormFactor::Desktop, (1280., 720.), Some(published));
    window
        .update(cx, |view, _, cx| {
            view.begin_source_draft(Presentation::Setup, cx);
            view.focus_source(SourceFocus::SeeFollows);
            view.open_follows(cx);
            assert!(view.follows_list().is_none());
        })
        .unwrap();
}
