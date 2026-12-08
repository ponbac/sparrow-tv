use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::ReceivedViewing;

const ID: &str = "0b9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";
const OWN: &str = "1c9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";
const OTHER: &str = "2c9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().to_utc()
}

/// A record another Sparrow sent, with every field, as a page holds it.
fn record() -> Value {
    json!({
        "id": ID,
        "deviceId": OTHER,
        "startedAt": "2026-12-06T18:00:00.250Z",
        "endedAt": "2026-12-06T19:30:00.000Z",
        "watchedSeconds": 5_399,
        "channelName": "Orbit Play 1",
        "group": "XYZ SE",
        "subject": {
            "title": "Alpha FC - Beta FC",
            "home": "Alpha FC",
            "away": "Beta FC",
            "label": "Coral Sound",
            "startsAt": "2026-12-06T18:00:00.000Z",
        },
    })
}

/// `record()` with `change` made to it.
fn with(change: impl FnOnce(&mut Value)) -> Value {
    let mut record = record();
    change(&mut record);
    record
}

fn received(record: &Value) -> Option<ReceivedViewing> {
    ReceivedViewing::from_page(&record.to_string(), OWN)
}

#[test]
fn a_record_from_another_sparrow_is_kept_whole_and_reads_back_as_kept() {
    let viewing = received(&record()).unwrap();
    assert_eq!(viewing.id(), ID);
    assert_eq!(viewing.started_at(), at("2026-12-06T18:00:00.250Z"));
    assert_eq!(viewing.ended_at(), at("2026-12-06T19:30:00Z"));
    assert_eq!(viewing.watched_seconds(), 5_399);
    assert_eq!(viewing.channel_name().as_str(), "Orbit Play 1");
    assert_eq!(viewing.group().as_str(), "XYZ SE");
    let subject = viewing.subject().unwrap();
    assert_eq!(subject.title().as_str(), "Alpha FC - Beta FC");
    let (home, away) = subject.sides().unwrap();
    assert_eq!((home.as_str(), away.as_str()), ("Alpha FC", "Beta FC"));
    assert_eq!(subject.label().unwrap().as_str(), "Coral Sound");
    assert_eq!(subject.starts_at(), Some(at("2026-12-06T18:00:00Z")));

    // What is kept holds no device id, and reads back as it was.
    let kept = serde_json::to_value(&viewing).unwrap();
    let mut expected = record();
    expected.as_object_mut().unwrap().remove("deviceId");
    assert_eq!(kept, expected);
    assert_eq!(ReceivedViewing::from_kept(&kept.to_string()), Some(viewing));
}

/// What only a sender other than Sparrow sends, and the Hub takes.
#[test]
fn the_forms_another_sender_may_send_are_kept() {
    let lone = received(&with(|record| {
        record["subject"].as_object_mut().unwrap().remove("away");
    }))
    .unwrap();
    assert!(lone.subject().unwrap().sides().is_none(), "a lone side");

    let no_start = received(&with(|record| {
        record["subject"]
            .as_object_mut()
            .unwrap()
            .remove("startsAt");
    }))
    .unwrap();
    assert_eq!(no_start.subject().unwrap().starts_at(), None);

    let bare = received(&with(|record| {
        record["subject"] = json!({"title": "Grand Prix"});
    }))
    .unwrap();
    let subject = bare.subject().unwrap();
    assert!(subject.sides().is_none() && subject.label().is_none());

    assert!(
        received(&with(
            |record| record["subject"]["sport"] = json!("football")
        ))
        .is_some(),
        "a Sport is passed over"
    );
    assert!(
        received(&with(|record| record["subject"]["sport"] = json!("curling"))).is_some(),
        "one this version does not know too"
    );
    assert!(
        received(&with(|record| record["rating"] = json!(5))).is_some(),
        "a field a later Hub adds"
    );
    assert!(
        received(&with(|record| record["subject"]["venue"] = json!("x"))).is_some(),
        "in the subject too"
    );
    assert!(
        received(&with(|record| {
            record.as_object_mut().unwrap().remove("subject");
        }))
        .is_some_and(|viewing| viewing.subject().is_none()),
        "a linear Channel"
    );

    // A UUID of another version, and one sent in capitals.
    let v1 = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
    assert_eq!(
        received(&with(|record| record["id"] = json!(v1)))
            .unwrap()
            .id(),
        v1
    );
    assert_eq!(
        received(&with(|record| record["id"] = json!(ID.to_uppercase())))
            .unwrap()
            .id(),
        ID
    );
    for device in ["phone-1", "Box.2:a_b", &"x".repeat(64)] {
        assert!(
            received(&with(|record| record["deviceId"] = json!(device))).is_some(),
            "{device}"
        );
    }
    assert_eq!(
        received(&with(|record| record["group"] = json!("")))
            .map(|viewing| viewing.group().as_str().to_owned()),
        Some(String::new()),
        "no Channel Group"
    );

    // One second in a span under a second: the Hub rounds the span up.
    let short = received(&with(|record| {
        record["startedAt"] = json!("2026-12-06T18:00:00.000Z");
        record["endedAt"] = json!("2026-12-06T18:00:00.400Z");
        record["watchedSeconds"] = json!(1);
    }))
    .unwrap();
    assert_eq!(short.watched_seconds(), 1);

    // Beyond what a `u32` holds, in a span long enough: taken at that.
    let long = received(&with(|record| {
        record["startedAt"] = json!("0001-01-01T00:00:00Z");
        record["endedAt"] = json!("9999-12-31T23:59:59.999999999Z");
        record["watchedSeconds"] = json!(5_000_000_000_u64);
    }))
    .unwrap();
    assert_eq!(long.watched_seconds(), u32::MAX);
    assert_eq!(
        long.ended_at(),
        at("9999-12-31T23:59:59.999Z"),
        "milliseconds kept"
    );
    let kept = serde_json::to_value(&long).unwrap();
    assert_eq!(ReceivedViewing::from_kept(&kept.to_string()), Some(long));

    assert_eq!(
        received(&with(|record| record["watchedSeconds"] = json!(60.0)))
            .unwrap()
            .watched_seconds(),
        60
    );
    for (stamp, read) in [
        ("2026-12-06T18:00:00Z", "2026-12-06T18:00:00Z"),
        ("2026-12-06T18:00:00.5Z", "2026-12-06T18:00:00.500Z"),
        ("2026-12-06T18:00:00.12Z", "2026-12-06T18:00:00.120Z"),
        ("2026-12-06T18:00:00.123456789Z", "2026-12-06T18:00:00.123Z"),
        ("2028-02-29T18:00:00Z", "2028-02-29T18:00:00Z"),
    ] {
        let viewing = received(&with(|record| record["subject"]["startsAt"] = json!(stamp)));
        let starts_at = viewing.and_then(|viewing| viewing.subject()?.starts_at());
        assert_eq!(starts_at, Some(at(read)), "{stamp}");
    }
}

#[test]
fn this_devices_own_records_and_device_ids_outside_the_hubs_alphabet_are_refused() {
    assert!(received(&with(|record| record["deviceId"] = json!(OWN))).is_none());
    for device in [
        json!(""),
        json!("x".repeat(65)),
        json!("phone 1"),
        json!("phöne"),
        json!(7),
    ] {
        assert!(
            received(&with(|record| record["deviceId"] = device.clone())).is_none(),
            "{device}"
        );
    }
    assert!(
        received(&with(|record| {
            record.as_object_mut().unwrap().remove("deviceId");
        }))
        .is_none(),
        "a page's record names its device"
    );
}

/// The Hub should never return these. Each is refused as received, never
/// repaired into something it was not sent as.
#[test]
fn a_text_beyond_the_hubs_limits_or_that_the_screen_would_change_is_refused() {
    let texts: [(&str, &str); 6] = [
        ("/channelName", "channel name"),
        ("/group", "group"),
        ("/subject/title", "title"),
        ("/subject/home", "home"),
        ("/subject/away", "away"),
        ("/subject/label", "label"),
    ];
    let limits = [300, 150, 300, 150, 150, 150];
    for ((pointer, field), limit) in texts.into_iter().zip(limits) {
        let set = |text: &str| with(|record| *record.pointer_mut(pointer).unwrap() = json!(text));
        assert!(
            received(&set(&"a".repeat(limit))).is_some(),
            "{field} at its limit"
        );
        for text in [
            "a".repeat(limit + 1),
            // Two bytes each: over the limit in bytes, not in characters.
            "é".repeat(limit / 2 + 1),
            " Alpha FC".to_owned(),
            "Alpha FC ".to_owned(),
            "Alpha FC\u{feff}".to_owned(),
            "Alpha\u{0007}FC".to_owned(),
            "Alpha\nFC".to_owned(),
            "orbit://play".to_owned(),
            // The screen's own refusals and changes.
            "tv.example:8080".to_owned(),
            "10.0.0.1".to_owned(),
            "Alpha\u{200b}FC".to_owned(),
            "Ａｌｐｈａ FC".to_owned(),
            "Alpha\tFC".to_owned(),
        ] {
            assert!(received(&set(&text)).is_none(), "{field}: {text:?}");
        }
        assert!(received(&set("Alpha  FC")).is_some(), "{field}: kept as is");
        let empty = received(&set(""));
        assert_eq!(empty.is_some(), field == "group", "{field} empty");
        assert!(
            received(&with(
                |record| *record.pointer_mut(pointer).unwrap() = json!(7)
            ))
            .is_none(),
            "{field} not a string"
        );
    }
}

#[test]
fn a_record_the_hubs_schema_refuses_is_refused() {
    let refused = [
        with(|record| record["id"] = json!("not-a-uuid")),
        with(|record| record["id"] = json!(format!("{{{ID}}}"))),
        with(|record| record["id"] = json!(ID.replace('-', ""))),
        with(|record| record["watchedSeconds"] = json!(-1)),
        with(|record| record["watchedSeconds"] = json!(1.5)),
        with(|record| record["watchedSeconds"] = json!("60")),
        with(|record| record["watchedSeconds"] = json!(9_007_199_254_740_992_u64)),
        with(|record| record["watchedSeconds"] = json!(1e300)),
        // More than the span holds, rounded up.
        with(|record| record["watchedSeconds"] = json!(5_401)),
        with(|record| {
            record["startedAt"] = json!("2026-12-06T18:00:00.000Z");
            record["endedAt"] = json!("2026-12-06T18:00:01.000Z");
            record["watchedSeconds"] = json!(2);
        }),
        with(|record| record["endedAt"] = json!("2026-12-06T17:59:59.999Z")),
        with(|record| {
            record.as_object_mut().unwrap().remove("group");
        }),
        with(|record| record["subject"] = json!({"home": "Alpha FC"})),
        with(|record| record["subject"] = json!("Alpha FC")),
        json!([1, 2]),
        json!("record"),
    ];
    for record in refused {
        assert!(received(&record).is_none(), "{record}");
    }
    for stamp in [
        "2026-02-30T18:00:00Z",
        "2026-12-06T24:00:00Z",
        "2026-12-06T18:60:00Z",
        "2026-12-31T23:59:60Z",
        "2026-13-06T18:00:00Z",
        "2026-12-06T18:00:00+00:00",
        "2026-12-06T18:00:00",
        "2026-12-06T18:00:00z",
        "2026-12-06 18:00:00Z",
        "2026-12-06T18:00:00.Z",
        "2026-12-06T18:00:00.1234567890Z",
        "+2026-12-06T18:00:00Z",
        "2026-12-6T18:00:00Z",
        "２026-12-06T18:00:00Z",
    ] {
        for field in ["/startedAt", "/subject/startsAt"] {
            let record = with(|record| *record.pointer_mut(field).unwrap() = json!(stamp));
            assert!(received(&record).is_none(), "{field}: {stamp}");
        }
    }
}

#[test]
fn a_received_viewing_prints_neither_its_id_nor_its_text() {
    let viewing = received(&record()).unwrap();
    let shown = format!("{viewing:?} {:?}", viewing.subject());
    for private in [ID, OTHER, "Orbit", "XYZ", "Alpha", "Beta", "Coral"] {
        assert!(!shown.contains(private), "{shown}");
    }
    assert!(shown.contains("ReceivedViewing"), "{shown}");
}
