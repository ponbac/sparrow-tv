//! Rounds of Follows: what goes out and comes back, what a press, a
//! change of settings, a refusal or the last host going does to one in
//! flight, and when the driver asks for one.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows, HubMark};
use sparrow_installed_catalog::{Durability, FollowsState};
use tokio::sync::oneshot;

use super::{
    Driven, Fake, Op, Reply, TOKEN, World, answer, connected, refused,
    upload::{CHECK, Clock, checks, failing},
};
use crate::{
    FollowsCounts, FollowsLine, FollowsWord, Hub, HubError, HubStatus,
    follows::{FollowsRan, FollowsSides, FollowsSync, RoundEnd},
    pace::Passed,
};

const LIST: &str = "GET /v1/follows ";
const POST: &str = "POST /v1/follows ";
const STAMP: &str = "2026-12-08T10:00:00.000Z";
const SECOND: Duration = Duration::from_secs(1);
const IDLE: Duration = Duration::from_secs(2 * 60 * 60);
/// A round that went through and took everything in.
const SYNCED: RoundEnd = RoundEnd::Synced(FollowsCounts {
    over: 0,
    other: 0,
    unresolved: 0,
    unkept: 0,
    unreadable: 0,
    unrepresentable: 0,
});
const FAILED: RoundEnd = RoundEnd::Failed { wait: None };

fn team(name: &str) -> FollowTarget {
    FollowTarget::Team(FollowText::stored(name).unwrap())
}

fn now() -> DateTime<Utc> {
    "2026-12-08T09:00:00Z".parse().unwrap()
}

/// One item as the Hub lists it.
fn item(value: &str, state: &str, revision: u64) -> Value {
    json!({"kind": "team", "value": value, "state": state, "revision": revision, "updatedAt": STAMP})
}

/// A 200 holding `items` as the Hub's list, or a POST's reply.
fn listed(items: &[Value]) -> Reply {
    Reply::Now(answer("200 OK", &json!({ "follows": items }).to_string()))
}

/// The bodies of the POSTs the fake received.
fn posted(fake: &Fake) -> Vec<Value> {
    (fake.requests().iter())
        .filter(|request| request.starts_with(POST))
        .map(|request| serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap())
        .collect()
}

/// The values one POST carried.
fn values(body: &Value) -> Vec<&str> {
    (body["follows"].as_array().unwrap().iter())
        .map(|item| item["value"].as_str().unwrap())
        .collect()
}

fn count(fake: &Fake, prefix: &str) -> usize {
    (fake.requests().iter())
        .filter(|request| request.starts_with(prefix))
        .count()
}

impl Hub {
    fn follows_sides(&self) -> FollowsSides {
        FollowsSides {
            sides: self.sides.clone(),
            store: self.store.clone(),
        }
    }
}

impl World {
    /// A fake Hub answering checks, lists and POSTs each from its own
    /// replies, in turn.
    fn follows_hub(&self, checks: Vec<Reply>, lists: Vec<Reply>, posts: Vec<Reply>) -> Fake {
        self.block_on(Fake::routed(vec![
            (CHECK, checks),
            (LIST, lists),
            (POST, posts),
        ]))
    }

    /// Writes the Follows file as a device that kept `bytes` would have.
    fn seed_follows(&self, bytes: &[u8]) {
        use std::{fs, os::unix::fs::PermissionsExt};

        let root = self.catalog().private_root().to_owned();
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let file = root.join("follows-v1.json");
        fs::write(&file, bytes).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn load_follows(&self) {
        self.block_on(self.catalog().load_follows()).unwrap();
    }

    fn set_follow(&self, name: &str, want: FollowState) {
        let catalog = self.catalog();
        let set = catalog.set_follow(team(name), want, now());
        assert_eq!(self.block_on(set), Ok(Durability::Durable));
    }

    fn follows(&self) -> Arc<Follows> {
        match self.catalog().published_follows().state {
            FollowsState::Ready(follows) => follows,
            other => panic!("Follows are {other:?}"),
        }
    }

    /// The record of `name`: its state, revision and mark.
    fn record(&self, name: &str) -> (FollowState, u64, Option<HubMark>) {
        let follows = self.follows();
        let record = (follows.records().iter())
            .find(|record| matches!(record.target(), FollowTarget::Team(text) if text.as_str() == name))
            .expect("a record");
        (
            record.state(),
            record.revision().get(),
            record.offer().map(|offer| offer.mark),
        )
    }

    fn follows_sync(&self) -> FollowsSync {
        self.state.borrow().follows_sync().expect("a Hub is saved")
    }

    /// The sentence Sources adds and the word diagnostics give, as Follows
    /// stand with the saved Hub now.
    fn standing(&self) -> (FollowsLine, FollowsWord) {
        let (sync, waiting) = (self.follows_sync(), self.follows().waiting());
        (sync.line(waiting), sync.word(Some(waiting)))
    }

    /// What the Follows driver runs when a round is due under the permit
    /// in force, once what it wrote is written: `None` when it was ended
    /// unanswered.
    fn ask_follows(&self, hub: &Hub) -> Option<FollowsRan> {
        let permit = self.state.borrow().follows_permit().expect("leave to sync");
        let sides = hub.follows_sides();
        let ran = self.block_on(async move { sides.ask(permit).expect("something runs").await });
        self.settle(hub);
        ran
    }

    /// One round as the driver runs it, after the check it asks for first
    /// when none succeeded in this run.
    fn round(&self, hub: &Hub) -> Option<Passed<RoundEnd>> {
        if self.state.borrow().last_contact().is_none() {
            assert!(matches!(
                self.ask_follows(hub),
                Some(FollowsRan::Checked(Ok(_)))
            ));
        }
        match self.ask_follows(hub) {
            Some(FollowsRan::Round(passed)) => Some(passed),
            None => None,
            other => panic!("a round, not {other:?}"),
        }
    }

    fn synced(&self, hub: &Hub) -> RoundEnd {
        self.round(hub).expect("answered").outcome
    }

    /// Starts a round on the world's runtime, for the test to act while it
    /// is out.
    fn round_in_background(&self, hub: &Hub) -> tokio::task::JoinHandle<Option<Passed<RoundEnd>>> {
        let permit = self.state.borrow().follows_permit().expect("leave to sync");
        let sides = hub.follows_sides();
        self.runtime.spawn(async move {
            match sides.ask(permit)?.await? {
                FollowsRan::Round(passed) => Some(passed),
                FollowsRan::Checked(_) => panic!("a round"),
            }
        })
    }
}

/// A saved Hub answering checks, `lists` and `posts`, Follows loaded with
/// `followed` followed, and a check made.
fn syncing(lists: Vec<Reply>, posts: Vec<Reply>, followed: &[&str]) -> (World, Fake, Hub) {
    let world = World::new();
    let fake = world.follows_hub(checks(4), lists, posts);
    world.store(fake.settings());
    world.load_follows();
    for name in followed {
        world.set_follow(name, FollowState::Active);
    }
    let hub = world.hub();
    assert!(matches!(
        world.ask_follows(&hub),
        Some(FollowsRan::Checked(Ok(_)))
    ));
    (world, fake, hub)
}

#[test]
fn a_round_reads_the_list_posts_what_it_lacks_and_holds_what_the_hub_stored() {
    let (world, fake, hub) = syncing(
        vec![listed(&[item("Beta FC", "active", 3)])],
        vec![Reply::Echo],
        &["Alpha FC"],
    );
    assert_eq!(
        world.standing(),
        (FollowsLine::Waiting, FollowsWord::Waiting),
        "before the first round"
    );
    assert_eq!(world.synced(&hub), SYNCED);
    assert_eq!(values(&posted(&fake)[0]), ["Alpha FC"]);
    assert_eq!(
        world.record("Alpha FC"),
        (FollowState::Active, 1, Some(HubMark::Held))
    );
    assert_eq!(
        world.record("Beta FC"),
        (FollowState::Active, 3, Some(HubMark::Held)),
        "pulled"
    );
    assert_eq!(world.standing(), (FollowsLine::Synced, FollowsWord::Ok));
    assert!(world.follows_sync().synced_age().is_some());
    assert_eq!(world.follows().waiting(), 0);
    let requests = fake.requests();
    let get = requests
        .iter()
        .find(|request| request.starts_with(LIST))
        .unwrap();
    assert!(get.contains(TOKEN), "with the token");
}

#[test]
fn a_round_with_nothing_to_send_posts_nothing() {
    let (world, fake, hub) = syncing(vec![listed(&[])], vec![], &[]);
    assert_eq!(world.synced(&hub), SYNCED);
    assert_eq!(count(&fake, POST), 0);
    assert_eq!(world.standing(), (FollowsLine::Synced, FollowsWord::Ok));

    // Synced only while nothing waits to be sent.
    world.set_follow("Alpha FC", FollowState::Active);
    assert_eq!(
        world.standing(),
        (FollowsLine::Waiting, FollowsWord::Waiting)
    );
}

/// An unfollow committed while the POST is out stays pending at its higher
/// revision, and the next round posts it.
#[test]
fn an_edit_while_the_post_is_out_is_kept_and_sent_by_the_next_round() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = syncing(
        vec![listed(&[]), listed(&[item("Alpha FC", "active", 1)])],
        vec![Reply::HeldEcho(held), Reply::Echo],
        &["Alpha FC"],
    );
    let round = world.round_in_background(&hub);
    world.block_on(fake.received_with(POST, 1));
    world.set_follow("Alpha FC", FollowState::Removed);
    release.send(()).unwrap();
    let ended = world.block_on(round).unwrap().unwrap();
    assert_eq!(ended.outcome, SYNCED);
    assert_eq!(
        world.record("Alpha FC"),
        (FollowState::Removed, 2, Some(HubMark::Pending))
    );
    assert_eq!(world.follows().waiting(), 1);

    assert_eq!(world.synced(&hub), SYNCED);
    let second = &posted(&fake)[1]["follows"][0];
    assert_eq!(second["state"], "removed");
    assert_eq!(second["revision"], 2);
    assert_eq!(
        world.record("Alpha FC"),
        (FollowState::Removed, 2, Some(HubMark::Held))
    );
}

/// A merge this device cannot keep safely posts nothing, and the next round
/// prepares again.
#[test]
fn an_uncertain_prepare_posts_nothing_and_the_next_round_prepares_again() {
    let (world, fake, hub) = syncing(
        vec![listed(&[]), listed(&[])],
        vec![Reply::Echo],
        &["Alpha FC"],
    );
    world.uncertain(Op::PrepareFollows);
    assert_eq!(world.synced(&hub), RoundEnd::Storage);
    assert_eq!(count(&fake, POST), 0);
    assert_eq!(
        world.standing(),
        (FollowsLine::Storage, FollowsWord::Failed)
    );

    assert_eq!(world.synced(&hub), SYNCED);
    assert_eq!(count(&fake, LIST), 2);
    assert_eq!(values(&posted(&fake)[0]), ["Alpha FC"]);
    assert_eq!(world.standing(), (FollowsLine::Synced, FollowsWord::Ok));
}

/// A write that fails is a storage failure: a merge, which posts nothing,
/// or what the Hub answered a POST, which posts no more.
#[test]
fn a_write_that_fails_is_a_storage_failure_and_posts_no_more() {
    for (op, posts) in [(Op::PrepareFollows, 0), (Op::AcknowledgeFollows, 1)] {
        let (world, fake, hub) = syncing(vec![listed(&[])], vec![Reply::Echo], &["Alpha FC"]);
        world.fail(op);
        assert_eq!(world.synced(&hub), RoundEnd::Storage, "{op:?}");
        assert_eq!(count(&fake, POST), posts, "{op:?}");
        assert_eq!(
            world.standing(),
            (FollowsLine::Storage, FollowsWord::Failed),
            "{op:?}"
        );
    }
}

/// One identity listed twice is no item this device keeps: not kept when
/// it has no record of it, left unresolved beside one. Either says not
/// all of the list was read.
#[test]
fn a_list_this_device_cannot_keep_says_not_all_was_read() {
    let followed: [(&[&str], usize, usize); 2] = [(&[], 1, 0), (&["Alpha FC"], 0, 1)];
    for (followed, unkept, unresolved) in followed {
        let twice = [1, 2].map(|revision| {
            json!({"kind": "team", "value": "Alpha FC", "state": "active", "revision": revision, "updatedAt": STAMP})
        });
        let (world, _fake, hub) = syncing(vec![listed(&twice)], vec![], followed);
        let RoundEnd::Synced(counts) = world.synced(&hub) else {
            panic!("went through");
        };
        assert_eq!((counts.unkept, counts.unresolved), (unkept, unresolved));
        assert_eq!(world.standing(), (FollowsLine::Unread, FollowsWord::Over));
    }
}

/// What ends a round while its GET or its POST is out: a Save, a Remove, a
/// refused token, or the last host going. Nothing it read is written.
#[derive(Clone, Copy, Debug)]
enum Ending {
    Save,
    Remove,
    Refused,
    HostGone,
}

fn end_during(ending: Ending, during: &'static str) {
    let (release, held) = oneshot::channel();
    let (lists, posts) = if during == LIST {
        let refusal = matches!(ending, Ending::Refused);
        let list = if refusal {
            Reply::Now(refused())
        } else {
            Reply::Held(
                answer(
                    "200 OK",
                    &json!({"follows": [item("Beta FC", "active", 3)]}).to_string(),
                ),
                held,
            )
        };
        (vec![list], vec![])
    } else if matches!(ending, Ending::Refused) {
        (vec![listed(&[])], vec![Reply::Now(refused())])
    } else {
        (vec![listed(&[])], vec![Reply::HeldEcho(held)])
    };
    let (world, fake, hub) = syncing(lists, posts, &["Alpha FC"]);
    let other = world.fake(vec![Reply::Now(connected())]);
    let round = world.round_in_background(&hub);
    world.block_on(fake.received_with(during, 1));
    let before = world.follows();
    match ending {
        Ending::Save => {
            assert!(world.save(&hub, other.address(), TOKEN).is_ok());
        }
        Ending::Remove => world.remove(&hub),
        Ending::Refused => {}
        Ending::HostGone => hub.hosts_active(false),
    }
    let _ = release.send(());
    let ended = world.block_on(round).unwrap();
    world.settle(&hub);
    match ending {
        Ending::Refused => {
            assert_eq!(ended.map(|passed| passed.outcome), Some(RoundEnd::Refused));
            assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
            assert_eq!(
                world.standing(),
                (FollowsLine::Waiting, FollowsWord::Waiting),
                "the Hub's own status tells a refusal"
            );
        }
        _ => assert!(ended.is_none(), "{ending:?}: ended unanswered"),
    }
    let after = world.follows();
    assert_eq!(
        *after, *before,
        "{ending:?} during {during}: nothing written"
    );
    if during == POST {
        assert_eq!(
            world.record("Alpha FC"),
            (FollowState::Active, 1, Some(HubMark::Pending))
        );
    } else {
        assert_eq!(world.record("Alpha FC").2, None, "not even offered");
    }
    if matches!(ending, Ending::Remove) {
        let asked = fake.requests().len();
        // Nothing to ask: no Hub, and the driver would find no leave.
        assert!(world.state.borrow().follows_permit().is_none());
        assert!(world.state.borrow().follows_sync().is_none());
        world.settle(&hub);
        assert_eq!(fake.requests().len(), asked, "no request on the way out");
    }
}

#[test]
fn a_save_remove_refusal_or_last_host_during_the_list_writes_nothing() {
    for ending in [
        Ending::Save,
        Ending::Remove,
        Ending::Refused,
        Ending::HostGone,
    ] {
        end_during(ending, LIST);
    }
}

#[test]
fn a_save_remove_refusal_or_last_host_during_the_post_writes_nothing() {
    for ending in [
        Ending::Save,
        Ending::Remove,
        Ending::Refused,
        Ending::HostGone,
    ] {
        end_during(ending, POST);
    }
}

/// Where a test stops a round: just before it hands a request over, or
/// once it handed it to the Hub's runtime and before it starts there.
#[derive(Clone, Copy, Debug)]
enum Stop {
    Handing,
    Starting,
}

/// Stops a round's GET or its POST at `stop`, ends the round with
/// `ending` there, and lets it go on.
fn end_before_start(ending: Ending, during: &'static str, stop: Stop) {
    let case = format!("{ending:?}, {stop:?} the {during}");
    let (world, fake, hub) = syncing(vec![listed(&[])], vec![Reply::Echo], &["Alpha FC"]);
    let (reached, stopped) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let (started, start) = std::sync::mpsc::channel();
    let (release, released) = oneshot::channel::<()>();
    let shared = Arc::clone(&hub.sides.shared);
    let arm = move || {
        let dispatch = &shared.dispatch;
        let starting = reached.clone();
        // A request that starts says so, and waits there.
        *dispatch.follows_starting.lock().unwrap() = Some(Box::pin(async move {
            let _ = started.send(());
            if matches!(stop, Stop::Starting) {
                let _ = starting.send(());
            }
            let _ = released.await;
        }));
        if matches!(stop, Stop::Handing) {
            *dispatch.follows_handing.lock().unwrap() = Some(Box::new(move || {
                let _ = reached.send(());
                let _ = resumed.recv();
            }));
        }
    };
    if during == LIST {
        arm();
    } else {
        // Once the merge is written, before the POST.
        *world.on_follows_written.lock().unwrap() = Some(Box::new(arm));
    }
    let round = world.round_in_background(&hub);
    stopped
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("{case}: stopped"));
    match ending {
        Ending::Remove => world.remove(&hub),
        Ending::HostGone => hub.hosts_active(false),
        Ending::Save | Ending::Refused => unreachable!(),
    }
    let _ = resume.send(());
    assert_eq!(
        world.block_on(round).unwrap(),
        None,
        "{case}: ended unanswered"
    );
    match stop {
        Stop::Starting => {
            let mut release = release;
            world.block_on(release.closed());
        }
        Stop::Handing => assert!(
            start.recv_timeout(Duration::from_millis(250)).is_err(),
            "{case}: nothing handed over"
        ),
    }
    world.settle(&hub);
    assert_eq!(
        count(&fake, during),
        0,
        "{case}: the old Hub received nothing"
    );
    let posted = &hub.sides.shared.dispatch.follows_posted;
    let handed = matches!(stop, Stop::Starting) && during == POST;
    assert_eq!(
        posted.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(handed),
        "{case}"
    );
}

/// A Remove that completes, or the last host that goes, before a round's
/// request starts ends it: the old Hub receives nothing, whether it came
/// just before the request was handed over or once it was, on its way.
#[test]
fn a_remove_or_last_host_before_a_request_starts_sends_nothing() {
    for ending in [Ending::Remove, Ending::HostGone] {
        for during in [LIST, POST] {
            for stop in [Stop::Handing, Stop::Starting] {
                end_before_start(ending, during, stop);
            }
        }
    }
}

/// A write the round asked for that waits for the store while a Save
/// lands is withdrawn under the store's lock: neither the merge nor the
/// Hub's reply is written.
#[test]
fn a_save_while_a_write_waits_withdraws_it() {
    for (op, mark) in [
        (Op::PrepareFollows, None),
        (Op::AcknowledgeFollows, Some(HubMark::Pending)),
    ] {
        let (world, _fake, hub) = syncing(
            vec![listed(&[item("Beta FC", "active", 3)])],
            vec![Reply::Echo],
            &["Alpha FC"],
        );
        let mut write = world.hold(op);
        let round = world.round_in_background(&hub);
        world.entered(&mut write);
        let other = world.fake(vec![Reply::Now(connected())]);
        assert!(world.save(&hub, other.address(), TOKEN).is_ok());
        let written = *world.follows_written.borrow();
        write.release.send(()).unwrap();
        assert!(world.block_on(round).unwrap().is_none(), "{op:?}");
        let mut finished = world.follows_written.subscribe();
        world
            .block_on(finished.wait_for(|finished| *finished > written))
            .unwrap();
        assert_eq!(world.record("Alpha FC").2, mark, "{op:?}");
        let pulled = (world.follows().records().iter())
            .any(|record| matches!(record.target(), FollowTarget::Team(text) if text.as_str() == "Beta FC"));
        assert_eq!(
            pulled,
            mark.is_some(),
            "{op:?}: pulled only by a merge written before"
        );
    }
}

/// A round whose slot ends between its awaits, as a write returns, makes
/// no further request: it looks again before each one.
#[test]
fn a_round_ended_as_its_merge_is_written_posts_nothing() {
    let (world, fake, hub) = syncing(vec![listed(&[])], vec![Reply::Echo], &["Alpha FC"]);
    let sides = hub.sides.clone();
    *world.on_follows_written.lock().unwrap() = Some(Box::new(move || sides.hosts_active(false)));
    let round = world.round_in_background(&hub);
    assert!(world.block_on(round).unwrap().is_none());
    world.settle(&hub);
    let posted = &hub.sides.shared.dispatch.follows_posted;
    assert_eq!(
        posted.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "none set going"
    );
    assert_eq!(count(&fake, POST), 0);
    assert_eq!(
        world.record("Alpha FC").2,
        Some(HubMark::Pending),
        "the merge, begun before, was written"
    );
}

/// Clear watch history is about Watch History: a round goes on through it.
#[test]
fn a_clear_of_watch_history_does_not_end_a_round() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub) = syncing(
        vec![listed(&[])],
        vec![Reply::HeldEcho(held)],
        &["Alpha FC"],
    );
    world
        .block_on(world.catalog().load_watch_history())
        .unwrap();
    let round = world.round_in_background(&hub);
    world.block_on(fake.received_with(POST, 1));
    let clearing = hub.clearing();
    assert!(world.state.borrow().follows_permit().is_some());
    release.send(()).unwrap();
    let ended = world.block_on(round).unwrap().unwrap();
    drop(clearing);
    assert_eq!(ended.outcome, SYNCED);
    assert_eq!(world.record("Alpha FC").2, Some(HubMark::Held));
}

/// A Hub whose database was recreated lists nothing: what it held is
/// posted again.
#[test]
fn a_recreated_hub_gets_the_held_follows_again() {
    let (world, fake, hub) = syncing(
        vec![listed(&[]), listed(&[])],
        vec![Reply::Echo, Reply::Echo],
        &["Alpha FC", "Beta FC"],
    );
    assert_eq!(world.synced(&hub), SYNCED);
    assert_eq!(world.follows().waiting(), 0);
    assert_eq!(world.synced(&hub), SYNCED);
    let bodies = posted(&fake);
    let mut again = values(&bodies[1]);
    again.sort_unstable();
    assert_eq!(again, ["Alpha FC", "Beta FC"]);
    assert_eq!(world.follows().waiting(), 0);
}

/// A body of `chunks` chunks of `bytes` spaces each, sent with no length.
fn chunked(chunks: usize, bytes: usize) -> Reply {
    let mut reply =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    for _ in 0..chunks {
        reply.extend_from_slice(format!("{bytes:x}\r\n{}\r\n", " ".repeat(bytes)).as_bytes());
    }
    reply.extend_from_slice(b"0\r\n\r\n");
    Reply::Now(reply)
}

/// A list longer than the device reads is told apart from a broken one:
/// the first is "over" and no failure, whether its length says so or its
/// body grows past the cap, the second a failure. What the last list said
/// of the cap holds until another is read whole, however that round ends.
#[test]
fn a_list_over_the_cap_is_over_until_a_list_is_read_whole() {
    let long = format!(r#"{{"follows":[],"pad":"{}"}}"#, " ".repeat(1024 * 1024));
    let broken =
        b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n{\"follows\":["
            .to_vec();
    let (world, fake, hub) = syncing(
        vec![
            Reply::Now(answer("200 OK", &long)),
            chunked(3, 400 * 1024),
            Reply::Now(broken),
            listed(&[]),
            listed(&[]),
        ],
        vec![failing("500 Internal Server Error", "{}"), Reply::Echo],
        &["Alpha FC"],
    );
    for length in ["stated", "streamed"] {
        assert_eq!(world.synced(&hub), RoundEnd::Over, "{length}");
        assert_eq!(count(&fake, POST), 0);
        assert_eq!(world.standing(), (FollowsLine::Over, FollowsWord::Over));
    }

    assert_eq!(world.synced(&hub), FAILED);
    assert_eq!(
        world.standing(),
        (FollowsLine::Over, FollowsWord::Over),
        "still the last list read"
    );

    // Read whole: no longer over, though its POST then failed.
    assert_eq!(world.synced(&hub), FAILED);
    assert_eq!(count(&fake, POST), 1);
    assert_eq!(world.standing(), (FollowsLine::Failed, FollowsWord::Failed));

    assert_eq!(world.synced(&hub), SYNCED);
    assert_eq!(world.standing(), (FollowsLine::Synced, FollowsWord::Ok));
}

/// A list holding more active Follows than this device keeps went
/// through, and says the Hub holds more.
#[test]
fn a_list_holding_more_than_the_bound_is_over() {
    let items: Vec<Value> = (0..=Follows::MAX)
        .map(|n| item(&format!("Club {n:03}"), "active", 1))
        .collect();
    let (world, _fake, hub) = syncing(vec![listed(&items)], vec![], &[]);
    let RoundEnd::Synced(counts) = world.synced(&hub) else {
        panic!("went through");
    };
    assert_eq!(counts.over, 1);
    assert_eq!(world.follows_sync().counts(), counts);
    assert_eq!(world.standing(), (FollowsLine::Over, FollowsWord::Over));
}

/// After a round that read items it could not keep, a failure to keep
/// Follows here comes first on screen, where the owner must act on it, and
/// diagnostics still say first that the Hub holds more than was read.
#[test]
fn a_storage_failure_after_an_unread_list_is_told_first_on_screen() {
    let unreadable = json!({"kind": "team"});
    let (world, _fake, hub) = syncing(vec![listed(&[unreadable]), listed(&[])], vec![], &[]);
    let RoundEnd::Synced(counts) = world.synced(&hub) else {
        panic!("went through");
    };
    assert_eq!(counts.unreadable, 1);
    assert_eq!(world.standing(), (FollowsLine::Unread, FollowsWord::Over));
    world.fail(Op::PrepareFollows);
    assert_eq!(world.synced(&hub), RoundEnd::Storage);
    assert_eq!(world.standing(), (FollowsLine::Storage, FollowsWord::Over));
}

/// A Hub answering two POSTs, and the bound's worth of records, each at
/// the value limit, which take two.
fn two_posts() -> (World, Fake) {
    let world = World::new();
    let fake = world.follows_hub(checks(1), vec![listed(&[])], vec![Reply::Echo, Reply::Echo]);
    world.store(fake.settings());
    // Seeded as a file, as 500 presses would leave it: each value 300
    // bytes, its quotes written as two on the wire.
    let records: Vec<Value> = (0..Follows::MAX)
        .map(|n| {
            json!({
                "kind": "team",
                "value": format!("{n:03}{}", "\"".repeat(297)),
                "state": "active",
                "revision": 1,
                "updatedAt": STAMP,
                "hub": "never",
            })
        })
        .collect();
    let file = json!({"version": 1, "follows": records}).to_string();
    world.seed_follows(file.as_bytes());
    world.load_follows();
    assert_eq!(world.follows().waiting(), Follows::MAX);
    (world, fake)
}

/// The bound's worth of records, each at the value limit, takes two POSTs,
/// each under the byte limit, and every one ends held.
#[test]
fn five_hundred_long_records_take_two_posts_and_all_end_held() {
    let (world, fake) = two_posts();
    let hub = world.hub();
    assert_eq!(world.synced(&hub), SYNCED);

    let bodies: Vec<usize> = (fake.requests().iter())
        .filter(|request| request.starts_with(POST))
        .map(|request| request.split_once("\r\n\r\n").unwrap().1.len())
        .collect();
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies.iter().all(|&bytes| bytes <= 220 * 1024),
        "{bodies:?}"
    );
    let items: usize = posted(&fake).iter().map(|body| values(body).len()).sum();
    assert_eq!(items, Follows::MAX);
    assert_eq!(world.follows().waiting(), 0, "every one held");
}

/// A write of what the Hub answered the first of two POSTs that fails
/// ends the round there: the second is not sent.
#[test]
fn a_failed_write_after_the_first_post_sends_no_more() {
    let (world, fake) = two_posts();
    let hub = world.hub();
    world.fail(Op::AcknowledgeFollows);
    assert_eq!(world.synced(&hub), RoundEnd::Storage);
    assert_eq!(count(&fake, POST), 1);
}

/// A POST the Hub refuses, one too large, and replies that do not answer
/// what was sent each fail the round, and hold nothing.
#[test]
fn a_refused_or_mismatched_reply_fails_the_round_and_holds_nothing() {
    let invalid = r#"{"error":{"code":"invalid_request","message":"no","issues":[]}}"#;
    for (reply, why) in [
        (failing("400 Bad Request", invalid), "a 400"),
        (failing("413 Payload Too Large", "{}"), "a 413"),
        (listed(&[]), "a reply of the wrong length"),
        (
            listed(&[item("Beta FC", "active", 1)]),
            "a reply for another Follow",
        ),
        (
            listed(&[item("Alpha FC", "active", 0)]),
            "a reply weaker than what was sent",
        ),
    ] {
        let (world, _fake, hub) = syncing(vec![listed(&[])], vec![reply], &["Alpha FC"]);
        assert_eq!(world.synced(&hub), FAILED, "{why}");
        assert_eq!(world.record("Alpha FC").2, Some(HubMark::Pending), "{why}");
        assert_eq!(
            world.standing(),
            (FollowsLine::Failed, FollowsWord::Failed),
            "{why}"
        );
    }
}

#[test]
fn a_stated_wait_is_reported_whole() {
    let busy = Reply::Now(
        b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 7200\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec(),
    );
    let (world, _fake, hub) = syncing(vec![busy], vec![], &[]);
    assert_eq!(
        world.synced(&hub),
        RoundEnd::Failed {
            wait: Some(Duration::from_secs(7200))
        }
    );
}

/// A row the Hub answers a POST with that this build cannot keep is
/// counted, and its record left as it is.
#[test]
fn a_reply_this_build_cannot_keep_is_counted() {
    let legacy = json!({"kind": "team", "value": "Alpha FC", "state": "active", "revision": 1, "updatedAt": "2026-12-08T10:00:00Z"});
    let (world, _fake, hub) = syncing(vec![listed(&[])], vec![listed(&[legacy])], &["Alpha FC"]);
    let RoundEnd::Synced(counts) = world.synced(&hub) else {
        panic!("went through");
    };
    assert_eq!(counts.unrepresentable, 1);
    assert_eq!(world.follows_sync().counts(), counts);
    assert_eq!(world.record("Alpha FC").2, Some(HubMark::Pending));
}

/// The counts of what the list held that this device does not keep.
#[test]
fn what_the_list_held_and_was_not_kept_is_counted() {
    let sport = json!({"kind": "sport", "value": "football", "state": "active", "revision": 1, "updatedAt": STAMP});
    let unreadable = json!({"kind": "team"});
    let (world, _fake, hub) = syncing(vec![listed(&[sport, unreadable])], vec![], &[]);
    let RoundEnd::Synced(counts) = world.synced(&hub) else {
        panic!("went through");
    };
    assert_eq!((counts.other, counts.unreadable), (1, 1));
    assert_eq!(world.follows_sync().counts(), counts);
    assert_eq!(world.standing(), (FollowsLine::Unread, FollowsWord::Over));
}

/// A new permit starts what is shown over, and nothing of the last one's
/// rounds leaks into the next one's; no Hub shows nothing.
#[test]
fn a_new_permit_starts_the_status_over_and_no_hub_has_none() {
    let world = World::new();
    let hub = world.hub();
    assert_eq!(world.state.borrow().follows_sync(), None, "no Hub");
    drop(hub);
    let long = format!(r#"{{"follows":[],"pad":"{}"}}"#, " ".repeat(1024 * 1024));
    let unreadable = json!({"kind": "team"});
    let (world, _fake, hub) = syncing(
        vec![listed(&[unreadable]), Reply::Now(answer("200 OK", &long))],
        vec![],
        &[],
    );
    assert!(matches!(world.synced(&hub), RoundEnd::Synced(_)));
    assert_eq!(world.synced(&hub), RoundEnd::Over);
    let sync = world.follows_sync();
    assert!(sync.synced_age().is_some());
    assert_eq!(sync.counts().unreadable, 1);
    assert_eq!(world.standing(), (FollowsLine::Unread, FollowsWord::Over));

    let other = world.follows_hub(
        checks(1),
        vec![failing("500 Internal Server Error", "{}")],
        vec![],
    );
    assert!(world.save(&hub, other.address(), TOKEN).is_ok());
    assert_eq!(world.follows_sync(), FollowsSync::default());
    assert_eq!(world.synced(&hub), FAILED);
    let sync = world.follows_sync();
    assert_eq!(sync.synced_age(), None);
    assert_eq!(sync.counts(), FollowsCounts::default());
    assert_eq!(
        world.standing(),
        (FollowsLine::Failed, FollowsWord::Failed),
        "neither over nor unread"
    );
}

// The driver, on a paused clock.

/// Runs the Follows driver until what it has done meets `done`, and how
/// far the clock moved meanwhile.
fn rounds(clock: &Clock, world: &World, hub: &Hub, done: impl Fn(&Driven) -> bool) -> Duration {
    clock.until(world, hub.sides.shared.dispatch.follows_driven(), done)
}

/// How many checks and rounds the driver has asked for. It counts as it
/// asks, so unlike the fake's log it cannot lag a request on its way.
fn asked(hub: &Hub) -> usize {
    hub.sides.shared.dispatch.follows_driven().borrow().asked
}

/// A saved Hub, unchecked, Follows loaded with `followed`, and its driver
/// on a paused clock, readied.
fn driven(lists: Vec<Reply>, posts: Vec<Reply>, followed: &[&str]) -> (World, Fake, Hub, Clock) {
    let world = World::new();
    let fake = world.follows_hub(checks(4), lists, posts);
    world.store(fake.settings());
    world.load_follows();
    for name in followed {
        world.set_follow(name, FollowState::Active);
    }
    let hub = world.hub();
    let clock = Clock::new();
    clock.0.spawn(hub.follows_driver(async { true }));
    (world, fake, hub, clock)
}

/// The driver's first round: none before the host is ready, then a check,
/// since none succeeded, and the round, five seconds after ready.
#[test]
fn the_driver_checks_then_syncs_five_seconds_after_ready() {
    let world = World::new();
    let fake = world.follows_hub(checks(1), vec![listed(&[])], vec![Reply::Echo]);
    world.store(fake.settings());
    world.load_follows();
    world.set_follow("Alpha FC", FollowState::Active);
    let hub = world.hub();
    let clock = Clock::new();
    let (ready, readied) = oneshot::channel();
    clock
        .0
        .spawn(hub.follows_driver(async move { readied.await.unwrap_or(false) }));
    clock.pass(Duration::from_secs(3600));
    assert_eq!(asked(&hub), 0, "nothing before the host is ready");
    ready.send(true).unwrap();
    clock.pass(SECOND);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    assert_eq!(moved, 4 * SECOND, "the first round 5 s after ready");
    let requests = fake.requests();
    assert!(requests[0].starts_with(CHECK), "a check first");
    assert!(requests[1].starts_with(LIST));
    assert!(requests[2].starts_with(POST));
}

/// No round, and no check for one, while no host is active, or while
/// Follows are being read or are off.
#[test]
fn the_driver_asks_nothing_without_a_host_or_while_follows_are_not_ready() {
    let world = World::new();
    let fake = world.follows_hub(checks(1), vec![listed(&[])], vec![]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.hosts_active(false);
    let clock = Clock::new();
    clock.0.spawn(hub.follows_driver(async { true }));
    clock.pass(Duration::from_secs(3600));
    assert_eq!(asked(&hub), 0, "no host, Follows loading");
    hub.hosts_active(true);
    clock.pass(Duration::from_secs(3600));
    assert_eq!(asked(&hub), 0, "Follows loading");
    world.load_follows();
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    assert_eq!(moved, Duration::ZERO, "due long since");
    assert_eq!(count(&fake, LIST), 1);

    let off = World::new();
    let fake = off.follows_hub(checks(1), vec![listed(&[])], vec![]);
    off.store(fake.settings());
    off.seed_follows(b"not JSON");
    assert!(off.block_on(off.catalog().load_follows()).is_err());
    assert!(matches!(
        off.catalog().published_follows().state,
        FollowsState::Off
    ));
    let hub = off.hub();
    let clock = Clock::new();
    clock.0.spawn(hub.follows_driver(async { true }));
    clock.pass(Duration::from_secs(4 * 3600));
    assert_eq!(asked(&hub), 0, "Follows off");
    assert!(fake.requests().is_empty());
}

/// After a round the next is two hours later. A burst of presses makes
/// one round half a minute after the last; the round's own writes make
/// none.
#[test]
fn presses_make_one_round_thirty_seconds_after_the_last_and_rounds_make_none() {
    let (world, fake, hub, clock) = driven(
        vec![listed(&[]), listed(&[]), listed(&[])],
        vec![Reply::Echo, Reply::Echo],
        &[],
    );
    clock.pass(5 * SECOND);
    rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    assert_eq!(count(&fake, LIST), 1);

    for name in ["Alpha FC", "Beta FC", "Gamma FC"] {
        world.set_follow(name, FollowState::Active);
        clock.pass(10 * SECOND);
    }
    assert_eq!(asked(&hub), 2, "nothing while the presses go on");
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
    assert_eq!(moved, 20 * SECOND, "30 s after the last press");
    assert_eq!(count(&fake, POST), 1, "one round for the burst");
    assert_eq!(values(&posted(&fake)[0]).len(), 3);

    // The round's writes published Follows: none made a round due.
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 4);
    assert_eq!(moved, IDLE);
    assert_eq!(count(&fake, LIST), 3);
}

/// A press made before the round's `prepare`, while its GET is out, goes
/// in that round; one made after it, while its POST is out, goes in the
/// next, half a minute after the press.
#[test]
fn a_press_before_the_prepare_goes_in_the_round_and_one_after_in_the_next() {
    let (release_list, held_list) = oneshot::channel();
    let (release_post, held_post) = oneshot::channel();
    let (world, fake, hub, clock) = driven(
        vec![
            Reply::Held(answer("200 OK", r#"{"follows":[]}"#), held_list),
            listed(&[item("Alpha FC", "active", 1)]),
        ],
        vec![Reply::HeldEcho(held_post), Reply::Echo],
        &[],
    );
    clock.pass(5 * SECOND);
    clock.within(&world, fake.arrived_with(LIST, 1));
    world.set_follow("Alpha FC", FollowState::Active);
    release_list.send(()).unwrap();
    clock.within(&world, fake.arrived_with(POST, 1));
    world.set_follow("Beta FC", FollowState::Active);
    release_post.send(()).unwrap();
    rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    assert_eq!(values(&posted(&fake)[0]), ["Alpha FC"]);
    assert_eq!(world.record("Beta FC").2, None, "not in that round");
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
    assert_eq!(moved, 30 * SECOND);
    assert_eq!(values(&posted(&fake)[1]), ["Beta FC"]);
}

/// A Test that succeeds while a round's GET is out brings one more round
/// at once, as it would with none out: the owner pressed it to fetch what
/// changed elsewhere. Then the idle interval.
#[test]
fn a_test_while_a_round_runs_brings_one_more_round_at_once() {
    let (release, held) = oneshot::channel();
    let (world, fake, hub, clock) = driven(
        vec![
            Reply::Held(answer("200 OK", r#"{"follows":[]}"#), held),
            listed(&[]),
            listed(&[]),
        ],
        vec![],
        &[],
    );
    clock.pass(5 * SECOND);
    clock.within(&world, fake.arrived_with(LIST, 1));
    hub.test();
    world.settle(&hub);
    release.send(()).unwrap();
    rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
    assert_eq!(moved, Duration::ZERO, "one more round");
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 4);
    assert_eq!(moved, IDLE, "then the idle interval");
    assert_eq!(count(&fake, LIST), 3);
}

/// What a failure asks the driver to wait does not depend on where it
/// came: a Hub that is not configured is left an hour, and a wait the Hub
/// states is taken whole, whether its check or its list said so.
#[test]
fn a_failure_waits_as_long_whether_the_check_or_the_list_said_so() {
    let misconfigured = || {
        failing(
            "500 Internal Server Error",
            r#"{"error":{"code":"misconfigured"}}"#,
        )
    };
    let busy = || {
        Reply::Now(
            b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 7200\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
        )
    };
    let hour = Duration::from_secs(60 * 60);
    for (failure, wait) in [(misconfigured(), hour), (busy(), 2 * hour)] {
        let world = World::new();
        let fake = world.follows_hub(
            vec![failure, Reply::Now(connected())],
            vec![
                if wait == hour {
                    misconfigured()
                } else {
                    busy()
                },
                listed(&[]),
            ],
            vec![],
        );
        world.store(fake.settings());
        world.load_follows();
        let hub = world.hub();
        let clock = Clock::new();
        clock.0.spawn(hub.follows_driver(async { true }));
        clock.pass(5 * SECOND);
        rounds(&clock, &world, &hub, |driven| driven.ended >= 1);
        let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
        assert_eq!(moved, wait, "after the check");
        let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
        assert_eq!(moved, Duration::ZERO, "a round once it succeeded");
        let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 4);
        assert_eq!(moved, wait, "after the list");
        assert_eq!(count(&fake, LIST), 2);
    }
}

/// A check a driver asked for is not made once no host is active, even if
/// it was queued while one was: the driver hears nothing, as when its check
/// does not run. A Test the owner presses still runs.
#[test]
fn a_drivers_check_is_not_made_once_no_host_is_active() {
    let world = World::new();
    let fake = world.follows_hub(checks(1), vec![], vec![]);
    world.store(fake.settings());
    world.load_follows();
    let hub = world.hub();
    let mut write = world.hold(Op::SaveSync);
    let sharing = hub.share_history(world.revision(), true).expect("a Hub");
    world.entered(&mut write);
    let permit = world
        .state
        .borrow()
        .follows_permit()
        .expect("leave to sync");
    let asked = hub.follows_sides().ask(permit).expect("a check queued");
    hub.hosts_active(false);
    write.release.send(()).unwrap();
    let _ = world.block_on(sharing);
    assert_eq!(world.block_on(asked), None, "heard nothing");
    world.settle(&hub);
    assert_eq!(count(&fake, CHECK), 0, "no check without a host");

    hub.test();
    world.settle(&hub);
    assert_eq!(count(&fake, CHECK), 1, "Test still runs");
}

/// A check is done in the step that takes who waits on it to hear its
/// answer: a driver that asks after the check answered, while the worker
/// has yet to move on, hears that answer, never nothing.
#[test]
fn a_driver_asking_as_a_check_answers_hears_that_answer() {
    let world = World::new();
    let fake = world.follows_hub(checks(2), vec![], vec![]);
    world.store(fake.settings());
    let hub = world.hub();
    let joined = Arc::new(std::sync::Mutex::new(None));
    let shared = Arc::clone(&hub.sides.shared);
    let asking = Arc::clone(&joined);
    *hub.sides.shared.dispatch.check_answered.lock().unwrap() = Some(Box::new(move || {
        *asking.lock().unwrap() = Some(shared.model().await_check());
    }));
    hub.test();
    world.settle(&hub);
    let answer = (joined.lock().unwrap().take())
        .flatten()
        .expect("a driver asked as the check answered");
    assert!(
        matches!(world.block_on(answer), Ok(Ok(_))),
        "heard the answer"
    );
    assert_eq!(count(&fake, CHECK), 1, "joined, or asked for none");
}

/// Test pressed while only a check a driver asked for is queued makes it
/// the owner's: it runs though the last window of the host closed before
/// the worker took it.
#[test]
fn a_test_pressed_over_a_drivers_queued_check_runs_without_a_host() {
    let world = World::new();
    let fake = world.follows_hub(checks(1), vec![], vec![]);
    world.store(fake.settings());
    world.load_follows();
    let worker = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let hub = world.start_on(worker.handle(), crate::HubClient::new().unwrap());
    super::drive(&worker, hub.settled());
    hub.hosts_active(true);
    let permit = world
        .state
        .borrow()
        .follows_permit()
        .expect("leave to sync");
    let asked = hub.follows_sides().ask(permit).expect("a check queued");
    hub.test();
    hub.hosts_active(false);
    let heard = super::drive(&worker, asked);
    super::drive(&worker, hub.settled());
    assert_eq!(count(&fake, CHECK), 1, "the owner's Test ran");
    assert!(
        matches!(heard, Some(FollowsRan::Checked(Ok(_)))),
        "{heard:?}"
    );
}

/// Test on the same permit runs a round at once; a Save of other settings
/// waits the first wait.
#[test]
fn a_test_runs_a_round_at_once_and_a_save_waits_five_seconds() {
    let (world, fake, hub, clock) = driven(vec![listed(&[]), listed(&[])], vec![], &[]);
    clock.pass(5 * SECOND);
    rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    hub.test();
    world.settle(&hub);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
    assert_eq!(moved, Duration::ZERO);
    assert_eq!(count(&fake, LIST), 2);

    let other = world.follows_hub(checks(1), vec![listed(&[])], vec![]);
    assert!(world.save(&hub, other.address(), TOKEN).is_ok());
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 4);
    assert_eq!(moved, 5 * SECOND);
    assert_eq!(count(&other, LIST), 1);
}

/// A failing round backs off 30 s, then 60 s; a list over the cap waits
/// the idle interval instead, and a press brings the next no sooner, each
/// would read as long a list for nothing, but Test does.
#[test]
fn failures_back_off_and_a_list_over_the_cap_waits_the_idle_interval() {
    let long = || {
        let long = format!(r#"{{"follows":[],"pad":"{}"}}"#, " ".repeat(1024 * 1024));
        Reply::Now(answer("200 OK", &long))
    };
    let (world, fake, hub, clock) = driven(
        vec![
            failing("400 Bad Request", "{}"),
            failing("400 Bad Request", "{}"),
            long(),
            long(),
            listed(&[]),
        ],
        vec![Reply::Echo],
        &[],
    );
    clock.pass(5 * SECOND);
    rounds(&clock, &world, &hub, |driven| driven.ended >= 2);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 3);
    assert_eq!(moved, 30 * SECOND);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 4);
    assert_eq!(moved, 60 * SECOND);
    assert_eq!(world.standing(), (FollowsLine::Over, FollowsWord::Over));
    world.set_follow("Alpha FC", FollowState::Active);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 5);
    assert_eq!(moved, IDLE, "a press brings it no sooner");
    assert_eq!(count(&fake, LIST), 4);

    hub.test();
    world.settle(&hub);
    let moved = rounds(&clock, &world, &hub, |driven| driven.ended >= 6);
    assert_eq!(moved, Duration::ZERO, "Test does");
    assert_eq!(values(&posted(&fake)[0]), ["Alpha FC"]);
}

#[test]
fn the_driver_ends_with_the_hub() {
    let world = World::new();
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    let clock = Clock::new();
    let driver = clock.0.spawn(hub.follows_driver(async { true }));
    clock.pass(SECOND);
    drop(hub);
    // The driver holds no store: the worker's end lets it go.
    world.block_on(dropped).unwrap();
    clock
        .0
        .block_on(async { tokio::time::timeout(Duration::from_secs(3600), driver).await })
        .expect("the driver ends with the Hub")
        .unwrap();
}

#[test]
fn with_no_hub_saved_a_press_changes_nothing() {
    let world = World::new();
    world.load_follows();
    let hub = world.hub();
    let clock = Clock::new();
    clock.0.spawn(hub.follows_driver(async { true }));
    world.set_follow("Alpha FC", FollowState::Active);
    clock.pass(Duration::from_secs(4 * 3600));
    assert_eq!(asked(&hub), 0);
    assert_eq!(world.state.borrow().follows_sync(), None);
    assert_eq!(
        world.record("Alpha FC"),
        (FollowState::Active, 1, None),
        "kept on this device as before"
    );
}
