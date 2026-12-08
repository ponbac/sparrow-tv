use chrono::{DateTime, TimeDelta, Utc};

use super::*;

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
    // Tombstones count toward the bound.
    let tombstones = (0..Follows::MAX)
        .map(|index| {
            record(
                team(&format!("Alpha {index}")),
                FollowState::Removed,
                2,
                HubMark::Held,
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
