use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use chrono::{DateTime, Duration, Utc};
use tempfile::TempDir;

use super::*;

fn instant(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value).unwrap().to_utc()
}

fn channel(name: &str) -> WatchedChannel {
    WatchedChannel::new(name, "Fjordline", None).unwrap()
}

fn record(name: &str, watched_seconds: u32) -> WatchRecord {
    let started_at = instant("2026-12-05T19:40:00.123Z");
    WatchRecord::new(
        WatchRecordId::random(),
        started_at,
        started_at + Duration::seconds(i64::from(watched_seconds) + 5),
        watched_seconds,
        channel(name),
    )
}

fn loaded(root: &Path) -> WatchHistoryStore {
    let store = WatchHistoryStore::new();
    store.load(root).unwrap();
    store
}

/// Writes a file as the store would find it: private, in the private root.
fn seed(root: &Path, name: &str, contents: &[u8]) {
    let path = root.join(name);
    fs::write(&path, contents).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn checkpoint_bytes(viewing: &WatchRecord) -> Vec<u8> {
    serde_json::to_vec(&OpenFile {
        version: VERSION,
        viewing: RecordJson::from(viewing),
    })
    .unwrap()
}

fn names(store: &WatchHistoryStore) -> Vec<String> {
    store
        .snapshot()
        .records()
        .iter()
        .map(|record| record.channel().name().to_owned())
        .collect()
}

fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn history_json(root: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(root.join(HISTORY_FILE)).unwrap()).unwrap()
}

#[test]
fn closed_records_survive_a_reload_in_private_files() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let subject = SubjectText {
        title: "Quarry Rovers ‧ Fernhill",
        sides: Some(("Quarry Rovers", "Fernhill")),
        label: Some("Tidecast SE"),
        starts_at: instant("2026-12-05T15:05:00Z"),
    };
    let first = WatchRecord::new(
        WatchRecordId::random(),
        instant("2026-12-05T15:00:00.250Z"),
        instant("2026-12-05T16:00:00.750Z"),
        3_000,
        WatchedChannel::new(
            "16:05 Quarry Rovers ‧ Fernhill",
            "Tidecast XYZ SE",
            Some(subject),
        )
        .unwrap(),
    );
    store.checkpoint(root.path(), &first).unwrap();
    assert_eq!(entries(root.path()), [OPEN_FILE]);
    store.close(root.path(), first.clone()).unwrap();
    store.close(root.path(), record("Fjord News", 90)).unwrap();

    assert_eq!(
        entries(root.path()),
        [HISTORY_FILE],
        "no checkpoint or pending file remains"
    );
    let mode = fs::metadata(root.path().join(HISTORY_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    let reloaded = loaded(root.path());
    assert_eq!(reloaded.snapshot().records()[0], first);
    assert_eq!(
        names(&reloaded),
        ["16:05 Quarry Rovers ‧ Fernhill", "Fjord News"]
    );
    assert!(!format!("{:?}", reloaded.snapshot().records()).contains("Quarry"));
}

#[test]
fn instants_end_in_z_with_milliseconds_and_absent_fields_are_omitted() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let subject = SubjectText {
        title: "Världscupen snöskoter",
        sides: None,
        label: None,
        starts_at: instant("2026-12-05T16:30:00Z"),
    };
    let viewing = WatchRecord::new(
        WatchRecordId::random(),
        instant("2026-12-05T16:29:59.999999Z"),
        instant("2026-12-05T17:00:00Z"),
        1_200,
        WatchedChannel::new("Snow Arena", "", Some(subject)).unwrap(),
    );
    store.close(root.path(), viewing).unwrap();

    let stored = &history_json(root.path())["records"][0];
    assert_eq!(stored["startedAt"], "2026-12-05T16:29:59.999Z");
    assert_eq!(stored["endedAt"], "2026-12-05T17:00:00.000Z");
    assert_eq!(stored["subject"]["startsAt"], "2026-12-05T16:30:00.000Z");
    assert_eq!(stored["group"], "");
    let subject = stored["subject"].as_object().unwrap();
    let mut keys: Vec<&str> = subject.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["startsAt", "title"]);
    let mut keys: Vec<&str> = stored
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "channelName",
            "endedAt",
            "group",
            "id",
            "startedAt",
            "subject",
            "watchedSeconds"
        ]
    );
    let id = stored["id"].as_str().unwrap();
    assert_eq!(id, id.to_lowercase());
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
}

#[test]
fn a_close_interrupted_before_the_checkpoint_was_removed_settles_once() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let viewing = record("Fjord Sport", 600);
    store.checkpoint(root.path(), &viewing).unwrap();
    let checkpoint = fs::read(root.path().join(OPEN_FILE)).unwrap();
    store.close(root.path(), viewing.clone()).unwrap();
    // The final record is written but the checkpoint is still present.
    seed(root.path(), OPEN_FILE, &checkpoint);

    for _ in 0..2 {
        let reloaded = loaded(root.path());
        assert_eq!(
            reloaded.snapshot().records(),
            std::slice::from_ref(&viewing)
        );
        assert_eq!(entries(root.path()), [HISTORY_FILE]);
    }
}

#[test]
fn a_leftover_checkpoint_becomes_a_record_as_it_is() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let viewing = record("Fjord Sport", 61);
    store.checkpoint(root.path(), &viewing).unwrap();

    let reloaded = loaded(root.path());
    assert_eq!(
        reloaded.snapshot().records(),
        std::slice::from_ref(&viewing)
    );
    assert_eq!(entries(root.path()), [HISTORY_FILE]);
}

#[test]
fn a_version_1_checkpoint_this_build_could_not_have_written_is_removed() {
    let mut invalid = checkpoint_bytes(&record("Fjord Sport", 90));
    // A name with trailing whitespace was never projected.
    let at = invalid
        .windows(13)
        .position(|w| w == b"\"Fjord Sport\"")
        .unwrap();
    invalid.splice(at + 12..at + 12, *b" ");
    for checkpoint in [
        br#"{"version":1,"viewing":{"id":"not-a-uuid"}}"#.to_vec(),
        invalid,
    ] {
        let root = TempDir::new().unwrap();
        seed(root.path(), OPEN_FILE, &checkpoint);
        let store = loaded(root.path());
        assert!(store.snapshot().records().is_empty());
        assert_eq!(entries(root.path()), Vec::<String>::new());
    }
}

#[test]
fn a_newer_version_is_left_untouched_and_turns_recording_off() {
    let root = TempDir::new().unwrap();
    let newer = br#"{"version":2,"records":[],"device":"invented"}"#;
    seed(root.path(), HISTORY_FILE, newer);
    // A leftover checkpoint is not promoted either.
    let checkpoint = checkpoint_bytes(&record("Fjord Sport", 90));
    seed(root.path(), OPEN_FILE, &checkpoint);

    let store = WatchHistoryStore::new();
    assert_eq!(store.load(root.path()), Err(WatchHistoryError::Unreadable));
    assert_eq!(
        store.close(root.path(), record("Fjord Sport", 90)),
        Err(WatchHistoryError::Unreadable)
    );
    assert_eq!(fs::read(root.path().join(HISTORY_FILE)).unwrap(), newer);
    assert_eq!(fs::read(root.path().join(OPEN_FILE)).unwrap(), checkpoint);
    assert_eq!(entries(root.path()), [HISTORY_FILE, OPEN_FILE]);
}

#[test]
fn files_whose_version_cannot_be_established_are_left_untouched() {
    let oversize = format!(
        r#"{{"version":1,"records":[],"padding":"{}"}}"#,
        "x".repeat(MAX_HISTORY_BYTES)
    );
    for name in [HISTORY_FILE, OPEN_FILE] {
        for contents in [
            oversize.as_str(),
            "not json",
            r#"{"records":[]}"#,
            r#"{"version":"1"}"#,
            // An array is not read positionally as a version.
            "[1]",
            "[1,[]]",
        ] {
            let root = TempDir::new().unwrap();
            seed(root.path(), name, contents.as_bytes());
            let store = WatchHistoryStore::new();
            assert_eq!(store.load(root.path()), Err(WatchHistoryError::Unreadable));
            assert_eq!(
                store.close(root.path(), record("Fjord Sport", 90)),
                Err(WatchHistoryError::Unreadable)
            );
            assert_eq!(
                fs::read(root.path().join(name)).unwrap(),
                contents.as_bytes()
            );
            assert_eq!(entries(root.path()), [name]);
        }
    }
}

#[test]
fn an_unsafe_layout_turns_recording_off() {
    let root = TempDir::new().unwrap();
    let path = root.path().join(HISTORY_FILE);
    fs::write(&path, br#"{"version":1,"records":[]}"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        WatchHistoryStore::new().load(root.path()),
        Err(WatchHistoryError::UnsafeLayout)
    );
}

#[test]
fn a_broken_version_1_file_is_replaced_by_the_next_close() {
    let root = TempDir::new().unwrap();
    seed(
        root.path(),
        HISTORY_FILE,
        br#"{"version":1,"records":[{"id":"not-a-uuid"}]}"#,
    );
    let store = loaded(root.path());
    assert!(store.snapshot().records().is_empty());
    store.close(root.path(), record("Fjord Sport", 90)).unwrap();
    assert_eq!(names(&loaded(root.path())), ["Fjord Sport"]);
}

#[test]
fn a_record_this_build_could_not_have_written_drops_only_itself() {
    let kept = [record("Fjord Sport", 90), record("Fjord News", 120)];
    let mut file = serde_json::to_value(HistoryFile {
        version: VERSION,
        records: kept.iter().map(RecordJson::from).collect(),
    })
    .unwrap();
    let mut offenders = Vec::new();
    for edit in [
        // More playing time than the span.
        ("watchedSeconds", serde_json::json!(4_000_000)),
        // Text that was never projected.
        ("channelName", serde_json::json!("Fjord Kids ")),
        ("group", serde_json::json!("a://b")),
        (
            "id",
            serde_json::json!("6F1C1A7E-3B2D-4C5E-9F8A-0B1C2D3E4F50"),
        ),
    ] {
        let mut offender =
            serde_json::to_value(RecordJson::from(&record("Fjord Kids", 60))).unwrap();
        offender[edit.0] = edit.1;
        offenders.push(offender);
    }
    let records = file["records"].as_array_mut().unwrap();
    for (index, offender) in offenders.into_iter().enumerate() {
        records.insert(index, offender);
    }
    let root = TempDir::new().unwrap();
    seed(
        root.path(),
        HISTORY_FILE,
        &serde_json::to_vec(&file).unwrap(),
    );

    let store = loaded(root.path());
    assert_eq!(store.snapshot().records(), kept);
    store.close(root.path(), record("Fjord Kids", 60)).unwrap();
    assert_eq!(
        names(&loaded(root.path())),
        ["Fjord Sport", "Fjord News", "Fjord Kids"]
    );
}

#[test]
fn retention_keeps_the_newest_in_append_order_not_by_time() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let late = instant("2030-01-01T00:00:00Z");
    let mut seeded: Vec<WatchRecord> = (0..MAX_WATCH_RECORDS)
        .map(|index| record(&format!("Channel {index}"), 60))
        .collect();
    // The oldest by append order started latest.
    seeded[0] = WatchRecord::new(
        WatchRecordId::random(),
        late,
        late + Duration::minutes(5),
        60,
        channel("Channel 0"),
    );
    store.publish(seeded);

    let early = instant("2020-01-01T00:00:00Z");
    store
        .close(
            root.path(),
            WatchRecord::new(
                WatchRecordId::random(),
                early,
                early + Duration::minutes(5),
                60,
                channel("Newest"),
            ),
        )
        .unwrap();

    let kept = names(&loaded(root.path()));
    assert_eq!(kept.len(), MAX_WATCH_RECORDS);
    assert_eq!(kept.first().unwrap(), "Channel 1");
    assert_eq!(kept.last().unwrap(), "Newest");
}

/// Asked of the live history, before any reload: loading would drop a
/// repeat by itself and hide a close that recorded one.
#[test]
fn closing_a_viewing_again_records_it_once() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let first = record("Fjord News", 90);
    store.close(root.path(), first.clone()).unwrap();
    store.close(root.path(), record("Snow Arena", 60)).unwrap();
    store.close(root.path(), first).unwrap();

    assert_eq!(names(&store), ["Fjord News", "Snow Arena"]);
}

/// A repeated id, which recording never writes, is kept at its first
/// occurrence, and before the limit: here the limit alone would drop the
/// first record and keep its copy at the end.
#[test]
fn a_repeated_id_keeps_only_its_first_record_before_the_limit() {
    let records: Vec<WatchRecord> = (0..MAX_WATCH_RECORDS)
        .map(|index| record(&format!("Channel {index}"), 60))
        .collect();
    let mut file = serde_json::to_value(HistoryFile {
        version: VERSION,
        records: records.iter().map(RecordJson::from).collect(),
    })
    .unwrap();
    let held = file["records"].as_array_mut().unwrap();
    let mut copy = held[0].clone();
    copy["channelName"] = serde_json::json!("A copy");
    held.push(copy);
    let root = TempDir::new().unwrap();
    seed(
        root.path(),
        HISTORY_FILE,
        &serde_json::to_vec(&file).unwrap(),
    );

    let store = loaded(root.path());
    assert_eq!(store.snapshot().records(), records);
}

/// A checkpoint whose viewing was closed is settled even when the limit
/// drops that record at this load: it is not appended again as the newest,
/// which would name a record the history holds by an id from its past.
#[test]
fn a_checkpoint_of_a_record_the_limit_drops_is_only_removed() {
    let records: Vec<WatchRecord> = (0..=MAX_WATCH_RECORDS)
        .map(|index| record(&format!("Channel {index}"), 60))
        .collect();
    let file = serde_json::to_vec(&HistoryFile {
        version: VERSION,
        records: records.iter().map(RecordJson::from).collect(),
    })
    .unwrap();
    let root = TempDir::new().unwrap();
    seed(root.path(), HISTORY_FILE, &file);
    seed(root.path(), OPEN_FILE, &checkpoint_bytes(&records[0]));

    let store = loaded(root.path());
    assert_eq!(store.snapshot().records(), &records[1..]);
    assert_eq!(entries(root.path()), [HISTORY_FILE]);
}

#[test]
fn the_read_cap_holds_five_thousand_worst_case_records() {
    // `"` is the widest character after projection: one byte, two encoded.
    let long = "\"".repeat(LONG_TEXT_BYTES + 10);
    let short = "\\".repeat(SHORT_TEXT_BYTES + 10);
    let subject = SubjectText {
        title: &long,
        sides: Some((&short, &short)),
        label: Some(&short),
        starts_at: instant("9999-12-31T23:59:59.999Z"),
    };
    let channel = WatchedChannel::new(&long, &short, Some(subject)).unwrap();
    let started_at = instant("2026-12-05T19:40:00Z");
    let worst = WatchRecord::new(
        WatchRecordId::random(),
        started_at,
        started_at + Duration::seconds(i64::from(u32::MAX)),
        u32::MAX,
        channel,
    );
    let one = serde_json::to_vec(&RecordJson::from(&worst)).unwrap();
    assert_eq!(one.len() + 1, MAX_ENCODED_RECORD_BYTES);

    let records = vec![worst; MAX_WATCH_RECORDS];
    let all = serde_json::to_vec(&HistoryFile {
        version: VERSION,
        records: records.iter().map(RecordJson::from).collect(),
    })
    .unwrap();
    assert!(all.len() <= MAX_WATCH_RECORDS * MAX_ENCODED_RECORD_BYTES + ENVELOPE_BYTES);
    assert!(all.len() < MAX_HISTORY_BYTES);
}

#[test]
fn text_with_a_location_makes_no_record_or_no_subject() {
    assert_eq!(
        WatchedChannel::new("Fjord https://x.invalid/a", "Fjordline", None),
        None
    );
    assert_eq!(
        WatchedChannel::new("Fjord Sport", "rtmp://x.invalid", None),
        None
    );
    let subject = |label| SubjectText {
        title: "Quarry Rovers ‧ Fernhill",
        sides: Some(("Quarry Rovers", "Fernhill")),
        label: Some(label),
        starts_at: instant("2026-12-05T15:05:00Z"),
    };
    let without = WatchedChannel::new("Fjord Sport", "Fjordline", Some(subject("x://y"))).unwrap();
    assert_eq!(without.subject(), None);
    // A control character cannot hide a location.
    let hidden = WatchedChannel::new("Fjord Sport", "Fjordline", Some(subject(":\u{7}//")));
    assert_eq!(hidden.unwrap().subject(), None);
    let with =
        WatchedChannel::new("Fjord Sport", "Fjordline", Some(subject("Tidecast SE"))).unwrap();
    assert_eq!(with.subject().unwrap().label(), Some("Tidecast SE"));
}

#[test]
fn text_is_cleaned_trimmed_and_cut_on_a_character_boundary() {
    let channel = WatchedChannel::new("  Fjord\u{0}\tSport\n ", "\u{1b}Fjordline ", None).unwrap();
    assert_eq!(channel.name(), "FjordSport");
    assert_eq!(channel.group(), "Fjordline");

    // Two-byte and three-byte characters are never split.
    let group = "ö".repeat(80);
    let channel = WatchedChannel::new(&"å".repeat(200), &group, None).unwrap();
    assert_eq!(channel.name(), "å".repeat(150));
    assert_eq!(channel.group(), "ö".repeat(75));
    assert_eq!(
        WatchedChannel::new(&format!("a{}", "€".repeat(100)), "", None)
            .unwrap()
            .name()
            .len(),
        1 + 3 * 99
    );

    assert_eq!(
        WatchedChannel::new(" \u{7f} ", "Fjordline", None),
        None,
        "an empty name makes no record"
    );
}

#[test]
fn text_cut_before_whitespace_reloads_unchanged() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let older = record("Fjord News", 90);
    store.close(root.path(), older.clone()).unwrap();

    // ASCII and Unicode whitespace straddling the cut of a 300-byte and a
    // 150-byte field.
    let ascii_long = format!("{} tail", "n".repeat(LONG_TEXT_BYTES - 1));
    let unicode_long = format!("{}\u{3000}tail", "n".repeat(LONG_TEXT_BYTES - 3));
    let ascii_short = format!("{} tail", "g".repeat(SHORT_TEXT_BYTES - 1));
    let unicode_short = format!("{}\u{2003}tail", "g".repeat(SHORT_TEXT_BYTES - 3));
    let cut = [
        WatchedChannel::new(&ascii_long, &unicode_short, None).unwrap(),
        WatchedChannel::new(&unicode_long, &ascii_short, None).unwrap(),
    ];
    for channel in &cut {
        assert!(!channel.name().ends_with(char::is_whitespace));
        assert!(!channel.group().ends_with(char::is_whitespace));
        assert!(channel.is_projected());
    }
    let started_at = instant("2026-12-05T20:00:00Z");
    let records: Vec<WatchRecord> = cut
        .into_iter()
        .map(|channel| {
            WatchRecord::new(
                WatchRecordId::random(),
                started_at,
                started_at + Duration::minutes(5),
                300,
                channel,
            )
        })
        .collect();
    store.checkpoint(root.path(), &records[0]).unwrap();
    store.close(root.path(), records[0].clone()).unwrap();
    store.checkpoint(root.path(), &records[1]).unwrap();

    // The second is promoted from its checkpoint at reload.
    let reloaded = loaded(root.path());
    let expected: Vec<WatchRecord> = std::iter::once(older).chain(records).collect();
    assert_eq!(reloaded.snapshot().records(), expected);
    assert_eq!(loaded(root.path()).snapshot().records(), expected);
}

#[test]
fn a_byte_order_mark_at_either_edge_is_trimmed_and_reloads_unchanged() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let older = record("Fjord News", 90);
    store.close(root.path(), older.clone()).unwrap();

    let leading = WatchedChannel::new("\u{feff}Arena", "\u{feff}Fjordline", None).unwrap();
    assert_eq!((leading.name(), leading.group()), ("Arena", "Fjordline"));
    // The cut exposes a byte order mark at the end of a 300-byte and a
    // 150-byte field.
    let cut = WatchedChannel::new(
        &format!("{}\u{feff}tail", "n".repeat(LONG_TEXT_BYTES - 3)),
        &format!("{}\u{feff}tail", "g".repeat(SHORT_TEXT_BYTES - 3)),
        None,
    )
    .unwrap();
    assert_eq!(cut.name(), "n".repeat(LONG_TEXT_BYTES - 3));
    assert_eq!(cut.group(), "g".repeat(SHORT_TEXT_BYTES - 3));

    let started_at = instant("2026-12-05T20:00:00Z");
    let records: Vec<WatchRecord> = [leading, cut]
        .into_iter()
        .map(|channel| {
            WatchRecord::new(
                WatchRecordId::random(),
                started_at,
                started_at + Duration::minutes(5),
                300,
                channel,
            )
        })
        .collect();
    store.close(root.path(), records[0].clone()).unwrap();
    store.checkpoint(root.path(), &records[1]).unwrap();

    let expected: Vec<WatchRecord> = std::iter::once(older).chain(records).collect();
    assert_eq!(loaded(root.path()).snapshot().records(), expected);
    assert_eq!(loaded(root.path()).snapshot().records(), expected);
}

/// A history of `kept`, with one more record changed by `edit` in front.
fn history_with_offender(
    kept: &[WatchRecord],
    edit: impl FnOnce(&mut serde_json::Value),
) -> Vec<u8> {
    let mut offender = serde_json::to_value(RecordJson::from(&record("Fjord Kids", 60))).unwrap();
    edit(&mut offender);
    let mut file = serde_json::to_value(HistoryFile {
        version: VERSION,
        records: kept.iter().map(RecordJson::from).collect(),
    })
    .unwrap();
    file["records"].as_array_mut().unwrap().insert(0, offender);
    serde_json::to_vec(&file).unwrap()
}

#[test]
fn an_id_outside_the_rfc_4122_variant_drops_only_its_record() {
    let kept = [record("Fjord Sport", 90), record("Fjord News", 120)];
    let root = TempDir::new().unwrap();
    let bytes = history_with_offender(&kept, |offender| {
        offender["id"] = serde_json::json!("00000000-0000-4000-0000-000000000000");
    });
    seed(root.path(), HISTORY_FILE, &bytes);
    assert_eq!(loaded(root.path()).snapshot().records(), kept);
}

#[test]
fn a_leap_second_instant_drops_only_its_record() {
    let kept = [record("Fjord Sport", 90), record("Fjord News", 120)];
    let root = TempDir::new().unwrap();
    let bytes = history_with_offender(&kept, |offender| {
        offender["startedAt"] = serde_json::json!("2016-12-31T23:59:60.000Z");
        offender["endedAt"] = serde_json::json!("2017-01-01T00:10:00.000Z");
    });
    seed(root.path(), HISTORY_FILE, &bytes);
    assert_eq!(loaded(root.path()).snapshot().records(), kept);
}

fn ready_names(state: &WatchHistoryState) -> Option<Vec<String>> {
    match state {
        WatchHistoryState::Ready(history) => Some(
            history
                .records()
                .iter()
                .map(|record| record.channel().name().to_owned())
                .collect(),
        ),
        WatchHistoryState::Loading | WatchHistoryState::Off => None,
    }
}

#[test]
fn subscribers_see_ready_only_once_the_leftover_checkpoint_is_settled() {
    let root = TempDir::new().unwrap();
    seed(
        root.path(),
        OPEN_FILE,
        &checkpoint_bytes(&record("Alpha FC", 600)),
    );
    let store = WatchHistoryStore::new();
    let mut states = store.subscribe();
    assert!(matches!(*states.borrow(), WatchHistoryState::Loading));

    let checkpoint = root.path().join(OPEN_FILE);
    let (first, checkpoint_left) = std::thread::scope(|scope| {
        let observer = scope.spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(states.changed())
                .unwrap();
            let first = states.borrow_and_update().clone();
            (first, checkpoint.exists())
        });
        store.load(root.path()).unwrap();
        observer.join().unwrap()
    });
    assert_eq!(ready_names(&first), Some(vec!["Alpha FC".to_owned()]));
    assert!(!checkpoint_left, "the checkpoint was settled first");

    // Later closes reach subscribers too.
    let mut states = store.subscribe();
    store.close(root.path(), record("Orbit Play", 90)).unwrap();
    assert!(states.has_changed().unwrap());
    assert_eq!(
        ready_names(&states.borrow_and_update()),
        Some(vec!["Alpha FC".to_owned(), "Orbit Play".to_owned()])
    );
}

#[test]
fn a_failed_load_publishes_off_and_a_later_write_failure_does_not() {
    let root = TempDir::new().unwrap();
    seed(root.path(), HISTORY_FILE, br#"{"version":2,"records":[]}"#);
    let store = WatchHistoryStore::new();
    let states = store.subscribe();
    assert!(store.load(root.path()).is_err());
    assert!(matches!(*states.borrow(), WatchHistoryState::Off));

    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let mut states = store.subscribe();
    // A directory where the checkpoint goes makes the write fail.
    fs::create_dir(root.path().join(OPEN_PENDING_FILE)).unwrap();
    assert!(
        store
            .checkpoint(root.path(), &record("Alpha FC", 90))
            .is_err()
    );
    assert!(!states.has_changed().unwrap());
    assert_eq!(ready_names(&states.borrow_and_update()), Some(Vec::new()));
}

#[test]
fn clear_empties_the_history_removes_the_checkpoint_and_pending_files_and_notifies() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    store.close(root.path(), record("Alpha FC", 90)).unwrap();
    store
        .checkpoint(root.path(), &record("Orbit Play", 120))
        .unwrap();
    // Abandoned by a crash mid-write.
    seed(root.path(), OPEN_PENDING_FILE, b"{\"version\":1");
    seed(root.path(), HISTORY_PENDING_FILE, b"{\"version\":1");
    let mut states = store.subscribe();

    store.clear(root.path()).unwrap();

    assert_eq!(entries(root.path()), [HISTORY_FILE]);
    assert_eq!(
        history_json(root.path()),
        serde_json::json!({"version": 1, "records": []})
    );
    assert!(store.snapshot().records().is_empty());
    assert!(states.has_changed().unwrap());
    assert_eq!(ready_names(&states.borrow_and_update()), Some(Vec::new()));
    assert!(loaded(root.path()).snapshot().records().is_empty());

    store.close(root.path(), record("Orbit Play", 120)).unwrap();
    assert_eq!(names(&store), ["Orbit Play"], "a close after a clear");
    assert_eq!(names(&loaded(root.path())), ["Orbit Play"]);
}

#[test]
fn a_clear_whose_directory_sync_fails_still_publishes_the_empty_history() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    store.close(root.path(), record("Alpha FC", 90)).unwrap();
    let mut states = store.subscribe();

    assert_eq!(
        store.clear_with_directory_sync(root.path(), |_| Err(ConfigurationStoreError::Unavailable)),
        Err(WatchHistoryError::Unavailable)
    );
    assert!(store.snapshot().records().is_empty());
    assert!(states.has_changed().unwrap());
    assert_eq!(ready_names(&states.borrow_and_update()), Some(Vec::new()));
    assert_eq!(
        history_json(root.path()),
        serde_json::json!({"version": 1, "records": []})
    );
}

#[test]
fn clear_is_refused_unless_the_history_loaded_as_version_1() {
    let root = TempDir::new().unwrap();
    let newer = br#"{"version":2,"records":[]}"#;
    let checkpoint = checkpoint_bytes(&record("Alpha FC", 90));
    seed(root.path(), HISTORY_FILE, newer);
    seed(root.path(), OPEN_FILE, &checkpoint);
    seed(root.path(), OPEN_PENDING_FILE, b"{");
    let store = WatchHistoryStore::new();
    assert!(store.load(root.path()).is_err());

    assert_eq!(store.clear(root.path()), Err(WatchHistoryError::Unreadable));
    assert_eq!(fs::read(root.path().join(HISTORY_FILE)).unwrap(), newer);
    assert_eq!(fs::read(root.path().join(OPEN_FILE)).unwrap(), checkpoint);
    assert_eq!(
        entries(root.path()),
        [OPEN_PENDING_FILE, HISTORY_FILE, OPEN_FILE]
    );

    // Not loaded at all is refused too.
    let root = TempDir::new().unwrap();
    seed(root.path(), OPEN_FILE, &checkpoint);
    assert!(WatchHistoryStore::new().clear(root.path()).is_err());
    assert_eq!(entries(root.path()), [OPEN_FILE]);
}

#[test]
fn a_name_and_a_group_are_cut_on_a_character_boundary() {
    // A four-byte character straddling the limit is cut whole, leaving the
    // text three bytes short of it.
    let straddling = |count| format!("{}\u{1F3D2}", "a".repeat(count));
    let channel = WatchedChannel::new(&straddling(297), &straddling(147), None).unwrap();
    assert_eq!(channel.name(), "a".repeat(297));
    assert_eq!(channel.group(), "a".repeat(147));
    assert!(channel.is_projected());
}

/// A record shares as it is stored: the same id, instants and text, in
/// the Hub's wire form. What the store keeps but the outbound screen
/// refuses is not shared at all.
#[test]
fn a_record_shares_as_it_is_stored_unless_the_screen_refuses_its_text() {
    let started_at = instant("2026-12-06T18:00:00.250Z");
    let match_channel = WatchedChannel::new(
        "Orbit Play 1",
        "XYZ SE",
        Some(SubjectText {
            title: "Alpha FC - Beta FC",
            sides: Some(("Alpha FC", "Beta FC")),
            label: Some("Coral Sound"),
            starts_at: instant("2026-12-06T18:00:00Z"),
        }),
    )
    .unwrap();
    let record = WatchRecord::new(
        WatchRecordId::random(),
        started_at,
        started_at + Duration::seconds(100),
        90,
        match_channel,
    );
    let shared = serde_json::to_value(record.shared().unwrap()).unwrap();
    let stored = serde_json::to_value(RecordJson::from(&record)).unwrap();
    assert_eq!(shared, stored);

    // The store keeps a name that reads as a host and path; the screen
    // does not let it leave.
    let located = WatchRecord::new(
        WatchRecordId::random(),
        started_at,
        started_at,
        0,
        WatchedChannel::new("orbit.invalid/live", "XYZ SE", None).unwrap(),
    );
    assert!(located.shared().is_none());
}
