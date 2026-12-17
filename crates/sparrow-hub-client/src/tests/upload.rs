//! Upload passes: what goes out, how far the Hub's account moves, and how
//! sharing, changes of settings, refusals and clears bear on them.

use std::{os::unix::fs::PermissionsExt as _, time::Duration};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sparrow_installed_catalog::{
    HubDraft, HubPosition, HubSync, SharingId, StoredHub, SubjectText, WatchRecord, WatchRecordId,
    WatchedChannel,
};
use tokio::sync::oneshot;

use super::{Driven, Fake, Op, Reply, TOKEN, World, answer, connected, refused};
use crate::pace::HISTORY_FIRST_WAIT;
use crate::{
    Durability, Hub, HubActivity, HubChecking, HubError, HubShareError, HubStatus,
    pace::Ran,
    upload::{HistoryFailure, HistoryPermit, UploadOutcome},
};

/// The request line of a check, and of an upload.
pub(super) const CHECK: &str = "GET /v1/events/enrich ";
pub(super) const HISTORY: &str = "POST /v1/history ";

fn started() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-05T19:40:00.123Z")
        .unwrap()
        .to_utc()
}

pub(super) fn viewing(name: &str) -> WatchRecord {
    let channel = WatchedChannel::new(
        name,
        "XYZ SE",
        Some(SubjectText {
            title: "Alpha FC - Beta FC",
            sides: Some(("Alpha FC", "Beta FC")),
            label: Some("Orbit Play"),
            starts_at: started(),
        }),
    )
    .unwrap();
    WatchRecord::new(
        WatchRecordId::random(),
        started(),
        started() + chrono::Duration::seconds(65),
        60,
        channel,
    )
}

/// Viewings named `Coral Sound 0`, `Coral Sound 1`, and so on.
pub(super) fn viewings(count: usize) -> Vec<WatchRecord> {
    (0..count)
        .map(|index| viewing(&format!("Coral Sound {index}")))
        .collect()
}

/// A viewing the outbound screen refuses: its name locates something.
fn located() -> WatchRecord {
    viewing("Orbit Play?access_token=example")
}

pub(super) fn ids(records: &[WatchRecord]) -> Vec<String> {
    records
        .iter()
        .map(|record| record.id().as_str().to_owned())
        .collect()
}

/// The Hub's account of `records`, the first with `first` and the rest
/// with `status`.
fn accounting_as(records: &[WatchRecord], first: &str, status: &str) -> Vec<u8> {
    let results: Vec<Value> = ids(records)
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let status = if index == 0 { first } else { status };
            json!({"status": status, "record": {"id": id}})
        })
        .collect();
    answer("200 OK", &json!({ "results": results }).to_string())
}

/// The Hub's account of `records`, each with `status`.
fn accounting(records: &[WatchRecord], status: &str) -> Vec<u8> {
    accounting_as(records, status, status)
}

pub(super) fn accounted(records: &[WatchRecord], status: &str) -> Reply {
    Reply::Now(accounting(records, status))
}

pub(super) fn failing(status: &str, body: &str) -> Reply {
    Reply::Now(answer(status, body))
}

fn misconfigured() -> Reply {
    failing(
        "500 Internal Server Error",
        r#"{"error":{"code":"misconfigured"}}"#,
    )
}

/// `count` checks that succeed.
pub(super) fn checks(count: usize) -> Vec<Reply> {
    (0..count).map(|_| Reply::Now(connected())).collect()
}

/// The JSON bodies of the history requests the fake received.
pub(super) fn sent(fake: &Fake) -> Vec<Value> {
    fake.requests()
        .iter()
        .filter(|request| request.starts_with(HISTORY))
        .map(|request| serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap())
        .collect()
}

/// How many checks the fake received.
pub(super) fn checked(fake: &Fake) -> usize {
    (fake.requests().iter())
        .filter(|request| request.starts_with(CHECK))
        .count()
}

/// The ids in one request's body.
fn sent_ids(body: &Value) -> Vec<String> {
    body["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["id"].as_str().unwrap().to_owned())
        .collect()
}

impl World {
    /// A fake Hub answering checks from `checks` and uploads from
    /// `history`, each in turn, however the two interleave.
    pub(super) fn routed(&self, checks: Vec<Reply>, history: Vec<Reply>) -> Fake {
        self.block_on(Fake::routed(vec![(CHECK, checks), (HISTORY, history)]))
    }

    /// Lets the catalog's Watch History load, as the Guide does at start.
    pub(super) fn load_history(&self) {
        self.block_on(self.catalog().load_watch_history()).unwrap();
    }

    pub(super) fn append(&self, records: &[WatchRecord]) {
        for record in records {
            self.block_on(self.catalog().close_viewing(record.clone()))
                .unwrap();
        }
    }

    pub(super) fn clear_history(&self) {
        self.block_on(self.catalog().clear_watch_history()).unwrap();
    }

    /// What is kept on disk beside the settings record.
    pub(super) fn sync(&self) -> Option<HubSync> {
        self.block_on(self.catalog().load_hub_sync()).unwrap()
    }

    /// The consent in the settings record on disk.
    pub(super) fn consent(&self) -> Option<SharingId> {
        self.stored()?.consent().cloned()
    }

    /// How far the Hub's account of this device's records goes, on disk,
    /// under the consent on disk; `None` while sharing is off there.
    pub(super) fn kept_through(&self) -> Option<Option<String>> {
        let consent = self.consent()?;
        let sync = self.sync();
        Some(
            (sync.as_ref().and_then(HubSync::position))
                .and_then(|position| position.under(&consent))
                .map(|id| id.as_str().to_owned()),
        )
    }

    /// Waits until an upload has succeeded in this run.
    pub(super) fn wait_for_sent(&self) {
        let mut state = self.state.clone();
        self.block_on(async move {
            state
                .wait_for(|state| {
                    state
                        .sharing()
                        .is_some_and(|sharing| sharing.sent_age().is_some())
                })
                .await
                .map(|_| ())
        })
        .unwrap();
    }

    pub(super) fn history_permit(&self) -> Option<HistoryPermit> {
        self.state.borrow().history_permit()
    }

    pub(super) fn sharing_on(&self) -> bool {
        self.state.borrow().sharing().is_some()
    }

    /// Presses sharing `on` or off on a sheet showing the current state:
    /// `None` when the press is ignored, else its reply.
    pub(super) fn try_share(
        &self,
        hub: &Hub,
        on: bool,
    ) -> Option<Result<Durability, HubShareError>> {
        let sharing = hub.share_history(self.revision(), on)?;
        Some(self.block_on(sharing).expect("the Hub runs"))
    }

    /// Turns sharing on or off, and waits for what follows to be written.
    pub(super) fn share(&self, hub: &Hub, on: bool) {
        assert_eq!(self.try_share(hub, on), Some(Ok(Durability::Durable)));
        self.settle(hub);
    }

    /// What the history driver runs when a pass is due under the permit in
    /// force, once what it changed on disk is written: `None` when it was
    /// ended unanswered.
    pub(super) fn ask(&self, hub: &Hub) -> Option<Ran> {
        let permit = self.history_permit().expect("leave to upload");
        let asked = hub.sides.ask(permit).expect("something runs");
        let ran = self.block_on(asked);
        self.settle(hub);
        ran
    }

    /// The check the history driver asks for in a run where none has
    /// succeeded, which succeeds.
    pub(super) fn contact(&self, hub: &Hub) {
        assert!(
            matches!(self.ask(hub), Some(Ran::Checked(Ok(_)))),
            "a check, which succeeds"
        );
    }

    /// One pass under the permit in force, as the driver runs it, after
    /// the check it asks for first when none succeeded in this run.
    pub(super) fn upload(&self, hub: &Hub) -> UploadOutcome {
        if self.state.borrow().last_contact().is_none() {
            self.contact(hub);
        }
        match self.ask(hub) {
            Some(Ran::Passed(passed)) => passed.outcome,
            other => panic!("a pass, not {other:?}"),
        }
    }
}

/// A pass under `permit`, started now: how it ended, or `None` when it was
/// ended unanswered.
fn pass(
    hub: &Hub,
    permit: HistoryPermit,
) -> Option<impl Future<Output = Option<UploadOutcome>> + use<>> {
    let pass = hub.sides.upload(permit)?;
    Some(async move { pass.await.map(|passed| passed.outcome) })
}

/// A world with a Hub answering checks and `history`, Watch History
/// loaded and holding `earlier`, sharing turned on, and the check the
/// history driver asks for first made.
fn sharing(history: Vec<Reply>, earlier: &[WatchRecord]) -> (World, Fake, Hub) {
    sharing_with(checks(4), history, earlier)
}

/// As [`sharing`], with the checks answered from `checks`: the first is
/// the driver's first check, which must succeed.
fn sharing_with(
    checks: Vec<Reply>,
    history: Vec<Reply>,
    earlier: &[WatchRecord],
) -> (World, Fake, Hub) {
    let (world, fake, hub) = shared_unchecked(checks, history, earlier);
    world.contact(&hub);
    (world, fake, hub)
}

/// As [`sharing_with`], with no check made yet.
fn shared_unchecked(
    checks: Vec<Reply>,
    history: Vec<Reply>,
    earlier: &[WatchRecord],
) -> (World, Fake, Hub) {
    let world = World::new();
    let fake = world.routed(checks, history);
    world.store(fake.settings());
    world.load_history();
    world.append(earlier);
    let hub = world.hub();
    world.share(&hub, true);
    (world, fake, hub)
}

const FAILED: UploadOutcome = Err(HistoryFailure { wait: None });

#[test]
fn earlier_viewings_are_sent_in_order_and_one_the_hub_held_counts() {
    let records = viewings(3);
    let answer = Reply::Now(accounting_as(&records, "duplicate", "inserted"));
    let (world, fake, hub) = sharing(vec![answer], &records);
    let sharing = world.state.borrow().sharing().expect("sharing is on");
    assert_eq!(
        (sharing.sent_age(), sharing.failed(), sharing.accounted()),
        (None, None, false)
    );

    assert_eq!(world.upload(&hub), Ok(()));
    let bodies = sent(&fake);
    assert_eq!(bodies.len(), 1);
    assert_eq!(sent_ids(&bodies[0]), ids(&records));
    let device = bodies[0]["records"][0]["deviceId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        bodies[0]["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|record| record["deviceId"] == device.as_str())
    );
    assert_eq!(
        bodies[0]["records"][0],
        json!({
            "deviceId": device, "id": records[0].id().as_str(),
            "startedAt": "2026-12-05T19:40:00.123Z", "endedAt": "2026-12-05T19:41:05.123Z",
            "watchedSeconds": 60, "channelName": "Coral Sound 0", "group": "XYZ SE",
            "subject": {"title": "Alpha FC - Beta FC", "home": "Alpha FC", "away": "Beta FC",
                        "label": "Orbit Play", "startsAt": "2026-12-05T19:40:00.123Z"},
        })
    );
    let requests = fake.requests();
    assert!(
        requests[0].starts_with(CHECK),
        "the first request is a check"
    );
    let head = requests[1].to_ascii_lowercase();
    assert!(head.starts_with("post /v1/history http/1.1\r\n"), "{head}");
    assert!(head.contains(&format!(
        "\r\nauthorization: bearer {}\r\n",
        TOKEN.to_ascii_lowercase()
    )));

    let sharing = world.state.borrow().sharing().unwrap();
    assert!(sharing.sent_age().is_some());
    assert!(sharing.accounted());
    assert_eq!(world.kept_through(), Some(Some(ids(&records)[2].clone())));
    assert_eq!(world.status(), HubStatus::Connected, "checked first");

    assert_eq!(world.upload(&hub), Ok(()), "nothing pending");
    assert_eq!(sent(&fake).len(), 1, "and nothing sent");
    assert_eq!(checked(&fake), 1, "a check in this run is not repeated");
}

#[test]
fn nothing_is_sent_while_sharing_is_off_without_a_hub_or_while_a_change_waits() {
    let world = World::new();
    world.load_history();
    world.append(&viewings(2));
    let hub = world.hub();
    assert_eq!(
        world.try_share(&hub, true),
        Some(Err(HubShareError::Changed)),
        "no Hub"
    );
    assert_eq!(world.history_permit(), None);
    assert!(!world.sharing_on());
    drop(hub);

    let (release, held) = oneshot::channel();
    let fake = world.routed(vec![Reply::Held(connected(), held)], vec![]);
    world.store(fake.settings());
    let hub = world.hub();
    assert_eq!(world.history_permit(), None, "sharing is off by default");
    assert!(world.sync().is_none(), "no id until sharing is on");

    world.share(&hub, true);
    let permit = world.history_permit().expect("leave to upload");
    assert!(world.sync().is_some());

    // A Save waits on its check.
    let press = hub.begin_save(world.revision()).unwrap();
    let saving = hub.save(press, HubDraft::default());
    world.block_on(fake.received_with(CHECK, 1));
    assert_eq!(world.history_permit(), None);
    assert!(hub.sides.upload(permit).is_none());
    release.send(()).unwrap();
    assert!(world.block_on(saving).unwrap().is_ok());
    assert_eq!(
        world.history_permit(),
        Some(permit),
        "the same settings saved"
    );

    // A Remove waits on its write.
    let mut write = world.hold(Op::Remove);
    let removing = hub.remove(world.revision());
    world.entered(&mut write);
    assert_eq!(world.history_permit(), None);
    assert!(hub.sides.upload(permit).is_none());
    write.release.send(()).unwrap();
    assert!(world.block_on(removing).unwrap().is_ok());

    assert_eq!(world.history_permit(), None);
    assert!(hub.sides.upload(permit).is_none());
    assert!(sent(&fake).is_empty(), "no history request at all");
}

/// A device that has not turned sharing on reads nothing beside its
/// settings at start-up: the file is read when sharing is turned on.
#[test]
fn the_device_id_is_read_only_once_sharing_is_on() {
    let world = World::new();
    let fake = world.routed(vec![], vec![]);
    world.store(fake.settings());
    world.fail(Op::LoadSync);
    let hub = world.hub();
    assert!(
        world.fails.lock().unwrap().contains(&Op::LoadSync),
        "not read at start-up"
    );
    assert_eq!(
        world.try_share(&hub, true),
        Some(Err(HubShareError::Storage(
            sparrow_installed_catalog::HubSettingsUnavailable
        ))),
        "read when turned on"
    );
    assert!(!world.sharing_on());
}

#[test]
fn a_restart_resends_nothing_acknowledged_and_loses_nothing_unacknowledged() {
    let records = viewings(150);
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records[..100], "inserted"),
            failing("500 Internal Server Error", "{}"),
            accounted(&records[100..], "inserted"),
        ],
        &records,
    );
    assert_eq!(world.upload(&hub), FAILED);
    assert_eq!(
        world.state.borrow().sharing().unwrap().failed(),
        Some(HubError::Unexpected)
    );
    assert_eq!(world.kept_through(), Some(Some(ids(&records)[99].clone())));
    let device = sent(&fake)[0]["records"][0]["deviceId"].clone();
    let hub = world.restart(hub);
    let sharing = world.state.borrow().sharing().expect("sharing is kept");
    assert_eq!(
        (sharing.sent_age(), sharing.accounted()),
        (None, true),
        "nothing sent in this run, some accounted for in an earlier one"
    );
    assert_eq!(world.upload(&hub), Ok(()));
    let bodies = sent(&fake);
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert_eq!(
        sent_ids(&bodies[1]),
        ids(&records[100..]),
        "the failed batch"
    );
    assert_eq!(
        sent_ids(&bodies[2]),
        ids(&records[100..]),
        "sent again, alone"
    );
    assert_eq!(
        bodies[2]["records"][0]["deviceId"], device,
        "the same device"
    );
}

#[test]
fn a_viewing_this_device_refuses_to_share_is_never_sent_and_is_passed() {
    let [first, second] = viewings(2).try_into().unwrap();
    let records = vec![first.clone(), located(), second.clone()];
    let later = viewing("Coral Sound later");
    let (world, fake, hub) = sharing(
        vec![
            accounted(&[first, second], "inserted"),
            accounted(std::slice::from_ref(&later), "inserted"),
        ],
        &records,
    );
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(world.kept_through(), Some(Some(ids(&records)[2].clone())));

    let refused = located();
    world.append(std::slice::from_ref(&refused));
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent(&fake).len(), 1, "nothing to send");
    assert_eq!(
        world.kept_through(),
        Some(Some(refused.id().as_str().to_owned())),
        "and the refused viewing is passed"
    );

    world.append(std::slice::from_ref(&later));
    assert_eq!(world.upload(&hub), Ok(()));
    let bodies = sent(&fake);
    assert_eq!(sent_ids(&bodies[1]), ids(std::slice::from_ref(&later)));
    let all = fake.requests().concat();
    assert!(!all.contains("access_token"), "{all}");
}

#[test]
fn a_batch_holds_at_most_100_viewings() {
    let records = viewings(101);
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records[..100], "inserted"),
            accounted(&records[100..], "duplicate"),
        ],
        &records,
    );
    assert_eq!(world.upload(&hub), Ok(()));
    let bodies = sent(&fake);
    assert_eq!(
        bodies
            .iter()
            .map(|body| sent_ids(body).len())
            .collect::<Vec<_>>(),
        [100, 1]
    );
}

#[test]
fn any_answer_but_the_hubs_account_of_every_viewing_moves_nothing() {
    let records = viewings(2);
    let reordered = vec![records[1].clone(), records[0].clone()];
    let rejected = accounting_as(&records, "inserted", "rejected");
    let busy = b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    let failures = [
        (
            failing("400 Bad Request", r#"{"error":{"code":"invalid_request"}}"#),
            HubError::Unexpected,
            None,
        ),
        (
            failing("413 Payload Too Large", "{}"),
            HubError::Unexpected,
            None,
        ),
        (
            misconfigured(),
            HubError::Misconfigured,
            Some(Duration::from_secs(60 * 60)),
        ),
        // A 500's body is read only as far as an error envelope goes.
        (
            failing(
                "500 Internal Server Error",
                &format!(
                    r#"{{"error":{{"code":"misconfigured"}}}}{}"#,
                    " ".repeat(16 * 1024)
                ),
            ),
            HubError::Unexpected,
            None,
        ),
        (failing("200 OK", "not json"), HubError::Unexpected, None),
        (
            accounted(&records[..1], "inserted"),
            HubError::Unexpected,
            None,
        ),
        (
            accounted(&reordered, "inserted"),
            HubError::Unexpected,
            None,
        ),
        (Reply::Now(rejected), HubError::Unexpected, None),
        (
            Reply::Now(busy),
            HubError::Unreachable,
            Some(Duration::from_secs(120)),
        ),
    ];
    let mut replies = Vec::new();
    let mut expected = Vec::new();
    for (reply, error, wait) in failures {
        replies.push(reply);
        expected.push((error, wait));
    }
    replies.push(accounted(&records, "inserted"));
    let (world, fake, hub) = sharing(replies, &records);
    for (error, wait) in expected {
        assert_eq!(
            world.upload(&hub),
            Err(HistoryFailure { wait }),
            "{error:?}"
        );
        assert_eq!(
            world.state.borrow().sharing().unwrap().failed(),
            Some(error)
        );
        assert_eq!(world.kept_through(), Some(None), "{error:?} moved nothing");
        assert!(
            world.history_permit().is_some(),
            "{error:?} withdraws no leave"
        );
    }
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(world.state.borrow().sharing().unwrap().failed(), None);
    let bodies = sent(&fake);
    assert_eq!(bodies.len(), 10);
    assert!(bodies.iter().all(|body| sent_ids(body) == ids(&records)));
}

#[test]
fn a_pass_that_ends_without_failing_clears_the_last_failure() {
    let records = viewings(1);
    let (world, fake, hub) = sharing(vec![failing("500 Internal Server Error", "{}")], &records);
    assert_eq!(world.upload(&hub), FAILED);
    assert_eq!(
        world.state.borrow().sharing().unwrap().failed(),
        Some(HubError::Unexpected)
    );
    let clear = hub.clearing();
    world.clear_history();
    drop(clear);
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent(&fake).len(), 1, "nothing left to send");
    assert_eq!(world.state.borrow().sharing().unwrap().failed(), None);
}

#[test]
fn a_refused_token_pauses_sharing_and_only_a_check_that_succeeds_resumes_it() {
    let records = viewings(1);
    let (world, fake, hub) = sharing_with(
        vec![
            Reply::Now(connected()),
            misconfigured(),
            Reply::Now(connected()),
        ],
        vec![Reply::Now(refused()), accounted(&records, "inserted")],
        &records,
    );
    assert_eq!(world.upload(&hub), FAILED);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.history_permit(), None, "paused");
    let sharing = world.state.borrow().sharing().expect("and still on");
    assert_eq!(sharing.failed(), None, "the status says it");
    assert_eq!(world.kept_through(), Some(None));

    // A check that fails otherwise leaves the refusal as the reason.
    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Misconfigured));
    assert_eq!(world.history_permit(), None, "still paused");
    let sharing = world.state.borrow().sharing().unwrap();
    assert_eq!(sharing.failed(), Some(HubError::Refused));

    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Connected);
    assert_eq!(world.state.borrow().sharing().unwrap().failed(), None);
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent(&fake).len(), 2);
    assert_eq!(checked(&fake), 3, "the pass after a Test checks nothing");
}

/// The first request a run makes with the saved settings carries no
/// viewing: a token refused before a restart is not sent history again.
#[test]
fn the_first_request_of_a_run_is_a_check_and_a_refusal_there_sends_nothing() {
    let records = viewings(1);
    let (world, fake, hub) = sharing_with(
        vec![Reply::Now(connected()), Reply::Now(refused())],
        vec![Reply::Now(refused())],
        &records,
    );
    assert_eq!(world.upload(&hub), FAILED);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    let hub = world.restart(hub);
    assert_eq!(world.status(), HubStatus::Unchecked);
    let permit = world.history_permit().unwrap();
    assert!(pass(&hub, permit).is_none(), "no pass before a check");
    assert_eq!(
        world.ask(&hub),
        Some(Ran::Checked(Err(HubError::Refused))),
        "a check"
    );
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.history_permit(), None, "paused");
    assert_eq!(sent(&fake).len(), 1, "no history after the restart");
    assert_eq!(checked(&fake), 2);
    assert!(fake.requests()[2].starts_with(CHECK));
}

/// The worker is the one checker: the driver's check is an ordinary check,
/// whose failure the Hub's status shows, and the share line does not say
/// it again.
#[test]
fn a_check_that_fails_is_the_hubs_status_and_sends_nothing() {
    let records = viewings(1);
    let (world, fake, hub) = shared_unchecked(vec![misconfigured()], vec![], &records);
    assert_eq!(
        world.ask(&hub),
        Some(Ran::Checked(Err(HubError::Misconfigured)))
    );
    assert_eq!(world.status(), HubStatus::Failed(HubError::Misconfigured));
    assert_eq!(world.state.borrow().sharing().unwrap().failed(), None);
    assert!(sent(&fake).is_empty());
}

/// The driver's check joins one queued or running, and never asks for a
/// second.
#[test]
fn the_drivers_check_joins_a_test_already_running() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = shared_unchecked(
        vec![Reply::Held(connected(), held), Reply::Now(connected())],
        vec![],
        &[],
    );
    hub.test();
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    let permit = world.history_permit().unwrap();
    let joined = hub.sides.ask(permit).unwrap();
    let again = hub.sides.ask(permit).unwrap();
    release.send(()).unwrap();
    let (joined, again) = world.block_on(async { tokio::join!(joined, again) });
    assert!(matches!(joined, Some(Ran::Checked(Ok(_)))));
    assert_eq!(joined, again);
    world.settle(&hub);
    assert_eq!(checked(&fake), 1);
}

/// A success from a check that began before the Hub refused the token
/// says nothing about the token now: it reopens nothing.
#[test]
fn a_check_that_began_before_a_refusal_does_not_clear_it() {
    let records = viewings(1);
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing_with(
        vec![Reply::Now(connected()), Reply::Held(connected(), held)],
        vec![Reply::Now(refused())],
        &records,
    );
    hub.test();
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    let permit = world.history_permit().unwrap();
    let refusing = pass(&hub, permit).unwrap();
    assert_eq!(world.block_on(refusing), Some(FAILED));
    assert_eq!(world.history_permit(), None);
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.history_permit(), None, "still paused");
    assert_eq!(sent(&fake).len(), 1);
}

/// A Test that succeeds while a pass's request hangs is reported with the
/// pass, so a pass that then fails is asked again at once; the pass's
/// failure is its own and leaves the Hub's status as the Test found it.
#[test]
fn a_check_while_a_pass_runs_is_reported_with_it() {
    let records = viewings(1);
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![Reply::Held(answer("500 Internal Server Error", "{}"), held)],
        &records,
    );
    let permit = world.history_permit().unwrap();
    let running = hub.sides.upload(permit).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    let before = world.state.borrow().last_contact();
    hub.test();
    world.settle(&hub);
    let after = world.state.borrow().last_contact();
    assert_ne!(before, after);
    release.send(()).unwrap();
    let passed = world.block_on(running).expect("answered");
    assert_eq!(passed.outcome, FAILED);
    assert_eq!(
        (passed.contact_began, passed.contact_ended),
        (before, after)
    );
    assert_eq!(world.status(), HubStatus::Connected);
    assert_eq!(
        world.state.borrow().sharing().unwrap().failed(),
        Some(HubError::Unexpected)
    );
}

#[test]
fn turning_sharing_off_ends_a_pass_and_forgets_how_far_the_hub_got() {
    let records = viewings(1);
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![
            Reply::Held(accounting(&records, "inserted"), held),
            accounted(&records, "duplicate"),
        ],
        &records,
    );
    let permit = world.history_permit().unwrap();
    let pass = pass(&hub, permit).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    world.share(&hub, false);
    assert_eq!(world.block_on(pass), None, "ended unanswered");
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(world.kept_through(), None, "off");
    assert!(!world.sharing_on());
    assert_eq!(world.history_permit(), None);

    world.share(&hub, true);
    let again = world.history_permit().unwrap();
    assert_ne!(again, permit, "a new permit");
    assert_eq!(world.kept_through(), Some(None), "nothing accounted for");
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent_ids(&sent(&fake)[1]), ids(&records), "sent again");
}

/// At the press, a pass running ends and none starts; the sheet shows what
/// the record holds until the write is made.
#[test]
fn off_pressed_during_a_check_is_written_in_turn_and_holds_after_a_restart() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing_with(
        vec![Reply::Now(connected()), Reply::Held(connected(), held)],
        vec![],
        &[],
    );
    hub.test();
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    let off = hub.share_history(world.revision(), false).unwrap();
    assert!(world.sharing_on(), "the record still says on");
    assert_eq!(world.history_permit(), None, "but no pass starts");
    release.send(()).unwrap();
    assert_eq!(world.block_on(off), Some(Ok(Durability::Durable)));
    assert!(!world.sharing_on());
    assert_eq!(world.consent(), None);
    let _hub = world.restart(hub);
    assert!(!world.sharing_on(), "off after a restart");
    let _ = fake;
}

#[test]
fn a_failed_write_of_off_leaves_sharing_on_and_one_of_on_leaves_it_off() {
    let records = viewings(1);
    let (world, _fake, hub) = sharing(vec![accounted(&records, "inserted")], &records);
    let consent = world.consent().expect("on");
    let permit = world.history_permit().unwrap();

    world.fail(Op::Save);
    assert_eq!(
        world.try_share(&hub, false),
        Some(Err(HubShareError::Storage(
            sparrow_installed_catalog::HubSettingsUnavailable
        )))
    );
    assert!(world.sharing_on(), "as the record says");
    assert_eq!(world.history_permit(), Some(permit), "the same leave");
    assert_eq!(world.consent(), Some(consent));
    let hub = world.restart(hub);
    assert!(world.sharing_on(), "on after a restart");
    assert_eq!(world.upload(&hub), Ok(()));

    world.share(&hub, false);
    world.fail(Op::Save);
    assert!(matches!(
        world.try_share(&hub, true),
        Some(Err(HubShareError::Storage(_)))
    ));
    assert!(!world.sharing_on());
    assert_eq!(world.history_permit(), None);
    assert_eq!(world.consent(), None);
    let _hub = world.restart(hub);
    assert!(!world.sharing_on(), "off after a restart");
}

/// The device's id is kept before any consent: a failed write of it
/// writes nothing.
#[test]
fn a_failed_write_of_the_devices_id_leaves_sharing_off() {
    let world = World::new();
    let fake = world.routed(vec![], vec![]);
    world.store(fake.settings());
    let hub = world.hub();
    world.fail(Op::SaveSync);
    assert!(matches!(
        world.try_share(&hub, true),
        Some(Err(HubShareError::Storage(_)))
    ));
    assert!(!world.sharing_on());
    assert_eq!(world.consent(), None);
    assert!(world.sync().is_none());

    world.share(&hub, true);
    assert!(world.sync().is_some());
    assert!(world.consent().is_some());
}

/// Seeds a settings record for `fake` with sharing on, as an earlier run
/// left it.
fn seed_consent(world: &World, fake: &Fake) {
    let consented = StoredHub::new(fake.settings()).share(true);
    let _ = world
        .block_on(world.catalog().save_hub_settings(consented))
        .unwrap();
}

/// With sharing on and no id kept, or a file that holds no record a save
/// wrote, the worker makes one and keeps it before the settings are
/// loaded: nothing is sent under an id a restart could lose.
#[test]
fn a_device_id_missing_beside_a_consent_is_kept_before_the_settings_load() {
    for garbage in [false, true] {
        let records = viewings(1);
        let world = World::new();
        let fake = world.routed(checks(1), vec![accounted(&records, "inserted")]);
        seed_consent(&world, &fake);
        if garbage {
            let path = world.private_file().with_file_name("hub-sync-v1.json");
            std::fs::write(&path, "not what a save wrote").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        world.load_history();
        world.append(&records);
        let mut write = world.hold(Op::SaveSync);
        let hub = world.start(crate::HubClient::new().unwrap());
        world.entered(&mut write);
        assert_eq!(world.status(), HubStatus::Loading, "{garbage}");
        write.release.send(()).unwrap();
        world.settle(&hub);
        let device = world.sync().expect("kept").device().clone();
        assert!(world.history_permit().is_some());

        assert_eq!(world.upload(&hub), Ok(()));
        assert_eq!(sent(&fake)[0]["records"][0]["deviceId"], device.wire());
    }
}

/// When the new id cannot be kept, none is made up: sharing stays on as
/// the record says, nothing is sent in this run and the status says why;
/// a restart with the fault gone keeps one and sends under it.
#[test]
fn a_device_id_that_cannot_be_kept_sends_nothing_until_it_is() {
    let records = viewings(1);
    let world = World::new();
    let fake = world.routed(checks(1), vec![accounted(&records, "inserted")]);
    seed_consent(&world, &fake);
    world.load_history();
    world.append(&records);
    world.fail(Op::SaveSync);
    let hub = world.hub();
    assert!(world.sharing_on());
    assert_eq!(world.history_permit(), None);
    assert!(world.state.borrow().sharing().unwrap().device_unknown());
    assert_eq!(world.sync(), None);

    let hub = world.restart(hub);
    let device = world.sync().expect("kept").device().clone();
    assert!(!world.state.borrow().sharing().unwrap().device_unknown());
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent(&fake)[0]["records"][0]["deviceId"], device.wire());
}

/// A file that cannot be read is not written over and no id is made up:
/// nothing is sent in this run, and a restart that can read it again
/// sends under the same id as before.
#[test]
fn an_unreadable_device_id_is_neither_replaced_nor_written_over() {
    let records = viewings(2);
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records[..1], "inserted"),
            accounted(&records[1..], "inserted"),
        ],
        &records[..1],
    );
    assert_eq!(world.upload(&hub), Ok(()));
    let kept = world.sync();
    let device = kept.as_ref().unwrap().device().clone();

    world.fail(Op::LoadSync);
    let hub = world.restart(hub);
    assert!(world.sharing_on());
    assert_eq!(world.history_permit(), None);
    assert!(world.state.borrow().sharing().unwrap().device_unknown());
    world.append(&records[1..]);
    world.settle(&hub);
    assert_eq!(world.sync(), kept, "nothing written over");

    let hub = world.restart(hub);
    assert_eq!(world.upload(&hub), Ok(()));
    let bodies = sent(&fake);
    assert_eq!(sent_ids(&bodies[1]), ids(&records[1..]));
    assert_eq!(bodies[1]["records"][0]["deviceId"], device.wire());
}

#[test]
fn a_position_kept_under_another_consent_counts_for_nothing() {
    let records = viewings(2);
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records, "inserted"),
            accounted(&records, "duplicate"),
        ],
        &records,
    );
    assert_eq!(world.upload(&hub), Ok(()));
    drop(hub);
    // Off and on again, with the write of the position between them lost.
    let stored = world.stored().unwrap();
    let again = stored.share(false).share(true);
    assert_ne!(again.consent(), stored.consent());
    let _ = world
        .block_on(world.catalog().save_hub_settings(again))
        .unwrap();

    let hub = world.hub();
    let sharing = world.state.borrow().sharing().unwrap();
    assert!(!sharing.accounted());
    assert_eq!(world.kept_through(), Some(None));
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent_ids(&sent(&fake)[1]), ids(&records), "all sent again");
}

#[test]
fn a_save_of_other_settings_turns_sharing_off_for_good() {
    let records = viewings(1);
    let (world, fake, hub) = sharing(vec![accounted(&records, "inserted")], &records);
    assert_eq!(world.upload(&hub), Ok(()));
    let device = world.sync().map(|sync| sync.device().clone());

    let other = world.fake(vec![Reply::Now(connected()), Reply::Now(connected())]);
    assert!(world.save(&hub, other.address(), TOKEN).is_ok());
    assert!(!world.sharing_on());
    assert_eq!(world.consent(), None);
    assert_eq!(
        world.sync().map(|sync| sync.device().clone()),
        device,
        "the device keeps its id"
    );
    let hub = world.restart(hub);
    assert!(!world.sharing_on(), "off after a restart");

    // Saving the first settings again brings no consent back.
    assert!(world.save(&hub, fake.address(), TOKEN).is_ok());
    let _hub = world.restart(hub);
    assert!(!world.sharing_on());
}

#[test]
fn a_removal_turns_sharing_off_for_good() {
    let (world, fake, hub) = sharing(vec![], &[]);
    world.remove(&hub);
    assert!(!world.sharing_on());
    assert!(world.save(&hub, fake.address(), TOKEN).is_ok());
    assert!(!world.sharing_on(), "the same settings saved again");
    let _hub = world.restart(hub);
    assert!(!world.sharing_on(), "off after a restart");
}

#[test]
fn a_save_that_fails_or_saves_the_same_settings_leaves_sharing_as_it_was() {
    let records = viewings(2);
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records[..1], "inserted"),
            accounted(&records[1..], "inserted"),
        ],
        &records[..1],
    );
    assert_eq!(world.upload(&hub), Ok(()));
    let through = Some(Some(ids(&records)[0].clone()));
    let permit = world.history_permit();
    let consent = world.consent();

    // The same settings saved.
    assert!(world.save(&hub, "", "").is_ok());
    assert_eq!(
        (world.consent(), world.kept_through()),
        (consent.clone(), through.clone())
    );
    // Other settings the Hub refuses.
    let refusing = world.fake(vec![Reply::Now(refused())]);
    assert!(world.save(&hub, refusing.address(), TOKEN).is_err());
    // Other settings whose write fails.
    let other = world.fake(vec![Reply::Now(connected())]);
    world.fail(Op::Save);
    assert!(world.save(&hub, other.address(), TOKEN).is_err());
    world.settle(&hub);
    assert_eq!((world.consent(), world.kept_through()), (consent, through));
    assert_eq!(world.history_permit(), permit, "the same leave");
    assert!(world.state.borrow().sharing().unwrap().accounted());
    let hub = world.restart(hub);
    world.append(&records[1..]);
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(
        sent_ids(&sent(&fake)[1]),
        ids(&records[1..]),
        "nothing resent"
    );
}

#[test]
fn a_press_of_what_already_holds_succeeds_and_changes_nothing() {
    let (world, _fake, hub) = sharing(vec![], &[]);
    let consent = world.consent();
    world.share(&hub, true);
    assert_eq!(world.consent(), consent, "the same consent");

    world.share(&hub, false);
    world.share(&hub, false);
    assert_eq!(world.consent(), None);
}

#[test]
fn a_press_from_a_sheet_showing_other_settings_changes_nothing() {
    let (world, _fake, hub) = sharing(vec![], &[]);
    let shown = world.revision();
    let other = world.fake(vec![Reply::Now(connected())]);
    assert!(world.save(&hub, other.address(), TOKEN).is_ok());
    let pressed = hub.share_history(shown, true).unwrap();
    assert_eq!(world.block_on(pressed), Some(Err(HubShareError::Changed)));
    assert!(!world.sharing_on());
}

#[test]
fn a_press_while_a_save_or_removal_waits_is_ignored() {
    let (release, held) = oneshot::channel();
    let (world, _fake, hub) = sharing_with(
        vec![Reply::Now(connected()), Reply::Held(connected(), held)],
        vec![],
        &[],
    );
    // A Save press waiting for its draft, from any sheet.
    let press = hub.begin_save(world.revision()).unwrap();
    assert!(hub.share_history(world.revision(), false).is_none());
    let saving = hub.save(press, HubDraft::default());
    assert!(hub.share_history(world.revision(), false).is_none());
    release.send(()).unwrap();
    assert!(world.block_on(saving).unwrap().is_ok());

    let mut removal = world.hold(Op::Remove);
    let removing = hub.remove(world.revision());
    world.entered(&mut removal);
    assert!(hub.share_history(world.revision(), false).is_none());
    removal.release.send(()).unwrap();
    assert!(world.block_on(removing).unwrap().is_ok());
}

/// A Save press holds history back until its draft is redeemed, rejected,
/// abandoned or superseded: its draft may name another Hub.
#[test]
fn a_save_press_holds_history_back_until_its_draft_is_settled() {
    let (release, held) = oneshot::channel();
    let (world, _fake, hub) = sharing_with(
        vec![Reply::Now(connected()), Reply::Held(connected(), held)],
        vec![],
        &[],
    );
    let permit = world.history_permit().unwrap();
    let closed = |why: &str| {
        assert_eq!(world.history_permit(), None, "{why}");
        assert!(hub.sides.upload(permit).is_none(), "{why}");
    };

    // Redeemed: held back until the Save it queued ends.
    let press = hub.begin_save(world.revision()).unwrap();
    closed("awaiting the draft");
    let saving = hub.save(press, HubDraft::default());
    closed("the Save waits");
    release.send(()).unwrap();
    assert!(world.block_on(saving).unwrap().is_ok());
    assert_eq!(world.history_permit(), Some(permit), "redeemed");

    // Rejected.
    let press = hub.begin_save(world.revision()).unwrap();
    closed("awaiting the draft");
    let saving = hub.save(press, world.draft("not a hub", ""));
    assert!(world.block_on(saving).unwrap().is_err());
    assert_eq!(world.history_permit(), Some(permit), "rejected");

    // Abandoned.
    let press = hub.begin_save(world.revision()).unwrap();
    closed("awaiting the draft");
    drop(press);
    assert_eq!(world.history_permit(), Some(permit), "abandoned");

    // Superseded, by a Remove that then fails, while the press is held.
    let press = hub.begin_save(world.revision()).unwrap();
    closed("awaiting the draft");
    world.fail(Op::Remove);
    let removed = world
        .block_on(hub.remove(world.revision()))
        .expect("the Hub runs");
    assert!(removed.is_err());
    assert_eq!(world.history_permit(), Some(permit), "superseded");
    drop(press);
    assert_eq!(world.history_permit(), Some(permit));
}

#[test]
fn one_pass_runs_at_a_time_and_an_enrich_request_runs_beside_it() {
    let records = viewings(1);
    let (release, held) = oneshot::channel();
    let unknown = r#"{"results":[{"key":"0","state":"unknown"}]}"#;
    let world = World::new();
    let fake = world.block_on(Fake::routed(vec![
        (CHECK, checks(1)),
        (
            HISTORY,
            vec![Reply::Held(accounting(&records, "inserted"), held)],
        ),
        (
            "POST /v1/events/enrich ",
            vec![Reply::Now(answer("200 OK", unknown))],
        ),
    ]));
    world.store(fake.settings());
    world.load_history();
    world.append(&records);
    let hub = world.hub();
    world.share(&hub, true);
    world.contact(&hub);

    let permit = world.history_permit().unwrap();
    let pass = pass(&hub, permit).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    assert!(hub.sides.upload(permit).is_none(), "one pass at a time");

    let events = [sparrow_core::EventText::screen("Alpha FC", None, None, "XYZ SE").unwrap()];
    let asking = world.state.borrow().permit().unwrap();
    let (_, enriched) = hub
        .enrich(asking, &events)
        .expect("an enrich request runs beside a pass");
    let enriched = world.block_on(enriched).expect("answered");
    assert!(enriched.outcome_for(asking).unwrap().is_ok());

    release.send(()).unwrap();
    assert_eq!(world.block_on(pass), Some(Ok(())));
}

#[test]
fn a_clear_before_a_pass_leaves_nothing_to_send() {
    let records = viewings(2);
    let (world, fake, hub) = sharing(vec![], &records);
    let permit = world.history_permit().unwrap();
    let clear = hub.clearing();
    assert_eq!(world.history_permit(), None, "no leave while clearing");
    assert!(hub.sides.upload(permit).is_none());
    world.clear_history();
    drop(clear);
    assert_eq!(world.history_permit(), Some(permit), "the same leave after");
    assert_eq!(world.upload(&hub), Ok(()));
    assert!(sent(&fake).is_empty());
}

#[test]
fn a_clear_ends_a_batch_in_flight_at_once_and_its_answer_writes_nothing() {
    let records = viewings(2);
    let later = viewing("Coral Sound later");
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![
            Reply::Held(accounting(&records, "inserted"), held),
            accounted(std::slice::from_ref(&later), "inserted"),
        ],
        &records,
    );
    let pass = pass(&hub, world.history_permit().unwrap()).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    let clear = hub.clearing();
    assert_eq!(world.block_on(pass), None, "ended unanswered");
    world.clear_history();
    drop(clear);
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(world.kept_through(), Some(None), "the answer wrote nothing");

    world.append(std::slice::from_ref(&later));
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent_ids(&sent(&fake)[1]), ids(std::slice::from_ref(&later)));
}

#[test]
fn a_clear_with_the_hub_hung_returns_at_once() {
    let records = viewings(1);
    let (world, fake, hub) = sharing(vec![Reply::Never], &records);
    let pass = pass(&hub, world.history_permit().unwrap()).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    // Well inside the request's own ceiling, which `block_on`'s deadline
    // is shorter than.
    world.block_on(async {
        let clear = hub.clearing();
        world.catalog().clear_watch_history().await.unwrap();
        drop(clear);
    });
    assert_eq!(world.block_on(pass), None);
}

#[test]
fn each_batch_reads_the_history_as_it_is_then() {
    let records = viewings(150);
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![Reply::Held(accounting(&records[..100], "inserted"), held)],
        &records,
    );
    let pass = pass(&hub, world.history_permit().unwrap()).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    // Cleared between the first batch and the second, without the guard
    // the Guide holds: the second batch still finds nothing to send.
    world.clear_history();
    release.send(()).unwrap();
    assert_eq!(world.block_on(pass), Some(Ok(())));
    assert_eq!(sent(&fake).len(), 1);
}

#[test]
fn a_clear_after_a_partial_pass_and_a_restart_sends_only_what_came_after() {
    let records = viewings(150);
    let later = viewing("Coral Sound later");
    let (world, fake, hub) = sharing(
        vec![
            accounted(&records[..100], "inserted"),
            failing("500 Internal Server Error", "{}"),
            accounted(std::slice::from_ref(&later), "inserted"),
        ],
        &records,
    );
    assert_eq!(world.upload(&hub), FAILED);
    let clear = hub.clearing();
    world.clear_history();
    drop(clear);
    let hub = world.restart(hub);
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent(&fake).len(), 2, "nothing left to send");
    world.append(std::slice::from_ref(&later));
    assert_eq!(world.upload(&hub), Ok(()));
    assert_eq!(sent_ids(&sent(&fake)[2]), ids(std::slice::from_ref(&later)));
}

#[test]
fn dropping_the_hub_ends_a_pass_in_flight_and_lets_the_catalog_go() {
    let world = World::new();
    let fake = world.routed(checks(1), vec![Reply::Never]);
    world.store(fake.settings());
    world.load_history();
    world.append(&viewings(1));
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    world.share(&hub, true);
    world.contact(&hub);
    let pass = pass(&hub, world.history_permit().unwrap()).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    drop(hub);
    assert_eq!(world.block_on(pass), None);
    world.block_on(dropped).unwrap();
}

#[test]
fn formatting_shows_no_device_id_consent_record_id_or_text() {
    let records = viewings(1);
    let (world, _fake, hub) = sharing(vec![accounted(&records, "inserted")], &records);
    let permit = world.history_permit().unwrap();
    let pass = hub.sides.upload(permit).unwrap();
    let outcome = world.block_on(pass).unwrap();
    world.settle(&hub);
    let sync = world.sync();
    let device = sync.as_ref().unwrap().device().wire();
    let record: Value =
        serde_json::from_slice(&std::fs::read(world.private_file()).unwrap()).unwrap();
    let consent = record["sharing"].as_str().expect("a consent").to_owned();
    let position = HubPosition::new(world.consent().unwrap(), records[0].id().clone());
    let state = world.state.borrow().clone();
    let shown = format!(
        "{state:?} {permit:?} {outcome:?} {:?} {sync:?} {:?} {position:?} {:?}",
        hub.clearing(),
        world.stored(),
        crate::pace::Pace::default(),
    );
    for private in [
        device,
        consent.as_str(),
        records[0].id().as_str(),
        "Coral Sound",
        TOKEN,
    ] {
        assert!(!shown.contains(private), "{private} in {shown}");
    }
}

/// When the last window of the host stops, a pass running ends before its
/// next batch; a request already on its way may finish, and its answer
/// moves nothing.
#[test]
fn a_pass_ends_before_its_next_batch_once_no_host_is_active() {
    let records = viewings(150);
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![Reply::Held(accounting(&records[..100], "inserted"), held)],
        &records,
    );
    let permit = world.history_permit().unwrap();
    let running = pass(&hub, permit).unwrap();
    world.block_on(fake.received_with(HISTORY, 1));
    hub.hosts_active(false);
    assert_eq!(world.history_permit(), None);
    release.send(()).unwrap();
    assert_eq!(world.block_on(running), None, "ended unanswered");
    world.settle(&hub);
    assert_eq!(sent(&fake).len(), 1, "no second batch");
    assert_eq!(world.kept_through(), Some(None));

    hub.hosts_active(true);
    assert_eq!(world.history_permit(), Some(permit), "the same leave");
}

/// The decision to dispatch a batch is made after it is packed: a clear
/// that lands between reading the history and the request's start starts
/// no request.
#[test]
fn a_clear_between_reading_and_dispatching_starts_no_request() {
    let records = viewings(1);
    let (world, fake, hub) = sharing(vec![accounted(&records, "inserted")], &records);
    let (reached, packed) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    *hub.sides.shared.dispatch.packed.lock().unwrap() = Some(Box::new(move || {
        reached.send(()).unwrap();
        let _ = resumed.recv();
    }));
    let running = pass(&hub, world.history_permit().unwrap()).unwrap();
    packed.recv_timeout(Duration::from_secs(10)).unwrap();
    let clear = hub.clearing();
    resume.send(()).unwrap();
    assert_eq!(world.block_on(running), None);
    drop(clear);
    let dispatched = &hub.sides.shared.dispatch.dispatched;
    assert_eq!(dispatched.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(sent(&fake).is_empty());
}

/// Turning sharing on or off says when what was written may not be kept
/// after a restart: on, the device's id or the record; off, the record.
#[test]
fn a_change_of_sharing_says_when_it_may_not_be_kept() {
    let (world, _fake, hub) = sharing(vec![], &[]);
    world.uncertain(Op::Save);
    assert_eq!(
        world.try_share(&hub, false),
        Some(Ok(Durability::Uncertain))
    );
    assert!(!world.sharing_on(), "off now");
    // A second press of Off, as a double press of OK, writes nothing and
    // shares the first one's result.
    assert_eq!(
        world.try_share(&hub, false),
        Some(Ok(Durability::Uncertain)),
        "already off, through a write that may not be kept"
    );
    world.uncertain(Op::Save);
    assert_eq!(world.try_share(&hub, true), Some(Ok(Durability::Uncertain)));
    // Until a later write of the record is kept.
    assert_eq!(world.try_share(&hub, false), Some(Ok(Durability::Durable)));
    assert_eq!(world.try_share(&hub, false), Some(Ok(Durability::Durable)));

    let world = World::new();
    let fake = world.routed(vec![], vec![]);
    world.store(fake.settings());
    let hub = world.hub();
    world.uncertain(Op::SaveSync);
    assert_eq!(world.try_share(&hub, true), Some(Ok(Durability::Uncertain)));
    assert!(world.sharing_on());
}

/// A new token for the same address is other settings: the consent goes
/// with the old ones, and stays gone after a restart.
#[test]
fn a_new_token_for_the_same_hub_turns_sharing_off_for_good() {
    let (world, _fake, hub) = sharing(vec![], &[]);
    assert!(world.save(&hub, "", "tok-other").is_ok());
    assert!(!world.sharing_on());
    assert_eq!(world.consent(), None);
    let _hub = world.restart(hub);
    assert!(!world.sharing_on(), "off after a restart");
}

/// The runtime the history driver runs on in these tests. Its clock is
/// paused and moves only when the test moves it: a pass runs on the Hub's
/// own runtime in real time, so a clock that moved by itself while the
/// driver waited on one would race it.
pub(super) struct Clock(pub(super) tokio::runtime::Runtime);

impl Clock {
    pub(super) fn new() -> Self {
        Self(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap(),
        )
    }

    /// Lets the driver take in what changed, moves the clock by `elapsed`
    /// and lets it run whatever fell due.
    pub(super) fn pass(&self, elapsed: Duration) {
        self.0.block_on(async move {
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(elapsed).await;
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
        });
    }

    /// Runs the driver of `hub` until what it has done meets `done`, and
    /// how far the clock moved meanwhile. The clock moves only when
    /// nothing but the driver's own timer is left to wait for, and then
    /// to that timer: never while a request is out, since the driver runs
    /// no timer then. The deadline is kept in real time, on `world`'s
    /// runtime.
    pub(super) fn driven(
        &self,
        world: &World,
        hub: &Hub,
        done: impl Fn(&Driven) -> bool,
    ) -> Duration {
        self.until(world, hub.sides.shared.dispatch.driven(), done)
    }

    /// Runs the driver until `future` resolves, as [`Self::until`] does:
    /// for a test to act while a request of the driver's is out.
    pub(super) fn within<T>(&self, world: &World, future: impl Future<Output = T>) -> T {
        let (expired, deadline) = oneshot::channel::<()>();
        let watchdog = world.runtime.spawn(async move {
            tokio::time::sleep(super::DEADLINE).await;
            let _ = expired.send(());
        });
        let done = self.0.block_on(async move {
            tokio::select! {
                done = future => done,
                _ = deadline => panic!("the driver did not get there in time"),
            }
        });
        watchdog.abort();
        done
    }

    /// As [`Self::driven`], for the driver `driven` reports.
    pub(super) fn until(
        &self,
        world: &World,
        mut driven: tokio::sync::watch::Receiver<Driven>,
        done: impl Fn(&Driven) -> bool,
    ) -> Duration {
        let (expired, deadline) = oneshot::channel::<()>();
        let watchdog = world.runtime.spawn(async move {
            tokio::time::sleep(super::DEADLINE).await;
            let _ = expired.send(());
        });
        let moved = self.0.block_on(async move {
            let began = tokio::time::Instant::now();
            tokio::select! {
                reached = driven.wait_for(done) => {
                    reached.expect("the driver goes on");
                }
                _ = deadline => panic!("the driver did not get there in time"),
            }
            tokio::time::Instant::now() - began
        });
        watchdog.abort();
        moved
    }
}

/// The driver's wiring: nothing before the host is ready, then after the
/// first wait a check and the pass it lets go, and it ends with the Hub.
/// What it asks for when is the pace's, tested in `pace/tests.rs`.
#[test]
fn the_driver_checks_then_sends_once_ready_and_ends_with_the_hub() {
    let earlier = viewings(2);
    let world = World::new();
    let fake = world.routed(checks(1), vec![accounted(&earlier, "inserted")]);
    world.store(fake.settings());
    world.load_history();
    world.append(&earlier);
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    world.share(&hub, true);

    let clock = Clock::new();
    let (ready, readied) = oneshot::channel();
    let driver = clock
        .0
        .spawn(hub.history_driver(async move { readied.await.unwrap_or(false) }));
    clock.pass(Duration::from_secs(3600));
    assert!(
        fake.requests().is_empty(),
        "nothing before the host is ready"
    );

    ready.send(true).unwrap();
    clock.pass(Duration::from_secs(4));
    assert!(fake.requests().is_empty(), "the first pass waits 5 s");
    clock.pass(Duration::from_secs(1));
    world.block_on(fake.received_with(CHECK, 1));
    // A read may follow the pass before this looks.
    let moved = clock.driven(&world, &hub, |driven| driven.ended >= 2);
    assert_eq!(moved, Duration::ZERO, "the pass at once after the check");
    let requests = fake.requests();
    assert!(requests[0].starts_with(CHECK), "after a check");
    assert!(requests[1].starts_with("POST /v1/history "), "the pass");
    assert_eq!(sent_ids(&sent(&fake)[0]), ids(&earlier));
    world.wait_for_sent();

    drop(hub);
    world.block_on(dropped).unwrap();
    clock
        .0
        .block_on(async { tokio::time::timeout(Duration::from_secs(3600), driver).await })
        .expect("the driver ends with the Hub")
        .unwrap();
}

/// The Hub may stop while a pass's request is on its way: the driver still
/// ends.
#[test]
fn the_driver_ends_with_a_hub_that_stops_during_a_pass() {
    let world = World::new();
    let fake = world.routed(checks(1), vec![Reply::Never]);
    world.store(fake.settings());
    world.load_history();
    world.append(&viewings(1));
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    world.share(&hub, true);
    world.contact(&hub);

    let clock = Clock::new();
    let driver = clock.0.spawn(hub.history_driver(async { true }));
    clock.pass(HISTORY_FIRST_WAIT);
    world.block_on(fake.received_with(HISTORY, 1));
    drop(hub);
    world.block_on(dropped).unwrap();
    clock
        .0
        .block_on(async { tokio::time::timeout(Duration::from_secs(3600), driver).await })
        .expect("the driver ends with the Hub")
        .unwrap();
}

/// No window of the host active: the Hub admits no pass, and the driver
/// asks for nothing until one is, then waits the first wait from there,
/// as for any leave first given.
#[test]
fn the_driver_asks_for_nothing_while_no_host_is_active() {
    let records = viewings(1);
    // The answer is held, so the pass's slot stays taken until the test
    // has looked at it.
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = sharing(
        vec![Reply::Held(accounting(&records, "inserted"), held)],
        &records,
    );
    hub.hosts_active(false);
    let clock = Clock::new();
    let _driver = clock.0.spawn(hub.history_driver(async { true }));
    clock.pass(Duration::from_secs(3600));
    assert_eq!(world.history_permit(), None);
    assert_eq!(fake.requests().len(), 1, "only the first check");

    hub.hosts_active(true);
    clock.pass(HISTORY_FIRST_WAIT - Duration::from_millis(1));
    assert!(hub.sides.shared.model().history.is_none(), "not yet");
    clock.pass(Duration::from_millis(1));
    assert!(hub.sides.shared.model().history.is_some(), "the pass");
    world.block_on(fake.received_with(HISTORY, 1));
    release.send(()).unwrap();
}

#[test]
fn a_host_that_is_never_ready_ends_the_driver() {
    let world = World::new();
    let hub = world.hub();
    let clock = Clock::new();
    clock.0.block_on(hub.history_driver(async { false }));
}

/// A Hub that stopped before the driver first ran publishes nothing more
/// to wake it, so the driver ends without waiting for news.
#[test]
fn a_driver_first_run_after_the_hub_stopped_ends() {
    let world = World::new();
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    let driver = hub.history_driver(std::future::pending());
    drop(hub);
    world.block_on(dropped).unwrap();
    let clock = Clock::new();
    clock
        .0
        .block_on(async { tokio::time::timeout(Duration::from_secs(3600), driver).await })
        .expect("the driver ends");
}
