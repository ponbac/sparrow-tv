use std::time::{Duration, Instant};

use super::{
    HISTORY_BACKOFF, HISTORY_FIRST_WAIT, Pace, Paged, Passed, READ_INTERVAL, READ_PASS_PAGES, Ran,
    ReadOutcome, ReadTicket, Ticket, UPLOAD_GREW_WAIT, UploadTicket,
};
use crate::{
    HubActivity, HubError, HubPermit, HubRevision, HubSetup, HubState,
    upload::{HistoryFailure, HistoryPermit, UploadOutcome},
};

fn leave(consent: u64) -> HistoryPermit {
    HistoryPermit {
        hub: HubPermit {
            revision: HubRevision(1),
            cleared: 0,
        },
        consent,
    }
}

fn state(upload: Option<HistoryPermit>, last_contact: Option<Instant>) -> HubState {
    HubState {
        setup: HubSetup::Off,
        activity: HubActivity::Idle,
        revision: HubRevision(1),
        permit: upload.map(|upload| upload.hub),
        history: upload,
        follows: None,
        follows_sync: None,
        sharing: None,
        received: None,
    }
    .with_contact(last_contact)
}

impl HubState {
    /// Only `last_contact` reads the saved Hub here.
    pub(crate) fn with_contact(mut self, last_contact: Option<Instant>) -> Self {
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

impl Pace {
    /// The timer fired: the ticket, which must be for an upload pass.
    fn fired_upload(&mut self, now: Instant) -> Option<UploadTicket> {
        self.fired(now).map(|ticket| match ticket {
            Ticket::Upload(ticket) => ticket,
            Ticket::Read(_) => panic!("a read, not an upload pass"),
        })
    }
}

/// A pace following leave `permit` with the first catalog in at `now`.
fn ready(permit: HistoryPermit, now: Instant) -> Pace {
    let mut pace = Pace::default();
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
const FAILED: UploadOutcome = Err(HistoryFailure { wait: None });

#[test]
fn nothing_is_due_without_leave_or_before_the_first_catalog() {
    let now = Instant::now();
    let mut pace = Pace::default();
    pace.catalog_ready(now);
    pace.grew(now);
    assert_eq!(pace.due(), None, "no leave");
    assert_eq!(pace.fired_upload(now + Duration::from_secs(3600)), None);

    let mut pace = Pace::default();
    pace.follow(&state(Some(leave(1)), None), now);
    assert_eq!(pace.due(), None, "no catalog yet");
    pace.catalog_ready(now);
    assert_eq!(pace.due(), Some(now + HISTORY_FIRST_WAIT));

    pace.follow(&state(None, None), now);
    assert_eq!(pace.due(), None, "leave withdrawn: no timer");
}

#[test]
fn ten_growths_ask_for_one_pass_after_the_last() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let first = pace.fired_upload(start + HISTORY_FIRST_WAIT).unwrap();
    pace.completed(first, passed(OK), start + HISTORY_FIRST_WAIT);
    assert_eq!(pace.due(), None, "nothing pending");

    let mut now = start + Duration::from_secs(60);
    for _ in 0..10 {
        pace.grew(now);
        assert_eq!(pace.fired_upload(now), None);
        now += Duration::from_secs(1);
    }
    let last = now - Duration::from_secs(1);
    assert_eq!(pace.due(), Some(last + UPLOAD_GREW_WAIT));
    assert!(pace.fired_upload(last + UPLOAD_GREW_WAIT).is_some());
    assert_eq!(
        pace.fired_upload(last + UPLOAD_GREW_WAIT),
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
    let first = pace.fired_upload(start + HISTORY_FIRST_WAIT).unwrap();
    pace.completed(first, passed(OK), start);
    let mut now = start + Duration::from_secs(10);
    let mut last = now;
    while now < start + Duration::from_secs(600) {
        pace.grew(now);
        assert_eq!(pace.fired_upload(now), None);
        last = now;
        now += Duration::from_secs(20);
    }
    assert_eq!(pace.due(), Some(last + UPLOAD_GREW_WAIT));
}

/// However the run began, its first pass waits [`HISTORY_FIRST_WAIT`]
/// after the first catalog: a growth from before, or a check just after.
/// Nothing is due before it, the growth's own deadline included.
#[test]
fn no_pass_goes_sooner_than_the_first_wait_after_the_first_catalog() {
    let start = Instant::now();
    let mut pace = Pace::default();
    pace.follow(&state(Some(leave(1)), None), start);
    pace.grew(start);
    let past_growth = start + UPLOAD_GREW_WAIT + Duration::from_secs(1);
    assert_eq!(pace.due(), None, "no catalog yet");
    assert_eq!(pace.fired_upload(past_growth), None, "no catalog yet");
    let ready = start + Duration::from_secs(31);
    pace.catalog_ready(ready);
    assert_eq!(pace.due(), Some(ready + HISTORY_FIRST_WAIT));
    let checked = ready + Duration::from_secs(1);
    pace.follow(&state(Some(leave(1)), Some(checked)), checked);
    assert_eq!(pace.due(), Some(ready + HISTORY_FIRST_WAIT));
    assert_eq!(pace.fired_upload(checked), None);
    assert!(pace.fired_upload(ready + HISTORY_FIRST_WAIT).is_some());
}

#[test]
fn failures_back_off_doubling_within_bounds_and_believe_a_stated_wait() {
    let mut now = Instant::now();
    let mut pace = ready(leave(1), now);
    now += HISTORY_FIRST_WAIT;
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
        let ticket = pace.fired_upload(now).unwrap();
        pace.completed(ticket, passed(Err(HistoryFailure { wait: stated })), now);
        let due = pace.due().unwrap();
        waits.push((due - now).as_secs());
        // A growth never shortens the backoff.
        pace.grew(now);
        assert_eq!(pace.due(), Some(due));
        now = due;
    }
    assert_eq!(waits, [30, 60, 600, 1200, 1800, 1800, 1800]);

    let ticket = pace.fired_upload(now).unwrap();
    pace.completed(ticket, passed(OK), now);
    let ticket = {
        pace.grew(now);
        pace.fired_upload(now + UPLOAD_GREW_WAIT).unwrap()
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
        let ticket = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
        let wait = Some(Duration::from_secs(stated));
        pace.completed(ticket, passed(Err(HistoryFailure { wait })), now);
        assert_eq!(pace.due(), Some(now + Duration::from_secs(waited)));
    }
}

#[test]
fn a_successful_check_asks_for_a_pass_at_once() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let ticket = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
    pace.completed(ticket, passed(FAILED), now);
    let later = now + Duration::from_secs(5);
    pace.follow(&state(Some(leave(1)), Some(later)), later);
    assert_eq!(pace.upload_due(), Some(later));
    // The same check seen again changes nothing.
    let ticket = pace.fired_upload(later).unwrap();
    pace.completed(ticket, passed(OK), later);
    pace.follow(
        &state(Some(leave(1)), Some(later)),
        later + HISTORY_FIRST_WAIT,
    );
    assert_eq!(pace.upload_due(), None);
}

/// The driver asks for a check where no check has succeeded in this run:
/// one that succeeds makes the pass due at once, one that fails backs off.
#[test]
fn the_check_a_ticket_ran_decides_the_next_pass() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let at = now + HISTORY_FIRST_WAIT;
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Err(HubError::Unreachable))), at);
    assert_eq!(pace.upload_due(), Some(at + Duration::from_secs(30)));
    let at = at + Duration::from_secs(30);
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Ok(at))), at);
    assert_eq!(pace.upload_due(), Some(at), "the pass, at once");
    // The check's own publication, seen after, asks for nothing more.
    pace.follow(&state(Some(leave(1)), Some(at)), at);
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, passed_between(OK, Some(at), Some(at)), at);
    assert_eq!(pace.upload_due(), None);
}

/// The driver's check failed while another, such as the owner's Test,
/// succeeded: the pass is due at once in either order.
#[test]
fn a_check_that_fails_beside_one_that_succeeds_is_weighed_the_same_in_either_order() {
    let start = Instant::now();
    let at = start + HISTORY_FIRST_WAIT;
    let after = at + Duration::from_secs(9);
    let tested = Some(at + Duration::from_secs(4));
    for state_first in [true, false] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired_upload(at).unwrap();
        let seen = state(Some(leave(1)), tested);
        let ran = Some(Ran::Checked(Err(HubError::Unreachable)));
        if state_first {
            pace.follow(&seen, after);
            pace.completed(ticket, ran, after);
        } else {
            pace.completed(ticket, ran, after);
            pace.follow(&seen, after);
        }
        assert_eq!(pace.upload_due(), Some(after), "{state_first}");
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
    let at = start + HISTORY_FIRST_WAIT;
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
            let ticket = pace.fired_upload(at).unwrap();
            let seen = state(Some(leave(1)), Some(checked));
            if state_first {
                pace.follow(&seen, after);
                pace.completed(ticket, ran, after);
            } else {
                pace.completed(ticket, ran, after);
                pace.follow(&seen, after);
            }
            outcomes.push(pace.upload_due());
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
    let at = start + HISTORY_FIRST_WAIT;
    let after = at + Duration::from_secs(9);
    for state_first in [true, false] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired_upload(at).unwrap();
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
            pace.upload_due(),
            Some(after + Duration::from_secs(30)),
            "{state_first}"
        );
    }
}

#[test]
fn leave_given_again_unchanged_keeps_the_backoff_and_new_leave_starts_over() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let ticket = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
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
        Some(now + HISTORY_FIRST_WAIT),
        "sharing turned on again"
    );
}

#[test]
fn a_completion_for_another_ticket_is_ignored_and_an_unanswered_one_retries() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    let stale = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
    pace.follow(&state(Some(leave(2)), None), now);
    let current = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
    pace.completed(stale, passed(OK), now);
    assert_eq!(
        pace.fired_upload(now + Duration::from_secs(3600)),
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
    let at = start + HISTORY_FIRST_WAIT;
    let gone = at + Duration::from_secs(1);
    let back = gone + Duration::from_secs(2);
    for order in ["withdrawn first", "ended first", "back before it ended"] {
        let mut pace = ready(leave(1), start);
        let ticket = pace.fired_upload(at).unwrap();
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
        assert!(pace.fired_upload(back).is_some(), "{order}");
    }
}

#[test]
fn a_growth_never_postpones_a_pass_due_sooner() {
    let now = Instant::now();
    let mut pace = ready(leave(1), now);
    pace.grew(now);
    assert_eq!(pace.due(), Some(now + HISTORY_FIRST_WAIT), "the first pass");
    let ticket = pace.fired_upload(now + HISTORY_FIRST_WAIT).unwrap();
    pace.completed(ticket, passed(OK), now);

    let later = now + Duration::from_secs(60);
    pace.follow(&state(Some(leave(1)), Some(later)), later);
    pace.grew(later);
    assert_eq!(pace.due(), Some(later), "the pass a check asks for");
}

impl Pace {
    /// The timer fired: the ticket, which must be for a page.
    fn fired_read(&mut self, now: Instant) -> Option<ReadTicket> {
        self.fired(now).map(|ticket| match ticket {
            Ticket::Read(ticket) => ticket,
            Ticket::Upload(_) => panic!("an upload pass, not a read"),
        })
    }
}

/// A page that ended with `outcome`, the last successful check being
/// `contact` as it began and as it ended.
fn page(outcome: ReadOutcome, contact: Instant) -> Option<Passed<ReadOutcome>> {
    Some(Passed {
        outcome,
        contact_began: Some(contact),
        contact_ended: Some(contact),
    })
}

const MORE: ReadOutcome = Ok(Paged::More);
const DONE: ReadOutcome = Ok(Paged::Done);
const PAGE_FAILED: ReadOutcome = Err(HistoryFailure { wait: None });

/// A pace past its first upload pass, the run's check having succeeded
/// then: when, and the read due at once.
fn reading(start: Instant) -> (Pace, Instant, Instant) {
    let mut pace = ready(leave(1), start);
    let at = start + HISTORY_FIRST_WAIT;
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Ok(at))), at);
    pace.follow(&state(Some(leave(1)), Some(at)), at);
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, passed_between(OK, Some(at), Some(at)), at);
    (pace, at, at)
}

/// The run's first read goes once its check has succeeded, after the
/// first upload pass, and the next one a pass's interval after it ended.
#[test]
fn a_read_follows_the_first_upload_pass_and_comes_again_after_the_interval() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let at = start + HISTORY_FIRST_WAIT;
    assert!(
        matches!(pace.fired(at), Some(Ticket::Upload(_))),
        "the pass first, which asks for the check"
    );
    let (mut pace, at, contact) = reading(start);
    assert_eq!(pace.due(), Some(at), "the read, after the pass");
    let ticket = pace.fired_read(at).unwrap();
    assert!(ticket.first());
    assert_eq!(pace.due(), None, "one request at a time");
    let ended = at + Duration::from_secs(2);
    pace.paged(ticket, page(DONE, contact), ended);
    assert_eq!(
        pace.due(),
        Some(ended + Duration::from_secs(30 * 60)),
        "half an hour"
    );
}

/// No read goes before a check of the saved settings has succeeded in
/// this run: an upload pass asks for one.
#[test]
fn no_read_is_asked_for_before_a_check_succeeded() {
    let start = Instant::now();
    let mut pace = ready(leave(1), start);
    let at = start + HISTORY_FIRST_WAIT;
    let ticket = pace.fired_upload(at).unwrap();
    pace.completed(ticket, Some(Ran::Checked(Err(HubError::Unreachable))), at);
    assert_eq!(
        pace.due(),
        Some(at + HISTORY_BACKOFF.shortest),
        "the check again"
    );
    assert_eq!(pace.fired(at + Duration::from_secs(10)), None);
}

/// A page kept asks for the next at once, but an upload pass that is due
/// goes first.
#[test]
fn an_upload_due_during_a_read_goes_before_the_next_page() {
    let (mut pace, at, contact) = reading(Instant::now());
    let ticket = pace.fired_read(at).unwrap();
    pace.grew(at);
    let grown = at + UPLOAD_GREW_WAIT;
    pace.paged(ticket, page(MORE, contact), grown);
    let upload = pace.fired_upload(grown).expect("the pass first");
    pace.completed(upload, passed(OK), grown);
    let next = pace.fired_read(grown).expect("then the next page");
    assert!(next.may_forget());
    assert!(!next.first(), "the same pass");
}

/// A pass reads at most its pages, ends without failing, and the next
/// reads on half a minute later.
#[test]
fn a_pass_ends_at_its_page_cap_without_failing_and_the_next_reads_on() {
    let (mut pace, mut now, contact) = reading(Instant::now());
    for _ in 0..READ_PASS_PAGES {
        let ticket = pace.fired_read(now).expect("the next page");
        now += Duration::from_secs(1);
        pace.paged(ticket, page(MORE, contact), now);
    }
    let on = now + Duration::from_secs(30);
    assert_eq!(pace.due(), Some(on), "no backoff, and not an interval");
    assert!(pace.fired(on - Duration::from_secs(1)).is_none());
    assert!(pace.fired_read(on).expect("the next pass").first());
}

/// A Hub that always says there is more is read on half a minute after
/// each of nineteen passes in a row, and at the interval from the
/// twentieth. A pass that ends with the last page starts the count over,
/// and so does leave given anew.
#[test]
fn a_hub_that_always_has_more_is_read_at_the_interval_after_twenty_passes() {
    let (mut pace, mut now, contact) = reading(Instant::now());
    // Runs a pass of `pages`, the last ending with `last`: the wait to the
    // next pass.
    let pass = |pace: &mut Pace, now: &mut Instant, pages: u32, last: ReadOutcome| {
        for page_number in 1..=pages {
            let ticket = pace.fired_read(*now).expect("the next page");
            let outcome = if page_number == pages { last } else { MORE };
            pace.paged(ticket, page(outcome, contact), *now);
        }
        let wait = pace.due().expect("the next pass") - *now;
        *now += wait;
        wait
    };
    let (on, interval) = (Duration::from_secs(30), Duration::from_secs(30 * 60));
    let waits: Vec<Duration> = (0..21)
        .map(|_| pass(&mut pace, &mut now, READ_PASS_PAGES, MORE))
        .collect();
    assert_eq!(waits[..19], [on; 19]);
    assert_eq!(waits[19..], [interval; 2], "from the twentieth");

    assert_eq!(pass(&mut pace, &mut now, 1, DONE), interval);
    assert_eq!(
        pass(&mut pace, &mut now, READ_PASS_PAGES, MORE),
        on,
        "a pass ended"
    );

    for _ in 0..20 {
        pass(&mut pace, &mut now, READ_PASS_PAGES, MORE);
    }
    pace.follow(&state(Some(leave(2)), Some(contact)), now);
    now += HISTORY_FIRST_WAIT;
    let ticket = pace.fired_upload(now).expect("the new leave's pass");
    pace.completed(
        ticket,
        passed_between(OK, Some(contact), Some(contact)),
        now,
    );
    assert_eq!(
        pass(&mut pace, &mut now, READ_PASS_PAGES, MORE),
        on,
        "new leave"
    );
}

/// A page kept does not end a backoff: a Hub that answers the first page
/// and refuses the next is still failing. A pass that ends does.
#[test]
fn only_a_pass_that_ends_ends_a_read_backoff() {
    let (mut pace, mut now, contact) = reading(Instant::now());
    let mut waits = Vec::new();
    for _ in 0..3 {
        let first = pace.fired_read(now).expect("a pass");
        pace.paged(first, page(MORE, contact), now);
        let next = pace.fired_read(now).expect("its next page");
        pace.paged(next, page(PAGE_FAILED, contact), now);
        let due = pace.due().unwrap();
        waits.push(due - now);
        now = due;
    }
    let seconds = |count| Duration::from_secs(count);
    assert_eq!(waits, [seconds(30), seconds(60), seconds(120)]);

    let ticket = pace.fired_read(now).unwrap();
    pace.paged(ticket, page(DONE, contact), now);
    let ticket = pace.fired_read(now + READ_INTERVAL).unwrap();
    pace.paged(ticket, page(PAGE_FAILED, contact), now + READ_INTERVAL);
    assert_eq!(pace.due(), Some(now + READ_INTERVAL + seconds(30)));
}

/// A pass forgets where reading stands at most once: the next page reads
/// from the start, and the pass may not forget again.
#[test]
fn a_pass_forgets_where_reading_stands_at_most_once() {
    let (mut pace, at, contact) = reading(Instant::now());
    let ticket = pace.fired_read(at).unwrap();
    assert!(ticket.may_forget());
    pace.paged(ticket, page(Ok(Paged::Forgot), contact), at);
    let again = pace.fired_read(at).expect("from the start, at once");
    assert!(!again.may_forget());
    pace.paged(again, page(PAGE_FAILED, contact), at);
    assert_eq!(pace.due(), Some(at + HISTORY_BACKOFF.shortest), "backs off");
    let next = pace.fired_read(at + HISTORY_BACKOFF.shortest).unwrap();
    assert!(next.may_forget(), "a new pass may");
}

/// A read that fails backs off without holding uploads back, and an upload
/// that fails without holding reads back.
#[test]
fn reads_and_uploads_back_off_each_on_their_own() {
    let (mut pace, at, contact) = reading(Instant::now());
    let minutes = |count: u64| Some(Duration::from_secs(count * 60));
    let ticket = pace.fired_read(at).unwrap();
    pace.paged(
        ticket,
        page(Err(HistoryFailure { wait: minutes(10) }), contact),
        at,
    );
    pace.grew(at);
    let grown = at + UPLOAD_GREW_WAIT;
    assert_eq!(
        pace.due(),
        Some(grown),
        "the upload, inside the read's backoff"
    );
    let upload = pace.fired_upload(grown).unwrap();
    let failed = Err(HistoryFailure { wait: minutes(30) });
    pace.completed(
        upload,
        passed_between(failed, Some(contact), Some(contact)),
        grown,
    );
    let read_again = at + Duration::from_secs(600);
    assert_eq!(
        pace.due(),
        Some(read_again),
        "the read, inside the upload's backoff"
    );
    let ticket = pace.fired_read(read_again).unwrap();
    pace.paged(ticket, page(DONE, contact), read_again);
    assert_eq!(
        pace.due(),
        Some(grown + Duration::from_secs(1800)),
        "the upload's"
    );
}

/// A successful check, such as the owner's Test, makes a read due at once,
/// its backoff notwithstanding.
#[test]
fn a_successful_check_asks_for_a_read_at_once() {
    let (mut pace, at, contact) = reading(Instant::now());
    let ticket = pace.fired_read(at).unwrap();
    pace.paged(ticket, page(PAGE_FAILED, contact), at);
    let tested = at + Duration::from_secs(3);
    pace.follow(&state(Some(leave(1)), Some(tested)), tested);
    assert_eq!(pace.due(), Some(tested));
    // The upload pass the check asks for goes first, then the read.
    let upload = pace.fired_upload(tested).unwrap();
    pace.completed(upload, passed(OK), tested);
    assert!(pace.fired_read(tested).is_some());
}

/// A read that fell due while leave was withdrawn, as while no window of
/// the host was active, is asked for once when it returns, however long it
/// was away.
#[test]
fn a_read_due_while_leave_was_withdrawn_is_asked_for_once_when_it_returns() {
    let (mut pace, at, contact) = reading(Instant::now());
    let ticket = pace.fired_read(at).unwrap();
    pace.paged(ticket, page(DONE, contact), at);
    pace.follow(&state(None, Some(at)), at);
    let back = at + 4 * READ_INTERVAL;
    assert_eq!(pace.due(), None, "no timer while away");
    pace.follow(&state(Some(leave(1)), Some(at)), back);
    let ticket = pace.fired_read(back).expect("once, on return");
    pace.paged(ticket, page(DONE, contact), back);
    assert_eq!(pace.due(), Some(back + READ_INTERVAL));
}
