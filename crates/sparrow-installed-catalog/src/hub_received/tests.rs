use std::{fs, os::unix::fs::PermissionsExt};

use serde_json::{Value, json};
use sparrow_core::ReceivedViewing;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;

const DEVICE: &str = "phone-1";
const CURSOR: &str = "aDEuMDAwMDAwMDAwMDAwMDAwMS4xMg";

fn root() -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).expect("private root");
    directory
}

/// A record of `Coral Sound` with `id`, ended at `ended`.
fn record(id: &str, ended: &str) -> Value {
    json!({
        "id": id,
        "deviceId": DEVICE,
        "startedAt": "2020-01-01T00:00:00.000Z",
        "endedAt": ended,
        "watchedSeconds": 60,
        "channelName": "Coral Sound",
        "group": "XYZ SE",
    })
}

fn viewing(ended: &str) -> ReceivedViewing {
    let id = Uuid::new_v4().hyphenated().to_string();
    ReceivedViewing::from_page(&record(&id, ended).to_string(), "own").expect("kept")
}

fn viewings(count: usize) -> Vec<ReceivedViewing> {
    (0..count)
        .map(|_| viewing("2026-12-06T18:00:00.000Z"))
        .collect()
}

fn ids(viewings: &[ReceivedViewing]) -> Vec<String> {
    viewings
        .iter()
        .map(|viewing| viewing.id().to_owned())
        .collect()
}

fn kept_file(root: &Path) -> HubReceived {
    match load(root) {
        Ok(ReceivedFile::Kept(received)) => received,
        other => panic!("not kept: {other:?}"),
    }
}

fn kept(viewings: Vec<ReceivedViewing>) -> ReceivedViewings {
    let mut kept = ReceivedViewings::default();
    kept.keep(viewings);
    kept
}

#[test]
fn a_cursor_is_the_hubs_grammar_and_nothing_more() {
    for text in [CURSOR, "a", "A-z_0", &"x".repeat(64)] {
        assert_eq!(
            HubCursor::parse(text).map(|cursor| cursor.wire().to_owned()),
            Some(text.to_owned())
        );
    }
    for text in ["", &"x".repeat(65), "a.b", "a=b", "a b", "ä", "a/b", "a+b"] {
        assert!(HubCursor::parse(text).is_none(), "{text}");
    }
}

#[test]
fn viewings_are_kept_once_in_the_hubs_order_and_the_first_ones_go_beyond_the_limit() {
    let mut kept = ReceivedViewings::default();
    let first = viewings(2);
    assert!(kept.keep(first.clone()));
    assert!(!kept.keep(first.clone()), "each id once");
    assert!(kept.shared().iter().any(|kept| kept.id() == first[0].id()));

    // Dated far apart and against the Hub's order: the order decides.
    let later = vec![
        viewing("2099-01-01T00:00:00.000Z"),
        viewing("2020-01-01T00:01:00.000Z"),
    ];
    assert!(kept.keep(later.clone()));
    assert_eq!(
        ids(kept.shared()),
        ids(&[first.clone(), later.clone()].concat())
    );

    let mut full = kept.clone();
    let filler = viewings(ReceivedViewings::MAX - 3);
    assert!(full.keep(filler.clone()));
    assert_eq!(full.shared().len(), ReceivedViewings::MAX);
    let mut expected = ids(&first[1..]);
    expected.extend(ids(&later));
    expected.extend(ids(&filler));
    assert_eq!(ids(full.shared())[..3], expected[..3], "the first one went");
    assert!(!full.shared().iter().any(|kept| kept.id() == first[0].id()));
    assert!(
        full.keep([first[0].clone()]),
        "and may come back, as the newest"
    );
    assert_eq!(full.shared().last().unwrap().id(), first[0].id());

    assert_eq!(kept.shared().len(), 4, "a clone is untouched");
}

#[test]
fn what_was_received_round_trips_privately_and_removal_leaves_nothing() {
    let directory = root();
    let root = directory.path();
    assert!(
        matches!(load(root), Ok(ReceivedFile::Absent)),
        "nothing saved"
    );
    assert_eq!(
        remove(root),
        Ok(Durability::Durable),
        "removing none succeeds"
    );

    let sharing = SharingId::random();
    let received = viewings(3);
    let file = HubReceived::new(
        sharing.clone(),
        HubCursor::parse(CURSOR),
        kept(received.clone()),
    );
    assert_eq!(save(root, &file), Ok(Durability::Durable));
    let loaded = kept_file(root);
    assert_eq!(loaded.sharing(), &sharing);
    let (after, viewings) = loaded.into_parts();
    assert_eq!(after, HubCursor::parse(CURSOR));
    assert_eq!(viewings.shared().as_slice(), received.as_slice());
    let path = root.join(RECEIVED_FILE);
    assert_eq!(
        fs::metadata(&path).expect("file").permissions().mode() & 0o777,
        0o600
    );

    // A position with nothing kept, as after a clear.
    let cleared = HubReceived::new(
        sharing,
        HubCursor::parse(CURSOR),
        ReceivedViewings::default(),
    );
    assert_eq!(save(root, &cleared), Ok(Durability::Durable));
    let (after, viewings) = kept_file(root).into_parts();
    assert!(after.is_some() && viewings.is_empty());

    assert_eq!(remove(root), Ok(Durability::Durable));
    assert!(!path.exists());
    assert!(matches!(load(root), Ok(ReceivedFile::Absent)));

    // A pending file a killed process left behind goes.
    let pending = root.join(PENDING_FILE);
    fs::write(&pending, b"{}").expect("pending writes");
    fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).expect("private");
    assert!(load(root).is_ok());
    assert!(!pending.exists());
}

/// The bound the size cap is derived from is exact: the longest viewing
/// the Hub can send encodes to it.
#[test]
fn the_longest_viewing_encodes_to_the_bound() {
    let quotes = |bytes: usize| "\"".repeat(bytes);
    let longest = ReceivedViewing::from_page(
        &json!({
            "id": Uuid::new_v4().hyphenated().to_string(),
            "deviceId": DEVICE,
            "startedAt": "0001-01-01T00:00:00.000Z",
            "endedAt": "9999-12-31T23:59:59.999Z",
            "watchedSeconds": 5_000_000_000_u64,
            "channelName": quotes(300),
            "group": quotes(150),
            "subject": {
                "title": quotes(300),
                "home": quotes(150),
                "away": quotes(150),
                "label": quotes(150),
                "startsAt": "2026-12-06T18:00:00.000Z",
            },
        })
        .to_string(),
        "own",
    )
    .expect("the Hub's longest");
    let encoded = serde_json::to_vec(&longest).unwrap();
    assert_eq!(
        encoded.len() + 1,
        MAX_ENCODED_VIEWING_BYTES,
        "with its comma"
    );

    let directory = root();
    let sharing = SharingId::random();
    let file = HubReceived::new(
        sharing,
        HubCursor::parse(&"x".repeat(64)),
        kept(vec![longest]),
    );
    assert_eq!(save(directory.path(), &file), Ok(Durability::Durable));
    let written = fs::metadata(directory.path().join(RECEIVED_FILE))
        .unwrap()
        .len();
    assert!(
        written as usize <= ENVELOPE_BYTES + MAX_ENCODED_VIEWING_BYTES,
        "{written}"
    );
    kept_file(directory.path());
}

#[test]
fn a_file_that_does_not_hold_what_save_writes_is_unusable() {
    let sharing = SharingId::random();
    let sharing = sharing.stored();
    let one = serde_json::to_value(viewing("2026-12-06T18:00:00.000Z")).unwrap();
    let twice = json!([one, one]);
    let located = {
        let mut located = one.clone();
        located["channelName"] = json!("tv.example:8080");
        located
    };
    let many: Vec<Value> = viewings(ReceivedViewings::MAX + 1)
        .iter()
        .map(|viewing| serde_json::to_value(viewing).unwrap())
        .collect();
    for text in [
        json!({"version": 2, "sharing": sharing, "viewings": []}).to_string(),
        json!({"version": 1, "viewings": []}).to_string(),
        json!({"version": 1, "sharing": "x", "viewings": []}).to_string(),
        json!({"version": 1, "sharing": sharing, "after": "a.b", "viewings": []}).to_string(),
        json!({"version": 1, "sharing": sharing}).to_string(),
        json!({"version": 1, "sharing": sharing, "viewings": [], "other": 1}).to_string(),
        json!({"version": 1, "sharing": sharing, "viewings": twice}).to_string(),
        json!({"version": 1, "sharing": sharing, "viewings": [located]}).to_string(),
        json!({"version": 1, "sharing": sharing, "viewings": [1]}).to_string(),
        json!({"version": 1, "sharing": sharing, "viewings": many}).to_string(),
        format!(
            "{}{}",
            json!({"version": 1, "sharing": sharing, "viewings": []}),
            " ".repeat(MAX_FILE_BYTES)
        ),
        "not json".to_owned(),
    ] {
        let directory = root();
        let path = directory.path().join(RECEIVED_FILE);
        fs::write(&path, &text).expect("fixture writes");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("private");
        assert!(
            matches!(load(directory.path()), Ok(ReceivedFile::Unusable)),
            "{}",
            &text[..text.len().min(120)]
        );
    }
}

/// A pending path the removal cannot take does not keep the file itself:
/// that goes, durably, and the removal still fails for what is left.
#[test]
fn a_blocked_pending_path_does_not_stop_the_files_removal() {
    let directory = root();
    let root = directory.path();
    let file = HubReceived::new(SharingId::random(), None, kept(viewings(1)));
    assert_eq!(save(root, &file), Ok(Durability::Durable));
    let pending = root.join(PENDING_FILE);
    fs::create_dir(&pending).expect("fixture");
    assert!(remove(root).is_err(), "the pending path is left");
    assert!(!root.join(RECEIVED_FILE).exists());
    fs::remove_dir(&pending).expect("fixture");
    assert_eq!(remove(root), Ok(Durability::Durable));
}

/// Forgetting the viewings keeps the consent and where reading stands,
/// so what was read is not read again; it succeeds at once with no file,
/// and removes one that is not what a save writes.
#[test]
fn forgetting_the_viewings_keeps_the_consent_and_the_position() {
    let directory = root();
    let root = directory.path();
    assert_eq!(forget_viewings(root), Ok(Durability::Durable), "none kept");
    assert!(matches!(load(root), Ok(ReceivedFile::Absent)));

    let sharing = SharingId::random();
    let file = HubReceived::new(sharing.clone(), HubCursor::parse(CURSOR), kept(viewings(2)));
    assert_eq!(save(root, &file), Ok(Durability::Durable));
    assert_eq!(forget_viewings(root), Ok(Durability::Durable));
    let kept = kept_file(root);
    assert_eq!(kept.sharing(), &sharing);
    let (after, viewings) = kept.into_parts();
    assert_eq!(after, HubCursor::parse(CURSOR));
    assert!(viewings.is_empty());

    let path = root.join(RECEIVED_FILE);
    fs::write(&path, b"{\"version\":1,").expect("fixture");
    assert_eq!(forget_viewings(root), Ok(Durability::Durable));
    assert!(!path.exists(), "an unusable file goes");

    assert_eq!(save(root, &file), Ok(Durability::Durable));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("fixture");
    assert!(forget_viewings(root).is_err(), "one it cannot read stays");
    assert!(path.exists());
}

/// A file that cannot be read is an error, not nothing kept: its owner
/// tells the two apart.
#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    let directory = root();
    let path = directory.path().join(RECEIVED_FILE);
    let file = HubReceived::new(SharingId::random(), None, kept(viewings(1)));
    assert_eq!(save(directory.path(), &file), Ok(Durability::Durable));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("fixture");
    assert!(load(directory.path()).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("fixture");
    kept_file(directory.path());
}

#[test]
fn formatting_shows_no_cursor_consent_record_or_text() {
    let sharing = SharingId::random();
    let cursor = HubCursor::parse(CURSOR).unwrap();
    let received = viewings(2);
    let file = HubReceived::new(
        sharing.clone(),
        Some(cursor.clone()),
        kept(received.clone()),
    );
    let shown = format!("{file:?} {cursor:?} {:?}", kept(received.clone()));
    for private in [CURSOR, sharing.stored(), received[0].id(), "Coral", "XYZ"] {
        assert!(!shown.contains(private), "{shown}");
    }
    assert!(!shown.contains('2'), "not even how many: {shown}");
    assert!(shown.contains("HubCursor(<private>)"), "{shown}");
}
