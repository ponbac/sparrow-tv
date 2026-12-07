use std::time::{Duration, Instant};

use super::{Passed, Ran, UPLOAD_FIRST_WAIT, UPLOAD_GREW_WAIT, UploadPace};
use crate::{
    HubActivity, HubError, HubPermit, HubRevision, HubSetup, HubState,
    upload::{UploadFailure, UploadOutcome, UploadPermit},
};

fn leave(consent: u64) -> UploadPermit {
    UploadPermit {
        hub: HubPermit {
            revision: HubRevision(1),
            cleared: 0,
        },
        consent,
    }
}

fn state(upload: Option<UploadPermit>, last_contact: Option<Instant>) -> HubState {
    HubState {
        setup: HubSetup::Off,
        activity: HubActivity::Idle,
        revision: HubRevision(1),
        permit: upload.map(|upload| upload.hub),
        upload,
        sharing: None,
    }
    .with_contact(last_contact)
}

impl HubState {
    /// Only `last_contact` reads the saved Hub here.
    fn with_contact(mut self, last_contact: Option<Instant>) -> Self {
        if let Some(at) = last_contact {
            self.setup = HubSetup::Saved(crate::SavedHub {
                address: sparrow_installed_catalog::HubSettings::from_draft(
                    None,
                    "https://hub.invalid",
                    "token-alpha",
                )
                .unwrap()
                .address()
                .clone(),
                check: crate::HubCheck::Connected,
                last_contact: Some(at),
            });
        }
        self
    }
}

/// A pace following leave `permit` with the first catalog in at `now`.
fn ready(permit: UploadPermit, now: Instant) -> UploadPace {
    let mut pace = UploadPace::default();
    pace.follow(&state(Some(permit), None), now);
    pace.catalog_ready(now);
    pace
}

/// A pass that ended with `outcome`, no check succeeding while it ran.
fn passed(outcome: UploadOutcome) -> Option<Ran> {
    passed_between(outcome, None, None)
}

/// A pass that ended with `outcome`, the last successful check being
/// `began` as it began and `ended` as it ended.
fn passed_between(
    outcome: UploadOutcome,
    began: Option<Instant>,
    ended: Option<Instant>,
) -> Option<Ran> {
    Some(Ran::Passed(Passed {
        outcome,
        contact_began: began,
        contact_ended: ended,
    }))
}

const OK: UploadOutcome = Ok(());
const FAILED: UploadOutcome = Err(UploadFailure { wait: None });

#[test]
fn nothing_is_due_without_leave_or_before_the_first_catalog() {
    let now = Instant::now();
    let mut pace = UploadPace::default();
    pace.catalog_ready(now);
    pace.grew(now);
    assert_eq!(pace.due(), None, "no leave");
    assert_eq!(pace.fired(now + Duration::from_secs(3600)), None);

    let mut pace = UploadPace::default();
    pace.follow(&state(Some(leave(1)), None), now);
    assert_eq!(pace.due(), None, "no catalog yet");
    pace.catalog_ready(now);
    assert_eq!(pace.due(), Some(now + UPLOAD_FIRST_WAIT));

    pace.follow(&state(None, None), now);
    assert_eq!(pace.due(), None, "leave withdrawn: no timer");
}

#[test]
fn ten_growths_ask_for_one_pass_after_the_last() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = pace.fired(start + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(first, passed(OK), start + UPLOAD_FIRST_WAIT);
    assert_eq!(pace.due(), None, "nothing pending");

    let mut now = start + Duration::from_secs(60);
    for _ in 0..10 {
        pace.grew(now);
        assert_eq!(pace.fired(now), None);
        now += Duration::from_secs(1);
    }
    let last = now - Duration::from_secs(1);
    assert_eq!(pace.due(), Some(last + UPLOAD_GREW_WAIT));
    assert!(pace.fired(last + UPLOAD_GREW_WAIT).is_some());
    assert_eq!(
        pace.fired(last + UPLOAD_GREW_WAIT),
        None,
        "one pass at a time"
    );
}

/// Zapping for ten minutes is one pass, 30 s after it stops: nothing is
/// lost by waiting, since the pass reads the history as it is then.
#[test]
fn a_history_that_keeps_growing_is_sent_once_it_stops() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = pace.fired(start + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(first, passed(OK), start);
    let mut now = start + Duration::from_secs(10);
    let mut last = now;
    while now < start + Duration::from_secs(600) {
        pace.grew(now);
        assert_eq!(pace.fired(now), None);
        last = now;
        now += Duration::from_secs(20);
    }
    assert_eq!(pace.due(), Some(last + UPLOAD_GREW_WAIT));
}

/// However the run began, its first pass waits [`UPLOAD_FIRST_WAIT`]
/// after the first catalog: a growth from before, or a check just after.
/// Nothing is due before it, the growth's own deadline included.
#[test]
fn no_pass_goes_sooner_than_the_first_wait_after_the_first_catalog() {
    let start = Instant::now();
    let mut pace = UploadPace::default();
    pace.follow(&state(Some(leave(1)), None), start);
    pace.grew(start);
    let past_growth = start + UPLOAD_GREW_WAIT + Duration::from_secs(1);
    assert_eq!(pace.due(), None, "no catalog yet");
    assert_eq!(pace.fired(past_growth), None, "no catalog yet");
    let ready = start + Duration::from_secs(31);
    pace.catalog_ready(ready);
    assert_eq!(pace.due(), Some(ready + UPLOAD_FIRST_WAIT));
    let checked = ready + Duration::from_secs(1);
    pace.follow(&state(Some(leave(1)), Some(checked)), checked);
    assert_eq!(pace.due(), Some(ready + UPLOAD_FIRST_WAIT));
    assert_eq!(pace.fired(checked), None);
    assert!(pace.fired(ready + UPLOAD_FIRST_WAIT).is_some());
}

#[test]
fn failures_back_off_doubling_within_bounds_and_believe_a_stated_wait() {
    let mut now = Instant::now();
    let mut pace = ready(leave(1), now);
    now += UPLOAD_FIRST_WAIT;
    let mut waits = Vec::new();
    for stated in [
        None,
        None,
        Some(Duration::from_secs(600)),
        None,
        None,
        None,
        None,
    ] {
        let ticket = pace.fired(now).unwrap();
        pace.completed(ticket, passed(Err(UploadFailure { wait: stated })), now);
        let due = pace.due().unwrap();
        waits.push((due - now).as_secs());
        // A growth never shortens the backoff.
        pace.grew(now);
        assert_eq!(pace.due(), Some(due));
        now = due;
    }
    assert_eq!(waits, [30, 60, 600, 1200, 1800, 1800, 1800]);

    let ticket = pace.fired(now).unwrap();
    pace.completed(ticket, passed(OK), now);
    let ticket = {
        pace.grew(now);
        pace.fired(now + UPLOAD_GREW_WAIT).unwrap()
    };
    pace.completed(ticket, passed(FAILED), now);
    assert_eq!(
        pace.due(),
        Some(now + Duration::from_secs(30)),
        "a success resets it"
    );
}

#[test]
fn a_stated_wait_is_believed_only_within_bounds() {
    let now = Instant::now();
    for (stated, waited) in [(1, 30), (7200, 1800)] {
        let mut pace = ready(leave(1), now);
        let ticket = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
        let wait = Some(Duration::from_secs(stated));
        pace.completed(ticket, passed(Err(UploadFailure { wait })), now);
        assert_eq!(pace.due(), Some(now + Duration::from_secs(waited)));
    }
}

#[test]
fn a_successful_check_asks_for_a_pass_at_once() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let ticket = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(ticket, passed(FAILED), now);
    let later = now + Duration::from_secs(5);
    pace.follow(&state(Some(leave(1)), Some(later)), later);
    assert_eq!(pace.due(), Some(later));
    // The same check seen again changes nothing.
    let ticket = pace.fired(later).unwrap();
    pace.completed(ticket, passed(OK), later);
    pace.follow(
        &state(Some(leave(1)), Some(later)),
        later + UPLOAD_FIRST_WAIT,
    );
    assert_eq!(pace.due(), None);
}

/// The driver asks for a check where no check has succeeded in this run:
/// one that succeeds makes the pass due at once, one that fails backs off.
#[test]
fn the_check_a_ticket_ran_decides_the_next_pass() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let at = now + UPLOAD_FIRST_WAIT;
    let ticket = pace.fired(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Err(HubError::Unreachable))), at);
    assert_eq!(pace.due(), Some(at + Duration::from_secs(30)));
    let at = at + Duration::from_secs(30);
    let ticket = pace.fired(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Ok(at))), at);
    assert_eq!(pace.due(), Some(at), "the pass, at once");
    // The check's own publication, seen after, asks for nothing more.
    pace.follow(&state(Some(leave(1)), Some(at)), at);
    let ticket = pace.fired(at).unwrap();
    pace.completed(ticket, passed_between(OK, Some(at), Some(at)), at);
    assert_eq!(pace.due(), None);
}

/// The driver's check failed while another, such as the owner's Test,
/// succeeded: the pass is due at once in either order.
#[test]
fn a_check_that_fails_beside_one_that_succeeds_is_weighed_the_same_in_either_order() {
    let start = Instant::now();
    let at = start + UPLOAD_FIRST_WAIT;
    let after = at + Duration::from_secs(9);
    let tested = Some(at + Duration::from_secs(4));
    for state_first in [true, false] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired(at).unwrap();
        let seen = state(Some(leave(1)), tested);
        let ran = Some(Ran::Checked(Err(HubError::Unreachable)));
        if state_first {
            pace.follow(&seen, after);
            pace.completed(ticket, ran, after);
        } else {
            pace.completed(ticket, ran, after);
            pace.follow(&seen, after);
        }
        assert_eq!(pace.due(), Some(after), "{state_first}");
    }
}

/// A check that succeeds while a pass runs is kept: when that pass then
/// fails or is ended unanswered, the next is due at once, not after the
/// backoff; when it succeeds, nothing more is due. Each comes out the same
/// whether the driver takes the check in before the pass's end or after.
#[test]
fn a_check_while_a_pass_runs_is_weighed_the_same_in_either_order() {
    let start = Instant::now();
    let earlier = Some(start);
    let checked = start + Duration::from_secs(7);
    let at = start + UPLOAD_FIRST_WAIT;
    let after = at + Duration::from_secs(9);
    for (ran, due) in [
        (passed_between(FAILED, earlier, Some(checked)), Some(after)),
        // The pass failed before the check succeeded, and so reports none.
        (passed_between(FAILED, earlier, earlier), Some(after)),
        (None, Some(after)),
        (passed_between(OK, earlier, Some(checked)), None),
    ] {
        let mut outcomes = Vec::new();
        for state_first in [true, false] {
            let mut pace = ready(leave(1), start);
            pace.follow(&state(Some(leave(1)), earlier), start);
            let ticket = pace.fired(at).unwrap();
            let seen = state(Some(leave(1)), Some(checked));
            if state_first {
                pace.follow(&seen, after);
                pace.completed(ticket, ran, after);
            } else {
                pace.completed(ticket, ran, after);
                pace.follow(&seen, after);
            }
            outcomes.push(pace.due());
        }
        assert_eq!(outcomes, [due, due], "{due:?}");
    }
}

/// A check from before a pass began, which the driver takes in only while
/// the pass runs, is no check while it ran: a failure still backs off.
#[test]
fn a_check_from_before_a_pass_does_not_cut_its_backoff_in_either_order() {
    let start = Instant::now();
    let checked = Some(start + Duration::from_secs(1));
    let at = start + UPLOAD_FIRST_WAIT;
    let after = at + Duration::from_secs(9);
    for state_first in [true, false] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired(at).unwrap();
        let seen = state(Some(leave(1)), checked);
        let ran = passed_between(FAILED, checked, checked);
        if state_first {
            pace.follow(&seen, after);
            pace.completed(ticket, ran, after);
        } else {
            pace.completed(ticket, ran, after);
            pace.follow(&seen, after);
        }
        assert_eq!(
            pace.due(),
            Some(after + Duration::from_secs(30)),
            "{state_first}"
        );
    }
}

#[test]
fn leave_given_again_unchanged_keeps_the_backoff_and_new_leave_starts_over() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let ticket = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(ticket, passed(FAILED), now);
    let backed_off = pace.due();

    pace.follow(&state(None, None), now);
    assert_eq!(pace.due(), None, "no timer without leave");
    pace.follow(&state(Some(leave(1)), None), now);
    assert_eq!(
        pace.due(),
        backed_off,
        "a clear, a failed Save, or the host's windows going and coming back"
    );

    pace.follow(&state(Some(leave(2)), None), now);
    assert_eq!(
        pace.due(),
        Some(now + UPLOAD_FIRST_WAIT),
        "sharing turned on again"
    );
}

#[test]
fn a_completion_for_another_ticket_is_ignored_and_an_unanswered_one_retries() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let stale = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
    pace.follow(&state(Some(leave(2)), None), now);
    let current = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(stale, passed(OK), now);
    assert_eq!(
        pace.fired(now + Duration::from_secs(3600)),
        None,
        "still asking"
    );

    pace.completed(current, None, now);
    assert_eq!(pace.due(), Some(now + Duration::from_secs(30)));
}

/// A pass ended because leave was withdrawn, as when the last host goes,
/// has not failed: it is due when leave returns, whichever of its end
/// and the withdrawal the driver took in first, and whether or not leave
/// was back before the pass ended.
#[test]
fn a_pass_ended_by_withdrawn_leave_is_due_when_leave_returns() {
    let start = Instant::now();
    let at = start + UPLOAD_FIRST_WAIT;
    let gone = at + Duration::from_secs(1);
    let back = gone + Duration::from_secs(2);
    for order in ["withdrawn first", "ended first", "back before it ended"] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired(at).unwrap();
        match order {
            "withdrawn first" => {
                pace.follow(&state(None, None), gone);
                pace.completed(ticket, None, gone);
            }
            "ended first" => {
                pace.completed(ticket, None, gone);
                pace.follow(&state(None, None), gone);
            }
            _ => {
                pace.follow(&state(None, None), gone);
                pace.follow(&state(Some(leave(1)), None), back);
                pace.completed(ticket, None, back);
            }
        }
        pace.follow(&state(Some(leave(1)), None), back);
        assert!(pace.fired(back).is_some(), "{order}");
    }
}

#[test]
fn a_growth_never_postpones_a_pass_due_sooner() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    pace.grew(now);
    assert_eq!(pace.due(), Some(now + UPLOAD_FIRST_WAIT), "the first pass");
    let ticket = pace.fired(now + UPLOAD_FIRST_WAIT).unwrap();
    pace.completed(ticket, passed(OK), now);

    let later = now + Duration::from_secs(60);
    pace.follow(&state(Some(leave(1)), Some(later)), later);
    pace.grew(later);
    assert_eq!(pace.due(), Some(later), "the pass a check asks for");
}
