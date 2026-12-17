//! Share watch history in the Sources sheet: the control, the lines that say
//! what it does, and what a press comes to. What is sent, and when, is tested
//! with the Hub's client.

use super::{
    hub::{
        ACCEPTED, DEVICES, Fake, REFUSED, SAVED, assert_confirming_rows_are_where_drawn, block_on,
        desktop, down_to, feedback, focus, in_view, open_catalog, press, press_all, save_elsewhere,
        save_settings, says, sheet, sheet_with, stored,
    },
    *,
};
use hub_flow::{
    CLEAR_SHARED, DEVICE_UNKNOWN, SHARE_CHANGED, SHARE_FAILED, SHARE_OFF, SHARE_OFF_UNCERTAIN,
    SHARE_ON, share_line,
};
use source_flow::{
    SourceFocus::{self, ClearHistory, Diagnostics, HubRemove, HubSave, HubShare, HubTest},
    SourceResult,
};
use sparrow_hub_client::{Durability, HubError, HubStatus};
use sparrow_installed_catalog::{
    DeviceId, HubPosition, HubSync, WatchRecord, WatchRecordId, WatchedChannel,
};
use std::{
    fs,
    io::{Read, Write as _},
    os::unix::fs::PermissionsExt,
    path::Path,
};

const DEADLINE: Duration = Duration::from_secs(30);

fn sharing(s: &Guide) -> bool {
    s.hub.sharing().is_some()
}

fn turn_on(rt: &mut Runtime<Guide>) {
    press(rt, HubShare);
    until(rt, sharing);
    rt.settle_all();
}

/// Asserts that `text` is drawn under `control`, all of it and in view.
fn line_in_view(rt: &mut Runtime<Guide>, control: &str, text: &str) {
    let [_, top, _, height] = in_view(rt, control);
    let elements = rt.elements();
    let line = (elements.iter())
        .find(|element| element.text.as_deref() == Some(text))
        .unwrap_or_else(|| panic!("missing {text}"));
    let [_, y, _, h] = line.rect;
    assert!(
        y >= top && y + h <= top + height + 0.5,
        "{text}: {y}+{h} in {top}+{height}"
    );
}

/// Records one viewing, and returns its id.
fn record_viewing(root: &Path) -> WatchRecordId {
    let started: DateTime<chrono::Utc> = "2026-12-05T19:40:00Z".parse().unwrap();
    let record = WatchRecord::new(
        WatchRecordId::random(),
        started,
        started + TimeDelta::seconds(65),
        60,
        WatchedChannel::new("Orbit Play", "XYZ SE", None).unwrap(),
    );
    let id = record.id().clone();
    block_on(async {
        let catalog = open_catalog(root).await;
        catalog.load_watch_history().await.unwrap();
        catalog.close_viewing(record).await.unwrap();
    });
    id
}

/// A Hub with sharing on, as an earlier run left it, and with `through` the
/// Hub's account of this device's viewings up to that one.
fn seed_sharing(root: &Path, through: Option<WatchRecordId>) {
    let hub = stored(SAVED).share(true);
    let position = through.map(|through| HubPosition::new(hub.consent().unwrap().clone(), through));
    // `allow`: the Rune crates are also linted with a list without them.
    #[allow(
        clippy::disallowed_methods,
        reason = "what an earlier run kept is seeded before the app starts"
    )]
    block_on(async {
        let catalog = open_catalog(root).await;
        assert!(catalog.save_hub_settings(hub).await.is_ok());
        let sync = HubSync::new(DeviceId::random(), position);
        assert!(catalog.save_hub_sync(sync).await.is_ok());
    });
}

#[test]
fn sharing_is_off_until_turned_on_and_both_lines_fit_on_every_device() {
    for (form, size) in DEVICES {
        let (mut rt, _dir) = sheet(form, size, Some(SAVED));
        assert!(!sharing(&rt.state) && !says(&rt, CLEAR_SHARED));
        down_to(&mut rt, HubShare);
        line_in_view(&mut rt, "reveal-HubShare", SHARE_OFF);
        assert!(says(&rt, "Off"));

        // Clear gains its line above, and the control stays in view.
        key(&mut rt, Key::Enter);
        until(&mut rt, sharing);
        let nothing_sent = format!("Nothing sent yet. {SHARE_ON}");
        line_in_view(&mut rt, "reveal-HubShare", &nothing_sent);
        assert!(says(&rt, "On"));
        assert_eq!(focus(&rt), HubShare);
        assert_confirming_rows_are_where_drawn(&mut rt);
        while focus(&rt) != ClearHistory {
            key(&mut rt, Key::Up);
        }
        line_in_view(&mut rt, "reveal-ClearHistory", CLEAR_SHARED);

        press(&mut rt, HubShare);
        until(&mut rt, |s| !sharing(s));
        rt.frame(0.);
        assert!(says(&rt, SHARE_OFF) && !says(&rt, CLEAR_SHARED));
        assert_eq!(feedback(&rt.state), None, "nothing went wrong");

        // The longest reason sending stops.
        let (mut rt, _dir) = sheet_with(form, size, |root| {
            seed_sharing(root, None);
            let kept = root.join("private-v1/hub-sync-v1.json");
            fs::set_permissions(kept, fs::Permissions::from_mode(0o644)).unwrap();
        });
        down_to(&mut rt, HubShare);
        line_in_view(&mut rt, "reveal-HubShare", DEVICE_UNKNOWN);
    }
}

#[test]
fn without_a_hub_there_is_nothing_to_share_with() {
    let (mut rt, _dir) = desktop(None);
    assert!(rt.find("sources-HubShare").is_none());
    press(&mut rt, HubShare);
    assert_eq!(feedback(&rt.state), None);
}

/// Sending starts the way the viewer can start it, by Test connection.
#[test]
fn the_line_says_why_sending_stopped_and_diagnostics_name_nothing_sent() {
    let fake = Fake::start(ACCEPTED);
    fake.answer_questions(("500 Internal Server Error", "{}"));
    let mut recorded = None;
    let (mut rt, dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
        save_settings(root, &fake.address);
        recorded = Some(record_viewing(root));
    });
    let id = recorded.unwrap().as_str().to_owned();
    rt.state.catalog.guide_presented();
    turn_on(&mut rt);
    // Sharing shows on only once it is written, and the id before that.
    let kept = fs::read_to_string(dir.path().join("private-v1/hub-sync-v1.json")).unwrap();
    let (_, device) = kept.split_once(r#""deviceId":""#).unwrap();
    let (device, _) = device.split_once('"').unwrap();

    press(&mut rt, HubTest);
    let failed = |s: &Guide| s.hub.sharing().and_then(|sharing| sharing.failed());
    until(&mut rt, |s| failed(s).is_some());
    let unexpected = "The Hub gave an answer this version doesn’t understand.";
    assert_eq!(share_line(&rt.state.hub), (unexpected.to_owned(), true));
    // The status line stays "Connected", and the sheet is still drawn again.
    rt.frame(0.);
    assert!(says(&rt, unexpected));

    let accounted = format!(r#"{{"results":[{{"status":"inserted","record":{{"id":"{id}"}}}}]}}"#);
    fake.answer_questions(("200 OK", &accounted));
    press(&mut rt, HubTest);
    let sent = |s: &Guide| (s.hub.sharing()).is_some_and(|sharing| sharing.sent_age().is_some());
    until(&mut rt, sent);
    assert_eq!(share_line(&rt.state.hub), (SHARE_ON.to_owned(), false));
    rt.frame(0.);
    assert!(says(&rt, SHARE_ON));
    let request = fake.heard().pop().unwrap();
    assert!(request.starts_with("post /v1/history "));
    assert!(request.contains("orbit play") && request.contains(&id));

    let hub = rt.state.catalog.hub_diagnostics(0);
    assert!(hub.sharing && hub.sent_age_seconds.is_some_and(|age| age < 60));
    assert!(hub.hub_fields().contains(" hub_sharing=on hub_sent_age="));
    press(&mut rt, Diagnostics);
    let copied = rt.state.source.sheet.as_ref().unwrap().diagnostics.clone();
    let copied = copied.unwrap();
    assert!(copied.contains("\nhub.sharing=on\n"));
    let told = format!("{copied} {} {hub:?} {:?}", hub.hub_fields(), rt.state.hub);
    for private in [device, &id, "Orbit Play"] {
        assert!(!told.contains(private), "{private} in {told}");
    }

    // The status line says a refusal and this line does not repeat it. Once
    // a check finds something else, it is still why sending is paused.
    press(&mut rt, HubShare);
    until(&mut rt, |s| !sharing(s));
    turn_on(&mut rt);
    let nothing_sent = format!("Nothing sent yet. {SHARE_ON}");
    for (check, status, line) in [
        (REFUSED, HubError::Refused, (nothing_sent, false)),
        (
            (
                "500 Internal Server Error",
                r#"{"error":{"code":"misconfigured"}}"#,
            ),
            HubError::Misconfigured,
            (
                "The Hub refused this device’s token. Set it up again.".to_owned(),
                true,
            ),
        ),
    ] {
        fake.answer_checks(check);
        press(&mut rt, HubTest);
        until(&mut rt, |s| s.hub.status() == HubStatus::Failed(status));
        assert_eq!(share_line(&rt.state.hub), line);
    }
    assert!(sharing(&rt.state), "a refused token keeps the setting");
}

#[test]
fn after_a_restart_the_line_says_nothing_was_sent_only_when_nothing_was() {
    for (accounted, line) in [
        (true, SHARE_ON.to_owned()),
        (false, format!("Nothing sent yet. {SHARE_ON}")),
    ] {
        let (rt, _dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
            let id = record_viewing(root);
            seed_sharing(root, accounted.then_some(id));
        });
        assert!(sharing(&rt.state));
        assert!(says(&rt, &line), "{accounted}");
    }
}

/// The second asks for the state the first is making.
#[test]
fn two_presses_before_the_sheet_is_drawn_again_turn_sharing_on() {
    let (mut rt, _dir) = desktop(Some(SAVED));
    press_all(&mut rt, &[HubShare, HubShare]);
    let waits = |s: &Guide| (s.source.sheet.as_ref()).is_some_and(|s| s.hub.waiting().is_some());
    until(&mut rt, |s| sharing(s) && !waits(s));
    assert_eq!(feedback(&rt.state), None);
    let published = rt.state.catalog.hub_state().borrow().sharing().is_some();
    assert!(published, "the second press did not turn it off again");
}

#[test]
fn a_press_while_the_sheets_save_waits_does_nothing() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&fake.address));
    let held = fake.hold();
    press_all(&mut rt, &[HubSave, HubShare]);
    drop(held);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub saved."));
    assert!(rt.state.catalog.hub_state().borrow().sharing().is_none());
}

/// Only the newest press in the sheet speaks, and an Off that may not be kept
/// says so.
#[test]
fn a_press_that_failed_or_may_not_be_kept_says_so_unless_a_later_one_speaks() {
    let (mut rt, _dir) = desktop(Some(SAVED));
    turn_on(&mut rt);
    let mut answer = |controls: &[SourceFocus], on, shared| {
        rt.update(|s, tx| {
            s.source_action(HubShare, false, tx);
            let press = s.source.sheet.as_ref().unwrap().hub.waiting().unwrap();
            for control in controls {
                s.source_action(*control, false, tx);
            }
            let session = s.source.session;
            s.source_result(session, SourceResult::HubShared { press, on, shared });
        });
        feedback(&rt.state)
    };
    let uncertain = Ok(Durability::Uncertain);
    assert_eq!(answer(&[], false, uncertain), Some(SHARE_OFF_UNCERTAIN));
    assert_eq!(answer(&[], true, uncertain), None, "a lost On shows Off");
    assert_eq!(answer(&[], false, Err(None)), Some(SHARE_FAILED));
    assert_eq!(answer(&[HubShare], false, uncertain), None);
    assert_eq!(answer(&[HubRemove, HubRemove], false, Err(None)), None);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub removed."));
    assert!(!sharing(&rt.state) && !says(&rt, CLEAR_SHARED));
}

/// The press was on the Hub the sheet showed, and never shares with another.
#[test]
fn a_press_on_a_hub_changed_elsewhere_shares_nothing() {
    let newer = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(SAVED));
    save_elsewhere(&rt, &newer.address);
    rt.update(|s, tx| {
        s.source_action(HubShare, false, tx);
    });
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some(SHARE_CHANGED));
    assert!(!sharing(&rt.state));
}

/// The press that confirms a clear ends an upload under way at once, though the
/// clear itself waits its turn behind other work.
#[test]
fn a_clear_ends_an_upload_under_way_from_its_press() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (arrive, arrived) = mpsc::channel();
    let (close, closed) = mpsc::channel();
    // Answers checks, and holds an upload until its sender lets it go.
    let hub = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = Vec::new();
            let mut byte = [0; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            if head.starts_with(b"GET ") {
                let (status, body) = ACCEPTED;
                let length = body.len();
                let answer = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n{body}");
                stream.write_all(answer.as_bytes()).unwrap();
                continue;
            }
            arrive.send(()).unwrap();
            stream.read_to_end(&mut Vec::new()).ok();
            close.send(()).unwrap();
            break;
        }
    });
    let (mut rt, _dir) = sheet_with(FormFactor::Desktop, SIZE, |root| {
        save_settings(root, &address);
        record_viewing(root);
    });
    rt.state.catalog.guide_presented();
    turn_on(&mut rt);
    press(&mut rt, HubTest);
    arrived.recv_timeout(DEADLINE).unwrap();

    // Both of the catalog's threads are busy, so the clear's command waits.
    let (started, busy) = mpsc::channel();
    let release: Vec<_> = (0..2)
        .map(|_| {
            let (release, released) = mpsc::channel::<()>();
            let started = started.clone();
            rt.state.catalog.runtime().unwrap().spawn(async move {
                started.send(()).unwrap();
                released.recv().ok();
            });
            release
        })
        .collect();
    for _ in 0..2 {
        busy.recv_timeout(DEADLINE).unwrap();
    }
    press_all(&mut rt, &[ClearHistory, ClearHistory]);
    closed.recv_timeout(DEADLINE).unwrap();
    assert_eq!(feedback(&rt.state), None, "the clear itself still waits");
    drop(release);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Watch history cleared."));
    hub.join().unwrap();
}
