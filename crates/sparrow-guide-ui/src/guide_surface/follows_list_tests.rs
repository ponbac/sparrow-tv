//! The list of Follows on the surface: the Sources sheet's Follows section
//! and See Follows.

use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use chrono::{DateTime, DurationRound as _, TimeDelta, Utc};
use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, WindowHandle};
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};
use sparrow_installed_catalog::{FollowsState, WatchHistory, WatchHistoryState};
use sparrow_tv_guide::now_focus::Direction;

use super::{
    GuideSurface,
    input::tests::{launch_on, remote},
    playback_ui::tests::RecordingHost,
};
use crate::{
    Catalog, FormFactor, HostKey,
    catalog::FollowEdits,
    guide_view::{self, FollowsSection, SourceFocus},
};

fn team(text: &str) -> FollowTarget {
    FollowTarget::Team(FollowText::stored(text).unwrap())
}

fn phrase(text: &str) -> FollowTarget {
    FollowTarget::Phrase(FollowText::stored(text).unwrap())
}

/// One instant, to the minute, for the Follows and the surface's clock:
/// read once, so a minute passing while a test runs changes nothing.
fn fixture_now() -> DateTime<Utc> {
    static NOW: LazyLock<DateTime<Utc>> = LazyLock::new(|| {
        Utc::now()
            .duration_trunc(TimeDelta::minutes(1))
            .expect("a minute fits")
    });
    *NOW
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
        .update(cx, |view, _, _| FollowsSection::of(&view.follows))
        .unwrap()
}

/// Where a debug selector was painted in the last frame, if it was.
fn drawn(
    cx: &mut TestAppContext,
    window: WindowHandle<GuideSurface>,
    selector: &'static str,
) -> Option<Bounds<Pixels>> {
    cx.refresh().unwrap();
    cx.run_until_parked();
    VisualTestContext::from_window(window.into(), cx).debug_bounds(selector)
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
            },
            true,
        ),
        (
            Some(ready(&[team("Alpha FC")])),
            FollowsSection::Ready {
                teams: 1,
                titles: 0,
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
        let expected = FollowsSection::of(&landed);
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
