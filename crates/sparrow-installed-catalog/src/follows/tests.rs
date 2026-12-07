use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use chrono::{DateTime, Utc};
use tempfile::TempDir;

use super::*;

fn now() -> DateTime<Utc> {
    "2026-12-06T18:00:00Z".parse().unwrap()
}

fn value(text: &str) -> FollowText {
    FollowText::stored(text).unwrap()
}

fn team(text: &str) -> FollowTarget {
    FollowTarget::Team(value(text))
}

fn stamp() -> FollowStamp {
    FollowStamp::stored("2026-12-05T19:40:00.123Z").unwrap()
}

/// A record some Hub was offered.
fn record(target: FollowTarget, state: FollowState, revision: u64, mark: HubMark) -> Follow {
    let revision = Revision::new(revision).unwrap();
    let offer = Offer {
        state,
        revision,
        mark,
    };
    Follow::offered(target, offer, stamp())
}

/// Every kind, both states and every mark.
fn every_shape() -> Follows {
    Follows::new(vec![
        Follow::never_offered(team("Alpha FC"), stamp()),
        record(
            FollowTarget::Phrase(value("Grand \"Final\" Night")),
            FollowState::Removed,
            9_007_199_254_740_991,
            HubMark::Pending,
        ),
        record(
            FollowTarget::Sport(SportId::new("orbit_ball").unwrap()),
            FollowState::Active,
            0,
            HubMark::Held,
        ),
        record(
            FollowTarget::Channel {
                group: FollowGroup::stored("XYZ SE").unwrap(),
                name: value("Orbit Play"),
            },
            FollowState::Removed,
            3,
            HubMark::Held,
        ),
        record(
            FollowTarget::Channel {
                group: FollowGroup::stored("").unwrap(),
                name: value("Coral Sound"),
            },
            FollowState::Active,
            2,
            HubMark::Pending,
        ),
    ])
    .unwrap()
}

/// Writes a file as the store would find it: private, in the private root.
fn seed(root: &Path, contents: &[u8]) {
    let path = root.join(FOLLOWS_FILE);
    fs::write(&path, contents).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn loaded(root: &Path) -> FollowsStore {
    let store = FollowsStore::new();
    let _ = store.load(root);
    store
}

fn ready(store: &FollowsStore) -> Arc<Follows> {
    match store.state() {
        FollowsState::Ready(follows) => follows,
        state => panic!("not ready: {state:?}"),
    }
}

#[test]
fn every_kind_state_and_mark_survives_a_write_and_a_read() {
    let root = TempDir::new().unwrap();
    let written = encode(&every_shape()).unwrap();
    seed(root.path(), &written);
    let store = loaded(root.path());
    assert_eq!(*ready(&store), every_shape());
    assert_eq!(encode(&ready(&store)).unwrap(), written);
    let text = String::from_utf8(written).unwrap();
    assert!(
        text.starts_with(
            r#"{"version":1,"follows":[{"kind":"team","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-05T19:40:00.123Z","hub":"never"},"#
        ),
        "{text}"
    );
    assert!(text.contains(r#"{"kind":"channel","group":"","value":"Coral Sound","#));
}

#[test]
fn a_missing_file_is_an_empty_list_that_takes_edits_in_a_private_file() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    assert!(ready(&store).records().is_empty());
    assert!(
        !root.path().join(FOLLOWS_FILE).exists(),
        "a read writes nothing"
    );

    assert_eq!(
        store.set(root.path(), &team("Alpha FC"), FollowState::Active, now()),
        Ok(Durability::Durable)
    );
    let path = root.path().join(FOLLOWS_FILE);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!root.path().join(PENDING_FILE).exists());
    assert_eq!(
        ready(&loaded(root.path())).records(),
        ready(&store).records()
    );
    assert_eq!(
        ready(&store).active_teams().collect::<Vec<_>>(),
        ["alpha fc"]
    );
}

#[test]
fn a_file_this_build_cannot_take_whole_turns_follows_off_and_is_left_as_it_is() {
    let good = String::from_utf8(encode(&every_shape()).unwrap()).unwrap();
    let one = r#"{"kind":"team","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-05T19:40:00.123Z","hub":"never"}"#;
    let file = |records: &str| format!(r#"{{"version":1,"follows":[{records}]}}"#);
    let many = |count: usize| {
        file(
            &(0..count)
                .map(|index| one.replace("Alpha FC", &format!("Alpha {index}")))
                .collect::<Vec<_>>()
                .join(","),
        )
    };
    let mut padded = good.clone().into_bytes();
    padded.resize(MAX_FOLLOWS_BYTES + 1, b' ');
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("not JSON", b"{\"version\":1,".to_vec()),
        (
            "a later version",
            good.replace("\"version\":1", "\"version\":2").into_bytes(),
        ),
        (
            "an unknown field",
            good.replace("\"version\":1,", "\"version\":1,\"x\":0,")
                .into_bytes(),
        ),
        (
            "an unknown record field",
            file(&one.replace("}", ",\"source\":\"x\"}")).into_bytes(),
        ),
        (
            "a value the screen changes",
            file(&one.replace("Alpha FC", " Alpha FC")).into_bytes(),
        ),
        (
            "an empty value",
            file(&one.replace("Alpha FC", "")).into_bytes(),
        ),
        (
            "a group on a team",
            file(&one.replace("\"value\"", "\"group\":\"XYZ SE\",\"value\"")).into_bytes(),
        ),
        (
            "a null group on a team",
            file(&one.replace("\"value\"", "\"group\":null,\"value\"")).into_bytes(),
        ),
        (
            "a channel without a group",
            file(&one.replace("\"team\"", "\"channel\"")).into_bytes(),
        ),
        (
            "a channel with a null group",
            file(&one.replace("\"team\"", "\"channel\",\"group\":null")).into_bytes(),
        ),
        ("an array for the file", b"[1,[]]".to_vec()),
        (
            "a kind as a one-key object",
            file(&one.replace("\"kind\":\"team\"", "\"kind\":{\"team\":null}")).into_bytes(),
        ),
        (
            "a state as a one-key object",
            file(&one.replace("\"state\":\"active\"", "\"state\":{\"active\":null}")).into_bytes(),
        ),
        (
            "a mark as a one-key object",
            file(&one.replace("\"hub\":\"never\"", "\"hub\":{\"never\":null}")).into_bytes(),
        ),
        (
            "a field twice",
            file(&one.replace(
                "\"state\":\"active\"",
                "\"state\":\"active\",\"state\":\"active\"",
            ))
            .into_bytes(),
        ),
        (
            "a revision written as a fraction",
            file(&one.replace("\"revision\":1", "\"revision\":1.0")).into_bytes(),
        ),
        (
            "an array for a record",
            file(r#"["team",null,"Alpha FC","active",1,"2026-12-05T19:40:00.123Z","never"]"#)
                .into_bytes(),
        ),
        (
            "a removed record no Hub was offered",
            file(&one.replace("\"active\"", "\"removed\"")).into_bytes(),
        ),
        (
            "a record no Hub was offered past revision 1",
            file(&one.replace("\"revision\":1", "\"revision\":2")).into_bytes(),
        ),
        (
            "an unknown kind",
            file(&one.replace("\"team\"", "\"competition\"")).into_bytes(),
        ),
        (
            "an unknown mark",
            file(&one.replace("\"never\"", "\"sent\"")).into_bytes(),
        ),
        (
            "a stamp in another form",
            file(&one.replace(".123Z", "Z")).into_bytes(),
        ),
        (
            "a revision past the ceiling",
            file(&one.replace("\"revision\":1", "\"revision\":9007199254740992")).into_bytes(),
        ),
        (
            "a negative revision",
            file(&one.replace("\"revision\":1", "\"revision\":-1")).into_bytes(),
        ),
        (
            "one identity twice",
            file(&[one, &one.replace("Alpha FC", "ALPHA  fc")].join(",")).into_bytes(),
        ),
        ("501 records", many(Follows::MAX + 1).into_bytes()),
        ("past the byte cap", padded),
    ];
    for (case, bytes) in cases {
        let root = TempDir::new().unwrap();
        seed(root.path(), &bytes);
        let store = FollowsStore::new();
        assert!(store.load(root.path()).is_err(), "{case}");
        assert!(matches!(store.state(), FollowsState::Off), "{case}");
        assert_eq!(
            store.set(root.path(), &team("Beta FC"), FollowState::Active, now()),
            Err(FollowsError::Off),
            "{case}"
        );
        assert_eq!(
            fs::read(root.path().join(FOLLOWS_FILE)).unwrap(),
            bytes,
            "{case}"
        );
    }
    // The bound itself is read.
    let root = TempDir::new().unwrap();
    seed(root.path(), many(Follows::MAX).as_bytes());
    assert_eq!(ready(&loaded(root.path())).records().len(), Follows::MAX);
}

#[test]
fn the_largest_record_fits_the_bound_the_read_applies() {
    // A quote is the one character the screen keeps that JSON escapes; a
    // backslash reads as a path and is refused.
    let quotes = |count: usize| "\"".repeat(count);
    let largest = |name: String| {
        record(
            FollowTarget::Channel {
                group: FollowGroup::stored(&quotes(150)).unwrap(),
                name: value(&name),
            },
            FollowState::Removed,
            9_007_199_254_740_991,
            HubMark::Pending,
        )
    };
    let one = encode(&Follows::new(vec![largest(quotes(300))]).unwrap()).unwrap();
    let envelope = encode(&Follows::default()).unwrap();
    // The record, and the comma before the next.
    assert_eq!(one.len() - envelope.len() + 1, MAX_ENCODED_RECORD_BYTES);
    assert!(envelope.len() <= ENVELOPE_BYTES);
    // Five hundred of them, each its own identity.
    let full = Follows::new(
        (0..Follows::MAX)
            .map(|index| largest(format!("{index:03}{}", quotes(297))))
            .collect(),
    )
    .unwrap();
    let bytes = encode(&full).unwrap();
    assert!(bytes.len() <= MAX_FOLLOWS_BYTES, "{}", bytes.len());
    let root = TempDir::new().unwrap();
    seed(root.path(), &bytes);
    assert_eq!(*ready(&loaded(root.path())), full);
}

#[test]
fn a_write_that_fails_before_the_file_is_replaced_changes_nothing() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    assert_eq!(
        store.set(root.path(), &team("Alpha FC"), FollowState::Active, now()),
        Ok(Durability::Durable)
    );
    let before = fs::read(root.path().join(FOLLOWS_FILE)).unwrap();
    let published = ready(&store);
    // A directory where the pending file goes makes the write fail.
    fs::create_dir(root.path().join(PENDING_FILE)).unwrap();
    assert_eq!(
        store.set(root.path(), &team("Beta FC"), FollowState::Active, now()),
        Err(FollowsError::Unavailable)
    );
    assert!(Arc::ptr_eq(&ready(&store), &published));
    assert_eq!(fs::read(root.path().join(FOLLOWS_FILE)).unwrap(), before);
}

#[test]
fn a_failed_directory_sync_publishes_the_new_list_and_says_so() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    let failing: SyncDirectory = |_| Err(ConfigurationStoreError::Capacity);
    assert_eq!(
        store.set_with_directory_sync(
            root.path(),
            &team("Alpha FC"),
            FollowState::Active,
            now(),
            failing,
        ),
        Ok(Durability::Uncertain)
    );
    assert_eq!(ready(&store).records().len(), 1);
    assert_eq!(ready(&loaded(root.path())).records().len(), 1);
}

#[test]
fn an_edit_that_changes_nothing_writes_nothing() {
    let root = TempDir::new().unwrap();
    let store = loaded(root.path());
    assert_eq!(
        store.set(root.path(), &team("Alpha FC"), FollowState::Removed, now()),
        Ok(Durability::Durable)
    );
    assert!(!root.path().join(FOLLOWS_FILE).exists());
    let published = ready(&store);
    assert_eq!(
        store.set(root.path(), &team("Alpha FC"), FollowState::Active, now()),
        Ok(Durability::Durable)
    );
    assert!(!Arc::ptr_eq(&ready(&store), &published));
    let published = ready(&store);
    let mut changes = store.subscribe();
    changes.borrow_and_update();
    assert_eq!(
        store.set(root.path(), &team("ALPHA FC"), FollowState::Active, now()),
        Ok(Durability::Durable)
    );
    assert!(!changes.has_changed().unwrap(), "nothing published");
    assert!(Arc::ptr_eq(&ready(&store), &published));
}

#[test]
fn a_full_list_refuses_a_new_follow() {
    let root = TempDir::new().unwrap();
    let full = Follows::new(
        (0..Follows::MAX)
            .map(|index| Follow::never_offered(team(&format!("Alpha {index}")), stamp()))
            .collect(),
    )
    .unwrap();
    seed(root.path(), &encode(&full).unwrap());
    let store = loaded(root.path());
    let before = fs::read(root.path().join(FOLLOWS_FILE)).unwrap();
    assert_eq!(
        store.set(root.path(), &team("Beta FC"), FollowState::Active, now()),
        Err(FollowsError::Full)
    );
    assert_eq!(fs::read(root.path().join(FOLLOWS_FILE)).unwrap(), before);
    assert_eq!(
        store.set(root.path(), &team("Alpha 3"), FollowState::Removed, now()),
        Ok(Durability::Durable)
    );
    assert_eq!(ready(&store).records().len(), Follows::MAX - 1);
}

/// Spellings Follows keep, as an earlier run wrote them: plain, accented,
/// full-width as the screen leaves it, near the 300-byte bound, a Channel
/// with a group and with an empty one, and a Sport id.
const KEPT: &[u8] = include_bytes!("kept-v1.json");

#[test]
fn every_kept_spelling_still_loads() {
    let root = TempDir::new().unwrap();
    seed(root.path(), KEPT);
    let store = FollowsStore::new();
    let loaded = store.load(root.path());
    let held = serde_json::from_slice::<serde_json::Value>(KEPT).unwrap();
    let records = held["follows"].as_array().unwrap().len();
    let kept = match store.state() {
        FollowsState::Ready(follows) => follows.records().len(),
        FollowsState::Loading | FollowsState::Off => 0,
    };
    assert!(
        loaded.is_ok() && kept == records,
        "a kept Follow no longer loads ({kept} of {records}): the outbound screen now \
         refuses or changes a value an earlier run stored, and every start would turn \
         Follows off. Keep the screen's output for kept values, or ship a new Follows \
         file version or a migration with the change."
    );
}
