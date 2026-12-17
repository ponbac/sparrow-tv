//! Reads of the owner's Watch History: what is kept from a page, where
//! reading stands, and how sharing, presses, refusals and clears bear on
//! them.

use std::{os::unix::fs::PermissionsExt as _, time::Duration};

use serde_json::{Value, json};
use sparrow_installed_catalog::{
    DeviceId, HubReceived, HubSync, ReceivedFile, ReceivedViewings, SharingId, StoredHub,
    WatchRecord, WatchRecordId,
};
use tokio::{runtime::Builder, sync::oneshot};

use super::{
    Fake, Op, Reply, World, answer, connected, drive, refused,
    upload::{CHECK, Clock, HISTORY, accounted, checks, viewings},
};
use crate::{
    Hub, HubError, HubSaveError, HubStatus,
    pace::{HISTORY_FIRST_WAIT, Paged, READ_INTERVAL, ReadOutcome, ReadTicket},
    upload::HistoryFailure,
};

/// The request line of a read.
const READ: &str = "GET /v1/history";
/// Another device of the owner's.
const OTHER: &str = "phone-1";

const FAILED: ReadOutcome = Err(HistoryFailure { wait: None });
const MORE: ReadOutcome = Ok(Paged::More);
const DONE: ReadOutcome = Ok(Paged::Done);

/// A record of `name` with `id`, from `device`, as the Hub gives it.
fn record(id: &str, device: &str, name: &str) -> Value {
    json!({
        "id": id, "deviceId": device,
        "startedAt": "2026-12-05T18:00:00.000Z", "endedAt": "2026-12-05T18:30:00.000Z",
        "watchedSeconds": 1200, "channelName": name, "group": "XYZ SE",
    })
}

/// A record of `name` from the owner's other device.
fn other(name: &str) -> Value {
    record(WatchRecordId::random().as_str(), OTHER, name)
}

fn page_body(records: &[Value], cursor: &str, more: bool) -> String {
    json!({"records": records, "cursor": cursor, "hasMore": more}).to_string()
}

fn page(records: &[Value], cursor: &str, more: bool) -> Reply {
    Reply::Now(answer("200 OK", &page_body(records, cursor, more)))
}

/// The Hub's answer to a position it no longer knows.
fn unknown_position() -> Reply {
    let message = "after is not a cursor this database issued; read again without it";
    Reply::Now(answer(
        "400 Bad Request",
        &json!({"error": {"code": "invalid_request", "message": message}}).to_string(),
    ))
}

/// What each read asked for: its target, as `?after=…&limit=…`.
fn reads(fake: &Fake) -> Vec<String> {
    (fake.requests().iter())
        .filter(|request| request.starts_with(READ) && !request.starts_with(HISTORY))
        .map(|request| {
            let target = request.split(' ').nth(1).unwrap();
            target.trim_start_matches("/v1/history").to_owned()
        })
        .collect()
}

fn names(viewings: &[sparrow_core::ReceivedViewing]) -> Vec<String> {
    (viewings.iter())
        .map(|viewing| viewing.channel_name().as_str().to_owned())
        .collect()
}

impl World {
    /// A fake Hub answering checks, uploads and reads each from its own
    /// replies, in turn.
    fn hub_reading(&self, checks: Vec<Reply>, uploads: Vec<Reply>, reads: Vec<Reply>) -> Fake {
        self.block_on(Fake::routed(vec![
            (CHECK, checks),
            ("POST /v1/history ", uploads),
            (READ, reads),
        ]))
    }

    /// A pass's first page as the driver asks for it, once what it
    /// changed on disk is written: `None` when it was ended unanswered.
    fn page(&self, hub: &Hub) -> Option<ReadOutcome> {
        self.page_with(hub, true, true)
    }

    /// A page of the pass under way.
    fn next_page(&self, hub: &Hub) -> Option<ReadOutcome> {
        self.page_with(hub, false, true)
    }

    fn page_with(&self, hub: &Hub, first: bool, may_forget: bool) -> Option<ReadOutcome> {
        let permit = self.history_permit().expect("leave to read");
        let read = hub.sides.read(ReadTicket::new(permit, first, may_forget));
        let read = self.block_on(read.expect("a read runs"));
        self.settle(hub);
        read.map(|read| read.outcome)
    }

    /// A pass's first page, left to the test to run.
    fn read(
        &self,
        hub: &Hub,
    ) -> impl Future<Output = Option<crate::pace::Passed<ReadOutcome>>> + use<> {
        let permit = self.history_permit().expect("leave to read");
        let read = hub.sides.read(ReadTicket::new(permit, true, true));
        read.expect("a read runs")
    }

    /// The names of the viewings received, as the state publishes them.
    fn received(&self) -> Vec<String> {
        let state = self.state.borrow();
        state
            .received()
            .map_or_else(Vec::new, |received| names(received.viewings()))
    }

    /// What is kept on disk of what was received.
    fn received_file(&self) -> Option<HubReceived> {
        match self.block_on(self.catalog().load_hub_received()).unwrap() {
            ReceivedFile::Kept(received) => Some(received),
            ReceivedFile::Absent => None,
            ReceivedFile::Unusable => panic!("not what a save writes"),
        }
    }

    /// Where the file of what was received is kept.
    fn received_path(&self) -> std::path::PathBuf {
        self.private_file().with_file_name("hub-received-v1.json")
    }

    /// The names kept on disk, and whether a position is kept.
    fn kept(&self) -> Option<(Vec<String>, bool)> {
        let (after, viewings) = self.received_file()?.into_parts();
        Some((names(viewings.shared()), after.is_some()))
    }

    fn read_failed(&self) -> Option<HubError> {
        self.state.borrow().sharing().unwrap().failed()
    }

    /// Waits until `count` viewings are received.
    fn wait_for_received(&self, count: usize) {
        let mut state = self.state.clone();
        self.block_on(async move {
            state
                .wait_for(|state| {
                    state
                        .received()
                        .is_some_and(|received| received.viewings().len() >= count)
                })
                .await
                .map(|_| ())
        })
        .unwrap();
    }

    /// Whether a write of `op` that the test made fail is still to come.
    fn fails_pending(&self, op: Op) -> bool {
        self.fails.lock().unwrap().contains(&op)
    }
}

/// A world with a Hub answering checks, uploads from `uploads` and reads
/// from what `reads` makes of this device's id, Watch History loaded and
/// holding `earlier`, sharing on, and the run's first check made.
fn receiving_with(
    uploads: Vec<Reply>,
    reads: impl FnOnce(&str) -> Vec<Reply>,
    earlier: &[WatchRecord],
) -> (World, Fake, Hub, DeviceId) {
    let world = World::new();
    let device = DeviceId::random();
    let fake = world.hub_reading(checks(4), uploads, reads(device.wire()));
    world.store(fake.settings());
    let _ = world
        .block_on(
            world
                .catalog()
                .save_hub_sync(HubSync::new(device.clone(), None)),
        )
        .unwrap();
    world.load_history();
    world.append(earlier);
    let hub = world.hub();
    world.share(&hub, true);
    world.contact(&hub);
    (world, fake, hub, device)
}

fn receiving(reads: Vec<Reply>) -> (World, Fake, Hub) {
    let (world, fake, hub, _) = receiving_with(vec![], |_| reads, &[]);
    (world, fake, hub)
}

#[test]
fn a_first_read_pages_to_the_end_and_keeps_only_the_other_devices_viewings() {
    let earlier = viewings(1);
    let recorded_here = earlier[0].id().as_str().to_owned();
    let long = "x".repeat(301);
    let pages = |device: &str| {
        let first = [
            other("Alpha FC TV"),
            record(WatchRecordId::random().as_str(), device, "Own"),
            record(&recorded_here, OTHER, "Recorded here"),
            json!({"id": "not a record"}),
            other(&long),
            other(" Untrimmed"),
            other("Bell\u{7}"),
            other("Orbit Play"),
        ];
        let second = [
            json!({
                "id": "0C9F5D4E-1B2A-1C3D-8E4F-A0B1C2D3E4F5", "deviceId": "tv:living_room.2",
                "startedAt": "2026-12-05T18:00:00Z", "endedAt": "2026-12-05T18:00:00.400Z",
                "watchedSeconds": 1, "channelName": "Coral Sound", "group": "",
                "subject": {"title": "Alpha FC - Beta FC", "home": "Alpha FC",
                            "sport": "football", "venue": "a field a later Hub adds"},
                "addedLater": true,
            }),
            json!({
                "id": WatchRecordId::random().as_str(), "deviceId": OTHER,
                "startedAt": "1800-01-01T00:00:00.000Z", "endedAt": "2026-12-05T18:00:00.000Z",
                "watchedSeconds": 5_000_000_000_u64, "channelName": "Long Night", "group": "XYZ SE",
            }),
        ];
        vec![page(&first, "c1", true), page(&second, "c2", false)]
    };
    let (world, fake, hub, _) = receiving_with(vec![], pages, &earlier);

    assert_eq!(world.page(&hub), Some(MORE));
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(reads(&fake), ["?limit=200", "?after=c1&limit=200"]);
    // One the Hub gives back under another device's id that this device
    // recorded too is kept: Home passes over what its own history holds.
    let kept = [
        "Alpha FC TV",
        "Recorded here",
        "Orbit Play",
        "Coral Sound",
        "Long Night",
    ];
    assert_eq!(world.received(), kept);
    assert_eq!(world.kept(), Some((kept.map(str::to_owned).to_vec(), true)));
    let state = world.state.borrow().clone();
    let received = state.received().unwrap().viewings();
    let lone = received[3].subject().unwrap();
    assert_eq!(lone.sides(), None, "a lone side is no pair");
    assert_eq!(lone.starts_at(), None);
    assert_eq!(received[3].id(), "0c9f5d4e-1b2a-1c3d-8e4f-a0b1c2d3e4f5");
    assert_eq!(received[4].watched_seconds(), u32::MAX, "clamped");
    assert!(state.sharing().unwrap().read_age().is_some());
    let head = fake
        .requests()
        .iter()
        .find(|request| request.starts_with(READ))
        .unwrap()
        .clone();
    assert!(
        head.to_ascii_lowercase()
            .contains("\r\nauthorization: bearer ")
    );
}

/// Every page moves the position, though it keeps nothing; a pass that
/// changes neither writes nothing.
#[test]
fn a_page_that_keeps_nothing_still_moves_the_position() {
    let pages = |device: &str| {
        let own = record(WatchRecordId::random().as_str(), device, "Own");
        vec![
            page(&[], "c0", false),
            page(&[own], "c1", false),
            page(&[], "c1", false),
        ]
    };
    let (world, fake, hub, _) = receiving_with(vec![], pages, &[]);
    assert_eq!(world.page(&hub), Some(DONE), "an empty first page");
    assert_eq!(world.kept(), Some((vec![], true)), "gives a position");
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.received(), Vec::<String>::new());
    world.fail(Op::SaveReceived);
    assert_eq!(world.page(&hub), Some(DONE));
    assert!(
        world.fails_pending(Op::SaveReceived),
        "nothing changed, nothing written"
    );
    assert_eq!(
        reads(&fake),
        ["?limit=200", "?after=c0&limit=200", "?after=c1&limit=200"]
    );
}

#[test]
fn a_restart_ranks_from_what_was_kept_and_reads_only_what_is_new() {
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        page(&[other("Orbit Play")], "c2", false),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    let hub = world.restart(hub);
    assert_eq!(world.received(), ["Alpha FC TV"], "before any request");
    assert_eq!(reads(&fake).len(), 1);
    world.contact(&hub);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(reads(&fake)[1], "?after=c1&limit=200");
    assert_eq!(world.received(), ["Alpha FC TV", "Orbit Play"]);
}

/// A page that holds records, or says there are more, with the cursor it
/// was asked with fails and keeps nothing: it could be read forever.
#[test]
fn a_page_that_does_not_move_the_position_fails_and_keeps_nothing() {
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        page(&[other("Orbit Play")], "c1", false),
        page(&[], "c1", true),
        page(&[], "c1", false),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.page(&hub), Some(FAILED));
    assert_eq!(world.read_failed(), Some(HubError::Unexpected));
    assert_eq!(world.page(&hub), Some(FAILED));
    assert_eq!(world.received(), ["Alpha FC TV"]);
    assert_eq!(world.page(&hub), Some(DONE), "nothing new is no failure");
    assert_eq!(world.read_failed(), None, "a page kept clears it");
    assert_eq!(reads(&fake).len(), 4);
}

/// An empty last page names where it was asked to read after, as the Hub
/// echoes it: one that names another fails and keeps nothing, since it
/// could move reading back. A read from the start may name any.
#[test]
fn an_empty_last_page_stays_where_it_was_asked_to_read_after() {
    let (world, fake, hub) = receiving(vec![
        page(&[], "c0", false),
        page(&[other("Alpha FC TV")], "c2", false),
        page(&[], "c1", false),
        page(&[], "c2", false),
    ]);
    assert_eq!(world.page(&hub), Some(DONE), "from the start");
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.page(&hub), Some(FAILED), "back to c1");
    assert_eq!(world.read_failed(), Some(HubError::Unexpected));
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(
        reads(&fake),
        [
            "?limit=200",
            "?after=c0&limit=200",
            "?after=c2&limit=200",
            "?after=c2&limit=200"
        ]
    );
    assert_eq!(world.received(), ["Alpha FC TV"]);
}

/// The first page after a restart that holds records, or says there are
/// more, at the position kept on disk goes nowhere: it fails, and the file
/// is not touched.
#[test]
fn a_first_page_after_a_restart_that_does_not_move_fails_and_keeps_nothing() {
    let (world, _fake) = kept_with(vec![
        page(&[other("Orbit Play")], "c1", false),
        page(&[], "c1", true),
    ]);
    let kept = std::fs::read(world.received_path()).unwrap();
    let hub = world.hub();
    world.contact(&hub);
    assert_eq!(world.page(&hub), Some(FAILED), "records");
    assert_eq!(world.page(&hub), Some(FAILED), "more");
    assert_eq!(std::fs::read(world.received_path()).unwrap(), kept);
    assert_eq!(world.received(), ["Alpha FC TV"]);
}

/// A page that moves back to where its pass already was goes round in a
/// cycle: it fails and keeps nothing, however far back that was. A pass
/// that starts over from a position the Hub no longer knows may come by
/// the same cursors again.
#[test]
fn a_page_that_moves_back_to_where_its_pass_was_fails_and_keeps_nothing() {
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", true),
        page(&[other("Orbit Play")], "c2", true),
        page(&[other("Coral Sound")], "c1", true),
        unknown_position(),
        page(&[other("Coral Sound")], "c1", true),
        page(&[other("Tide News")], "c2", false),
    ]);
    assert_eq!(world.page(&hub), Some(MORE));
    assert_eq!(world.next_page(&hub), Some(MORE));
    assert_eq!(world.next_page(&hub), Some(FAILED), "back to c1");
    assert_eq!(world.read_failed(), Some(HubError::Unexpected));
    assert_eq!(world.received(), ["Alpha FC TV", "Orbit Play"]);
    assert_eq!(
        world.kept(),
        Some((
            vec!["Alpha FC TV".to_owned(), "Orbit Play".to_owned()],
            true
        ))
    );

    assert_eq!(world.page(&hub), Some(Ok(Paged::Forgot)));
    assert_eq!(world.next_page(&hub), Some(MORE), "from the start again");
    assert_eq!(world.next_page(&hub), Some(DONE));
    assert_eq!(
        world.received(),
        ["Alpha FC TV", "Orbit Play", "Coral Sound", "Tide News"]
    );
    assert_eq!(
        reads(&fake),
        [
            "?limit=200",
            "?after=c1&limit=200",
            "?after=c2&limit=200",
            "?after=c2&limit=200",
            "?limit=200",
            "?after=c1&limit=200",
        ]
    );
}

/// Each record is read on its own: one this build cannot read, even as
/// JSON values go, is passed over alone and the rest of its page kept.
#[test]
fn a_record_that_cannot_be_read_passes_over_only_itself() {
    let unreadable = format!(
        r#"{{"id":"{}","deviceId":"{OTHER}","startedAt":"2026-12-05T18:00:00.000Z","endedAt":"2026-12-05T18:30:00.000Z","watchedSeconds":1e400,"channelName":"Huge","group":"XYZ SE"}}"#,
        WatchRecordId::random().as_str()
    );
    let body = format!(
        r#"{{"records":[{},{unreadable},{}],"cursor":"c1","hasMore":false}}"#,
        other("Alpha FC TV"),
        other("Orbit Play")
    );
    let (world, _fake, hub) = receiving(vec![Reply::Now(answer("200 OK", &body))]);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.received(), ["Alpha FC TV", "Orbit Play"]);
}

/// An answer that is not a page this version understands moves nothing.
#[test]
fn any_answer_but_a_page_moves_nothing() {
    let too_many: Vec<Value> = (0..201).map(|_| other("Alpha FC TV")).collect();
    let oversized = format!(
        "{}{}",
        page_body(&[other("Alpha FC TV")], "c9", false),
        " ".repeat(640 * 1024)
    );
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        Reply::Now(answer("500 Internal Server Error", "{}")),
        Reply::Now(answer("200 OK", "not json")),
        Reply::Now(answer("200 OK", &oversized)),
        page(&too_many, "c9", false),
        page(&[other("Alpha FC TV")], "c.9", false),
        Reply::Now(answer(
            "400 Bad Request",
            r#"{"error":{"code":"invalid_json","message":"x"}}"#,
        )),
        Reply::Now(answer(
            "400 Bad Request",
            r#"{"error":{"code":"invalid_request"}}"#,
        )),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    for answer in 0..7 {
        assert_eq!(world.page(&hub), Some(FAILED), "{answer}");
    }
    assert_eq!(world.received(), ["Alpha FC TV"]);
    assert_eq!(world.kept(), Some((vec!["Alpha FC TV".to_owned()], true)));
    assert!(
        reads(&fake)[1..]
            .iter()
            .all(|target| target == "?after=c1&limit=200")
    );
}

/// A Hub that no longer knows the position is read from the start, once
/// a pass; the upload position is not touched, and what is kept stays.
#[test]
fn a_position_the_hub_no_longer_knows_is_forgotten_once_a_pass() {
    let records = viewings(1);
    let alpha = other("Alpha FC TV");
    let pages = vec![
        page(std::slice::from_ref(&alpha), "c1", false),
        unknown_position(),
        page(&[alpha, other("Orbit Play")], "d1", false),
        unknown_position(),
    ];
    let (world, fake, hub, _) =
        receiving_with(vec![accounted(&records, "inserted")], |_| pages, &records);
    assert_eq!(world.upload(&hub), Ok(()));
    let through = world.kept_through();
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.page(&hub), Some(Ok(Paged::Forgot)));
    assert_eq!(world.kept(), Some((vec!["Alpha FC TV".to_owned()], false)));
    assert_eq!(world.kept_through(), through, "the upload position stands");
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.received(), ["Alpha FC TV", "Orbit Play"], "each once");
    assert_eq!(
        world.page_with(&hub, true, false),
        Some(FAILED),
        "not twice a pass"
    );
    assert!(world.kept().unwrap().1, "the position stands");
    assert_eq!(
        reads(&fake),
        [
            "?limit=200",
            "?after=c1&limit=200",
            "?limit=200",
            "?after=d1&limit=200"
        ]
    );
}

/// A read starts only where an upload pass may, once a check succeeded in
/// this run: sharing on, the device's id kept, a host active, no press or
/// clear waiting, and the token not refused (`a_refused_token_…`).
#[test]
fn nothing_is_read_where_no_upload_pass_may_run() {
    let world = World::new();
    let fake = world.hub_reading(checks(2), vec![], vec![]);
    world.store(fake.settings());
    world.load_history();
    let hub = world.hub();
    assert_eq!(world.history_permit(), None, "sharing is off");
    world.share(&hub, true);
    let ticket = ReadTicket::new(world.history_permit().unwrap(), true, true);
    assert!(hub.sides.read(ticket).is_none(), "no check in this run");
    world.contact(&hub);

    hub.hosts_active(false);
    assert!(hub.sides.read(ticket).is_none(), "no host");
    hub.hosts_active(true);
    let clear = hub.clearing();
    assert!(hub.sides.read(ticket).is_none(), "a clear");
    drop(clear);
    let press = hub.begin_save(world.revision()).unwrap();
    assert!(hub.sides.read(ticket).is_none(), "a press");
    drop(press);
    world.share(&hub, false);
    assert!(hub.sides.read(ticket).is_none(), "sharing off");
    assert!(reads(&fake).is_empty());
}

#[test]
fn a_refused_token_pauses_reading_keeps_what_was_received_and_a_test_resumes_it() {
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        Reply::Now(refused()),
        page(&[other("Orbit Play")], "c2", false),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(world.page(&hub), Some(FAILED));
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.history_permit(), None, "paused");
    assert_eq!(world.received(), ["Alpha FC TV"], "kept");
    hub.test();
    world.settle(&hub);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(reads(&fake)[2], "?after=c1&limit=200");
}

/// A press ends a read under way and admits no new one, and Home keeps
/// what was received until a change lands: a failed Off, a failed Remove,
/// a failed Save and a Save of the same settings change nothing.
#[test]
fn a_press_ends_a_read_and_only_a_change_that_lands_forgets_what_was_received() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        Reply::Held(
            answer("200 OK", &page_body(&[other("Orbit Play")], "c2", false)),
            held,
        ),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    let read = world.read(&hub);
    world.block_on(fake.received_with(READ, 2));
    world.fail(Op::Save);
    assert!(world.try_share(&hub, false).unwrap().is_err());
    assert_eq!(world.block_on(read), None, "the press ended it");
    release.send(()).unwrap();
    world.settle(&hub);
    let kept = vec!["Alpha FC TV".to_owned()];
    assert_eq!(world.received(), kept, "a failed Off changes nothing");

    world.fail(Op::Remove);
    assert!(
        world
            .block_on(hub.remove(world.revision()))
            .unwrap()
            .is_err()
    );
    world.settle(&hub);
    assert_eq!(world.received(), kept, "nor a failed Remove");
    world.fail(Op::Save);
    assert!(matches!(
        world.save(&hub, fake.address(), "tok-other"),
        Err(HubSaveError::Storage(_))
    ));
    world.settle(&hub);
    assert_eq!(world.received(), kept, "nor a failed Save");
    assert_eq!(world.kept(), Some((kept.clone(), true)));

    world.share(&hub, false);
    assert!(world.state.borrow().received().is_none(), "Off landed");
    assert_eq!(world.received_file().map(|_| ()), None, "and the file went");
    world.share(&hub, true);
    assert_eq!(
        world.received(),
        Vec::<String>::new(),
        "nothing from before"
    );
}

#[test]
fn a_removal_or_new_settings_forget_what_was_received() {
    for remove in [true, false] {
        let (world, fake, hub) = receiving(vec![page(&[other("Alpha FC TV")], "c1", false)]);
        assert_eq!(world.page(&hub), Some(DONE));
        if remove {
            world.remove(&hub);
        } else {
            assert!(world.save(&hub, fake.address(), "tok-other").is_ok());
        }
        world.settle(&hub);
        assert!(world.state.borrow().received().is_none(), "{remove}");
        assert!(world.received_file().is_none(), "{remove}");
    }
}

/// A Save of the settings already saved keeps the consent, and what was
/// received under it.
#[test]
fn a_save_of_the_same_settings_keeps_what_was_received() {
    let (world, fake, hub) = receiving(vec![page(&[other("Alpha FC TV")], "c1", false)]);
    assert_eq!(world.page(&hub), Some(DONE));
    assert!(world.save(&hub, fake.address(), "").is_ok());
    world.settle(&hub);
    assert_eq!(world.received(), ["Alpha FC TV"]);
    assert!(world.received_file().is_some());
}

/// What was kept under another consent, or with sharing off, is removed
/// when the settings are read, and so is a file that is not what a save
/// writes. One that cannot be read, as one no longer private, is not
/// touched, and a clear fails while it stays. None ranks anything: what
/// it held is received again.
#[test]
fn a_file_under_another_consent_or_unusable_is_removed_at_load_and_an_unreadable_one_stays() {
    for case in ["other consent", "sharing off", "unreadable", "unusable"] {
        let world = World::new();
        let fake = world.hub_reading(checks(1), vec![], vec![]);
        let stored = StoredHub::new(fake.settings()).share(case != "sharing off");
        let _ = world
            .block_on(world.catalog().save_hub_settings(stored.clone()))
            .unwrap();
        let consent = match case {
            "unreadable" => stored.consent().unwrap().clone(),
            _ => SharingId::random(),
        };
        let mut kept = ReceivedViewings::default();
        kept.keep(sparrow_core::ReceivedViewing::from_page(
            &other("Alpha FC TV").to_string(),
            "own",
        ));
        let file = HubReceived::new(consent, None, kept);
        let _ = world
            .block_on(world.catalog().save_hub_received(file))
            .unwrap();
        let path = world.received_path();
        match case {
            "unreadable" => {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            "unusable" => std::fs::write(&path, b"{").unwrap(),
            _ => {}
        }
        let hub = world.hub();
        assert_eq!(world.received(), Vec::<String>::new(), "{case}");
        let unreadable = case == "unreadable";
        assert_eq!(path.exists(), unreadable, "{case}");
        let clear = hub.clearing();
        assert_eq!(
            world.block_on(clear.received_forgotten()),
            !unreadable,
            "{case}"
        );
        drop(hub);
    }
}

#[test]
fn a_clear_forgets_what_was_received_at_once_and_keeps_where_reading_stands() {
    let (world, fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", false),
        page(&[], "c1", false),
    ]);
    assert_eq!(world.page(&hub), Some(DONE));
    let before = world.state.borrow().received().unwrap().clone();
    let clear = hub.clearing();
    assert_eq!(format!("{clear:?}"), "HistoryClear", "it shows nothing");
    let after = world.state.borrow().received().unwrap().clone();
    assert!(after.viewings().is_empty(), "at once");
    assert!(after.forgets_since(&before));
    let forgotten = clear.received_forgotten();
    world.clear_history();
    assert!(world.block_on(forgotten));
    assert_eq!(world.kept(), Some((vec![], true)), "the position stays");
    let hub = world.restart(hub);
    assert_eq!(
        world.received(),
        Vec::<String>::new(),
        "after a restart too"
    );
    world.contact(&hub);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(reads(&fake)[1], "?after=c1&limit=200", "not read again");
}

/// A clear ends a read under way: its page is never kept.
#[test]
fn a_clear_during_a_read_ends_it_and_its_page_is_never_kept() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = receiving(vec![Reply::Held(
        answer("200 OK", &page_body(&[other("Orbit Play")], "c2", false)),
        held,
    )]);
    let read = world.read(&hub);
    world.block_on(fake.received_with(READ, 1));
    let clear = hub.clearing();
    assert_eq!(world.block_on(read), None);
    release.send(()).unwrap();
    assert!(world.block_on(clear.received_forgotten()));
    world.settle(&hub);
    assert_eq!(world.received(), Vec::<String>::new());
    assert!(world.received_file().is_none(), "nothing kept, no position");
}

/// The writer writes the latest state: a page kept before a clear, whose
/// write is under way when the clear comes, is written over by the clear's.
#[test]
fn a_page_kept_before_a_clear_is_never_written_after_it() {
    let (world, _fake, hub) = receiving(vec![
        page(&[other("Alpha FC TV")], "c1", true),
        page(&[other("Orbit Play")], "c2", false),
    ]);
    let mut write = world.hold(Op::SaveReceived);
    let read = world.read(&hub);
    assert_eq!(world.block_on(read).map(|read| read.outcome), Some(MORE));
    world.entered(&mut write);
    let clear = hub.clearing();
    write.release.send(()).unwrap();
    assert!(world.block_on(clear.received_forgotten()));
    world.settle(&hub);
    assert_eq!(world.kept(), Some((vec![], true)));
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(
        world.received(),
        ["Orbit Play"],
        "the pages between are not"
    );
}

/// A clear never waits for the network: not for a Hub that never answers
/// a read, nor for the worker inside a check that never answers.
#[test]
fn a_clear_with_the_hub_hung_returns_at_once() {
    let world = World::new();
    let fake = world.hub_reading(
        vec![Reply::Now(connected()), Reply::Never],
        vec![],
        vec![page(&[other("Alpha FC TV")], "c1", false), Reply::Never],
    );
    world.store(fake.settings());
    world.load_history();
    let hub = world.hub();
    world.share(&hub, true);
    world.contact(&hub);
    assert_eq!(world.page(&hub), Some(DONE));
    let read = world.read(&hub);
    world.block_on(fake.received_with(READ, 2));
    hub.test();
    world.block_on(fake.received_with(CHECK, 2));
    world.block_on(async {
        // Well inside a request's ceiling.
        tokio::time::timeout(Duration::from_secs(5), async {
            let clear = hub.clearing();
            assert!(clear.received_forgotten().await);
            world.catalog().clear_watch_history().await.unwrap();
        })
        .await
        .expect("the clear waits for neither");
    });
    assert_eq!(world.block_on(read), None);
    assert_eq!(world.kept(), Some((vec![], true)));
}

/// Clear reports its received half only once it is kept durably.
#[test]
fn a_clear_whose_write_fails_or_may_not_be_kept_fails() {
    let (world, _fake, hub) = receiving(vec![page(&[other("Alpha FC TV")], "c1", false)]);
    assert_eq!(world.page(&hub), Some(DONE));
    world.fail(Op::SaveReceived);
    let clear = hub.clearing();
    assert!(!world.block_on(clear.received_forgotten()));
    world.uncertain(Op::SaveReceived);
    let clear = hub.clearing();
    assert!(
        !world.block_on(clear.received_forgotten()),
        "nothing new, but not known kept"
    );
    let clear = hub.clearing();
    assert!(world.block_on(clear.received_forgotten()), "kept at last");
    assert_eq!(world.kept(), Some((vec![], true)));
}

/// With sharing off and no file, a clear has nothing to forget and writes
/// nothing.
#[test]
fn a_clear_with_nothing_received_writes_nothing() {
    let world = World::new();
    let hub = world.hub();
    world.fail(Op::RemoveReceived);
    world.fail(Op::SaveReceived);
    let clear = hub.clearing();
    assert!(world.block_on(clear.received_forgotten()));
    world.settle(&hub);
    assert!(world.fails_pending(Op::RemoveReceived) && world.fails_pending(Op::SaveReceived));
}

/// A clear pressed while what was kept is still being read at start-up
/// takes its position and none of its viewings.
#[test]
fn a_clear_while_the_file_is_read_keeps_its_position_and_none_of_its_viewings() {
    let (world, _fake, hub) = receiving(vec![page(&[other("Alpha FC TV")], "c1", false)]);
    assert_eq!(world.page(&hub), Some(DONE));
    drop(hub);
    let mut load = world.hold(Op::LoadReceived);
    let hub = world.start(crate::HubClient::new().unwrap());
    world.entered(&mut load);
    let clear = hub.clearing();
    load.release.send(()).unwrap();
    assert!(world.block_on(clear.received_forgotten()));
    world.settle(&hub);
    assert_eq!(world.received(), Vec::<String>::new());
    assert_eq!(world.kept(), Some((vec![], true)));
}

/// A world whose earlier run kept `Alpha FC TV` and the position `c1`
/// under the consent in force, and the Hub it read them from, which
/// answers the reads after with `reads`.
fn kept_with(reads: Vec<Reply>) -> (World, Fake) {
    let mut replies = vec![page(&[other("Alpha FC TV")], "c1", false)];
    replies.extend(reads);
    let (world, fake, hub) = receiving(replies);
    assert_eq!(world.page(&hub), Some(DONE));
    drop(hub);
    (world, fake)
}

fn kept_from_an_earlier_run() -> World {
    kept_with(vec![]).0
}

/// A clear pressed before the worker has first run, so before the file is
/// read at all, still takes none of the viewings kept.
#[test]
fn a_clear_before_the_worker_first_runs_takes_none_of_what_was_kept() {
    let world = kept_from_an_earlier_run();
    // The worker runs only while this runtime is driven.
    let worker = Builder::new_current_thread().enable_all().build().unwrap();
    let hub = world.start_on(worker.handle(), crate::HubClient::new().unwrap());
    let clear = hub.clearing();
    assert!(drive(&worker, clear.received_forgotten()));
    drive(&worker, hub.settled());
    assert_eq!(world.received(), Vec::<String>::new());
    assert_eq!(world.kept(), Some((vec![], true)));
}

/// A clear pressed while the settings are read, which then fail, is not
/// left waiting, and keeps what a clear keeps though nothing read the
/// file: its consent and where reading stands, without its viewings. So
/// does every clear after. The next run that reads the settings reads on
/// from there, and what was cleared is not read again.
#[test]
fn a_clear_while_the_settings_cannot_be_read_keeps_where_reading_stands() {
    let (world, fake) = kept_with(vec![page(&[], "c1", false)]);
    let mut load = world.hold(Op::Load);
    world.fail(Op::Load);
    let hub = world.start(crate::HubClient::new().unwrap());
    world.entered(&mut load);
    let clear = hub.clearing();
    load.release.send(()).unwrap();
    assert!(world.block_on(clear.received_forgotten()));
    assert_eq!(world.kept(), Some((vec![], true)));
    assert!(world.block_on(hub.clearing().received_forgotten()));
    assert_eq!(world.kept(), Some((vec![], true)), "and after another");

    let hub = world.restart(hub);
    world.contact(&hub);
    assert_eq!(world.page(&hub), Some(DONE));
    assert_eq!(reads(&fake), ["?limit=200", "?after=c1&limit=200"]);
    assert_eq!(world.received(), Vec::<String>::new());
}

/// What was received could not be read at start-up, with the settings
/// read and sharing on: it may hold where reading stands, so nothing is
/// sent or read in this run, as with the device's id unknown, and nothing
/// is written over it, a Save of the same settings included. A clear
/// forgets its viewings where they are, and the next run reads on from its
/// position.
#[test]
fn a_file_that_could_not_be_read_is_neither_read_from_the_start_nor_written_over() {
    let (world, fake) = kept_with(vec![page(&[], "c1", false)]);
    let history = |fake: &Fake| {
        (fake.requests().iter())
            .filter(|request| request.contains(" /v1/history"))
            .count()
    };
    let before = history(&fake);
    let kept = std::fs::read(world.received_path()).unwrap();
    world.fail(Op::LoadReceived);
    let hub = world.hub();
    let sharing = world.state.borrow().sharing().expect("sharing is on");
    assert!(sharing.device_unknown(), "nothing is sent or read");
    assert_eq!(world.history_permit(), None);
    assert!(world.save(&hub, fake.address(), "").is_ok());
    world.settle(&hub);
    assert_eq!(world.history_permit(), None, "the same settings");
    let clock = Clock::new();
    let driver = clock.0.spawn(hub.history_driver(async { true }));
    for wait in [HISTORY_FIRST_WAIT, READ_INTERVAL] {
        clock.pass(wait);
        world.settle(&hub);
    }
    driver.abort();
    let driven = *hub.sides.shared.dispatch.driven().borrow();
    assert_eq!(driven.asked, 0, "the driver asks for nothing");
    assert_eq!(std::fs::read(world.received_path()).unwrap(), kept);
    assert!(world.block_on(hub.clearing().received_forgotten()));
    assert_eq!(world.kept(), Some((vec![], true)), "the position stays");
    assert_eq!(history(&fake), before, "nothing asked of the Hub's history");

    // The driver of a run that can read the file does ask by then.
    let hub = world.restart(hub);
    let clock = Clock::new();
    clock.0.spawn(hub.history_driver(async { true }));
    let moved = clock.driven(&world, &hub, |driven| driven.ended == 3);
    assert_eq!(moved, HISTORY_FIRST_WAIT);
    world.settle(&hub);
    assert_eq!(reads(&fake), ["?limit=200", "?after=c1&limit=200"]);
    assert_eq!(world.received(), Vec::<String>::new());
}

/// A file that could not be read still goes when its consent does: with
/// sharing turned off, a removal, or a Save of other settings.
#[test]
fn a_file_that_could_not_be_read_goes_with_its_consent() {
    for case in ["off", "remove", "other settings"] {
        let (world, fake) = kept_with(vec![]);
        world.fail(Op::LoadReceived);
        let hub = world.hub();
        assert!(world.received_path().exists(), "{case}");
        match case {
            "off" => world.share(&hub, false),
            "remove" => world.remove(&hub),
            _ => assert!(world.save(&hub, fake.address(), "tok-other").is_ok()),
        }
        world.settle(&hub);
        assert!(!world.received_path().exists(), "{case}");
    }
}

/// A Save or Remove after the settings could not be read saves a record
/// without the consent the file was kept under: the file follows the
/// record from then, and goes.
#[test]
fn a_save_or_remove_after_the_settings_could_not_be_read_removes_what_was_kept() {
    for remove in [false, true] {
        let (world, fake) = kept_with(vec![]);
        world.fail(Op::Load);
        let hub = world.hub();
        assert!(
            world.received_file().is_some(),
            "{remove}: untouched while unread"
        );
        if remove {
            world.remove(&hub);
        } else {
            assert!(world.save(&hub, fake.address(), "tok-new").is_ok());
        }
        world.settle(&hub);
        assert!(world.received_file().is_none(), "{remove}");
        assert!(!world.received_path().exists(), "{remove}");
    }
}

/// A clear waiting on a writer whose runtime stopped before it ever ran
/// fails rather than waiting for ever.
#[test]
fn a_clear_waiting_on_a_writer_that_never_ran_fails() {
    let world = kept_from_an_earlier_run();
    let worker = Builder::new_current_thread().enable_all().build().unwrap();
    let hub = world.start_on(worker.handle(), crate::HubClient::new().unwrap());
    let clear = hub.clearing();
    let mut forgotten = std::pin::pin!(clear.received_forgotten());
    drop(worker);
    let polled = forgotten
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    assert_eq!(polled, std::task::Poll::Ready(false), "at once");
    drop(hub);
}

/// A file that is not what a save writes is removed; a removal that fails
/// is tried again by the next write asked for, and a clear succeeds only
/// once the bytes are gone.
#[test]
fn a_clear_with_an_unusable_file_succeeds_only_once_it_is_gone() {
    let sharing = "4d1c0c4e-6f3a-4b8e-9a51-2f0e7c3b9d10";
    let other_version = json!({"version": 2, "sharing": sharing, "viewings": []});
    for bytes in [
        b"{\"version\":1,".to_vec(),
        other_version.to_string().into_bytes(),
    ] {
        let world = kept_from_an_earlier_run();
        let path = world.received_path();
        std::fs::write(&path, &bytes).unwrap();
        world.fail(Op::RemoveReceived);
        world.fail(Op::RemoveReceived);
        let hub = world.hub();
        assert_eq!(world.received(), Vec::<String>::new());
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "the removal failed");
        let clear = hub.clearing();
        assert!(!world.block_on(clear.received_forgotten()), "and again");
        assert!(path.exists());
        let clear = hub.clearing();
        assert!(world.block_on(clear.received_forgotten()));
        assert!(!path.exists());
    }
}

#[test]
fn dropping_the_hub_ends_a_read_in_flight_and_lets_the_catalog_go() {
    let world = World::new();
    let fake = world.hub_reading(checks(1), vec![], vec![Reply::Never]);
    world.store(fake.settings());
    world.load_history();
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    world.share(&hub, true);
    world.contact(&hub);
    let read = world.read(&hub);
    world.block_on(fake.received_with(READ, 1));
    drop(hub);
    assert_eq!(world.block_on(read), None);
    world.block_on(dropped).unwrap();
}

#[test]
fn formatting_shows_no_cursor_record_or_text() {
    let alpha = other("Alpha FC TV");
    let id = alpha["id"].as_str().unwrap().to_owned();
    let pages = vec![page(std::slice::from_ref(&alpha), "cursorsecret1", false)];
    let (world, _fake, hub, device) = receiving_with(vec![], |_| pages, &[]);
    let read = world.block_on(world.read(&hub));
    world.settle(&hub);
    let state = world.state.borrow().clone();
    let mut pace = crate::pace::Pace::default();
    pace.follow(&state, std::time::Instant::now());
    pace.catalog_ready(std::time::Instant::now());
    let ticket = pace.fired(std::time::Instant::now() + HISTORY_FIRST_WAIT);
    let shown = format!(
        "{state:?} {:?} {read:?} {pace:?} {ticket:?} {:?} {:?}",
        state.received(),
        world.received_file(),
        crate::NoHub::new(world.catalog()),
    );
    for private in [
        "cursorsecret1",
        id.as_str(),
        "Alpha",
        "XYZ",
        OTHER,
        device.wire(),
    ] {
        assert!(!shown.contains(private), "{private} in {shown}");
    }
}

/// The driver's wiring: the run's first read goes after its first upload
/// pass, and one due while no host was active goes once when one is
/// again, the next a pass's interval later. When a read falls due, to the
/// second, is the pace's, tested in `pace/tests.rs`.
#[test]
fn the_driver_reads_after_the_first_upload_pass_and_once_a_host_returns() {
    let earlier = viewings(1);
    let world = World::new();
    let fake = world.hub_reading(
        checks(1),
        vec![accounted(&earlier, "inserted")],
        vec![
            page(&[other("Alpha FC TV")], "c1", false),
            page(&[other("Orbit Play")], "c2", false),
            page(&[], "c2", false),
        ],
    );
    world.store(fake.settings());
    world.load_history();
    world.append(&earlier);
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    world.share(&hub, true);

    let clock = Clock::new();
    let driver = clock.0.spawn(hub.history_driver(async { true }));
    let moved = clock.driven(&world, &hub, |driven| driven.ended == 3);
    assert_eq!(moved, HISTORY_FIRST_WAIT, "the check, the pass, the read");
    let order: Vec<String> = (fake.requests().iter())
        .map(|request| request.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        order,
        [
            "GET /v1/events/enrich",
            "POST /v1/history",
            "GET /v1/history?limit=200"
        ]
    );
    world.wait_for_received(1);

    hub.hosts_active(false);
    for _ in 0..4 {
        clock.pass(READ_INTERVAL);
    }
    // The driver asks on its own runtime, which has run every timer due.
    let driven = *hub.sides.shared.dispatch.driven().borrow();
    assert_eq!(driven.asked, 3, "nothing while no host is active");
    hub.hosts_active(true);
    let moved = clock.driven(&world, &hub, |driven| driven.ended == 4);
    assert_eq!(moved, Duration::ZERO, "at once");
    world.wait_for_received(2);
    let moved = clock.driven(&world, &hub, |driven| driven.asked == 5);
    assert_eq!(moved, READ_INTERVAL, "once, then a pass's interval later");
    world.block_on(fake.received_with(READ, 3));

    drop(hub);
    world.block_on(dropped).unwrap();
    clock
        .0
        .block_on(async { tokio::time::timeout(Duration::from_secs(3600), driver).await })
        .expect("the driver ends with the Hub")
        .unwrap();
}
