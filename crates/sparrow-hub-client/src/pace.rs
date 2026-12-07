//! When the upload driver ([`crate::Hub::uploads`]) asks for a pass.
//! Pure: the driver passes its monotonic time in, runs one cancellable
//! timer at [`UploadPace::due`] and asks for a pass when it fires.

use std::time::{Duration, Instant};

use sparrow_core::HubBackoff;

use crate::{
    HubError, HubState,
    upload::{UploadOutcome, UploadPermit},
};

/// The wait from the first catalog, or from leave to upload being given,
/// to the first pass. No pass of a run goes sooner after the first
/// catalog, whatever asks for one.
pub(crate) const UPLOAD_FIRST_WAIT: Duration = Duration::from_secs(5);
/// The wait from the last growth of Watch History to a pass: a burst of
/// channel changes is one pass, 30 s after it stops.
pub(crate) const UPLOAD_GREW_WAIT: Duration = Duration::from_secs(30);
/// How passes that fail back off. Kept in memory only.
pub(crate) const UPLOAD_BACKOFF: HubBackoff = HubBackoff {
    shortest: Duration::from_secs(30),
    longest: Duration::from_secs(30 * 60),
};

/// What the driver ran for a ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ran {
    /// A check of the saved settings, run because none had succeeded in
    /// this run: when the Hub answered it, or why it failed.
    Checked(Result<Instant, HubError>),
    Passed(Passed),
}

/// How a pass ended, and the last successful check of the saved settings
/// as it began and as it ended: they differ when a check succeeded while
/// it ran.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Passed {
    pub(crate) outcome: UploadOutcome,
    pub(crate) contact_began: Option<Instant>,
    pub(crate) contact_ended: Option<Instant>,
}

/// When the next pass is due, for the permit the host follows.
#[derive(Debug, Default)]
pub(crate) struct UploadPace {
    /// Leave to upload as last published.
    current: Option<UploadPermit>,
    /// The last leave given. Leave withdrawn and given again unchanged, as
    /// around a clear, a Save that fails or the host's windows going and
    /// coming back, keeps what was due and the backoff; a new one starts
    /// over.
    last: Option<UploadPermit>,
    /// The earliest any pass of the run goes: [`UPLOAD_FIRST_WAIT`] after
    /// the first catalog, which nothing is asked for before.
    earliest: Option<Instant>,
    /// The last successful check of the saved Hub taken in.
    last_contact: Option<Instant>,
    /// A successful check was taken in while a ticket was out.
    contact_while_asking: bool,
    /// A pass due without waiting for growth: the first, one after a
    /// check, or one after a backoff.
    soon: Option<Instant>,
    /// The pass a growth of Watch History asks for, which each growth
    /// moves later.
    grew_due: Option<Instant>,
    /// The backoff after the last pass failed, until one succeeds.
    wait: Duration,
    /// No pass before this: the backoff's end.
    not_before: Option<Instant>,
    /// No pass before this either: the shortest wait after a pass or an
    /// ask that ended unanswered while leave stood. Unlike a backoff it
    /// goes when leave is withdrawn, as when the last host goes: what
    /// ended the pass then was the withdrawal, and the Hub has not
    /// failed.
    unanswered_until: Option<Instant>,
    /// The ticket out: the permit it was asked under.
    asking: Option<UploadPermit>,
    /// Leave was withdrawn while the ticket was out, whether or not it
    /// came back before the pass ended.
    withdrawn_while_asking: bool,
}

/// A pass the host asked for: hand its permit to the Hub, and what ran
/// back to [`UploadPace::completed`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UploadTicket(UploadPermit);

impl UploadTicket {
    pub(crate) const fn permit(&self) -> UploadPermit {
        self.0
    }
}

impl UploadPace {
    /// Follows the Hub's state: leave to upload given, withdrawn or given
    /// anew, and a successful check, after which a pass is due at once, a
    /// backoff notwithstanding. One taken in while a ticket is out is kept
    /// for [`Self::completed`] to weigh.
    pub(crate) fn follow(&mut self, state: &HubState, now: Instant) {
        if self.took_in(state.last_contact()) {
            if self.asking.is_some() {
                self.contact_while_asking = true;
            } else if self.ready() {
                self.again_at(now);
            }
        }
        let permit = state.upload_permit();
        if permit == self.current {
            return;
        }
        self.current = permit;
        match permit {
            // A pass that ended unanswered and then saw leave withdrawn
            // was ended by the withdrawal, whichever the driver took in
            // first: it is due when leave returns.
            None if self.asking.is_some() => self.withdrawn_while_asking = true,
            None => {
                if self.unanswered_until.take().is_some() {
                    self.soon = Some(now);
                }
            }
            Some(permit) if self.last != Some(permit) => {
                self.last = Some(permit);
                self.wait = Duration::ZERO;
                self.not_before = None;
                self.unanswered_until = None;
                self.asking = None;
                self.withdrawn_while_asking = false;
                self.contact_while_asking = false;
                self.grew_due = None;
                self.soon = self.ready().then_some(now + UPLOAD_FIRST_WAIT);
            }
            Some(_) => {}
        }
    }

    /// Takes in a successful check: whether it is a later one than any
    /// taken in before.
    fn took_in(&mut self, contact: Option<Instant>) -> bool {
        let later = contact > self.last_contact;
        self.last_contact = self.last_contact.max(contact);
        later
    }

    const fn ready(&self) -> bool {
        self.earliest.is_some()
    }

    /// The first catalog is in: the first pass waits
    /// [`UPLOAD_FIRST_WAIT`].
    pub(crate) fn catalog_ready(&mut self, now: Instant) {
        if !self.ready() {
            self.earliest = Some(now + UPLOAD_FIRST_WAIT);
            self.soon = self.earliest;
        }
    }

    /// Watch History grew: a pass is due [`UPLOAD_GREW_WAIT`] after the
    /// last growth. It never moves a pass due sooner.
    pub(crate) fn grew(&mut self, now: Instant) {
        self.grew_due = Some(now + UPLOAD_GREW_WAIT);
    }

    /// When the host's timer should fire, never before a backoff ends or
    /// the run's first wait: `None` while no pass may be asked for, so no
    /// timer runs. Nothing is due before the first catalog, a growth of
    /// Watch History included.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.current?;
        let earliest = self.earliest?;
        if self.asking.is_some() {
            return None;
        }
        let due = match (self.soon, self.grew_due) {
            (Some(soon), Some(grew)) => soon.min(grew),
            (due, None) | (None, due) => due?,
        };
        Some(
            [self.not_before, self.unanswered_until]
                .into_iter()
                .flatten()
                .fold(due.max(earliest), Instant::max),
        )
    }

    /// The timer fired: a ticket for a pass, when one is due.
    pub(crate) fn fired(&mut self, now: Instant) -> Option<UploadTicket> {
        let permit = self.current?;
        if self.due()? > now {
            return None;
        }
        self.asking = Some(permit);
        self.withdrawn_while_asking = false;
        self.soon = None;
        self.grew_due = None;
        Some(UploadTicket(permit))
    }

    /// What ran for `ticket`: `None` when nothing was admitted or it was
    /// ended unanswered. After a check that succeeded a pass is due at
    /// once. A pass or check that failed backs off, believing a wait the
    /// Hub stated within [`UPLOAD_BACKOFF`], and is asked again then; one
    /// ended unanswered is asked again after the shortest wait while leave
    /// stands, and when leave returns if it was withdrawn. But a pass that
    /// failed or was ended unanswered while a check succeeded is asked
    /// again at once: the Hub was just shown to answer.
    ///
    /// The checks a pass reports are taken in here, and a pass's failure
    /// is weighed against the latest check this pace has seen, so what
    /// this decides does not depend on whether the driver took in the
    /// Hub's state before or after the pass's end.
    pub(crate) fn completed(&mut self, ticket: UploadTicket, ran: Option<Ran>, now: Instant) {
        if self.asking != Some(ticket.0) {
            return;
        }
        self.asking = None;
        let checked_meanwhile = std::mem::take(&mut self.contact_while_asking);
        let withdrawn = std::mem::take(&mut self.withdrawn_while_asking);
        let stated = match ran {
            Some(Ran::Checked(Ok(contact))) => {
                self.took_in(Some(contact));
                self.again_at(now);
                return;
            }
            // A check asked for only when none had succeeded in this run,
            // so one taken in meanwhile is a later one.
            Some(Ran::Checked(Err(_))) if checked_meanwhile => {
                self.again_at(now);
                return;
            }
            Some(Ran::Checked(Err(_))) => None,
            Some(Ran::Passed(passed)) => {
                self.took_in(passed.contact_ended);
                match passed.outcome {
                    Ok(()) => {
                        self.wait = Duration::ZERO;
                        self.not_before = None;
                        self.unanswered_until = None;
                        return;
                    }
                    // A check that succeeded after the pass began, whether
                    // the pass saw it or the driver took it in first.
                    Err(_) if self.last_contact > passed.contact_began => {
                        self.again_at(now);
                        return;
                    }
                    Err(failure) => failure.wait,
                }
            }
            None if checked_meanwhile => {
                self.again_at(now);
                return;
            }
            // Not a failure: due when leave returns.
            None if withdrawn => {
                self.soon = Some(now);
                return;
            }
            None => {
                let until = now + UPLOAD_BACKOFF.shortest;
                self.unanswered_until = Some(until);
                self.soon = Some(until);
                return;
            }
        };
        let not_before = now + UPLOAD_BACKOFF.failed(self.wait, stated);
        self.wait = not_before - now;
        self.unanswered_until = None;
        self.not_before = Some(not_before);
        self.soon = Some(not_before);
    }

    /// A pass is due at once, a backoff notwithstanding.
    const fn again_at(&mut self, now: Instant) {
        self.soon = Some(now);
        self.not_before = None;
        self.unanswered_until = None;
    }
}

#[cfg(test)]
mod tests;
