//! Home ranked by what the viewer's other devices watched, received through the
//! Hub. What is read, and when, is tested with the Hub's client.

use super::{
    hub::{ACCEPTED, Fake, feedback, press, press_all},
    share::{record_viewing, seed_sharing},
    *,
};
use history::{HistoryClock, ReceivedChange, home_history, received_change};
use sparrow_core::ReceivedViewing;
use sparrow_installed_catalog::{WatchHistory, WatchRecordId};
use sparrow_tv_guide::home::{HomeHistory, HomeRow, HomeState, Viewed};

fn now() -> DateTime<chrono::Utc> {
    "2026-12-05T20:00:00Z".parse().unwrap()
}

fn stamp(at: DateTime<chrono::Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A viewing of half an hour as the Hub stores it, with `more` of its fields.
fn record(id: &str, name: &str, ended: DateTime<chrono::Utc>, more: &str) -> String {
    format!(
        r#"{{"id":"{id}","startedAt":"{}","endedAt":"{}","watchedSeconds":1200,"channelName":"{name}","group":"XYZ SE"{more}}}"#,
        stamp(ended - TimeDelta::minutes(30)),
        stamp(ended),
    )
}

fn received(name: &str, ended: DateTime<chrono::Utc>, more: &str) -> ReceivedViewing {
    let id = WatchRecordId::random();
    ReceivedViewing::from_kept(&record(id.as_str(), name, ended, more)).unwrap()
}

fn ready() -> WatchHistoryState {
    WatchHistoryState::Ready(Arc::new(WatchHistory::default()))
}

fn viewed(history: HomeHistory) -> Arc<[Viewed]> {
    match history {
        HomeHistory::Ready(viewed) => viewed,
        other => panic!("ranked from nothing: {other:?}"),
    }
}

fn names(history: HomeHistory) -> Vec<String> {
    let viewed = viewed(history);
    viewed.iter().map(|viewed| viewed.name.clone()).collect()
}

#[test]
fn what_was_received_waits_while_this_devices_history_is_off_or_loading() {
    let kept = [received("Coral Sound", now(), "")];
    let (off, _) = home_history(&WatchHistoryState::Off, &kept, now());
    assert!(matches!(off, HomeHistory::Off));
    let (loading, _) = home_history(&WatchHistoryState::Loading, &kept, now());
    assert!(matches!(loading, HomeHistory::Loading));
    let (ready, held) = home_history(&ready(), &kept, now());
    assert_eq!(names(ready), ["Coral Sound"]);
    assert_eq!(held, None);
}

/// Sides count only when both came. A subject without a start, which only
/// another sender sends, takes the viewing's.
#[test]
fn a_received_viewing_ranks_by_its_channel_and_its_subject() {
    let ended = now() - TimeDelta::hours(2);
    let kicked_off = ended - TimeDelta::hours(1);
    let lone = r#","subject":{"title":"Alpha FC","home":"Alpha FC","label":"Orbit Play"}"#;
    let both = format!(
        r#","subject":{{"title":"Alpha FC - Beta United","home":"Alpha FC","away":"Beta United","startsAt":"{}"}}"#,
        stamp(kicked_off)
    );
    let kept = [
        received("Coral Sound", ended, lone),
        received("Orbit One", ended, &both),
    ];
    let (history, _) = home_history(&ready(), &kept, now());
    let viewed = viewed(history);
    let [lone, both]: &[Viewed; 2] = viewed[..].try_into().unwrap();
    assert_eq!((&*lone.group, &*lone.name), ("XYZ SE", "Coral Sound"));
    assert_eq!((lone.ended_at, lone.watched_seconds), (ended, 1_200));
    let subject = lone.subject.as_ref().unwrap();
    assert_eq!(subject.sides, None);
    assert_eq!(subject.label.as_deref(), Some("Orbit Play"));
    assert_eq!(subject.starts_at, ended - TimeDelta::minutes(30));
    let subject = both.subject.as_ref().unwrap();
    let sides = ("Alpha FC".to_owned(), "Beta United".to_owned());
    assert_eq!(subject.sides, Some(sides));
    assert_eq!(subject.starts_at, kicked_off);
}

/// It would be the newest and fade every other one, so it waits until the clock
/// comes within a day of it.
#[test]
fn a_viewing_far_ahead_of_the_clock_waits_for_it() {
    let ahead = now() + TimeDelta::days(3);
    let kept = [
        received("Coral Sound", now() - TimeDelta::hours(1), ""),
        received("Tide News", ahead, ""),
        received("Orbit One", now() + TimeDelta::hours(23), ""),
    ];
    let mut clock = HistoryClock::new(now());
    let merged = |clock: &mut HistoryClock| names(clock.merge(&ready(), &kept));
    assert_eq!(merged(&mut clock), ["Coral Sound", "Orbit One"]);
    let counts = ahead - TimeDelta::days(1);
    assert!(!clock.advance(counts - TimeDelta::minutes(1)));
    assert!(clock.advance(counts));
    let all = ["Coral Sound", "Tide News", "Orbit One"];
    assert_eq!(merged(&mut clock), all);
    assert!(!clock.advance(now()));
    assert_eq!(merged(&mut clock), all, "a clock set back takes none away");
}

/// The Hub gives it back as another device's.
#[test]
fn a_viewing_this_device_recorded_counts_once() {
    let dir = tempfile::tempdir().unwrap();
    let own = record_viewing(dir.path());
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(dir.path().to_owned());
    let mut history = catalog.watch_history();
    let local = catalog.runtime().unwrap().block_on(async {
        let ready = history.wait_for(|state| matches!(state, WatchHistoryState::Ready(_)));
        ready.await.unwrap().clone()
    });
    let given_back = record(own.as_str(), "Orbit Play", now(), "");
    let kept = [
        ReceivedViewing::from_kept(&given_back).unwrap(),
        received("Orbit Play", now(), ""),
    ];
    let (history, _) = home_history(&local, &kept, now());
    assert_eq!(viewed(history).len(), 2, "its own, and the other one");
}

/// The app on Home with two Channels and sharing on. No frame of it is
/// presented, so the Hub is not read yet.
fn shared_home(fake: &Fake) -> (Runtime<Guide>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    seed_sharing(dir.path(), &fake.address, None);
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(dir.path().to_owned());
    let listed = ["Coral Sound", "Tide News"].map(|name| ("XYZ SE".to_owned(), name.to_owned()));
    load(&catalog, &listed, "");
    catalog.set_active(HOST, true);
    let mut rt = runtime(Guide::new(catalog, Pixels::new(), SIZE), SIZE);
    until(&mut rt, |s| {
        s.hub.received().is_some()
            && matches!(s.watch_history, WatchHistoryState::Ready(_))
            && s.home.state() != HomeState::Loading
    });
    rt.settle_all();
    rt.frame(0.);
    (rt, dir)
}

/// A page with one viewing of `name` on another device, `ended` from now.
fn watched_elsewhere(name: &str, ended: TimeDelta, cursor: &str) -> String {
    let id = WatchRecordId::random();
    let ended = Local::now().to_utc() + ended;
    let record = record(id.as_str(), name, ended, r#","deviceId":"other-device""#);
    format!(r#"{{"records":[{record}],"cursor":"{cursor}","hasMore":false}}"#)
}

/// Reads the Hub, by a check as Test connection makes, until `count` viewings
/// are held.
fn read(rt: &mut Runtime<Guide>, count: usize) {
    rt.state.catalog.hub().unwrap().test();
    until(rt, |s| held(s) == count);
    rt.frame(0.);
}

fn held(s: &Guide) -> usize {
    s.hub.received().unwrap().viewings().len()
}

/// Watched before, by name.
fn watched(s: &Guide) -> Vec<String> {
    (0..)
        .map_while(|index| s.home.card(HomeRow::Watched, index))
        .map(|card| card.channel().unwrap().family().title().to_owned())
        .collect()
}

/// The next whole minute comes, `ahead` later than it would.
fn minute(rt: &mut Runtime<Guide>, ahead: TimeDelta) {
    rt.set_wall_time((rt.state.now + ahead).into());
    let before = rt.state.now;
    rt.frame(60.);
    assert!(rt.state.now > before);
}

/// An arrival at a moment the viewer cannot foresee never moves a card.
#[test]
fn a_viewing_from_another_device_ranks_home_from_its_next_rebuild() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = shared_home(&fake);
    let loaded = rt.state.hub.clone();
    assert_eq!(
        received_change(None, loaded.received()),
        ReceivedChange::Keep
    );
    rt.state.catalog.guide_presented();
    let drawn = rt.present_view_commits();
    let hour_ago = TimeDelta::hours(-1);
    fake.answer_reads(&watched_elsewhere("Coral Sound", hour_ago, "c1"));
    read(&mut rt, 1);
    let arrived = received_change(loaded.received(), rt.state.hub.received());
    assert_eq!(arrived, ReceivedChange::Stage);
    let kept = received_change(None, rt.state.hub.received());
    assert_eq!(
        kept,
        ReceivedChange::Stage,
        "nor does what was kept on disk"
    );
    assert_eq!(watched(&rt.state), [""; 0]);
    assert_eq!(rt.present_view_commits(), drawn, "Home is not drawn again");
    minute(&mut rt, TimeDelta::zero());
    until(&mut rt, |s| !watched(s).is_empty());
    assert_eq!(watched(&rt.state), ["Coral Sound"]);

    // Two days ahead: a clock set wrong somewhere.
    fake.answer_reads(&watched_elsewhere("Tide News", TimeDelta::days(2), "c2"));
    read(&mut rt, 2);
    minute(&mut rt, TimeDelta::zero());
    home::wait_for_answers(&rt.state);
    rt.frame(0.);
    assert_eq!(watched(&rt.state), ["Coral Sound"]);
    minute(&mut rt, TimeDelta::days(1));
    until(&mut rt, |s| watched(s).len() == 2);
}

/// Forgetting succeeds only once the disk has forgotten too.
#[test]
fn a_clear_takes_what_was_received_off_home_at_once() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, dir) = shared_home(&fake);
    // Nothing received can be written while its pending file is a directory.
    let pending = dir.path().join("private-v1/.hub-received-v1.pending");
    std::fs::create_dir(&pending).unwrap();
    rt.state.catalog.guide_presented();
    fake.answer_reads(&watched_elsewhere(
        "Coral Sound",
        TimeDelta::hours(-1),
        "c1",
    ));
    read(&mut rt, 1);
    minute(&mut rt, TimeDelta::zero());
    until(&mut rt, |s| !watched(s).is_empty());
    let ranked = rt.state.hub.clone();

    use source_flow::SourceFocus::ClearHistory;
    rt.update(|s, _| s.open_sources());
    press_all(&mut rt, &[ClearHistory, ClearHistory]);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Couldn’t clear watch history."));
    until(&mut rt, |s| held(s) == 0);
    let forgotten = received_change(ranked.received(), rt.state.hub.received());
    assert_eq!(forgotten, ReceivedChange::Rank);
    let sharing_off = received_change(ranked.received(), None);
    assert_eq!(sharing_off, ReceivedChange::Rank);
    assert_eq!(watched(&rt.state), [""; 0]);

    std::fs::remove_dir(&pending).unwrap();
    press(&mut rt, ClearHistory);
    press(&mut rt, ClearHistory);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Watch history cleared."));
}
