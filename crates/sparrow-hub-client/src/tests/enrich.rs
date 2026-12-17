//! Enrich requests: what goes out, how answers map back, and how presses,
//! refusals and the worker bear on them.

use std::{sync::Arc, time::Duration};

use serde_json::{Value, json};
use sparrow_core::{EventText, Sport, SportAnswer, SportsFailure, SportsOutcome};
use tokio::sync::oneshot;

use super::{Fake, Op, PanickingLookup, Reply, TOKEN, World, answer, connected, refused, settings};
use crate::{
    Enriched, Hub, HubCheck, HubError, HubPermit, HubSaveError, HubStatus, transport::HubClient,
};

const FAILED: SportsFailure = SportsFailure::UNSTATED;

fn ok(body: &Value) -> Reply {
    Reply::Now(answer("200 OK", &body.to_string()))
}

fn matches() -> Vec<EventText> {
    vec![
        EventText::screen(
            "Alpha FC - Beta FC",
            Some(("Alpha FC", "Beta FC")),
            Some("Orbit Play"),
            "Orbit Play XYZ SE",
        )
        .unwrap(),
        EventText::screen("Grand Prix", None, None, "").unwrap(),
        EventText::screen(
            "Gamma FC - Delta FC",
            Some(("Gamma FC", "Delta FC")),
            None,
            "XYZ SE",
        )
        .unwrap(),
    ]
}

/// The permit in force now.
fn permit(world: &World) -> HubPermit {
    world.state.borrow().permit().expect("the Hub may be asked")
}

/// Asks `hub` about `events` under the permit in force and waits for the
/// answer, read under that permit.
fn enrich(world: &World, hub: &Hub, events: &[EventText]) -> SportsOutcome {
    let permit = permit(world);
    let (sent, asked) = hub.enrich(permit, events).expect("the request goes out");
    assert_eq!(sent, events.len(), "one request holds them all");
    let enriched: Enriched = world.block_on(asked).expect("answered");
    enriched
        .outcome_for(permit)
        .expect("asked under this permit")
}

/// Asks `hub` about `events` under `permit`: the answer, if it went out.
fn asks(
    hub: &Hub,
    permit: HubPermit,
    events: &[EventText],
) -> Option<impl Future<Output = Option<Enriched>> + use<>> {
    hub.enrich(permit, events).map(|(_, answer)| answer)
}

/// How many enrich requests the fake received.
fn asked(fake: &Fake) -> usize {
    fake.requests()
        .iter()
        .filter(|request| request.starts_with("POST "))
        .count()
}

/// The JSON body of the `index`th request the fake received.
fn body(fake: &Fake, index: usize) -> Value {
    let request = &fake.requests()[index];
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(body).unwrap()
}

#[test]
fn an_enrich_request_sends_each_event_by_its_index_and_maps_each_answer_back() {
    let world = World::new();
    let fake = world.fake(vec![ok(&json!({"results": [
        {"key": "2", "state": "pending", "retryAfterSeconds": 7},
        {"key": "0", "state": "ready", "sport": "football", "confidence": 0.93},
        {"key": "1", "state": "ready", "sport": "curling", "confidence": 0.81},
    ]}))]);
    world.store(fake.settings());
    let hub = world.hub();
    let [alpha, prix, gamma] = matches().try_into().unwrap();

    assert_eq!(
        enrich(&world, &hub, &matches()),
        Ok(vec![
            (alpha, SportAnswer::Ready(Sport::Football)),
            (prix, SportAnswer::Ready(Sport::OtherSport)),
            (
                gamma,
                SportAnswer::Pending {
                    retry_after: Duration::from_secs(7)
                }
            ),
        ])
    );

    let head = fake.requests()[0].to_ascii_lowercase();
    assert!(
        head.starts_with("post /v1/events/enrich http/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains(&format!(
        "\r\nauthorization: bearer {}\r\n",
        TOKEN.to_ascii_lowercase()
    )));
    assert!(head.contains("\r\ncontent-type: application/json\r\n"));
    assert!(head.contains("\r\naccept-encoding: identity\r\n"));
    assert_eq!(
        body(&fake, 0),
        json!({"events": [
            {"key": "0", "title": "Alpha FC - Beta FC", "home": "Alpha FC", "away": "Beta FC",
             "label": "Orbit Play", "group": "Orbit Play XYZ SE"},
            {"key": "1", "title": "Grand Prix", "group": ""},
            {"key": "2", "title": "Gamma FC - Delta FC", "home": "Gamma FC", "away": "Delta FC",
             "group": "XYZ SE"},
        ]})
    );
    assert_eq!(
        world.status(),
        HubStatus::Unchecked,
        "an answer is no check"
    );
}

/// A request holds as many of the first Events as it can, and says how
/// many: the rest are the caller's to ask again.
#[test]
fn a_request_says_how_many_of_the_events_it_holds() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(answer("503 Service Unavailable", ""))]);
    world.store(fake.settings());
    let hub = world.hub();
    let events: Vec<EventText> = (0..250)
        .map(|index| EventText::screen(&format!("Cup {index}"), None, None, "").unwrap())
        .collect();
    let (sent, asked) = hub.enrich(permit(&world), &events).unwrap();
    assert_eq!(sent, 200);
    assert!(world.block_on(asked).is_some());
    assert_eq!(body(&fake, 0)["events"].as_array().unwrap().len(), 200);
}

#[test]
fn an_answer_this_version_does_not_understand_settles_nothing() {
    let results = |results: Value| ok(&json!({ "results": results }));
    let replies = [
        // A key missing, a key twice, a key not asked, a key not written
        // as this client writes them.
        results(json!([{"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"}])),
        results(json!([
            {"key": "0", "state": "unknown"}, {"key": "0", "state": "unknown"},
            {"key": "1", "state": "unknown"}, {"key": "2", "state": "unknown"},
        ])),
        results(json!([
            {"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"},
            {"key": "3", "state": "unknown"},
        ])),
        results(json!([
            {"key": "00", "state": "unknown"}, {"key": "1", "state": "unknown"},
            {"key": "2", "state": "unknown"},
        ])),
        // A state or a wait this version does not know.
        results(json!([
            {"key": "0", "state": "later"}, {"key": "1", "state": "unknown"},
            {"key": "2", "state": "unknown"},
        ])),
        // A guess without the confidence the Hub always sends, or outside
        // 0 to 1.
        results(json!([
            {"key": "0", "state": "ready", "sport": "football"},
            {"key": "1", "state": "unknown"}, {"key": "2", "state": "unknown"},
        ])),
        results(json!([
            {"key": "0", "state": "ready", "sport": "football", "confidence": 1.5},
            {"key": "1", "state": "unknown"}, {"key": "2", "state": "unknown"},
        ])),
        results(json!([
            {"key": "0", "state": "ready", "sport": "football", "confidence": "high"},
            {"key": "1", "state": "unknown"}, {"key": "2", "state": "unknown"},
        ])),
        results(json!([
            {"key": "0", "state": "pending", "retryAfterSeconds": -1},
            {"key": "1", "state": "unknown"}, {"key": "2", "state": "unknown"},
        ])),
        Reply::Now(answer("200 OK", "<html>")),
        Reply::Now(answer("413 Payload Too Large", "{}")),
    ];
    let count = replies.len();
    let world = World::new();
    let fake = world.fake(replies.into_iter().collect());
    world.store(fake.settings());
    let hub = world.hub();
    for case in 0..count {
        assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED), "case {case}");
    }
    assert_eq!(fake.requests().len(), count);
    assert_eq!(world.status(), HubStatus::Unchecked);
}

/// An answer is read to 64 KiB and no further: a well-formed answer of
/// 65,536 bytes settles its Events, and the same answer a byte longer
/// settles nothing, whether its length is declared or found by reading.
#[test]
fn an_answer_is_read_to_64_kib_and_no_further() {
    const CAP: usize = 64 * 1024;
    let valid = json!({"results": [
        {"key": "0", "state": "unknown"},
        {"key": "1", "state": "unknown"},
        {"key": "2", "state": "unknown"},
    ]})
    .to_string();
    // JSON allows whitespace after the value.
    let padded = |length: usize| format!("{valid}{}", " ".repeat(length - valid.len()));
    // With no length declared, the body ends when the connection does.
    let undeclared =
        |body: String| format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").into_bytes();
    let world = World::new();
    let fake = world.fake(vec![
        Reply::Now(answer("200 OK", &padded(CAP))),
        Reply::Now(answer("200 OK", &padded(CAP + 1))),
        Reply::Now(undeclared(padded(CAP))),
        Reply::Now(undeclared(padded(CAP + 1))),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let unknown: Vec<_> = (matches().into_iter())
        .map(|text| (text, SportAnswer::Unknown))
        .collect();
    for declared in ["declared", "undeclared"] {
        assert_eq!(
            enrich(&world, &hub, &matches()),
            Ok(unknown.clone()),
            "{declared}"
        );
        assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED), "{declared}");
    }
    assert_eq!(fake.requests().len(), 4);
}

/// A 429 or 503 settles nothing; the wait it states in seconds is kept,
/// to a day. A `Retry-After` written as an HTTP date is not read: the
/// Hub's contract states seconds, a date can come only from something in
/// front of the Hub, and reading one needs the response's `Date` and a wall
/// clock, which the pace does not use. Without a stated wait, Home backs
/// off by doubling, a safe answer to a 503.
#[test]
fn a_busy_hub_settles_nothing_and_states_its_wait_in_seconds() {
    let busy = |status: &str, wait: &str| {
        Reply::Now(
            format!(
                "HTTP/1.1 {status}\r\nRetry-After: {wait}\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
            .into_bytes(),
        )
    };
    let cases = [
        (busy("429 Too Many Requests", "30"), Some(30)),
        (busy("503 Service Unavailable", " 90 "), Some(90)),
        (
            busy("503 Service Unavailable", "200000"),
            Some(24 * 60 * 60),
        ),
        (
            busy("503 Service Unavailable", "Wed, 21 Oct 2026 07:28:00 GMT"),
            None,
        ),
        (Reply::Now(answer("503 Service Unavailable", "")), None),
    ];
    let count = cases.len();
    let (replies, waits): (Vec<_>, Vec<_>) = cases.into_iter().unzip();
    let world = World::new();
    let fake = world.fake(replies);
    world.store(fake.settings());
    let hub = world.hub();
    for (case, wait) in waits.into_iter().enumerate() {
        let wait = wait.map(Duration::from_secs);
        assert_eq!(
            enrich(&world, &hub, &matches()),
            Err(SportsFailure { wait }),
            "case {case}"
        );
    }
    assert_eq!(asked(&fake), count);
    assert_eq!(world.status(), HubStatus::Unchecked);
}

#[test]
fn a_400_rejects_the_events_it_names_and_only_a_well_formed_one_rejects_any() {
    let invalid = |issues: Value| {
        Reply::Now(answer(
            "400 Bad Request",
            &json!({"error": {"code": "invalid_request", "message": "no", "issues": issues}})
                .to_string(),
        ))
    };
    let world = World::new();
    let fake = world.fake(vec![
        invalid(json!([
            {"path": "events.2.title", "message": "too long"},
            {"path": "events.2.home", "message": "too long"},
            {"path": "events.0", "message": "no"},
        ])),
        // An index not asked about, no index, or no issue at all.
        invalid(json!([
            {"path": "events.0.title", "message": "no"},
            {"path": "events.9.title", "message": "not asked"},
        ])),
        invalid(json!([{"path": "events", "message": "too many"}])),
        invalid(json!([])),
        // A path past a field, a field no item has, and more issues than
        // the Hub lists.
        invalid(json!([{"path": "events.0.title.extra", "message": "no"}])),
        invalid(json!([{"path": "events.0.colour", "message": "no"}])),
        invalid(Value::Array(
            (0..21)
                .map(|_| json!({"path": "events.0.title", "message": "no"}))
                .collect(),
        )),
        Reply::Now(answer(
            "400 Bad Request",
            r#"{"error":{"code":"invalid_json","message":"no"}}"#,
        )),
        // The contract's envelope, but without the error's message, or
        // without an issue's.
        Reply::Now(answer(
            "400 Bad Request",
            &json!({"error": {"code": "invalid_request",
                "issues": [{"path": "events.0.title", "message": "no"}]}})
            .to_string(),
        )),
        Reply::Now(answer(
            "400 Bad Request",
            &json!({"error": {"code": "invalid_request", "message": "no",
                "issues": [{"path": "events.0.title"}]}})
            .to_string(),
        )),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let [alpha, _, gamma] = matches().try_into().unwrap();
    assert_eq!(
        enrich(&world, &hub, &matches()),
        Ok(vec![
            (alpha, SportAnswer::Rejected),
            (gamma, SportAnswer::Rejected)
        ])
    );
    for case in 0..9 {
        assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED), "case {case}");
    }
}

/// Every location form the outbound screen refuses, in a group or a title,
/// keeps its Event out of the request while its neighbours go.
#[test]
fn an_event_whose_text_locates_anything_is_never_sent() {
    let world = World::new();
    let fake = world.fake(vec![ok(&json!({"results": [
        {"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"},
    ]}))]);
    world.store(fake.settings());
    let hub = world.hub();
    let located = [
        "Orbit XYZ //[::1]/feed",
        "Alpha FC?access_token=example",
        "Orbit tv.bücher/live",
    ];
    let mut events = vec![EventText::screen("Alpha FC", None, None, "XYZ SE")];
    for location in located {
        events.push(EventText::screen(location, None, None, "XYZ SE"));
        events.push(EventText::screen("Kappa FC", None, None, location));
    }
    events.push(EventText::screen("Beta FC", None, None, "XYZ SE"));
    let events: Vec<EventText> = events.into_iter().flatten().collect();
    assert_eq!(events.len(), 2);
    assert!(enrich(&world, &hub, &events).is_ok());
    let sent = body(&fake, 0).to_string();
    assert!(
        sent.contains("Alpha FC") && sent.contains("Beta FC"),
        "{sent}"
    );
    for location in located {
        assert!(!sent.contains(location), "{sent}");
    }
    assert!(!sent.contains("Kappa"), "{sent}");
}

#[test]
fn a_refused_token_stops_enrichment_until_a_check_succeeds_or_the_settings_change() {
    let world = World::new();
    let fake = world.fake(vec![
        Reply::Now(refused()),
        // A Test that cannot reach the Hub, then one that is let in.
        Reply::Now(answer("502 Bad Gateway", "")),
        Reply::Now(connected()),
        Reply::Now(refused()),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let first = permit(&world);

    assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED));
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.state.borrow().permit(), None);
    assert!(asks(&hub, first, &matches()).is_none(), "asks nothing more");

    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Unexpected));
    assert_eq!(world.state.borrow().permit(), None, "still refused");
    assert!(asks(&hub, first, &matches()).is_none());

    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Connected);
    let second = permit(&world);
    assert_ne!(second, first, "leave given again is a new permit");
    assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED));
    assert!(asks(&hub, second, &matches()).is_none());

    // New settings are asked with again.
    let _ = world.save(&hub, fake.address(), "tok-new").unwrap();
    assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED));
    assert_eq!(asked(&fake), 3);
}

#[test]
fn a_test_refused_then_failed_otherwise_leaves_the_token_refused() {
    let world = World::new();
    let fake = world.fake(vec![
        Reply::Now(refused()),
        Reply::Now(answer("502 Bad Gateway", "")),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let before = permit(&world);
    for _ in 0..2 {
        hub.test();
        world.settle(&hub);
    }
    assert_eq!(world.status(), HubStatus::Failed(HubError::Unexpected));
    assert_eq!(world.state.borrow().permit(), None);
    assert!(asks(&hub, before, &matches()).is_none());
    assert_eq!(asked(&fake), 0);
}

/// A Save of the settings already saved clears a refusal at its successful
/// check; nothing is asked while it runs.
#[test]
fn a_save_of_the_same_settings_clears_a_refusal_at_its_check() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Now(refused()),
        Reply::Held(connected(), held),
        ok(&json!({"results": [
            {"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"},
            {"key": "2", "state": "unknown"},
        ]})),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let refusal = permit(&world);
    assert_eq!(enrich(&world, &hub, &matches()), Err(FAILED));

    let press = hub.begin_save(world.revision()).unwrap();
    let saved = hub.save(press, world.draft(fake.address(), TOKEN));
    world.block_on(fake.received(2));
    assert_eq!(world.state.borrow().permit(), None, "still refused");
    assert!(asks(&hub, refusal, &matches()).is_none());
    release.send(()).unwrap();
    let _ = world.block_on(saved).unwrap().unwrap();
    assert_ne!(permit(&world), refusal);
    assert!(enrich(&world, &hub, &matches()).is_ok());
    assert_eq!(asked(&fake), 2);
}

/// A request asked under one permit cannot go out, or be read, under
/// another.
#[test]
fn a_permit_for_older_settings_sends_nothing_and_reads_nothing() {
    let world = World::new();
    let fake = world.fake(vec![
        ok(&json!({"results": [
            {"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"},
            {"key": "2", "state": "unknown"},
        ]})),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let old = permit(&world);
    let enriched = world
        .block_on(asks(&hub, old, &matches()).unwrap())
        .unwrap();
    let _ = world.save(&hub, fake.address(), "tok-new").unwrap();
    let new = permit(&world);
    assert_ne!(new, old);
    assert!(
        asks(&hub, old, &matches()).is_none(),
        "a wake for old settings"
    );
    assert_eq!(asked(&fake), 1);
    assert!(enriched.outcome_for(new).is_none());
}

#[test]
fn a_save_or_remove_press_ends_an_enrich_request() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Never, Reply::Never]);
    world.store(fake.settings());
    let hub = world.hub();

    let asked = asks(&hub, permit(&world), &matches()).unwrap();
    world.block_on(fake.received(1));
    let _press = hub.begin_save(world.revision()).unwrap();
    assert!(world.block_on(asked).is_none(), "ended by the Save press");

    let asked = asks(&hub, permit(&world), &matches()).unwrap();
    world.block_on(fake.received(2));
    let removed = hub.remove(world.revision());
    assert!(world.block_on(asked).is_none(), "ended by the Remove press");
    let _ = world.block_on(removed).unwrap().unwrap();
    assert_eq!(world.status(), HubStatus::Off);
}

#[test]
fn nothing_is_asked_without_a_saved_hub_while_a_change_waits_or_beside_another_request() {
    let world = World::new();
    let hub = world.hub();
    assert_eq!(world.state.borrow().permit(), None, "no Hub saved");
    drop(hub);

    let fake = world.fake(vec![Reply::Never, Reply::Never]);
    world.store(fake.settings());
    let hub = world.hub();
    let permit = permit(&world);
    assert!(asks(&hub, permit, &[]).is_none(), "nothing to ask");
    let running = asks(&hub, permit, &matches()).unwrap();
    world.block_on(fake.received(1));
    assert!(asks(&hub, permit, &matches()).is_none(), "one at a time");
    drop(running);

    // A Save whose check never answers. The permit stands; the request is
    // turned away.
    let press = hub.begin_save(world.revision()).unwrap();
    let _saving = hub.save(press, world.draft(fake.address(), "tok-new"));
    world.block_on(fake.received(2));
    assert_eq!(world.state.borrow().permit(), Some(permit));
    assert!(asks(&hub, permit, &matches()).is_none(), "a Save waits");

    let mut held = world.hold(Op::Remove);
    let removed = hub.remove(world.revision());
    world.entered(&mut held);
    assert!(asks(&hub, permit, &matches()).is_none(), "a removal waits");
    let _ = held.release.send(());
    let _ = world.block_on(removed).unwrap().unwrap();
    assert_eq!(asked(&fake), 1);
}

/// The worker orders writes and checks; an enrich request goes out beside a
/// check that never answers, and is answered.
#[test]
fn an_enrich_request_does_not_wait_behind_the_worker() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(connected(), held),
        ok(&json!({"results": [
            {"key": "0", "state": "unknown"}, {"key": "1", "state": "unknown"},
            {"key": "2", "state": "rejected"},
        ]})),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.test();
    world.block_on(fake.received(1));
    let [alpha, prix, gamma] = matches().try_into().unwrap();
    assert_eq!(
        enrich(&world, &hub, &matches()),
        Ok(vec![
            (alpha, SportAnswer::Unknown),
            (prix, SportAnswer::Unknown),
            (gamma, SportAnswer::Rejected)
        ])
    );
    assert!(matches!(world.status(), HubStatus::Checking(_)));
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(
        world.state.borrow().saved().unwrap().check(),
        HubCheck::Connected
    );
}

/// An old request's refusal never withdraws leave a later check gave: a
/// Test that refuses ends the request it withdrew the permit of, and its
/// 401, arriving after a Test that succeeds, is not read.
#[test]
fn an_old_requests_refusal_does_not_withdraw_a_newer_permit() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(refused(), held),
        Reply::Now(refused()),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    let first = permit(&world);
    let old = asks(&hub, first, &matches()).unwrap();
    world.block_on(fake.received(1));
    hub.test();
    world.settle(&hub);
    assert_eq!(world.state.borrow().permit(), None);
    assert!(world.block_on(old).is_none(), "its permit was withdrawn");
    hub.test();
    world.settle(&hub);
    let second = permit(&world);
    assert_ne!(second, first);
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Connected);
    assert_eq!(world.state.borrow().permit(), Some(second));
}

/// A request admitted between a Save's press and its draft ends when the
/// Save enters the queue: nothing of it is read, its 401 included.
#[test]
fn a_save_entering_the_queue_ends_a_request_admitted_after_its_press() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![Reply::Held(refused(), held), Reply::Now(connected())]);
    world.store(fake.settings());
    let hub = world.hub();
    let permit = permit(&world);
    let press = hub.begin_save(world.revision()).unwrap();
    let asked = asks(&hub, permit, &matches()).expect("no change is queued yet");
    world.block_on(fake.received(1));
    let mut held_write = world.hold(Op::Save);
    let saved = hub.save(press, world.draft(fake.address(), TOKEN));
    assert!(world.block_on(asked).is_none(), "ended by the Save");
    world.entered(&mut held_write);
    release.send(()).unwrap();
    let _ = held_write.release.send(());
    let _ = world.block_on(saved).unwrap().unwrap();
    assert_eq!(world.status(), HubStatus::Connected);
    assert_eq!(world.state.borrow().permit(), Some(permit), "the same Hub");
}

/// The permit names whose answers they are: a Save that fails, or that
/// saves the settings already saved, leaves it; different settings give a
/// new one.
#[test]
fn only_different_settings_or_a_cleared_refusal_change_the_permit() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(connected()), Reply::Now(connected())]);
    world.store(fake.settings());
    let hub = world.hub();
    let first = permit(&world);
    assert!(matches!(
        world.save(&hub, "not an address", TOKEN),
        Err(HubSaveError::Draft(_))
    ));
    assert_eq!(permit(&world), first, "a Save that failed");
    let _ = world.save(&hub, fake.address(), TOKEN).unwrap();
    assert_eq!(permit(&world), first, "the same settings");
    let _ = world.save(&hub, fake.address(), "tok-new").unwrap();
    assert_ne!(permit(&world), first, "different settings");
}

/// A request whose lookup panics frees the one enrich slot.
#[test]
fn a_request_that_panics_frees_the_enrich_slot() {
    let world = World::new();
    world.store(settings("https://hub.example.invalid"));
    let hub = world.hub_with(HubClient::resolving_with(Arc::new(PanickingLookup)));
    let permit = permit(&world);
    let asked = asks(&hub, permit, &matches()).unwrap();
    assert!(world.block_on(asked).is_none());
    assert!(asks(&hub, permit, &matches()).is_some(), "the slot is free");
}
