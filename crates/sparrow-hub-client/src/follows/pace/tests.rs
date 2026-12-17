use std::time::{Duration, Instant};

use super::{FOLLOWS_FIRST_WAIT, FOLLOWS_IDLE, FOLLOWS_PRESS_WAIT, FollowsPace, FollowsTicket};
use crate::{
    FollowsCounts, HubActivity, HubError, HubPermit, HubRevision, HubSetup, HubState,
    follows::{FollowsPermit, FollowsRan, RoundEnd},
    pace::Passed,
    transport::{Failure, LONGEST_RETRY},
};

const SECOND: Duration = Duration::from_secs(1);

fn leave(revision: u64) -> FollowsPermit {
    FollowsPermit(HubPermit {
        revision: HubRevision(revision),
        cleared: 0,
    })
}

fn state(follows: Option<FollowsPermit>, last_contact: Option<Instant>) -> HubState {
    HubState {
        setup: HubSetup::Off,
        activity: HubActivity::Idle,
        revision: HubRevision(1),
        permit: follows.map(|follows| follows.0),
        history: None,
        follows,
        follows_sync: None,
        sharing: None,
        received: None,
    }
    .with_contact(last_contact)
}

/// A pace following leave `permit`, with the first catalog and Follows in
/// at `now`.
fn ready(permit: FollowsPermit, now: Instant) -> FollowsPace {
    let mut pace = FollowsPace::default();
    pace.follow(&state(Some(permit), None), now);
    pace.catalog_ready(now);
    pace.follows_ready(true);
    pace
}

fn round(outcome: RoundEnd) -> Option<FollowsRan> {
    Some(FollowsRan::Round(Passed {
        outcome,
        contact_began: None,
        contact_ended: None,
    }))
}

const SYNCED: RoundEnd = RoundEnd::Synced(FollowsCounts {
    over: 0,
    other: 0,
    unresolved: 0,
    unkept: 0,
    unreadable: 0,
    unrepresentable: 0,
});
const FAILED: RoundEnd = RoundEnd::Failed { wait: None };

/// Fires at `at` and ends the round there with `outcome`.
fn ran(pace: &mut FollowsPace, at: Instant, outcome: RoundEnd) -> FollowsTicket {
    let ticket = pace.fired(at).expect("a round is due");
    pace.completed(ticket, round(outcome), at);
    ticket
}

/// As [`ran`], for a round whose GET went out with `contact` the last
/// successful check, as one does after a Test.
fn ran_since(pace: &mut FollowsPace, at: Instant, outcome: RoundEnd, contact: Instant) {
    let ticket = pace.fired(at).expect("a round is due");
    let passed = Passed {
        outcome,
        contact_began: Some(contact),
        contact_ended: Some(contact),
    };
    pace.completed(ticket, Some(FollowsRan::Round(passed)), at);
}

#[test]
fn nothing_is_due_without_leave_before_the_first_catalog_or_without_follows() {
    let now = Instant::now();
    let mut pace = FollowsPace::default();
    pace.catalog_ready(now);
    pace.follows_ready(true);
    pace.pressed(now);
    assert_eq!(pace.due(), None, "no leave");

    let mut pace = FollowsPace::default();
    pace.follow(&state(Some(leave(1)), None), now);
    pace.follows_ready(true);
    assert_eq!(pace.due(), None, "no catalog yet");
    pace.catalog_ready(now);
    assert_eq!(pace.due(), Some(now + FOLLOWS_FIRST_WAIT));

    pace.follows_ready(false);
    assert_eq!(pace.due(), None, "Follows loading or off: no timer");
    assert_eq!(pace.fired(now + FOLLOWS_IDLE), None);
    pace.follows_ready(true);
    assert_eq!(pace.due(), Some(now + FOLLOWS_FIRST_WAIT));

    pace.follow(&state(None, None), now);
    assert_eq!(pace.due(), None, "leave withdrawn: no timer");
}

#[test]
fn after_a_round_the_next_is_two_hours_later_and_none_sooner() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    assert_eq!(pace.fired(start + FOLLOWS_FIRST_WAIT - SECOND), None);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, SYNCED);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));
    assert_eq!(pace.fired(first + FOLLOWS_IDLE - SECOND), None);
    ran(&mut pace, first + FOLLOWS_IDLE, SYNCED);
    assert_eq!(pace.due(), Some(first + 2 * FOLLOWS_IDLE));
}

#[test]
fn a_burst_of_presses_makes_one_round_thirty_seconds_after_the_last() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, SYNCED);
    for second in 0..10 {
        pace.pressed(first + second * SECOND);
    }
    let last = first + 9 * SECOND;
    assert_eq!(pace.due(), Some(last + FOLLOWS_PRESS_WAIT));
    ran(&mut pace, last + FOLLOWS_PRESS_WAIT, SYNCED);
    assert_eq!(
        pace.due(),
        Some(last + FOLLOWS_PRESS_WAIT + FOLLOWS_IDLE),
        "the presses were taken in"
    );
}

/// A press never moves a round due sooner: here the first.
#[test]
fn a_press_moves_no_round_due_sooner() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    pace.pressed(start);
    assert_eq!(pace.due(), Some(start + FOLLOWS_FIRST_WAIT));
}

/// A press while a round is out makes the next due thirty seconds after
/// it, or at the round's end if that is later; and no timer runs while
/// the round is out.
#[test]
fn a_press_during_a_round_is_sent_within_thirty_seconds_of_its_end() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    let ticket = pace.fired(first).unwrap();
    pace.pressed(first + SECOND);
    assert_eq!(pace.due(), None, "no timer while a round is out");
    let end = first + 10 * SECOND;
    pace.completed(ticket, round(SYNCED), end);
    assert_eq!(pace.due(), Some(first + SECOND + FOLLOWS_PRESS_WAIT));

    let ticket = pace.fired(first + SECOND + FOLLOWS_PRESS_WAIT).unwrap();
    let later = first + 5 * FOLLOWS_PRESS_WAIT;
    pace.pressed(later);
    pace.completed(ticket, round(SYNCED), later);
    assert!(pace.due().unwrap() <= later + FOLLOWS_PRESS_WAIT);
}

/// A failed round backs off, a storage failure here as one at the Hub,
/// and a stated wait shorter than the backoff does not shorten it.
#[test]
fn a_failed_round_backs_off_and_honors_a_stated_wait_whole() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let mut at = start + FOLLOWS_FIRST_WAIT;
    let brief = RoundEnd::Failed {
        wait: Some(5 * SECOND),
    };
    for (wait, outcome) in [(30, FAILED), (60, RoundEnd::Storage), (120, brief)] {
        ran(&mut pace, at, outcome);
        assert_eq!(pace.due(), Some(at + wait * SECOND), "{outcome:?}");
        at += wait * SECOND;
    }
    let stated = Duration::from_secs(5 * 60 * 60);
    ran(&mut pace, at, RoundEnd::Failed { wait: Some(stated) });
    assert_eq!(pace.due(), Some(at + stated), "not clamped to 30 minutes");
    at += stated;
    pace.pressed(at - SECOND);
    assert_eq!(pace.due(), Some(at), "a press waits for the backoff");
    ran(&mut pace, at, SYNCED);
    assert_eq!(pace.due(), Some(at + FOLLOWS_IDLE));
    ran(&mut pace, at + FOLLOWS_IDLE, FAILED);
    assert_eq!(
        pace.due(),
        Some(at + FOLLOWS_IDLE + 30 * SECOND),
        "a round that went through ends the backoff"
    );
}

/// A list longer than the device reads is no failure: nothing asked
/// sooner would change it, a press neither. A check that succeeds, as
/// Test, still makes a round due at once, and a round that went through
/// lets presses in again.
#[test]
fn a_list_over_the_cap_waits_the_idle_interval_whatever_is_pressed() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, RoundEnd::Over);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));
    pace.pressed(first + SECOND);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE), "a press");

    let tested = first + 60 * SECOND;
    pace.follow(&state(Some(leave(1)), Some(tested)), tested);
    assert!(pace.due() <= Some(tested), "Test");
    ran_since(&mut pace, tested, SYNCED, tested);
    pace.pressed(tested + SECOND);
    assert_eq!(pace.due(), Some(tested + SECOND + FOLLOWS_PRESS_WAIT));

    // A list over the cap ends a backoff, as a round that went through.
    let at = tested + SECOND + FOLLOWS_PRESS_WAIT;
    ran_since(&mut pace, at, FAILED, tested);
    ran_since(&mut pace, at + 30 * SECOND, FAILED, tested);
    ran_since(&mut pace, at + 90 * SECOND, RoundEnd::Over, tested);
    let at = at + 90 * SECOND + FOLLOWS_IDLE;
    ran_since(&mut pace, at, FAILED, tested);
    assert_eq!(pace.due(), Some(at + 30 * SECOND));
}

/// A check that succeeded after a round's GET went out, as a Test pressed
/// while it ran, makes one more round due at once, whichever the driver
/// took in first; one from before the GET does not.
#[test]
fn a_check_after_the_get_brings_one_more_round_in_either_order() {
    for state_first in [false, true] {
        for outcome in [SYNCED, RoundEnd::Over, FAILED] {
            let start = Instant::now();
            let mut pace = ready(leave(1), start);
            let first = start + FOLLOWS_FIRST_WAIT;
            let ticket = pace.fired(first).unwrap();
            let tested = first + SECOND;
            let end = first + 2 * SECOND;
            if state_first {
                pace.follow(&state(Some(leave(1)), Some(tested)), tested);
            }
            let passed = Passed {
                outcome,
                contact_began: Some(start),
                contact_ended: Some(tested),
            };
            pace.completed(ticket, Some(FollowsRan::Round(passed)), end);
            assert_eq!(pace.due(), Some(end), "{state_first} {outcome:?}");
            let ticket = pace.fired(end).unwrap();
            let passed = Passed {
                outcome: SYNCED,
                contact_began: Some(tested),
                contact_ended: Some(tested),
            };
            pace.completed(ticket, Some(FollowsRan::Round(passed)), end);
            assert_eq!(pace.due(), Some(end + FOLLOWS_IDLE), "only one more");
        }
    }
}

#[test]
fn a_check_that_succeeds_makes_a_round_due_at_once() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, SYNCED);
    let tested = first + 60 * SECOND;
    pace.follow(&state(Some(leave(1)), Some(tested)), tested);
    assert_eq!(pace.due(), Some(tested), "Test on the same permit");

    // A Save gives new leave: the first wait again.
    let saved = tested + SECOND;
    pace.follow(&state(Some(leave(2)), Some(tested)), saved);
    assert_eq!(pace.due(), Some(saved + FOLLOWS_FIRST_WAIT));
}

/// The first round of a run asks for a check when none succeeded; its
/// success makes the round due at once, and its failure backs off.
#[test]
fn a_check_asked_for_by_the_driver_is_weighed_like_a_round() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    let ticket = pace.fired(first).unwrap();
    pace.completed(
        ticket,
        Some(FollowsRan::Checked(Err(HubError::Unreachable.into()))),
        first,
    );
    assert_eq!(pace.due(), Some(first + 30 * SECOND));
    let again = first + 30 * SECOND;
    let ticket = pace.fired(again).unwrap();
    pace.completed(ticket, Some(FollowsRan::Checked(Ok(again))), again);
    assert_eq!(pace.due(), Some(again));
}

/// A check the driver asked for that failed while another succeeded, as
/// a Test, is followed by a round at once, whichever the driver took in
/// first.
#[test]
fn a_check_that_fails_beside_one_that_succeeds_makes_a_round_due_at_once() {
    for state_first in [true, false] {
        let start = Instant::now();
        let mut pace = ready(leave(1), start);
        let first = start + FOLLOWS_FIRST_WAIT;
        let ticket = pace.fired(first).unwrap();
        let tested = first + SECOND;
        let failed = Some(FollowsRan::Checked(Err(HubError::Unreachable.into())));
        if state_first {
            pace.follow(&state(Some(leave(1)), Some(tested)), tested);
            pace.completed(ticket, failed, tested);
        } else {
            pace.completed(ticket, failed, tested);
            pace.follow(&state(Some(leave(1)), Some(tested)), tested);
        }
        assert_eq!(pace.due(), Some(tested), "{state_first}");
    }
}

/// A check that failed waits as a round's request would: a Hub that is
/// not configured an hour, and a wait the Hub stated, whole.
#[test]
fn a_failed_check_takes_the_wait_a_round_would() {
    for (failure, wait) in [
        (HubError::Misconfigured.into(), Duration::from_secs(60 * 60)),
        (
            Failure {
                error: HubError::Unexpected,
                wait: Some(Duration::from_secs(7200)),
            },
            Duration::from_secs(7200),
        ),
    ] {
        let start = Instant::now();
        let mut pace = ready(leave(1), start);
        let first = start + FOLLOWS_FIRST_WAIT;
        let ticket = pace.fired(first).unwrap();
        pace.completed(ticket, Some(FollowsRan::Checked(Err(failure))), first);
        assert_eq!(pace.due(), Some(first + wait), "{failure:?}");
    }
}

/// However long a wait is stated, its deadline is one a clock holds: no
/// wait is longer than the longest the transport takes, a day.
#[test]
fn no_wait_is_longer_than_a_day() {
    let start = Instant::now();
    let huge = Some(Duration::MAX);
    for ran_as in [
        FollowsRan::Checked(Err(Failure {
            error: HubError::Unexpected,
            wait: huge,
        })),
        FollowsRan::Round(Passed {
            outcome: RoundEnd::Failed { wait: huge },
            contact_began: None,
            contact_ended: None,
        }),
    ] {
        let mut pace = ready(leave(1), start);
        let first = start + FOLLOWS_FIRST_WAIT;
        let ticket = pace.fired(first).unwrap();
        pace.completed(ticket, Some(ran_as), first);
        assert_eq!(pace.due(), Some(first + LONGEST_RETRY), "{ran_as:?}");
    }
}

/// New leave, as a Save gives, starts over: a press made under the last
/// one no longer makes a round due sooner than the first wait.
#[test]
fn new_leave_drops_what_was_pressed() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, SYNCED);
    pace.pressed(first + SECOND);
    let saved = first + SECOND + FOLLOWS_PRESS_WAIT - SECOND;
    pace.follow(&state(Some(leave(2)), None), saved);
    assert_eq!(pace.due(), Some(saved + FOLLOWS_FIRST_WAIT));
}

/// Leave withdrawn and given back unchanged, as when the last host goes
/// and comes back, keeps what was due; a round it ended goes when it
/// returns.
#[test]
fn leave_given_back_unchanged_keeps_what_was_due() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, SYNCED);
    pace.follow(&state(None, None), first + SECOND);
    pace.follow(&state(Some(leave(1)), None), first + 2 * SECOND);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));

    let ticket = pace.fired(first + FOLLOWS_IDLE).unwrap();
    let gone = first + FOLLOWS_IDLE + SECOND;
    pace.follow(&state(None, None), gone);
    pace.completed(ticket, None, gone);
    assert_eq!(pace.due(), None);
    let back = gone + SECOND;
    pace.follow(&state(Some(leave(1)), None), back);
    assert!(pace.fired(back).is_some(), "due at once");
}

/// A round that ended unanswered while leave stood is due again after the
/// shortest wait, but at once if leave is then withdrawn and given back,
/// or if a check succeeded while it was out.
#[test]
fn a_round_ended_unanswered_waits_only_while_nothing_says_otherwise() {
    let start = Instant::now();
    let first = start + FOLLOWS_FIRST_WAIT;
    let mut pace = ready(leave(1), start);
    let ticket = pace.fired(first).unwrap();
    pace.completed(ticket, None, first);
    assert_eq!(pace.due(), Some(first + 30 * SECOND), "the shortest wait");
    pace.follow(&state(None, None), first + SECOND);
    let back = first + 2 * SECOND;
    pace.follow(&state(Some(leave(1)), None), back);
    assert!(pace.fired(back).is_some(), "withdrawn and given back");

    let mut pace = ready(leave(1), start);
    let ticket = pace.fired(first).unwrap();
    let tested = first + SECOND;
    pace.follow(&state(Some(leave(1)), Some(tested)), tested);
    pace.completed(ticket, None, tested);
    assert_eq!(pace.due(), Some(tested), "a check succeeded meanwhile");
}

/// A Test that succeeds before the run's first wait is over brings no
/// round before it.
#[test]
fn a_check_before_the_first_wait_brings_no_round_before_it() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let tested = start + 2 * SECOND;
    pace.follow(&state(Some(leave(1)), Some(tested)), tested);
    assert_eq!(pace.due(), Some(start + FOLLOWS_FIRST_WAIT));
}
