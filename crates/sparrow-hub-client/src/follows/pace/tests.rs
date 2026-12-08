use std::time::{Duration, Instant};

use super::{FOLLOWS_FIRST_WAIT, FOLLOWS_IDLE, FOLLOWS_PRESS_WAIT, FollowsPace, FollowsTicket};
use crate::{
    HubActivity, HubError, HubPermit, HubRevision, HubSetup, HubState,
    follows::{FollowsPermit, FollowsRan, RoundOutcome},
    pace::Passed,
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

fn round(outcome: RoundOutcome) -> Option<FollowsRan> {
    Some(FollowsRan::Round(Passed {
        outcome,
        contact_began: None,
        contact_ended: None,
    }))
}

const FAILED: RoundOutcome = RoundOutcome::Failed { wait: None };

/// Fires at `at` and ends the round there with `outcome`.
fn ran(pace: &mut FollowsPace, at: Instant, outcome: RoundOutcome) -> FollowsTicket {
    let ticket = pace.fired(at).expect("a round is due");
    pace.completed(ticket, round(outcome), at);
    ticket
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
    ran(&mut pace, first, RoundOutcome::Synced);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));
    assert_eq!(pace.fired(first + FOLLOWS_IDLE - SECOND), None);
    ran(&mut pace, first + FOLLOWS_IDLE, RoundOutcome::Synced);
    assert_eq!(pace.due(), Some(first + 2 * FOLLOWS_IDLE));
}

#[test]
fn a_burst_of_presses_makes_one_round_thirty_seconds_after_the_last() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, RoundOutcome::Synced);
    for second in 0..10 {
        pace.pressed(first + second * SECOND);
    }
    let last = first + 9 * SECOND;
    assert_eq!(pace.due(), Some(last + FOLLOWS_PRESS_WAIT));
    ran(&mut pace, last + FOLLOWS_PRESS_WAIT, RoundOutcome::Synced);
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
    pace.completed(ticket, round(RoundOutcome::Synced), end);
    assert_eq!(pace.due(), Some(first + SECOND + FOLLOWS_PRESS_WAIT));

    let ticket = pace.fired(first + SECOND + FOLLOWS_PRESS_WAIT).unwrap();
    let later = first + 5 * FOLLOWS_PRESS_WAIT;
    pace.pressed(later);
    pace.completed(ticket, round(RoundOutcome::Synced), later);
    assert!(pace.due().unwrap() <= later + FOLLOWS_PRESS_WAIT);
}

#[test]
fn a_failed_round_backs_off_and_honors_a_stated_wait_whole() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let mut at = start + FOLLOWS_FIRST_WAIT;
    for wait in [30, 60, 120] {
        ran(&mut pace, at, FAILED);
        assert_eq!(pace.due(), Some(at + wait * SECOND));
        at += wait * SECOND;
    }
    let stated = Duration::from_secs(5 * 60 * 60);
    ran(&mut pace, at, RoundOutcome::Failed { wait: Some(stated) });
    assert_eq!(pace.due(), Some(at + stated), "not clamped to 30 minutes");
    at += stated;
    pace.pressed(at - SECOND);
    assert_eq!(pace.due(), Some(at), "a press waits for the backoff");
    ran(&mut pace, at, RoundOutcome::Synced);
    assert_eq!(pace.due(), Some(at + FOLLOWS_IDLE));
    ran(&mut pace, at + FOLLOWS_IDLE, FAILED);
    assert_eq!(
        pace.due(),
        Some(at + FOLLOWS_IDLE + 30 * SECOND),
        "a round that went through ends the backoff"
    );
}

/// A list longer than the device reads is no failure: nothing asked
/// sooner would change it.
#[test]
fn a_list_over_the_cap_waits_the_idle_interval() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, RoundOutcome::Over);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));
}

#[test]
fn a_check_that_succeeds_makes_a_round_due_at_once() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, RoundOutcome::Synced);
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
        Some(FollowsRan::Checked(Err(HubError::Unreachable))),
        first,
    );
    assert_eq!(pace.due(), Some(first + 30 * SECOND));
    let again = first + 30 * SECOND;
    let ticket = pace.fired(again).unwrap();
    pace.completed(ticket, Some(FollowsRan::Checked(Ok(again))), again);
    assert_eq!(pace.due(), Some(again));
}

/// Leave withdrawn and given back unchanged, as when the last host goes
/// and comes back, keeps what was due; a round it ended goes when it
/// returns.
#[test]
fn leave_given_back_unchanged_keeps_what_was_due() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = start + FOLLOWS_FIRST_WAIT;
    ran(&mut pace, first, RoundOutcome::Synced);
    pace.follow(&state(None, None), first + SECOND);
    pace.follow(&state(Some(leave(1)), None), first + 2 * SECOND);
    assert_eq!(pace.due(), Some(first + FOLLOWS_IDLE));

    let ticket = pace.fired(first + FOLLOWS_IDLE).unwrap();
    let gone = first + FOLLOWS_IDLE + SECOND;
    pace.follow(&state(None, None), gone);
    pace.completed(ticket, None, gone);
    assert_eq!(pace.due(), None);
    let back = gone + 600 * SECOND;
    pace.follow(&state(Some(leave(1)), None), back);
    assert!(pace.fired(back).is_some(), "due at once");
}
