use chrono::{DateTime, TimeDelta, Utc};

use super::{
    sync::{HubVersion, hub_order, hub_prefers},
    *,
};

fn now() -> DateTime<Utc> {
    "2026-12-06T18:00:00Z".parse().unwrap()
}

fn text(value: &str) -> FollowText {
    FollowSubject::screen(value)
        .and_then(|subject| subject.followable())
        .expect("followable")
}

fn team(value: &str) -> FollowTarget {
    FollowTarget::Team(text(value))
}

fn phrase(value: &str) -> FollowTarget {
    FollowTarget::Phrase(text(value))
}

fn channel(group: &str, name: &str) -> FollowTarget {
    FollowTarget::Channel {
        group: FollowGroup::stored(group).unwrap(),
        name: text(name),
    }
}

fn sport(id: &str) -> FollowTarget {
    FollowTarget::Sport(SportId::new(id).unwrap())
}

fn yesterday() -> FollowStamp {
    FollowStamp::at(now() - TimeDelta::days(1)).unwrap()
}

/// A record some Hub was offered.
fn record(target: FollowTarget, state: FollowState, revision: u64, mark: HubMark) -> Follow {
    let revision = Revision::new(revision).unwrap();
    Follow::offered(
        target,
        Offer {
            state,
            revision,
            mark,
        },
        yesterday(),
    )
}

/// A record no Hub was offered: active at revision 1, as no edit could
/// make it otherwise.
fn never(target: FollowTarget) -> Follow {
    Follow::never_offered(target, yesterday())
}

/// The state of the record kept for `target`'s identity, if any.
fn state_of(follows: &Follows, target: &FollowTarget) -> Option<FollowState> {
    let at = follows.find(&target.identity())?;
    Some(follows.records()[at].state())
}

fn only(follows: &Follows) -> &Follow {
    assert_eq!(follows.records().len(), 1, "{follows:?}");
    &follows.records()[0]
}

#[test]
fn accents_case_and_spacing_do_not_matter() {
    assert_eq!(follow_text("Märlunda BK"), "marlunda bk");
    assert_eq!(follow_text("MARLUNDA  BK"), follow_text("Märlunda BK"));
    assert_eq!(follow_text("  Alpha-FC / Beta  "), "alpha fc beta");
}

#[test]
fn the_whole_string_is_lowercased_like_javascript() {
    // A word-final capital sigma becomes the final form.
    assert_eq!(follow_text("ΟΔΟΣ"), "οδος");
    assert_ne!(follow_text("ΟΔΟΣ"), "οδοσ");
    // The dot of a capital I is a mark, removed before lowercasing.
    assert_eq!(follow_text("İ"), "i");
    assert_eq!(follow_text("ß"), "ß");
}

#[test]
fn negative_squared_letters_are_separators() {
    assert_eq!(follow_text("a\u{1F170}b"), "a b");
    assert_eq!(follow_text("a\u{1F150}b"), "a b");
    // The plain squared letters decompose to letters.
    assert_eq!(follow_text("\u{1F130}"), "a");
}

#[test]
fn symbols_alone_are_only_lowercased() {
    assert_eq!(follow_text("--"), "--");
    assert_eq!(follow_text(""), "");
}

#[test]
fn what_the_screen_refuses_empties_or_leaves_too_long_cannot_be_followed() {
    // Address-shaped: no subject at all, so it matches nothing either.
    assert!(FollowSubject::screen("tv.example.invalid:8080").is_none());
    assert!(FollowSubject::screen("Alpha FC www.alpha.invalid").is_none());
    // Nothing left after the screen.
    assert!(FollowSubject::screen("\u{200b}\u{feff}  ").is_none());
    assert!(FollowSubject::screen("").is_none());
    // Longer than the Hub keeps once screened: matched, never followed.
    let long = "Alpha ".repeat(60);
    let subject = FollowSubject::screen(&long).expect("screened");
    assert_eq!(subject.key(), follow_text(long.trim()));
    assert!(subject.followable().is_none());
    // Exactly at the limit is followable.
    let limit = "a".repeat(300);
    assert_eq!(
        FollowSubject::screen(&limit)
            .and_then(|subject| subject.followable())
            .map(|value| value.as_str().len()),
        Some(300)
    );
}

#[test]
fn a_follow_holds_the_screened_text_and_matches_its_own_side() {
    // A soft hyphen, full-width letters and a tab each screen to one
    // spelling.
    for raw in ["Al\u{ad}pha FC", "Ａｌｐｈａ ＦＣ", "  Alpha\tFC  "] {
        let subject = FollowSubject::screen(raw).unwrap();
        let value = subject.followable().unwrap();
        assert_eq!(value.as_str(), "Alpha FC");
        assert_eq!(subject.key(), "alpha fc");
        // The identity is taken from the value the Hub is sent, and the
        // card's key from the same screened text, so they are equal.
        let follows = followed(&FollowTarget::Team(value));
        assert_eq!(follows.active_teams().collect::<Vec<_>>(), [subject.key()]);
    }
    // The screen removes a soft hyphen inside a word, which joins it, where
    // `follow_text` of the raw text would split it: the key comes from the
    // screened text.
    assert_eq!(follow_text("Al\u{ad}pha FC"), "al pha fc");
}

fn followed(target: &FollowTarget) -> Follows {
    let mut follows = Follows::default();
    assert_eq!(follows.set(target, FollowState::Active, now()), Ok(true));
    follows
}

#[test]
fn a_kept_value_is_exactly_what_the_screen_makes() {
    assert!(FollowText::stored("Alpha FC").is_some());
    assert!(FollowText::stored(" Alpha FC").is_none());
    assert!(FollowText::stored("Al\u{ad}pha FC").is_none());
    assert!(FollowText::stored("").is_none());
    assert!(FollowText::stored(&"a".repeat(301)).is_none());
    assert!(
        FollowGroup::stored("").is_some(),
        "a Channel may have no group"
    );
    assert!(FollowGroup::stored("XYZ SE").is_some());
    assert!(FollowGroup::stored(&"a".repeat(151)).is_none());
    assert!(FollowStamp::stored("2026-12-06T18:00:00.000Z").is_some());
    for stamp in [
        "2026-12-06T18:00:00Z",
        "2026-12-06T18:00:00.000+00:00",
        "2026-02-30T18:00:00.000Z",
        "2026-12-06T18:00:00.0000Z",
    ] {
        assert!(FollowStamp::stored(stamp).is_none(), "{stamp}");
    }
    assert!(SportId::new("ice_hockey").is_some());
    for id in ["", "Ice", "ice-hockey", &"a".repeat(65)] {
        assert!(SportId::new(id).is_none(), "{id}");
    }
}

#[test]
fn a_channel_is_one_follow_by_its_exact_group_and_normalized_name() {
    let mut follows = followed(&channel("XYZ SE", "Orbit Play 1"));
    // The same name spelled otherwise in the same group is the same Follow.
    assert_eq!(
        follows.set(
            &channel("XYZ SE", "ORBIT  play 1"),
            FollowState::Active,
            now()
        ),
        Ok(false)
    );
    assert_eq!(
        state_of(&follows, &channel("XYZ SE", "orbit play 1")),
        Some(FollowState::Active)
    );
    // Another group's is another.
    assert_eq!(state_of(&follows, &channel("XYZ NO", "Orbit Play 1")), None);
    assert_eq!(state_of(&follows, &channel("xyz se", "Orbit Play 1")), None);
}

#[test]
fn an_ungrouped_channel_a_team_and_a_phrase_of_one_text_are_three_follows() {
    let mut follows = Follows::default();
    for target in [
        channel("", "Coral Sound"),
        team("Coral Sound"),
        phrase("Coral Sound"),
    ] {
        assert_eq!(follows.set(&target, FollowState::Active, now()), Ok(true));
    }
    assert_eq!(follows.records().len(), 3);
    assert_eq!(follows.active_teams().collect::<Vec<_>>(), ["coral sound"]);
    assert_eq!(
        follows.active_phrases().collect::<Vec<_>>(),
        ["coral sound"]
    );
}

#[test]
fn a_sport_is_one_follow_by_its_raw_id_known_or_not() {
    let mut follows = followed(&sport("orbit_ball"));
    assert_eq!(
        state_of(&follows, &sport("orbit_ball")),
        Some(FollowState::Active)
    );
    assert_eq!(state_of(&follows, &sport("football")), None);
    assert_eq!(
        follows.set(&sport("football"), FollowState::Active, now()),
        Ok(true)
    );
    assert_eq!(follows.records().len(), 2);
    assert_eq!(
        follows.active_teams().count() + follows.active_phrases().count(),
        0
    );
}

/// Whether a target is followed is asked by its identity: another
/// spelling of it is the same Follow, the same text of another kind is
/// another, and a tombstone or no record is not followed.
#[test]
fn a_target_is_active_by_its_identity() {
    let follows = Follows::new(vec![
        never(team("Alpha FC")),
        record(phrase("Orbit Cup"), FollowState::Removed, 3, HubMark::Held),
    ])
    .unwrap();
    assert!(follows.is_active(&team("alpha  fc")));
    assert!(!follows.is_active(&phrase("Alpha FC")));
    assert!(!follows.is_active(&phrase("Orbit Cup")), "a tombstone");
    assert!(!follows.is_active(&team("Beta FC")), "no record");
}

#[test]
fn following_anew_is_revision_one_never_offered() {
    let follows = followed(&team("Alpha FC"));
    let record = only(&follows);
    assert_eq!(record.state(), FollowState::Active);
    assert_eq!(record.revision(), Revision::FIRST);
    assert_eq!(record.offer(), None);
    assert_eq!(record.updated_at().as_str(), "2026-12-06T18:00:00.000Z");
}

#[test]
fn unfollowing_what_no_hub_was_offered_deletes_it() {
    let mut follows = followed(&team("Alpha FC"));
    assert_eq!(
        follows.set(&team("ALPHA fc"), FollowState::Removed, now()),
        Ok(true)
    );
    assert!(follows.records().is_empty());
    // Nothing to remove: nothing changes, and no record is made.
    assert_eq!(
        follows.set(&team("Alpha FC"), FollowState::Removed, now()),
        Ok(false)
    );
    assert!(follows.records().is_empty());
}

#[test]
fn unfollowing_what_a_hub_may_hold_leaves_a_pending_tombstone() {
    for mark in [HubMark::Pending, HubMark::Held] {
        let mut follows =
            Follows::new(vec![record(team("Alpha FC"), FollowState::Active, 4, mark)]).unwrap();
        assert_eq!(
            follows.set(&team("Alpha FC"), FollowState::Removed, now()),
            Ok(true)
        );
        let record = only(&follows);
        assert_eq!(record.state(), FollowState::Removed, "{mark:?}");
        assert_eq!(record.revision().get(), 5);
        assert_eq!(record.offer().unwrap().mark, HubMark::Pending);
        assert_eq!(record.updated_at().as_str(), "2026-12-06T18:00:00.000Z");
    }
}

#[test]
fn following_a_tombstone_again_is_its_next_revision_pending() {
    for mark in [HubMark::Pending, HubMark::Held] {
        let mut follows = Follows::new(vec![record(
            phrase("Grand Final"),
            FollowState::Removed,
            7,
            mark,
        )])
        .unwrap();
        assert_eq!(
            follows.set(&phrase("grand final"), FollowState::Active, now()),
            Ok(true)
        );
        let record = only(&follows);
        assert_eq!(record.state(), FollowState::Active, "{mark:?}");
        assert_eq!(record.revision().get(), 8);
        assert_eq!(record.offer().unwrap().mark, HubMark::Pending);
        // The value it was made with stays.
        assert!(
            matches!(record.target(), FollowTarget::Phrase(value) if value.as_str() == "Grand Final")
        );
    }
}

#[test]
fn asking_for_the_state_a_record_has_changes_nothing() {
    for (state, kept) in [
        (FollowState::Active, never(team("Alpha FC"))),
        (
            FollowState::Active,
            record(team("Alpha FC"), FollowState::Active, 3, HubMark::Held),
        ),
        (
            FollowState::Removed,
            record(team("Alpha FC"), FollowState::Removed, 3, HubMark::Pending),
        ),
        (
            FollowState::Removed,
            record(team("Alpha FC"), FollowState::Removed, 3, HubMark::Held),
        ),
    ] {
        let mut follows = Follows::new(vec![kept.clone()]).unwrap();
        assert_eq!(follows.set(&team("Alpha FC"), state, now()), Ok(false));
        assert_eq!(only(&follows), &kept);
    }
    // A command delivered twice changes nothing the second time.
    let mut follows = followed(&team("Alpha FC"));
    let once = follows.clone();
    assert_eq!(
        follows.set(&team("Alpha FC"), FollowState::Active, now()),
        Ok(false)
    );
    assert_eq!(follows, once);
}

#[test]
fn an_edit_that_cannot_advance_the_revision_is_refused() {
    let ceiling = (1 << 53) - 1;
    assert!(Revision::new(ceiling).is_some());
    assert!(Revision::new(ceiling + 1).is_none());
    let kept = record(
        team("Alpha FC"),
        FollowState::Active,
        ceiling,
        HubMark::Held,
    );
    let mut follows = Follows::new(vec![kept.clone()]).unwrap();
    assert_eq!(
        follows.set(&team("Alpha FC"), FollowState::Removed, now()),
        Err(FollowEditError::CannotAdvance)
    );
    assert_eq!(only(&follows), &kept);
    // A clock the Hub cannot store changes nothing either.
    let mut follows = Follows::default();
    let far = DateTime::<Utc>::MAX_UTC;
    assert_eq!(
        follows.set(&team("Alpha FC"), FollowState::Active, far),
        Err(FollowEditError::CannotAdvance)
    );
    assert!(follows.records().is_empty());
}

#[test]
fn the_501st_record_is_refused_and_unfollowing_works_at_the_bound() {
    let mut follows = Follows::default();
    for index in 0..Follows::MAX {
        let target = team(&format!("Alpha {index}"));
        assert_eq!(follows.set(&target, FollowState::Active, now()), Ok(true));
    }
    let before = follows.clone();
    assert_eq!(
        follows.set(&team("Beta FC"), FollowState::Active, now()),
        Err(FollowEditError::Full)
    );
    assert_eq!(follows, before);
    assert_eq!(
        follows.set(&team("Alpha 7"), FollowState::Removed, now()),
        Ok(true)
    );
    assert_eq!(follows.records().len(), Follows::MAX - 1);
    // Tombstones no Hub has been told count toward the bound.
    let tombstones = (0..Follows::MAX)
        .map(|index| {
            record(
                team(&format!("Alpha {index}")),
                FollowState::Removed,
                2,
                HubMark::Pending,
            )
        })
        .collect();
    let mut follows = Follows::new(tombstones).unwrap();
    assert_eq!(
        follows.set(&team("Beta FC"), FollowState::Active, now()),
        Err(FollowEditError::Full)
    );
    assert_eq!(
        follows.set(&team("Alpha 3"), FollowState::Active, now()),
        Ok(true)
    );
}

#[test]
fn a_set_holds_each_identity_once_and_at_most_its_bound() {
    let twice = vec![
        never(team("Alpha FC")),
        record(team("ALPHA  FC"), FollowState::Removed, 2, HubMark::Held),
    ];
    assert!(Follows::new(twice).is_none());
    let too_many = (0..=Follows::MAX)
        .map(|index| never(team(&format!("Alpha {index}"))))
        .collect();
    assert!(Follows::new(too_many).is_none());
}

#[test]
fn debug_shows_no_text() {
    let follows = Follows::new(vec![
        never(team("Marker FC")),
        record(phrase("Marker Cup"), FollowState::Removed, 2, HubMark::Held),
        record(
            channel("Marker XYZ", "Marker One"),
            FollowState::Active,
            1,
            HubMark::Pending,
        ),
        record(sport("marker_ball"), FollowState::Active, 2, HubMark::Held),
    ])
    .unwrap();
    let shown = format!(
        "{follows:?} {:?} {:?} {:?} {:?} {:?}",
        follows.records(),
        SportId::new("marker_ball").unwrap(),
        FollowSubject::screen("Marker FC").unwrap(),
        text("Marker FC"),
        FollowGroup::stored("Marker XYZ").unwrap(),
    );
    assert!(!shown.contains("Marker"), "{shown}");
    assert!(!shown.to_lowercase().contains("marker"), "{shown}");
}

/// Cases run against the Hub's own code as well: identity pairs, and two
/// versions of one Follow with the one the Hub keeps.
const HUB_VECTORS: &str = include_str!("hub-vectors.json");

fn vectors() -> serde_json::Value {
    serde_json::from_str(HUB_VECTORS).unwrap()
}

fn wire_version(item: &serde_json::Value) -> HubVersion<'_> {
    HubVersion {
        state: match item["state"].as_str().unwrap() {
            "active" => FollowState::Active,
            "removed" => FollowState::Removed,
            other => panic!("state {other}"),
        },
        revision: item["revision"].as_u64().unwrap(),
        updated_at: item["updatedAt"].as_str().unwrap(),
        value: item["value"].as_str().unwrap(),
    }
}

#[test]
fn identity_agrees_with_the_hub_vectors() {
    let vectors = vectors();
    let pairs = vectors["identity"].as_array().unwrap();
    assert!(pairs.len() >= 10);
    for pair in pairs {
        let why = pair["why"].as_str().unwrap();
        let (a, b) = (pair["a"].as_str().unwrap(), pair["b"].as_str().unwrap());
        let same = pair["same"].as_bool().unwrap();
        assert_eq!(follow_text(a) == follow_text(b), same, "{why}");
    }
}

#[test]
fn hub_prefers_agrees_with_the_hub_vectors() {
    let vectors = vectors();
    let cases = vectors["merge"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let why = case["why"].as_str().unwrap();
        let (held, offered) = (wire_version(&case["held"]), wire_version(&case["offered"]));
        assert_eq!(follow_text(held.value), follow_text(offered.value), "{why}");
        let offered_wins = match case["winner"].as_str().unwrap() {
            "offered" => true,
            "held" => false,
            other => panic!("{why}: winner {other}"),
        };
        assert_eq!(hub_prefers(offered, held), offered_wins, "{why}");
        // The order is strict: of two different versions exactly one wins,
        // and only the very same version is equal.
        let equal = (held.state, held.revision, held.updated_at, held.value)
            == (
                offered.state,
                offered.revision,
                offered.updated_at,
                offered.value,
            );
        let expected = match (offered_wins, equal) {
            (true, _) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Equal,
            (false, false) => std::cmp::Ordering::Less,
        };
        assert_eq!(hub_order(offered, held), expected, "{why}");
        assert_eq!(
            hub_order(held, offered),
            expected.reverse(),
            "{why}: reversed"
        );
    }
}

#[test]
fn an_equal_version_is_never_preferred() {
    for state in [FollowState::Active, FollowState::Removed] {
        let version = HubVersion {
            state,
            revision: 3,
            updated_at: "2026-12-01T10:00:00.000Z",
            value: "Alpha FC",
        };
        assert!(!hub_prefers(version, version), "{state:?}");
    }
}

fn wire(kind: &str, value: &str, state: &str, revision: u64, stamp: &str) -> String {
    serde_json::json!({
        "kind": kind,
        "value": value,
        "state": state,
        "revision": revision,
        "updatedAt": stamp,
    })
    .to_string()
}

const STAMP: &str = "2026-12-01T10:00:00.000Z";
/// A stamp the Hub takes and this build does not keep.
const OTHER_FORM: &str = "2026-12-01T10:00:00Z";

/// What the device posts is what it reads back: every team or title it
/// can hold, written and read, is kept exactly, marked held. Sports and
/// Channels are written with their own kind, and a Channel with its group.
#[test]
fn a_follow_written_for_the_hub_reads_back_as_itself() {
    // Each quote is two bytes on the wire.
    let longest = format!("\"{}\"", "Å".repeat(149));
    assert_eq!(longest.len(), 300);
    let removed = |target| record(target, FollowState::Removed, 7, HubMark::Pending);
    for follow in [
        never(team("Alpha FC")),
        never(phrase("Orbit Cup")),
        record(team("Beta FC"), FollowState::Active, 3, HubMark::Pending),
        record(team("Beta FC"), FollowState::Active, 3, HubMark::Held),
        removed(phrase("Orbit Cup")),
        removed(team(&longest)),
        record(
            team("Alpha FC"),
            FollowState::Active,
            MAX_SAFE_INTEGER,
            HubMark::Pending,
        ),
    ] {
        let read = HubFollow::read(&follow.hub_item());
        assert_eq!(
            read.kept(),
            Some(&follow.marked(HubMark::Held)),
            "{follow:?}"
        );
    }

    let item =
        |follow: Follow| -> serde_json::Value { serde_json::from_str(&follow.hub_item()).unwrap() };
    assert_eq!(
        item(never(sport("football"))),
        serde_json::json!({
            "kind": "sport", "value": "football", "state": "active",
            "revision": 1, "updatedAt": yesterday().as_str(),
        })
    );
    assert_eq!(
        item(removed(channel("", "Orbit Play 1"))),
        serde_json::json!({
            "kind": "channel", "group": "", "value": "Orbit Play 1",
            "state": "removed", "revision": 7, "updatedAt": yesterday().as_str(),
        })
    );
}

#[test]
fn waiting_counts_the_teams_and_titles_a_hub_has_yet_to_hold() {
    let follows = Follows::new(vec![
        never(team("Alpha FC")),
        record(
            phrase("Orbit Cup"),
            FollowState::Removed,
            2,
            HubMark::Pending,
        ),
        record(team("Beta FC"), FollowState::Active, 2, HubMark::Held),
        never(sport("football")),
        record(
            channel("", "Orbit Play 1"),
            FollowState::Active,
            2,
            HubMark::Pending,
        ),
    ])
    .unwrap();
    assert_eq!(follows.waiting(), 2);
    assert_eq!(Follows::default().waiting(), 0);
}

#[test]
fn a_team_or_title_the_device_keeps_is_read_whole_and_held() {
    let item = HubFollow::read(&wire("team", "Alpha FC", "removed", 4, STAMP));
    assert_eq!(item.kind(), HubFollowKind::Kept);
    let kept = item.kept().unwrap();
    assert!(matches!(kept.target(), FollowTarget::Team(value) if value.as_str() == "Alpha FC"));
    assert_eq!(kept.state(), FollowState::Removed);
    assert_eq!(kept.revision().get(), 4);
    assert_eq!(kept.updated_at().as_str(), STAMP);
    assert_eq!(kept.offer().unwrap().mark, HubMark::Held);
    assert!(item.is_of(&never(team("ALPHA  fc"))));
    assert!(!item.is_of(&never(phrase("Alpha FC"))));

    let title = HubFollow::read(&wire("phrase", "Orbit Cup", "active", 1, STAMP));
    assert!(matches!(
        title.kept().unwrap().target(),
        FollowTarget::Phrase(_)
    ));
    // Revision 0 is the Hub's to take, and the device's to keep.
    let zero = HubFollow::read(&wire("team", "Alpha FC", "active", 0, STAMP));
    assert_eq!(zero.kind(), HubFollowKind::Kept);
    // A revision written with a fraction or an exponent is never kept: it
    // can round while it is parsed, as the last two do. One that is a
    // whole number is still compared.
    for (written, compared_as) in [
        ("1.0", Some(1)),
        ("1e3", Some(1000)),
        ("0.9999999999999999", None),
        ("9007199254740991.0", None),
    ] {
        let item = wire("team", "Alpha FC", "active", 1, STAMP)
            .replace("\"revision\":1", &format!("\"revision\":{written}"));
        let item = HubFollow::read(&item);
        assert_eq!(item.kind(), HubFollowKind::Unrepresentable, "{written}");
        if let Some(revision) = compared_as {
            assert_eq!(item.version().unwrap().revision, revision, "{written}");
        }
    }
    // A field this build does not name is passed over.
    let later = r#"{"kind":"team","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z","source":"x"}"#;
    assert_eq!(HubFollow::read(later).kind(), HubFollowKind::Kept);
}

#[test]
fn a_team_or_title_the_device_cannot_keep_still_has_its_identity() {
    let long = "x".repeat(400);
    let grouped = r#"{"kind":"team","group":"XYZ SE","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z"}"#.to_owned();
    let cases = [
        (
            "a value from older, wider limits",
            wire("phrase", &long, "active", 1, STAMP),
        ),
        (
            "a value the screen changes",
            wire("team", " Alpha FC", "active", 1, STAMP),
        ),
        (
            "a stamp in another form",
            wire("team", "Alpha FC", "active", 1, "2026-12-01T10:00:00Z"),
        ),
        (
            "a revision above the ceiling",
            wire("team", "Alpha FC", "active", 1 << 53, STAMP),
        ),
        ("a group on a team", grouped),
        (
            "an unknown state",
            wire("team", "Alpha FC", "paused", 1, STAMP),
        ),
        (
            "a negative revision",
            wire("team", "Alpha FC", "active", 1, STAMP)
                .replace("\"revision\":1", "\"revision\":-1"),
        ),
        (
            "no stamp",
            wire("team", "Alpha FC", "active", 1, STAMP)
                .replace(",\"updatedAt\":\"2026-12-01T10:00:00.000Z\"", ""),
        ),
    ];
    for (case, item) in cases {
        let read = HubFollow::read(&item);
        assert_eq!(read.kind(), HubFollowKind::Unrepresentable, "{case}");
        assert!(read.kept().is_none(), "{case}");
    }
    let long_item = HubFollow::read(&wire("phrase", &long, "active", 1, STAMP));
    let identity = long_item.identity().unwrap();
    assert_eq!(identity.key, follow_text(&long));
    assert_eq!(identity.kind, Kind::Phrase);
    // Its version is compared as the Hub would.
    let version = long_item.version().unwrap();
    assert_eq!((version.revision, version.value), (1, long.as_str()));
    // A value that only the screen changes is still that Follow.
    let spaced = HubFollow::read(&wire("team", " Alpha FC", "active", 1, STAMP));
    assert!(spaced.is_of(&never(team("Alpha FC"))));
    // With a field that cannot be compared, it has no version.
    let negative =
        wire("team", "Alpha FC", "active", 1, STAMP).replace("\"revision\":1", "\"revision\":-1");
    assert!(HubFollow::read(&negative).version().is_none());
    assert!(
        HubFollow::read(&wire("team", "Alpha FC", "paused", 1, STAMP))
            .version()
            .is_none()
    );
    let fraction =
        wire("team", "Alpha FC", "active", 1, STAMP).replace("\"revision\":1", "\"revision\":1.5");
    assert!(HubFollow::read(&fraction).version().is_none());
    // A revision above the device's ceiling is still compared.
    let above = HubFollow::read(&wire("team", "Alpha FC", "active", 1 << 53, STAMP));
    assert_eq!(above.version().unwrap().revision, 1 << 53);
    // Its state is read alone: a row that says it is removed is known
    // removed even when its version cannot be compared.
    let removed = HubFollow::read(
        &wire("team", "Alpha FC", "removed", 1, STAMP).replace("\"revision\":1", "\"revision\":-1"),
    );
    assert_eq!(removed.kind(), HubFollowKind::Unrepresentable);
    assert!(removed.version().is_none());
    assert!(removed.removed());
    assert!(!HubFollow::read(&negative).removed());
    assert!(HubFollow::read(&wire("team", "Alpha FC", "removed", 1, STAMP)).removed());
}

#[test]
fn a_team_or_title_without_a_value_or_an_item_of_no_kind_is_unreadable() {
    for item in [
        r#"{"kind":"team","state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z"}"#,
        r#"{"kind":"phrase","value":7,"state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z"}"#,
        r#"{"value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z"}"#,
        r#"{"kind":1,"value":"Alpha FC"}"#,
        r#"["team","Alpha FC"]"#,
        r#""Alpha FC""#,
        "not JSON",
    ] {
        let read = HubFollow::read(item);
        assert_eq!(read.kind(), HubFollowKind::Unreadable, "{item}");
        assert!(
            read.identity().is_none() && read.version().is_none(),
            "{item}"
        );
    }
}

/// A value longer than the outbound screen reads is refused before it is
/// normalized, so a hostile item costs no more than a page of text.
#[test]
fn a_value_longer_than_the_screen_reads_is_unreadable() {
    let limit = 4_096;
    let at_limit = HubFollow::read(&wire("phrase", &"x".repeat(limit), "active", 1, STAMP));
    assert_eq!(at_limit.kind(), HubFollowKind::Unrepresentable);
    for value in ["x".repeat(limit + 1), "Alpha FC ".repeat(70_000)] {
        let read = HubFollow::read(&wire("team", &value, "active", 1, STAMP));
        assert_eq!(read.kind(), HubFollowKind::Unreadable, "{}", value.len());
        assert!(read.identity().is_none());
    }
}

#[test]
fn a_sport_a_channel_or_an_unknown_kind_is_other() {
    for item in [
        wire("sport", "football", "active", 1, STAMP),
        r#"{"kind":"channel","group":"XYZ SE","value":"Orbit Play","state":"active","revision":1,"updatedAt":"2026-12-01T10:00:00.000Z"}"#.to_owned(),
        wire("competition", "Orbit Cup", "active", 1, STAMP),
        r#"{"kind":"sport"}"#.to_owned(),
    ] {
        let read = HubFollow::read(&item);
        assert_eq!(read.kind(), HubFollowKind::Other, "{item}");
        assert!(read.identity().is_none(), "{item}");
    }
}

#[test]
fn an_item_of_the_hub_shows_no_text() {
    let items = [
        wire("team", "Marker FC", "active", 1, STAMP),
        wire("phrase", &"Marker ".repeat(60), "active", 1, STAMP),
        wire("sport", "marker", "active", 1, STAMP),
        r#"{"kind":"team"}"#.to_owned(),
    ];
    let shown = items
        .iter()
        .map(|item| {
            let read = HubFollow::read(item);
            format!("{read:?} {:?}", read.version())
        })
        .collect::<String>();
    assert!(!shown.to_lowercase().contains("marker"), "{shown}");
}

// Merging the Hub's list and replies.

fn minutes(offset: i64) -> DateTime<Utc> {
    now() + TimeDelta::minutes(offset)
}

fn stamp_at(offset: i64) -> FollowStamp {
    FollowStamp::at(minutes(offset)).unwrap()
}

/// A record stamped `offset` minutes from `now()`.
fn at(
    target: FollowTarget,
    state: FollowState,
    revision: u64,
    mark: HubMark,
    offset: i64,
) -> Follow {
    let offer = Offer {
        state,
        revision: Revision::new(revision).unwrap(),
        mark,
    };
    Follow::offered(target, offer, stamp_at(offset))
}

fn never_at(target: FollowTarget, offset: i64) -> Follow {
    Follow::never_offered(target, stamp_at(offset))
}

/// The item the Hub would list for `follow`.
fn item(follow: &Follow) -> HubFollow {
    let kind = match follow.target() {
        FollowTarget::Team(_) => "team",
        FollowTarget::Phrase(_) => "phrase",
        _ => panic!("only teams and titles"),
    };
    let state = match follow.state() {
        FollowState::Active => "active",
        FollowState::Removed => "removed",
    };
    HubFollow::read(&wire(
        kind,
        follow.value(),
        state,
        follow.revision().get(),
        follow.updated_at().as_str(),
    ))
}

fn held(follow: &Follow) -> Follow {
    follow.marked(HubMark::Held)
}

fn unreadable() -> HubFollow {
    HubFollow::read(r#"{"kind":"team","state":"active"}"#)
}

fn acked(changed: bool) -> Result<HubAcknowledged, ReplyMismatch> {
    Ok(HubAcknowledged {
        changed,
        unrepresentable: 0,
    })
}

fn merged(records: Vec<Follow>, list: &[HubFollow]) -> (Follows, HubMerge) {
    let mut follows = Follows::new(records).unwrap();
    let merge = follows.merge_hub(list);
    // The file it is written to must load again.
    assert!(Follows::new(follows.records().to_vec()).is_some());
    (follows, merge)
}

/// Every row of the merge's table, one record against what the list holds.
#[test]
fn each_record_meets_the_hub_as_the_table_says() {
    let alpha = || team("Alpha FC");
    let hub_active = at(team("ALPHA FC"), FollowState::Active, 3, HubMark::Held, -60);
    let hub_removed = at(
        team("ALPHA FC"),
        FollowState::Removed,
        3,
        HubMark::Held,
        -60,
    );
    let ceiling = (1 << 53) - 1;
    let hub_removed_at_ceiling = at(
        team("ALPHA FC"),
        FollowState::Removed,
        ceiling,
        HubMark::Held,
        -60,
    );
    let unkeepable = HubFollow::read(&wire("team", "alpha fc", "active", 9, OTHER_FORM));
    let cases: Vec<(&str, Follow, Option<HubFollow>, Follow, bool)> = vec![
        (
            "offered, the Hub prefers its version",
            at(alpha(), FollowState::Active, 2, HubMark::Pending, 0),
            Some(item(&hub_removed)),
            hub_removed.clone(),
            false,
        ),
        (
            "offered and held, the Hub prefers its version",
            at(alpha(), FollowState::Active, 2, HubMark::Held, 0),
            Some(item(&hub_active)),
            hub_active.clone(),
            false,
        ),
        (
            "offered, the Hub holds this very version",
            at(
                team("ALPHA FC"),
                FollowState::Active,
                3,
                HubMark::Pending,
                -60,
            ),
            Some(item(&hub_active)),
            hub_active.clone(),
            false,
        ),
        (
            "offered and held, the device's version wins",
            at(alpha(), FollowState::Active, 4, HubMark::Held, -90),
            Some(item(&hub_removed)),
            at(alpha(), FollowState::Active, 4, HubMark::Pending, -90),
            true,
        ),
        (
            "never offered, the Hub holds it active",
            never_at(alpha(), 0),
            Some(item(&hub_active)),
            hub_active.clone(),
            false,
        ),
        (
            "never offered, a later Follow than the Hub's removal",
            never_at(alpha(), 0),
            Some(item(&hub_removed)),
            at(alpha(), FollowState::Active, 4, HubMark::Pending, 0),
            true,
        ),
        (
            "never offered, an earlier Follow than the Hub's removal",
            never_at(alpha(), -120),
            Some(item(&hub_removed)),
            hub_removed.clone(),
            false,
        ),
        (
            "never offered, a Follow stamped as the Hub's removal",
            never_at(alpha(), -60),
            Some(item(&hub_removed)),
            hub_removed.clone(),
            false,
        ),
        (
            "never offered, the Hub's removal at the revision ceiling",
            never_at(alpha(), 0),
            Some(item(&hub_removed_at_ceiling)),
            hub_removed_at_ceiling.clone(),
            false,
        ),
        (
            "never offered, the Hub's version cannot be kept",
            never_at(alpha(), 0),
            Some(unkeepable.clone()),
            never_at(alpha(), 0),
            false,
        ),
        (
            "pending, the Hub's version cannot be kept",
            at(alpha(), FollowState::Removed, 12, HubMark::Pending, 0),
            Some(unkeepable.clone()),
            at(alpha(), FollowState::Removed, 12, HubMark::Pending, 0),
            false,
        ),
        (
            "held, the Hub's version cannot be kept",
            at(alpha(), FollowState::Active, 2, HubMark::Held, 0),
            Some(unkeepable.clone()),
            at(alpha(), FollowState::Active, 2, HubMark::Held, 0),
            false,
        ),
        (
            "never offered, the Hub holds nothing",
            never_at(alpha(), 0),
            None,
            at(alpha(), FollowState::Active, 1, HubMark::Pending, 0),
            true,
        ),
        (
            "pending, the Hub holds nothing",
            at(alpha(), FollowState::Removed, 5, HubMark::Pending, 0),
            None,
            at(alpha(), FollowState::Removed, 5, HubMark::Pending, 0),
            true,
        ),
        (
            "held, the Hub holds nothing: its database was recreated",
            at(alpha(), FollowState::Removed, 5, HubMark::Held, 0),
            None,
            at(alpha(), FollowState::Removed, 5, HubMark::Pending, 0),
            true,
        ),
    ];
    for (case, local, hub, expected, sent) in cases {
        let list: Vec<HubFollow> = hub.into_iter().collect();
        let (follows, merge) = merged(vec![local.clone()], &list);
        assert_eq!(only(&follows), &expected, "{case}");
        assert_eq!(merge.changed, expected != local, "{case}");
        let send: &[Follow] = if sent {
            std::slice::from_ref(&expected)
        } else {
            &[]
        };
        assert_eq!(merge.send, send, "{case}");
        let unresolved = usize::from(
            list.iter()
                .any(|item| item.kind() == HubFollowKind::Unrepresentable),
        );
        assert_eq!(
            merge.counts,
            HubCounts {
                unresolved,
                ..HubCounts::default()
            },
            "{case}"
        );
    }
}

/// With an item whose identity cannot be told, any record may be the one
/// it holds, so no record is taken for missing from the list.
#[test]
fn an_unreadable_item_leaves_every_record_the_list_lacks_as_it_is() {
    let records = vec![
        never_at(team("Alpha FC"), 0),
        at(
            team("Beta FC"),
            FollowState::Removed,
            3,
            HubMark::Pending,
            0,
        ),
        at(
            phrase("Orbit Cup"),
            FollowState::Active,
            2,
            HubMark::Held,
            0,
        ),
        at(
            phrase("Orbit Play"),
            FollowState::Active,
            2,
            HubMark::Pending,
            0,
        ),
    ];
    let hub_play = at(
        phrase("Orbit Play"),
        FollowState::Active,
        1,
        HubMark::Held,
        0,
    );
    let (follows, merge) = merged(
        records.clone(),
        &[unreadable(), item(&hub_play), unreadable()],
    );
    assert_eq!(&follows.records()[..3], &records[..3]);
    // A record the list holds is still merged, and sent when it wins.
    assert_eq!(merge.send, [records[3].clone()]);
    assert!(!merge.changed);
    assert_eq!(
        merge.counts,
        HubCounts {
            unreadable: 2,
            ..HubCounts::default()
        }
    );
}

#[test]
fn a_followed_item_with_no_record_is_added_held_and_a_removed_one_is_not() {
    let beta = at(team("Beta FC"), FollowState::Active, 2, HubMark::Held, 0);
    let cup = at(
        phrase("Orbit Cup"),
        FollowState::Removed,
        3,
        HubMark::Held,
        0,
    );
    let (follows, merge) = merged(vec![], &[item(&beta), item(&cup)]);
    assert_eq!(follows.records(), [beta]);
    assert!(merge.changed && merge.send.is_empty());
}

#[test]
fn sports_and_channels_in_the_file_are_left_as_they_are_and_pulled_ones_are_counted() {
    let records = vec![
        record(
            sport("orbit_ball"),
            FollowState::Active,
            2,
            HubMark::Pending,
        ),
        never(channel("XYZ SE", "Orbit Play")),
        record(
            channel("", "Coral Sound"),
            FollowState::Removed,
            4,
            HubMark::Held,
        ),
    ];
    let list = [
        HubFollow::read(&wire("sport", "orbit_ball", "removed", 9, STAMP)),
        HubFollow::read(
            r#"{"kind":"channel","group":"XYZ SE","value":"Orbit Play","state":"removed","revision":9,"updatedAt":"2026-12-01T10:00:00.000Z"}"#,
        ),
        HubFollow::read(&wire("competition", "Orbit Cup", "active", 1, STAMP)),
    ];
    let (follows, merge) = merged(records.clone(), &list);
    assert_eq!(follows.records(), records);
    assert!(!merge.changed && merge.send.is_empty());
    assert_eq!(
        merge.counts,
        HubCounts {
            other: 3,
            ..HubCounts::default()
        }
    );
}

/// A Hub lists one row per identity, so two items of one identity mean a
/// stored key that is not what its value derives to. Here the row stored
/// under another key shows `Beta FC`, active at revision 7, beside the real
/// `Beta FC` row, removed at revision 2: the device does not adopt either.
#[test]
fn two_items_of_one_identity_leave_it_unresolved() {
    let tombstone = at(team("Beta FC"), FollowState::Removed, 2, HubMark::Held, -60);
    let other_row = at(team("Beta FC"), FollowState::Active, 7, HubMark::Held, 0);
    for list in [
        [item(&other_row), item(&tombstone)],
        [item(&tombstone), item(&other_row)],
    ] {
        let (follows, merge) = merged(vec![tombstone.clone()], &list);
        assert_eq!(follows.records(), std::slice::from_ref(&tombstone));
        assert!(!merge.changed && merge.send.is_empty());
        assert_eq!(
            merge.counts,
            HubCounts {
                unresolved: 1,
                ..HubCounts::default()
            }
        );
        let (follows, merge) = merged(vec![], &list);
        assert!(follows.records().is_empty());
        assert_eq!(
            merge.counts,
            HubCounts {
                unkept: 1,
                ..HubCounts::default()
            }
        );
    }
}

/// Two, three or four items of one identity, kept or not, comparable or
/// not, in every order: the record is left exactly as it is and not sent,
/// and with no record nothing is added.
#[test]
fn any_number_of_items_of_one_identity_in_any_order_leave_it_unresolved() {
    let pool = [
        item(&at(
            team("Alpha FC"),
            FollowState::Active,
            1,
            HubMark::Held,
            0,
        )),
        item(&at(
            team("ALPHA FC"),
            FollowState::Removed,
            3,
            HubMark::Held,
            -60,
        )),
        // Not kept, with a version that compares.
        HubFollow::read(&wire("team", "alpha fc", "active", 9, OTHER_FORM)),
        // Not kept, with no version.
        HubFollow::read(&wire("team", "Alpha FC", "paused", 1, STAMP)),
    ];
    assert_eq!(
        pool.iter().map(HubFollow::kind).collect::<Vec<_>>(),
        [
            HubFollowKind::Kept,
            HubFollowKind::Kept,
            HubFollowKind::Unrepresentable,
            HubFollowKind::Unrepresentable,
        ]
    );
    let residents = [
        at(
            team("Alpha FC"),
            FollowState::Active,
            2,
            HubMark::Pending,
            0,
        ),
        at(team("Alpha FC"), FollowState::Removed, 2, HubMark::Held, 0),
        never_at(team("Alpha FC"), 0),
    ];
    let other = at(team("Beta FC"), FollowState::Active, 1, HubMark::Pending, 0);
    // Every sequence of two, three and four items of the pool.
    let mut lists: Vec<Vec<usize>> = vec![vec![]];
    let mut orders = Vec::new();
    for length in 1..=4 {
        lists = (lists.iter())
            .flat_map(|list| (0..pool.len()).map(move |next| [list.as_slice(), &[next]].concat()))
            .collect();
        if length >= 2 {
            orders.extend(lists.iter().cloned());
        }
    }
    assert_eq!(orders.len(), 16 + 64 + 256);
    for order in &orders {
        let list: Vec<HubFollow> = order.iter().map(|&at| pool[at].clone()).collect();
        for resident in &residents {
            let (follows, merge) = merged(vec![resident.clone(), other.clone()], &list);
            assert_eq!(
                follows.records(),
                [resident.clone(), other.clone()],
                "{order:?}"
            );
            assert_eq!(merge.send, std::slice::from_ref(&other), "{order:?}");
            assert_eq!(
                merge.counts,
                HubCounts {
                    unresolved: 1,
                    ..HubCounts::default()
                },
                "{order:?}"
            );
        }
        let (follows, merge) = merged(vec![], &list);
        assert!(follows.records().is_empty(), "{order:?}");
        assert_eq!(
            merge.counts,
            HubCounts {
                unkept: 1,
                ..HubCounts::default()
            },
            "{order:?}"
        );
    }
}

/// A Follow the Hub holds in a form this build cannot keep, with no record
/// here, is counted, so a round cannot report everything synced while it
/// is missing. A removal of that kind is not a Follow missing.
#[test]
fn a_follow_the_hub_holds_that_this_build_cannot_keep_is_counted() {
    let list = [
        HubFollow::read(&wire("team", "Ａｌｐｈａ ＦＣ", "active", 1, STAMP)),
        HubFollow::read(&wire("team", "ALPHA FC", "active", 1, OTHER_FORM)),
        HubFollow::read(&wire("phrase", "Orbit  Cup", "removed", 2, OTHER_FORM)),
        HubFollow::read(&wire("phrase", "Orbit Play", "paused", 2, STAMP)),
        // Says it is removed, with a revision that cannot be compared.
        HubFollow::read(
            &wire("team", "Beta FC", "removed", 1, STAMP)
                .replace("\"revision\":1", "\"revision\":-1"),
        ),
    ];
    assert!(
        list.iter()
            .all(|item| item.kind() == HubFollowKind::Unrepresentable)
    );
    let (follows, merge) = merged(vec![], &list);
    assert!(follows.records().is_empty());
    // Alpha FC once, as two items of it cannot be told apart, and Orbit
    // Play, whose state cannot be told; neither removal.
    assert_eq!(
        merge.counts,
        HubCounts {
            unkept: 2,
            ..HubCounts::default()
        }
    );
    // With a record here it is unresolved instead.
    let resident = at(team("Alpha FC"), FollowState::Active, 1, HubMark::Held, 0);
    let (_, merge) = merged(vec![resident], &list);
    assert_eq!((merge.counts.unresolved, merge.counts.unkept), (1, 1));
}

fn numbered(prefix: &str, count: usize) -> impl Iterator<Item = FollowTarget> {
    let prefix = prefix.to_owned();
    (0..count).map(move |index| team(&format!("{prefix} {index:03}")))
}

#[test]
fn the_bound_keeps_every_record_not_yet_sent_before_pulled_ones() {
    let own: Vec<Follow> = numbered("Alpha", 450)
        .map(|target| never_at(target, 0))
        .collect();
    // A hundred pulled, each a minute newer than the last.
    let pulled: Vec<Follow> = numbered("Beta", 100)
        .enumerate()
        .map(|(index, target)| at(target, FollowState::Active, 1, HubMark::Held, index as i64))
        .collect();
    let list: Vec<HubFollow> = pulled.iter().map(item).collect();
    let (follows, merge) = merged(own.clone(), &list);
    assert_eq!(follows.records().len(), Follows::MAX);
    assert_eq!(merge.send.len(), 450, "every own record is offered");
    assert_eq!(merge.counts.over, 50);
    // The newest fifty were kept.
    assert_eq!(
        &follows.records()[450..],
        &pulled[50..].iter().rev().cloned().collect::<Vec<_>>()[..]
    );
    // A resident Follow is never given up for a pulled one.
    let resident: Vec<Follow> = numbered("Alpha", Follows::MAX)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, -600))
        .collect();
    let mut list: Vec<HubFollow> = resident.iter().map(item).collect();
    list.extend(pulled.iter().map(item));
    let (follows, merge) = merged(resident.clone(), &list);
    assert_eq!(follows.records(), resident);
    assert!(!merge.changed);
    assert_eq!(merge.counts.over, 100);
}

#[test]
fn a_pulled_follow_takes_the_place_of_the_oldest_tombstone_the_hub_holds() {
    let actives: Vec<Follow> = numbered("Alpha", 495)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
        .collect();
    // Five tombstones, the oldest first.
    let tombstones: Vec<Follow> = numbered("Gamma", 5)
        .enumerate()
        .map(|(index, target)| at(target, FollowState::Removed, 2, HubMark::Held, index as i64))
        .collect();
    let mut records = actives.clone();
    records.extend(tombstones.iter().cloned());
    let pulled = |count: usize| -> Vec<Follow> {
        numbered("Beta", count)
            .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
            .collect()
    };
    for (count, kept_tombstones, over) in [(3, 2, 0), (5, 0, 0), (7, 0, 2)] {
        let mut list: Vec<HubFollow> = records.iter().map(item).collect();
        let new = pulled(count);
        list.extend(new.iter().map(item));
        let (follows, merge) = merged(records.clone(), &list);
        assert_eq!(merge.counts.over, over, "{count}");
        let mut expected = actives.clone();
        // The newest tombstones stay.
        expected.extend(tombstones[5 - kept_tombstones..].iter().cloned());
        expected.extend(new.into_iter().take(count - over));
        assert_eq!(follows.records(), expected, "{count}");
    }
    // A pending tombstone is never given up.
    let mut records: Vec<Follow> = numbered("Alpha", 499)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
        .collect();
    records.push(at(
        team("Gamma"),
        FollowState::Removed,
        2,
        HubMark::Pending,
        -900,
    ));
    let mut list: Vec<HubFollow> = records[..499].iter().map(item).collect();
    list.push(item(&at(
        team("Gamma"),
        FollowState::Active,
        1,
        HubMark::Held,
        -900,
    )));
    list.extend(pulled(2).iter().map(item));
    let (follows, merge) = merged(records.clone(), &list);
    assert_eq!(follows.records(), records);
    assert_eq!(merge.counts.over, 2);
    assert_eq!(merge.send, [records[499].clone()]);
}

/// Below the bound a held tombstone stays, beside what is pulled.
#[test]
fn a_held_tombstone_stays_while_there_is_room() {
    let tombstone = at(
        team("Gamma FC"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -60,
    );
    let pulled = at(team("Beta FC"), FollowState::Active, 1, HubMark::Held, 0);
    let (follows, merge) = merged(vec![tombstone.clone()], &[item(&tombstone), item(&pulled)]);
    assert_eq!(follows.records(), [tombstone, pulled]);
    assert_eq!(merge.counts, HubCounts::default());
    assert!(merge.send.is_empty());
}

/// A held tombstone this read does not show on the Hub (an unreadable item
/// makes absence prove nothing, or the Hub's row cannot be kept) never
/// gives way: nothing else would tell a recreated Hub of that removal.
#[test]
fn only_a_tombstone_the_list_holds_as_kept_gives_way() {
    let mut records: Vec<Follow> = numbered("Alpha", 499)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
        .collect();
    let tombstone = at(team("Gamma"), FollowState::Removed, 2, HubMark::Held, -900);
    records.push(tombstone.clone());
    let pulled = at(team("Beta FC"), FollowState::Active, 1, HubMark::Held, 0);
    let mut confirmed: Vec<HubFollow> = records.iter().map(item).collect();
    confirmed.push(item(&pulled));
    let unresolved = {
        let mut list = confirmed.clone();
        list[499] = HubFollow::read(&wire("team", "Gamma", "removed", 2, OTHER_FORM));
        list
    };
    let absent = {
        let mut list = confirmed.clone();
        list[499] = unreadable();
        list
    };
    for (case, list) in [("unresolved", unresolved), ("absent", absent)] {
        let (follows, merge) = merged(records.clone(), &list);
        assert_eq!(follows.records(), records, "{case}");
        assert_eq!(merge.counts.over, 1, "{case}");
        // A second merge of the same list counts the same.
        let mut again = follows.clone();
        assert_eq!(again.merge_hub(&list).counts, merge.counts, "{case}");
    }
    let (follows, merge) = merged(records.clone(), &confirmed);
    assert_eq!(state_of(&follows, &team("Gamma")), None);
    assert!(follows.is_active(&team("Beta FC")));
    assert_eq!(merge.counts.over, 0);
}

#[test]
fn the_counts_hold_only_numbers() {
    let records = vec![
        never_at(team("Alpha FC"), 0),
        at(team("Beta FC"), FollowState::Active, 2, HubMark::Held, 0),
    ];
    let list = [
        HubFollow::read(&wire("team", "beta fc", "active", 9, OTHER_FORM)),
        HubFollow::read(&wire("sport", "football", "active", 1, STAMP)),
        HubFollow::read(r#"{"kind":"channel","group":"","value":"Orbit Play"}"#),
        unreadable(),
    ];
    let (_, merge) = merged(records, &list);
    assert_eq!(
        merge.counts,
        HubCounts {
            over: 0,
            other: 2,
            unresolved: 1,
            unkept: 0,
            unreadable: 1,
        }
    );
    let shown = format!("{merge:?}");
    assert!(
        !shown.contains("Alpha") && !shown.contains("Beta"),
        "{shown}"
    );
}

// A POST's reply.

#[test]
fn a_reply_that_stored_what_was_sent_marks_it_held() {
    let sent = at(
        team("Alpha FC"),
        FollowState::Removed,
        4,
        HubMark::Pending,
        0,
    );
    let mut follows = Follows::new(vec![sent.clone()]).unwrap();
    assert_eq!(
        follows.acknowledge(std::slice::from_ref(&sent), &[item(&sent)]),
        acked(true)
    );
    assert_eq!(only(&follows), &held(&sent));
    // A second delivery changes nothing.
    assert_eq!(
        follows.acknowledge(std::slice::from_ref(&sent), &[item(&sent)]),
        acked(false)
    );
}

/// The owner unfollows while the POST of the Follow is in flight: the
/// reply is for the revision before, so the removal stays pending and is
/// sent next.
#[test]
fn a_removal_made_while_the_post_is_in_flight_stays_pending() {
    let mut follows = Follows::new(vec![never_at(team("Alpha FC"), 0)]).unwrap();
    let merge = follows.merge_hub(&[]);
    assert_eq!(
        follows.set(&team("Alpha FC"), FollowState::Removed, minutes(1)),
        Ok(true)
    );
    let removal = only(&follows).clone();
    assert_eq!(removal.revision().get(), 2);
    let stored: Vec<HubFollow> = merge.send.iter().map(item).collect();
    assert_eq!(follows.acknowledge(&merge.send, &stored), acked(false));
    assert_eq!(only(&follows), &removal);
    assert_eq!(removal.offer().unwrap().mark, HubMark::Pending);
    let next = follows.merge_hub(&stored);
    assert_eq!(next.send, [removal]);
}

#[test]
fn a_reply_holding_another_devices_winner_is_taken_whole() {
    let sent = at(
        team("Alpha FC"),
        FollowState::Active,
        3,
        HubMark::Pending,
        0,
    );
    let winner = at(
        team("ALPHA FC"),
        FollowState::Removed,
        5,
        HubMark::Held,
        -30,
    );
    let mut follows = Follows::new(vec![sent.clone()]).unwrap();
    assert_eq!(follows.acknowledge(&[sent], &[item(&winner)]), acked(true));
    assert_eq!(only(&follows), &winner);
}

#[test]
fn a_reply_winner_this_build_cannot_keep_leaves_the_record_as_it_is() {
    let sent = at(
        team("Alpha FC"),
        FollowState::Active,
        3,
        HubMark::Pending,
        0,
    );
    let mut follows = Follows::new(vec![sent.clone()]).unwrap();
    let unkeepable = HubFollow::read(&wire("team", "alpha fc", "active", 9, OTHER_FORM));
    assert_eq!(
        follows.acknowledge(std::slice::from_ref(&sent), &[unkeepable]),
        Ok(HubAcknowledged {
            changed: false,
            unrepresentable: 1,
        })
    );
    assert_eq!(only(&follows), &sent);
}

#[test]
fn a_reply_for_a_record_no_longer_held_adds_nothing() {
    let sent = at(
        team("Alpha FC"),
        FollowState::Active,
        3,
        HubMark::Pending,
        0,
    );
    let mut follows = Follows::default();
    assert_eq!(
        follows.acknowledge(std::slice::from_ref(&sent), &[item(&sent)]),
        acked(false)
    );
    assert!(follows.records().is_empty());
}

#[test]
fn a_reply_that_does_not_answer_what_was_sent_changes_nothing() {
    let alpha = at(
        team("Alpha FC"),
        FollowState::Active,
        3,
        HubMark::Pending,
        0,
    );
    let beta = at(
        team("Beta FC"),
        FollowState::Removed,
        2,
        HubMark::Pending,
        0,
    );
    let sent = [alpha.clone(), beta.clone()];
    let weaker = at(team("Beta FC"), FollowState::Active, 2, HubMark::Held, 0);
    let cases: Vec<(&str, Vec<HubFollow>)> = vec![
        ("one item short", vec![item(&alpha)]),
        (
            "one item too many",
            vec![item(&alpha), item(&beta), item(&beta)],
        ),
        ("out of place", vec![item(&beta), item(&alpha)]),
        (
            "another identity",
            vec![item(&alpha), item(&never(team("Gamma FC")))],
        ),
        (
            "a weaker version than was sent",
            vec![item(&alpha), item(&weaker)],
        ),
        ("an unreadable item", vec![item(&alpha), unreadable()]),
        (
            "an item of another kind",
            vec![item(&alpha), item(&never(phrase("Beta FC")))],
        ),
    ];
    for (case, stored) in cases {
        let mut follows = Follows::new(sent.to_vec()).unwrap();
        assert_eq!(
            follows.acknowledge(&sent, &stored),
            Err(ReplyMismatch),
            "{case}"
        );
        assert_eq!(follows.records(), sent, "{case}");
    }
}

/// The Hub answers by position, finding the row by its own key: a row
/// stored from older limits derives another identity here, and is taken in
/// place, leaving its record as it is, while the rest of the reply applies.
#[test]
fn a_row_this_build_cannot_keep_is_taken_in_place_whatever_it_derives_to() {
    let long = at(phrase("Long"), FollowState::Active, 1, HubMark::Pending, 0);
    let beta = at(
        team("Beta FC"),
        FollowState::Removed,
        2,
        HubMark::Pending,
        0,
    );
    let sent = [long.clone(), beta.clone()];
    let stored = [
        // The Hub's row won: a higher revision from another device.
        HubFollow::read(&wire("phrase", &"x".repeat(400), "active", 2, STAMP)),
        item(&beta),
    ];
    assert!(!stored[0].is_of(&long));
    let mut follows = Follows::new(sent.to_vec()).unwrap();
    assert_eq!(
        follows.acknowledge(&sent, &stored),
        Ok(HubAcknowledged {
            changed: true,
            unrepresentable: 1,
        })
    );
    assert_eq!(follows.records(), [long, held(&beta)]);
}

/// A row whose version is weaker than the one sent in its place, or a row
/// this build cannot keep of another kind, is not what the Hub answers:
/// the whole reply is refused, so the record beside it is not marked held
/// either.
#[test]
fn a_weaker_row_or_one_of_another_kind_refuses_the_reply() {
    let alpha = at(
        team("Alpha FC"),
        FollowState::Active,
        3,
        HubMark::Pending,
        0,
    );
    let beta = at(
        team("Beta FC"),
        FollowState::Removed,
        4,
        HubMark::Pending,
        0,
    );
    let sent = [alpha.clone(), beta.clone()];
    let refused = [
        ("weaker", wire("team", "Beta FC", "active", 2, OTHER_FORM)),
        // A revision written `1.0` is still revision 1, and compared.
        (
            "weaker, written 1.0",
            wire("team", "Beta FC", "removed", 1, STAMP)
                .replace("\"revision\":1", "\"revision\":1.0"),
        ),
        // A legacy value can hide its key, never its kind.
        (
            "of another kind",
            wire("phrase", &"x".repeat(400), "active", 5, STAMP),
        ),
    ];
    for (case, row) in refused {
        let mut follows = Follows::new(sent.to_vec()).unwrap();
        assert_eq!(
            follows.acknowledge(&sent, &[item(&alpha), HubFollow::read(&row)]),
            Err(ReplyMismatch),
            "{case}"
        );
        assert_eq!(follows.records(), sent, "{case}");
    }
    // The same long row of the sent kind is taken in place.
    let mut follows = Follows::new(sent.to_vec()).unwrap();
    let long = HubFollow::read(&wire("team", &"x".repeat(400), "active", 5, STAMP));
    assert_eq!(
        follows.acknowledge(&sent, &[item(&alpha), long]),
        Ok(HubAcknowledged {
            changed: true,
            unrepresentable: 1,
        })
    );
}

/// A record evicted and followed again while its POST was in flight is no
/// longer one a Hub was offered: it meets the Hub only through the first
/// offer of the next merge.
#[test]
fn a_reply_leaves_a_record_no_hub_was_offered_alone() {
    let sent = at(
        team("Alpha FC"),
        FollowState::Active,
        1,
        HubMark::Pending,
        0,
    );
    let again = never_at(team("Alpha FC"), 5);
    let winner = at(team("Alpha FC"), FollowState::Removed, 6, HubMark::Held, 3);
    for stored in [item(&sent), item(&winner)] {
        let mut follows = Follows::new(vec![again.clone()]).unwrap();
        assert_eq!(
            follows.acknowledge(std::slice::from_ref(&sent), &[stored]),
            acked(false)
        );
        assert_eq!(only(&follows), &again);
    }
}

// A new Follow at the bound.

#[test]
fn a_new_follow_at_the_bound_takes_the_place_of_the_oldest_held_tombstone() {
    let mut records: Vec<Follow> = numbered("Alpha", 497)
        .map(|target| never_at(target, 0))
        .collect();
    // Two equally old tombstones: the first by identity gives way.
    records.push(at(
        team("Gamma 2"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -60,
    ));
    records.push(at(
        team("Gamma 1"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -60,
    ));
    records.push(at(
        team("Gamma 0"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -30,
    ));
    let mut follows = Follows::new(records.clone()).unwrap();
    assert_eq!(
        follows.set(&team("Beta FC"), FollowState::Active, now()),
        Ok(true)
    );
    assert_eq!(follows.records().len(), Follows::MAX);
    assert_eq!(state_of(&follows, &team("Gamma 1")), None);
    assert_eq!(
        state_of(&follows, &team("Gamma 2")),
        Some(FollowState::Removed)
    );
    assert!(follows.is_active(&team("Beta FC")));
    assert_eq!(
        follows.set(&team("Beta FC 2"), FollowState::Active, now()),
        Ok(true)
    );
    assert_eq!(state_of(&follows, &team("Gamma 2")), None);
    assert_eq!(
        follows.set(&team("Beta FC 3"), FollowState::Active, now()),
        Ok(true)
    );
    assert_eq!(state_of(&follows, &team("Gamma 0")), None);
    let before = follows.clone();
    assert_eq!(
        follows.set(&team("Beta FC 4"), FollowState::Active, now()),
        Err(FollowEditError::Full)
    );
    assert_eq!(follows, before);
}

#[test]
fn a_pending_tombstone_or_a_sport_never_gives_way() {
    let mut records: Vec<Follow> = numbered("Alpha", 498)
        .map(|target| never_at(target, 0))
        .collect();
    records.push(at(
        team("Gamma"),
        FollowState::Removed,
        2,
        HubMark::Pending,
        -600,
    ));
    records.push(record(
        sport("orbit_ball"),
        FollowState::Removed,
        2,
        HubMark::Held,
    ));
    let mut follows = Follows::new(records.clone()).unwrap();
    assert_eq!(
        follows.set(&team("Beta FC"), FollowState::Active, now()),
        Err(FollowEditError::Full)
    );
    assert_eq!(follows.records(), records);
}

// Two or three devices and a Hub.

/// One row of the Hub's table, with its fields as text, as the Hub stores
/// and compares them. It is found by its own key, which need not be what
/// its value derives to (a row from older limits).
#[derive(Clone, Debug, PartialEq)]
struct Row {
    kind: &'static str,
    value: String,
    state: &'static str,
    revision: u64,
    updated_at: String,
}

impl Row {
    fn of(follow: &Follow) -> Self {
        Self {
            kind: match follow.target() {
                FollowTarget::Team(_) => "team",
                FollowTarget::Phrase(_) => "phrase",
                _ => panic!("only teams and titles"),
            },
            value: follow.value().to_owned(),
            state: match follow.state() {
                FollowState::Active => "active",
                FollowState::Removed => "removed",
            },
            revision: follow.revision().get(),
            updated_at: follow.updated_at().as_str().to_owned(),
        }
    }

    fn item(&self) -> HubFollow {
        HubFollow::read(&wire(
            self.kind,
            &self.value,
            self.state,
            self.revision,
            &self.updated_at,
        ))
    }
}

/// The Hub's merge, as `hub/src/follows.ts` runs it: every posted item
/// merged by its key, when the `WHERE` says so, and then each item's row
/// read back by that key, in order.
#[derive(Default)]
struct Hub {
    rows: std::collections::BTreeMap<Identity, Row>,
}

impl Hub {
    fn list(&self) -> Vec<HubFollow> {
        self.rows.values().map(Row::item).collect()
    }

    fn post(&mut self, sent: &[Follow]) -> Vec<HubFollow> {
        for follow in sent {
            let offered = Row::of(follow);
            let row = (self.rows.entry(follow.identity.clone())).or_insert_with(|| offered.clone());
            if replaces(&offered, row) {
                *row = offered;
            }
        }
        (sent.iter())
            .map(|follow| self.rows[&follow.identity].item())
            .collect()
    }

    fn row(&self, target: &FollowTarget) -> Option<&Row> {
        self.rows.get(&target.identity())
    }

    fn active(&self, target: &FollowTarget) -> bool {
        self.row(target).is_some_and(|row| row.state == "active")
    }
}

/// The `WHERE` of the Hub's upsert, written out on the row's text as the
/// SQL has it rather than through the order under test, so the two cannot
/// share a mistake.
fn replaces(excluded: &Row, row: &Row) -> bool {
    excluded.revision > row.revision
        || (excluded.revision == row.revision
            && ((excluded.state == "removed" && row.state == "active")
                || (excluded.state == row.state
                    && (excluded.updated_at > row.updated_at
                        || (excluded.updated_at == row.updated_at && excluded.value > row.value)))))
}

/// One round: the list, the merge, and a POST of what it says to send.
fn round(device: &mut Follows, hub: &mut Hub) {
    let merge = device.merge_hub(&hub.list());
    if !merge.send.is_empty() {
        let stored = hub.post(&merge.send);
        assert_eq!(device.acknowledge(&merge.send, &stored), acked(true));
    }
}

/// Every device holds exactly what the Hub holds of each name it has a
/// record of, held, and every Follow the Hub holds.
fn assert_agree(devices: &[&Follows], hub: &Hub, why: &str) {
    for (index, device) in devices.iter().enumerate() {
        for record in device.records() {
            let row = hub.rows.get(&record.identity);
            assert_eq!(row, Some(&Row::of(record)), "{why}: device {index}");
            assert_eq!(
                record.offer().map(|offer| offer.mark),
                Some(HubMark::Held),
                "{why}: device {index}"
            );
        }
        for (identity, row) in &hub.rows {
            if row.state == "active" {
                assert!(device.find(identity).is_some(), "{why}: device {index}");
            }
        }
    }
}

/// Runs a round on each device in `order`, twice over, as rounds may fall.
fn settle(devices: &mut [Follows], hub: &mut Hub, order: &[usize]) {
    for _ in 0..2 {
        for &index in order {
            round(&mut devices[index], hub);
        }
    }
}

fn orders(count: usize) -> Vec<Vec<usize>> {
    match count {
        2 => vec![vec![0, 1], vec![1, 0]],
        _ => vec![vec![0, 1, 2], vec![2, 1, 0], vec![1, 2, 0]],
    }
}

#[test]
fn a_removal_reaches_the_other_device_and_a_follow_there_wins_by_revision() {
    for order in orders(2) {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(devices[1].is_active(&team("Alpha FC")));
        devices[0]
            .set(&team("Alpha FC"), FollowState::Removed, minutes(10))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(!devices[1].is_active(&team("Alpha FC")));
        // The other device keeps the tombstone, so following again there
        // advances past it, though its clock runs an hour slow.
        devices[1]
            .set(&team("Alpha FC"), FollowState::Active, minutes(20 - 60))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(hub.active(&team("Alpha FC")), "{order:?}");
        assert!(devices[0].is_active(&team("Alpha FC")), "{order:?}");
        assert_agree(&[&devices[0], &devices[1]], &hub, &format!("{order:?}"));
    }
}

#[test]
fn a_follow_from_a_device_that_never_synced_meets_a_removal_on_the_hub_once_by_clock() {
    for order in orders(2) {
        let start = |devices: &mut [Follows; 2], hub: &mut Hub| {
            devices[0]
                .set(&team("Alpha FC"), FollowState::Active, minutes(-120))
                .unwrap();
            round(&mut devices[0], hub);
            devices[0]
                .set(&team("Alpha FC"), FollowState::Removed, minutes(0))
                .unwrap();
            round(&mut devices[0], hub);
        };
        // Followed after the removal: the Follow wins.
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        start(&mut devices, &mut hub);
        devices[1]
            .set(&team("ALPHA FC"), FollowState::Active, minutes(60))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(hub.active(&team("Alpha FC")), "{order:?}");
        assert!(devices[0].is_active(&team("Alpha FC")), "{order:?}");
        assert_agree(
            &[&devices[0], &devices[1]],
            &hub,
            &format!("later {order:?}"),
        );

        // Followed before the removal: the removal wins and its tombstone
        // stays, so a second press wins whatever the clock says.
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        start(&mut devices, &mut hub);
        devices[1]
            .set(&team("ALPHA FC"), FollowState::Active, minutes(-60))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(!hub.active(&team("Alpha FC")), "{order:?}");
        assert_eq!(
            state_of(&devices[1], &team("Alpha FC")),
            Some(FollowState::Removed)
        );
        assert_agree(
            &[&devices[0], &devices[1]],
            &hub,
            &format!("earlier {order:?}"),
        );
        devices[1]
            .set(&team("Alpha FC"), FollowState::Active, minutes(-59))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert!(hub.active(&team("Alpha FC")), "{order:?}");
        assert!(devices[0].is_active(&team("Alpha FC")), "{order:?}");
        assert_agree(
            &[&devices[0], &devices[1]],
            &hub,
            &format!("again {order:?}"),
        );
    }
}

#[test]
fn a_recreated_hub_database_gets_back_follows_and_removals() {
    for order in orders(3) {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        devices[0]
            .set(&team("Beta FC"), FollowState::Active, minutes(0))
            .unwrap();
        settle(&mut devices, &mut hub, &[0, 1, 2]);
        // Device 2 is away while Beta FC is removed.
        devices[0]
            .set(&team("Beta FC"), FollowState::Removed, minutes(10))
            .unwrap();
        settle(&mut devices, &mut hub, &[0, 1]);
        assert!(devices[2].is_active(&team("Beta FC")));
        // The Hub's database is recreated empty.
        let mut hub = Hub::default();
        settle(&mut devices, &mut hub, &order);
        assert!(hub.active(&team("Alpha FC")), "{order:?}");
        // Device 2 may post Beta FC first, at the revision it held; the
        // tombstone's higher revision wins as soon as a device carrying it
        // has synced, and device 2 takes it.
        assert!(!hub.active(&team("Beta FC")), "{order:?}");
        assert!(!devices[2].is_active(&team("Beta FC")), "{order:?}");
        assert_agree(
            &[&devices[0], &devices[1], &devices[2]],
            &hub,
            &format!("{order:?}"),
        );
    }
}

#[test]
fn a_press_during_a_post_in_flight_is_sent_next_and_wins() {
    let mut hub = Hub::default();
    let mut devices = [Follows::default(), Follows::default()];
    devices[0]
        .set(&team("Alpha FC"), FollowState::Active, minutes(0))
        .unwrap();
    let merge = devices[0].merge_hub(&hub.list());
    let stored = hub.post(&merge.send);
    // The press lands before the reply is applied.
    devices[0]
        .set(&team("Alpha FC"), FollowState::Removed, minutes(1))
        .unwrap();
    assert_eq!(devices[0].acknowledge(&merge.send, &stored), acked(false));
    round(&mut devices[1], &mut hub);
    assert!(devices[1].is_active(&team("Alpha FC")));
    settle(&mut devices, &mut hub, &[0, 1]);
    assert!(!hub.active(&team("Alpha FC")));
    assert!(!devices[1].is_active(&team("Alpha FC")));
    assert_agree(&[&devices[0], &devices[1]], &hub, "in flight");
}

/// A known limit, pinned: a Follow made and removed on a device before its
/// first read leaves no record there, so another device's Follow of that
/// name arrives and is shown. That unfollow was of something this device
/// never knew the Hub held; keeping it would need a tombstone for a Follow
/// no Hub was offered, which the file has no shape for.
#[test]
fn a_follow_made_and_removed_before_the_first_read_leaves_nothing_to_stop_another_devices() {
    let mut hub = Hub::default();
    let mut devices = [Follows::default(), Follows::default()];
    devices[1]
        .set(&team("Alpha FC"), FollowState::Active, minutes(0))
        .unwrap();
    round(&mut devices[1], &mut hub);
    devices[0]
        .set(&team("Alpha FC"), FollowState::Active, minutes(5))
        .unwrap();
    devices[0]
        .set(&team("Alpha FC"), FollowState::Removed, minutes(6))
        .unwrap();
    assert!(devices[0].records().is_empty());
    round(&mut devices[0], &mut hub);
    assert!(devices[0].is_active(&team("Alpha FC")));
    assert_agree(&[&devices[0], &devices[1]], &hub, "known limit");
}

/// The Hub's database recreated empty, with device 0 holding a removal at
/// revision 2 and device 1 a later Follow of that name no Hub was offered.
/// This is the one clock rule meeting a Hub that forgot, and the order of
/// the first rounds decides:
///
/// - device 1 first: its Follow is offered at revision 1 against nothing;
///   device 0's removal at revision 2 then beats it. Removed.
/// - device 0 first: its removal is posted again; device 1's Follow then
///   meets it by clock, is later, and is offered at revision 3. Followed.
///
/// Either way every device and the Hub agree.
#[test]
fn a_recreated_hub_meets_a_follow_no_hub_was_offered_by_the_order_of_rounds() {
    for (order, followed) in [([1, 0], false), ([0, 1], true)] {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(-120))
            .unwrap();
        round(&mut devices[0], &mut hub);
        devices[0]
            .set(&team("Alpha FC"), FollowState::Removed, minutes(-60))
            .unwrap();
        round(&mut devices[0], &mut hub);
        devices[1]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        let mut hub = Hub::default();
        settle(&mut devices, &mut hub, &order);
        assert_eq!(hub.active(&team("Alpha FC")), followed, "{order:?}");
        assert_eq!(devices[0].is_active(&team("Alpha FC")), followed);
        assert_agree(&[&devices[0], &devices[1]], &hub, &format!("{order:?}"));
    }
}

/// Device 1 posts a higher revision between device 0's read and its POST:
/// the Hub keeps device 1's, and device 0 takes it from the reply.
#[test]
fn overlapping_rounds_take_the_winner_from_the_reply() {
    let mut hub = Hub::default();
    let mut devices = [Follows::default(), Follows::default()];
    devices[0]
        .set(&team("Alpha FC"), FollowState::Active, minutes(0))
        .unwrap();
    settle(&mut devices, &mut hub, &[0, 1]);
    devices[0]
        .set(&team("Alpha FC"), FollowState::Removed, minutes(10))
        .unwrap();
    let merge = devices[0].merge_hub(&hub.list());
    devices[1]
        .set(&team("Alpha FC"), FollowState::Removed, minutes(11))
        .unwrap();
    devices[1]
        .set(&team("Alpha FC"), FollowState::Active, minutes(12))
        .unwrap();
    round(&mut devices[1], &mut hub);
    let stored = hub.post(&merge.send);
    assert_eq!(devices[0].acknowledge(&merge.send, &stored), acked(true));
    assert!(devices[0].is_active(&team("Alpha FC")));
    assert_eq!(only(&devices[0]).revision().get(), 3);
    assert_agree(&[&devices[0], &devices[1]], &hub, "overlap");
}

#[test]
fn one_name_followed_on_two_devices_that_never_synced_is_one_follow() {
    for order in orders(2) {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        devices[1]
            .set(&team("ALPHA  FC"), FollowState::Active, minutes(5))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        assert_eq!(hub.rows.len(), 1);
        assert!(hub.active(&team("Alpha FC")), "{order:?}");
        assert_agree(&[&devices[0], &devices[1]], &hub, &format!("{order:?}"));
    }
}

/// A round that wrote its `prepare` and then lost its POST, or the POST's
/// reply, leaves the record offered: the unfollow after it is a tombstone
/// at revision 2, and the next round puts that removal on the Hub.
#[test]
fn a_round_lost_after_prepare_then_a_press_then_a_full_round() {
    for (case, reached) in [("POST lost", false), ("reply lost", true)] {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        let merge = devices[0].merge_hub(&hub.list());
        assert_eq!(merge.send.len(), 1);
        if reached {
            hub.post(&merge.send);
            assert!(hub.active(&team("Alpha FC")), "{case}");
        }
        devices[0]
            .set(&team("Alpha FC"), FollowState::Removed, minutes(1))
            .unwrap();
        let removal = at(
            team("Alpha FC"),
            FollowState::Removed,
            2,
            HubMark::Pending,
            1,
        );
        assert_eq!(only(&devices[0]), &removal, "{case}");
        // One round is enough: the removal is on the Hub and held here
        // before the other device has synced at all.
        round(&mut devices[0], &mut hub);
        assert_eq!(
            hub.row(&team("Alpha FC")),
            Some(&Row::of(&removal)),
            "{case}"
        );
        assert_eq!(only(&devices[0]), &held(&removal), "{case}");
        round(&mut devices[1], &mut hub);
        assert_eq!(
            hub.row(&team("Alpha FC")),
            Some(&Row::of(&removal)),
            "{case}"
        );
        assert_eq!(only(&devices[0]), &held(&removal), "{case}");
        // A removal is not added where there is no record of it.
        assert!(devices[1].records().is_empty(), "{case}");
        assert_agree(&[&devices[0], &devices[1]], &hub, case);
    }
}

#[test]
fn a_round_with_nothing_changed_changes_nothing_and_sends_nothing() {
    let mut hub = Hub::default();
    let mut devices = [Follows::default(), Follows::default()];
    devices[0]
        .set(&team("Alpha FC"), FollowState::Active, minutes(0))
        .unwrap();
    devices[0]
        .set(&phrase("Orbit Cup"), FollowState::Active, minutes(0))
        .unwrap();
    settle(&mut devices, &mut hub, &[0, 1]);
    devices[1]
        .set(&phrase("Orbit Cup"), FollowState::Removed, minutes(5))
        .unwrap();
    settle(&mut devices, &mut hub, &[1, 0]);
    for device in &mut devices {
        let before = device.clone();
        let merge = device.merge_hub(&hub.list());
        assert!(!merge.changed && merge.send.is_empty());
        assert_eq!(merge.counts, HubCounts::default());
        assert_eq!(*device, before);
    }
}

/// Both devices full: a new Follow on one takes the place of its oldest
/// held tombstone, and on the other the pulled Follow takes the place of
/// the same removal, which the Hub keeps.
#[test]
fn two_full_devices_agree_at_the_bound() {
    let mut hub = Hub::default();
    let mut records: Vec<Follow> = numbered("Alpha", 498)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
        .collect();
    records.push(at(
        team("Gamma 0"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -60,
    ));
    records.push(at(
        team("Gamma 1"),
        FollowState::Removed,
        2,
        HubMark::Held,
        -30,
    ));
    hub.post(&records);
    let mut devices = [
        Follows::new(records.clone()).unwrap(),
        Follows::new(records).unwrap(),
    ];
    devices[0]
        .set(&team("Beta FC"), FollowState::Active, minutes(0))
        .unwrap();
    settle(&mut devices, &mut hub, &[0, 1]);
    for device in &devices {
        assert_eq!(device.records().len(), Follows::MAX);
        assert!(device.is_active(&team("Beta FC")));
        assert_eq!(state_of(device, &team("Gamma 0")), None);
        assert_eq!(
            state_of(device, &team("Gamma 1")),
            Some(FollowState::Removed)
        );
    }
    assert!(hub.row(&team("Gamma 0")).is_some());
    assert_agree(&[&devices[0], &devices[1]], &hub, "bound");
}

/// One round as [`round`] runs it, saying what was posted and what the
/// reply did.
fn posted_round(
    device: &mut Follows,
    hub: &mut Hub,
) -> (usize, Option<Result<HubAcknowledged, ReplyMismatch>>) {
    let merge = device.merge_hub(&hub.list());
    if merge.send.is_empty() {
        return (0, None);
    }
    let stored = hub.post(&merge.send);
    (
        merge.send.len(),
        Some(device.acknowledge(&merge.send, &stored)),
    )
}

/// The Hub holds the key `long` with a 400-byte value from older limits,
/// active at revision 1; the device follows `Long` and `Beta FC`. The Hub
/// finds `Long` by that key, which is not on the wire.
///
/// - The row is older: the first POST replaces it, and the record is held.
/// - The row is later: it stays, `Long` is posted again each round and
///   answered by a row this build cannot keep, while `Beta FC` is held in
///   the first. An unfollow, at revision 2, then beats the row and
///   everything settles.
#[test]
fn a_row_from_older_limits_meets_a_device_following_that_name() {
    let legacy = |offset: i64| {
        let mut hub = Hub::default();
        hub.rows.insert(
            Identity {
                kind: Kind::Phrase,
                group: String::new(),
                key: "long".to_owned(),
            },
            Row {
                kind: "phrase",
                value: "x".repeat(400),
                state: "active",
                revision: 1,
                updated_at: stamp_at(offset).as_str().to_owned(),
            },
        );
        let mut device = Follows::default();
        for target in [phrase("Long"), team("Beta FC")] {
            device
                .set(&target, FollowState::Active, minutes(0))
                .unwrap();
        }
        (hub, device)
    };
    let answered = |changed, unrepresentable| {
        Some(Ok(HubAcknowledged {
            changed,
            unrepresentable,
        }))
    };

    let (mut hub, mut device) = legacy(-60);
    assert_eq!(posted_round(&mut device, &mut hub), (2, answered(true, 0)));
    assert_eq!(hub.row(&phrase("Long")).unwrap().value, "Long");
    assert_eq!(posted_round(&mut device, &mut hub), (0, None));
    assert_agree(&[&device], &hub, "older row");

    let (mut hub, mut device) = legacy(60);
    assert_eq!(posted_round(&mut device, &mut hub), (2, answered(true, 1)));
    assert_eq!(
        device
            .find(&team("Beta FC").identity())
            .map(|at| device.records()[at].offer().unwrap().mark),
        Some(HubMark::Held)
    );
    for _ in 0..3 {
        assert_eq!(posted_round(&mut device, &mut hub), (1, answered(false, 1)));
        assert_eq!(hub.row(&phrase("Long")).unwrap().value.len(), 400);
    }
    device
        .set(&phrase("Long"), FollowState::Removed, minutes(1))
        .unwrap();
    assert_eq!(posted_round(&mut device, &mut hub), (1, answered(true, 0)));
    assert_eq!(
        hub.row(&phrase("Long")),
        Some(&Row::of(&at(
            phrase("Long"),
            FollowState::Removed,
            2,
            HubMark::Held,
            1,
        )))
    );
    assert_eq!(posted_round(&mut device, &mut hub), (0, None));
    assert_agree(&[&device], &hub, "later row");
}

/// The limit of recovery, pinned. Two full devices learn a removal and
/// give its tombstone up to admit a pulled Follow; a third, offline, still
/// holds the Follow from before. The Hub is recreated empty and all three
/// sync: the name is followed again everywhere. The last copy of the
/// removal was given up for room, by decision.
#[test]
fn a_removal_given_up_for_room_is_not_recovered_by_a_recreated_hub() {
    let mut records: Vec<Follow> = numbered("Alpha", 498)
        .map(|target| at(target, FollowState::Active, 1, HubMark::Held, 0))
        .collect();
    records.push(at(
        team("Beta FC"),
        FollowState::Active,
        1,
        HubMark::Held,
        0,
    ));
    // A newer tombstone, so the removal of Beta FC is the one to give way.
    records.push(at(
        team("Gamma FC"),
        FollowState::Removed,
        2,
        HubMark::Held,
        60,
    ));
    let mut hub = Hub::default();
    hub.post(&records);
    let mut devices = [
        Follows::new(records.clone()).unwrap(),
        Follows::new(records.clone()).unwrap(),
        Follows::new(records).unwrap(),
    ];
    devices[0]
        .set(&team("Beta FC"), FollowState::Removed, minutes(10))
        .unwrap();
    settle(&mut devices, &mut hub, &[0, 1]);
    // Another device follows Orbit Cup.
    hub.post(&[at(
        phrase("Orbit Cup"),
        FollowState::Active,
        1,
        HubMark::Held,
        20,
    )]);
    settle(&mut devices, &mut hub, &[0, 1]);
    for device in &devices[..2] {
        assert_eq!(device.records().len(), Follows::MAX);
        assert!(device.is_active(&phrase("Orbit Cup")));
        assert_eq!(state_of(device, &team("Beta FC")), None);
    }
    assert!(devices[2].is_active(&team("Beta FC")));

    let mut hub = Hub::default();
    for _ in 0..2 {
        settle(&mut devices, &mut hub, &[0, 1, 2]);
    }
    assert!(hub.active(&team("Beta FC")));
    for device in &devices {
        assert!(device.is_active(&team("Beta FC")));
        assert!(device.is_active(&phrase("Orbit Cup")));
    }
    assert_agree(&[&devices[0], &devices[1], &devices[2]], &hub, "recreated");
}

/// Two synced devices remove one Follow offline, at the same revision with
/// different stamps: the later stamp wins, whichever device syncs first.
#[test]
fn one_follow_removed_on_two_devices_offline_has_one_winner() {
    for order in orders(2) {
        let mut hub = Hub::default();
        let mut devices = [Follows::default(), Follows::default()];
        devices[0]
            .set(&team("Alpha FC"), FollowState::Active, minutes(0))
            .unwrap();
        settle(&mut devices, &mut hub, &[0, 1]);
        devices[0]
            .set(&team("Alpha FC"), FollowState::Removed, minutes(10))
            .unwrap();
        devices[1]
            .set(&team("Alpha FC"), FollowState::Removed, minutes(20))
            .unwrap();
        settle(&mut devices, &mut hub, &order);
        let winner = at(team("Alpha FC"), FollowState::Removed, 2, HubMark::Held, 20);
        assert_eq!(
            hub.row(&team("Alpha FC")),
            Some(&Row::of(&winner)),
            "{order:?}"
        );
        for device in &devices {
            assert_eq!(only(device), &winner, "{order:?}");
        }
        assert_agree(&[&devices[0], &devices[1]], &hub, &format!("{order:?}"));
    }
}
