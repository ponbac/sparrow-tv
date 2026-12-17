use super::*;
use rune::{Mods, ScrollPos, WheelEvent};
use source_flow::{ClearHistoryControl as Control, SourceFocus};
use sparrow_installed_catalog::{InstalledCatalog, WatchHistory, WatchHistoryState};
use std::{fs, os::unix::fs::PermissionsExt};

const CONTROL: &str = "sources-ClearHistory";

/// The Sources sheet with its focus on the Watch history control.
fn sheet() -> (Runtime<Guide>, tempfile::TempDir) {
    let (mut rt, dir) = open();
    until(&mut rt, sections_are_read);
    show(&mut rt);
    (rt, dir)
}

fn show(rt: &mut Runtime<Guide>) {
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    rt.settle_all();
    for _ in 0..3 {
        key(rt, Key::Down);
    }
    assert_eq!(focus(rt), SourceFocus::ClearHistory);
}

fn focus(rt: &Runtime<Guide>) -> SourceFocus {
    rt.state.source.sheet.as_ref().unwrap().focus
}

fn feedback(rt: &Runtime<Guide>) -> Option<&'static str> {
    rt.state.source.sheet.as_ref().unwrap().feedback
}

fn control(rt: &Runtime<Guide>) -> Control {
    rt.state.clear_history_control()
}

fn arm(rt: &mut Runtime<Guide>) {
    key(rt, Key::Enter);
    assert_eq!(control(rt), Control::Armed);
}

fn scroll(rt: &mut Runtime<Guide>, dy: f32) {
    let (x, y) = rt.find("sources-viewport").unwrap();
    rt.wheel_event(WheelEvent::new(0., dy).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
}

fn offset(rt: &Runtime<Guide>) -> f64 {
    rt.scroll_offset_f64("sources-viewport").unwrap().1
}

/// A viewing the recorder checkpointed and has not closed.
const CHECKPOINT: &[u8] = br#"{"version":1,"viewing":{"id":"6f1c1a7e-3b2d-4c5e-9f8a-0b1c2d3e4f50","startedAt":"2026-12-05T19:40:00.000Z","endedAt":"2026-12-05T19:50:00.000Z","watchedSeconds":600,"channelName":"Alpha FC","group":"XYZ SE"}}"#;

/// Without a playback runner the catalog clears the store directly. The
/// recorder's route and its ordering are tested with the runner.
#[test]
fn two_presses_clear_a_checkpoint_and_say_so() {
    let (mut rt, dir) = sheet();
    let checkpoint = dir.path().join("private-v1/watch-open-v1.json");
    fs::write(&checkpoint, CHECKPOINT).unwrap();
    fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o600)).unwrap();
    // Enabled with no records: the checkpoint is not one yet.
    assert_eq!(control(&rt), Control::Ready);
    arm(&mut rt);
    assert!(checkpoint.exists(), "the first press only arms");
    key(&mut rt, Key::Enter);
    assert_eq!(control(&rt), Control::Ready, "a clear disarms");
    until(&mut rt, |s| {
        s.source.sheet.as_ref().unwrap().feedback.is_some()
    });
    assert_eq!(feedback(&rt), Some("Watch history cleared."));
    assert!(!checkpoint.exists());

    drop(rt);
    let records = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let catalog = InstalledCatalog::prepare(dir.path()).unwrap();
        let catalog = catalog.finish_open().await.unwrap();
        catalog.load_watch_history().await.unwrap().records().len()
    });
    assert_eq!(records, 0, "a restart finds nothing to settle");
}

#[test]
fn a_first_press_lapses_after_four_seconds_and_a_failed_clear_says_so() {
    let mut rt = Guide::new(Arc::new(Catalog::new(None)), Pixels::new(), SIZE)
        .app()
        .headless_runtime(SIZE, Env::default());
    // No worker runs, so every clear this catalog is asked for fails.
    rt.state.activation = Some(1);
    rt.state.watch_history = WatchHistoryState::Ready(Arc::new(WatchHistory::default()));
    rt.frame(0.);
    show(&mut rt);
    arm(&mut rt);
    rt.frame(3.9);
    assert_eq!(control(&rt), Control::Armed);
    rt.frame(0.2);
    assert_eq!(control(&rt), Control::Ready);
    arm(&mut rt);
    assert_eq!(feedback(&rt), None, "the lapsed press did not count");
    key(&mut rt, Key::Enter);
    assert_eq!(feedback(&rt), Some("Couldn’t clear watch history."));
}

#[test]
fn any_other_input_ends_a_first_press() {
    let (mut rt, _dir) = sheet();
    arm(&mut rt);
    rt.repeat_key(KeyEvent::from(Key::Enter));
    rt.frame(0.);
    assert_eq!(control(&rt), Control::Armed, "a held Enter is one press");
    key(&mut rt, Key::Tab);
    assert_eq!(control(&rt), Control::Ready, "another key");

    arm(&mut rt);
    for mods in [
        Mods {
            ctrl: true,
            ..Mods::NONE
        },
        Mods {
            shift: true,
            ..Mods::NONE
        },
    ] {
        rt.key(KeyEvent {
            key: Key::Enter,
            mods,
        });
        rt.frame(0.);
        assert_eq!(control(&rt), Control::Ready, "{mods:?} with Enter");
    }

    arm(&mut rt);
    scroll(&mut rt, -20.);
    assert_eq!(control(&rt), Control::Ready, "a scroll");
    scroll(&mut rt, 20.);

    arm(&mut rt);
    let panel = rt.elements();
    let panel = panel.iter().find(|e| e.key.as_deref() == Some("sources"));
    let [x, y, w, _] = panel.unwrap().rect;
    rt.pointer_down(x + w / 2., y + 100. * rt.state.layout.unit);
    rt.pointer_up(x + w / 2., y + 100. * rt.state.layout.unit);
    rt.frame(0.);
    assert!(rt.state.source.sheet.is_some());
    assert_eq!(control(&rt), Control::Ready, "a press on no control");

    arm(&mut rt);
    rt.update(|s, _| {
        s.apply(
            Message::Catalog {
                activation: None,
                refreshing: false,
                phase: Phase::Ready,
                revision: 1,
                status: None,
            },
            0.,
        );
    });
    assert_eq!(control(&rt), Control::Ready, "the window leaving the front");
    assert_eq!(feedback(&rt), None, "nothing was cleared");
}

/// Neither a key nothing handles nor the window leaving the front draws
/// anything by itself.
#[test]
fn an_ended_first_press_is_not_left_drawn_as_armed() {
    for (control, armed) in [
        (SourceFocus::ClearHistory, "Press again to clear"),
        (SourceFocus::HubRemove, "Press again to remove"),
    ] {
        for leaves in [false, true] {
            let (mut rt, _dir) = hub::desktop(Some(hub::SAVED));
            hub::press(&mut rt, control);
            assert!(hub::says(&rt, armed));
            if leaves {
                rt.state.sender.send(Message::Catalog {
                    activation: None,
                    refreshing: false,
                    phase: Phase::Ready,
                    revision: 1,
                    status: None,
                });
            } else {
                rt.key(KeyEvent::from(Key::Text("x".into())));
            }
            rt.frame(0.);
            rt.frame(0.);
            assert!(!rt.state.source.sheet.as_ref().unwrap().armed(control));
            assert!(
                !hub::says(&rt, armed),
                "{armed}, leaves the front: {leaves}"
            );
        }
    }
}

/// The sheet follows keyboard focus, but a press must not move it, or a second
/// press at the same place would land on another control.
#[test]
fn two_presses_at_one_place_confirm_wherever_focus_was() {
    let (mut rt, _dir) = sheet();
    // Tall enough that the control is still in view at the first scroll.
    resize(&mut rt, (960., 800.));
    while offset(&rt) == 0. {
        key(&mut rt, Key::Down);
        rt.settle_all();
    }
    let scrolled = offset(&rt);
    let (x, y) = rt.find(CONTROL).unwrap();
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        rt.settle_all();
        assert_eq!(offset(&rt), scrolled);
    }
    until(&mut rt, |s| {
        s.source.sheet.as_ref().unwrap().feedback.is_some()
    });
    assert_eq!(feedback(&rt), Some("Watch history cleared."));
}

#[test]
fn a_key_brings_a_control_back_before_it_acts_on_it() {
    let (mut rt, _dir) = sheet();
    scroll(&mut rt, -2000.);
    let away = offset(&rt);
    key(&mut rt, Key::Enter);
    rt.settle_all();
    rt.frame(0.);
    assert_eq!(control(&rt), Control::Ready);
    assert!(offset(&rt) < away, "the press brings the control back");
    arm(&mut rt);
    assert_eq!(feedback(&rt), None);
}

#[test]
fn the_control_waits_for_the_history_and_says_when_it_is_off() {
    let (mut rt, _dir) = sheet();
    for (state, shown, label) in [
        (
            WatchHistoryState::Loading,
            Control::Loading,
            "Clear watch history on this device",
        ),
        (WatchHistoryState::Off, Control::Off, "Watch history is off"),
    ] {
        rt.update(|s, _| {
            s.watch_history = state;
            s.open_sources();
        });
        rt.frame(0.);
        rt.settle_all();
        assert_eq!(control(&rt), shown);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(label))
        );
        assert!(rt.find(CONTROL).is_none(), "a press has nothing to land on");
        for _ in 0..3 {
            key(&mut rt, Key::Down);
        }
        assert_eq!(focus(&rt), SourceFocus::SeeFollows, "focus skips it");
    }
}

/// Rune moves the sheet too: to what it reveals, to a whole pixel after that,
/// and back to the end when the sheet gets shorter.
#[test]
fn only_the_viewers_own_scrolling_ends_a_first_press() {
    use rune::ScrollSource::{Direct, EdgeReturn, Momentum, None, Programmatic};
    let (mut rt, _dir) = sheet();
    for (source, by, ends) in [
        (None, 0.5, false),
        (Programmatic, 0.5, false),
        (Programmatic, 40., false),
        (Direct, 0.1, true),
        (Momentum, 0.1, true),
        (EdgeReturn, 0.1, true),
    ] {
        arm(&mut rt);
        let mut at = ScrollPos::default();
        at.offset[1] = offset(&rt) as f32 + by;
        at.source = source;
        rt.state.sheet_scrolled()(at);
        rt.frame(0.);
        let left = control(&rt) == Control::Ready;
        assert_eq!(left, ends, "{source:?} by {by}");
        rt.state.disarm_confirmation();
        rt.frame(0.);
    }
}

#[test]
fn the_slowest_scroll_ends_a_first_press_and_a_resize_keeps_it() {
    let (mut rt, _dir) = sheet();
    resize(&mut rt, (960., 400.));
    scroll(&mut rt, -2000.);
    key(&mut rt, Key::Enter);
    rt.settle_all();
    let revealed = offset(&rt);
    assert!(revealed > 0.);
    arm(&mut rt);
    for _ in 0..2 {
        let (x, y) = rt.find("sources-viewport").unwrap();
        rt.wheel_event(WheelEvent::new(0., -0.2).at(x, y));
        rt.frame(0.);
    }
    let moved = offset(&rt) - revealed;
    assert!(moved > 0. && moved < 0.5, "{moved}");
    assert_eq!(control(&rt), Control::Ready);

    scroll(&mut rt, 2.);
    arm(&mut rt);
    resize(&mut rt, (960., 1200.));
    assert!(
        offset(&rt) < revealed - 2.,
        "the sheet now ends before that"
    );
    assert_eq!(control(&rt), Control::Armed);
    key(&mut rt, Key::Enter);
    assert_eq!(control(&rt), Control::Ready, "and the control is in view");
    until(&mut rt, |s| {
        s.source.sheet.as_ref().unwrap().feedback.is_some()
    });
    assert_eq!(feedback(&rt), Some("Watch history cleared."));
}
