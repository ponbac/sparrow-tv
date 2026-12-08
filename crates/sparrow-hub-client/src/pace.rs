//! When the history driver ([`crate::Hub::history_driver`]) asks for an upload
//! pass or a page of the owner's Watch History. Pure: the driver passes its
//! monotonic time in, runs one cancellable timer at [`Pace::due`] and asks
//! for what [`Pace::fired`] gives when it fires.
//!
//! Uploads and reads keep their own deadlines and their own backoff, so one
//! that fails holds the other back no longer than its own request takes.
//! One history request runs at a time: while a ticket is out no timer runs.
//! A read pass is asked for one page at a time, and an upload that is due
//! goes before the next page.

use std::time::{Duration, Instant};

use sparrow_core::HubBackoff;

use crate::{
    HubError, HubState,
    upload::{HistoryFailure, HistoryPermit, UploadOutcome},
};

/// The wait from the first catalog, or from leave being given, to the
/// first upload pass and the first read. Nothing of a run goes sooner
/// after the first catalog, whatever asks for it.
pub(crate) const HISTORY_FIRST_WAIT: Duration = Duration::from_secs(5);
/// The wait from the last growth of Watch History to a pass: a burst of
/// channel changes is one pass, 30 s after it stops.
pub(crate) const UPLOAD_GREW_WAIT: Duration = Duration::from_secs(30);
/// How uploads and reads that fail back off, each on its own. Kept in
/// memory only.
pub(crate) const HISTORY_BACKOFF: HubBackoff = HubBackoff {
    shortest: Duration::from_secs(30),
    longest: Duration::from_secs(30 * 60),
};
/// The wait from the end of a read pass to the next.
pub(crate) const READ_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// The most pages one read pass reads. A pass that reaches it ends without
/// failing, and the next one reads on from where it stopped,
/// [`READ_ON_WAIT`] later.
pub(crate) const READ_PASS_PAGES: u32 = 25;
/// The wait from a pass that stopped at [`READ_PASS_PAGES`] to the next.
pub(crate) const READ_ON_WAIT: Duration = Duration::from_secs(30);
/// The passes in a row that stop at [`READ_PASS_PAGES`] after which the
/// next is due [`READ_INTERVAL`] later, not [`READ_ON_WAIT`]: the first
/// nineteen read on half a minute later, so 100,000 records go in about
/// ten minutes. A Hub that always says there is more is then read at the
/// interval, until a pass ends with the last page or leave is given anew.
pub(crate) const READ_ON_PASSES: u32 = 20;

/// What the driver ran for an upload ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ran {
    /// A check of the saved settings, run because none had succeeded in
    /// this run: when the Hub answered it, or why it failed.
    Checked(Result<Instant, HubError>),
    Passed(Passed),
}

/// How an upload pass or a page ended, and the last successful check of
/// the saved settings as it began and as it ended: they differ when a
/// check succeeded while it ran.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Passed<O = UploadOutcome> {
    pub(crate) outcome: O,
    pub(crate) contact_began: Option<Instant>,
    pub(crate) contact_ended: Option<Instant>,
}

/// What a page that was read did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Paged {
    /// It was kept, and the Hub holds more after it.
    More,
    /// It was kept, and it was the last.
    Done,
    /// The Hub no longer knew where reading stood, which was forgotten:
    /// reading starts over.
    Forgot,
}

/// How a page ended: what it did, or why it failed.
pub(crate) type ReadOutcome = Result<Paged, HistoryFailure>;

/// What the host asked for: hand its permit to the Hub, and what ran back
/// to [`Pace::completed`] or [`Pace::paged`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ticket {
    Upload(UploadTicket),
    Read(ReadTicket),
}

/// An upload pass the host asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UploadTicket(HistoryPermit);

impl UploadTicket {
    pub(crate) const fn permit(&self) -> HistoryPermit {
        self.0
    }
}

/// A page the host asked for, whether it is its pass's first, and
/// whether the pass may still forget where reading stands: once a pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReadTicket {
    permit: HistoryPermit,
    first: bool,
    may_forget: bool,
}

impl ReadTicket {
    pub(crate) const fn permit(&self) -> HistoryPermit {
        self.permit
    }

    pub(crate) const fn first(&self) -> bool {
        self.first
    }

    #[cfg(test)]
    pub(crate) const fn new(permit: HistoryPermit, first: bool, may_forget: bool) -> Self {
        Self {
            permit,
            first,
            may_forget,
        }
    }

    pub(crate) const fn may_forget(&self) -> bool {
        self.may_forget
    }
}

/// The two kinds of history request.
#[derive(Clone, Copy)]
enum Kind {
    Upload,
    Read,
}

/// When one kind of request is next due, and its backoff.
#[derive(Debug, Default)]
pub(crate) struct Lane {
    /// Due without waiting for anything else: the first, one after a
    /// check, the next page, or one after a backoff or an interval.
    pub(crate) soon: Option<Instant>,
    /// The backoff after the last one failed, until one succeeds.
    wait: Duration,
    /// None before this: the backoff's end.
    not_before: Option<Instant>,
    /// None before this either: the shortest wait after one that ended
    /// unanswered while leave stood. Unlike a backoff it goes when leave
    /// is withdrawn, as when the last host goes: what ended it then was the
    /// withdrawal, and the Hub has not failed.
    unanswered_until: Option<Instant>,
}

impl Lane {
    /// Due at `soon`, with nothing else held against it.
    pub(crate) fn starting(soon: Option<Instant>) -> Self {
        Self {
            soon,
            ..Self::default()
        }
    }

    /// When it is due, at `soon` or at `also`, the sooner, but never before
    /// a backoff ends.
    pub(crate) fn due(&self, also: Option<Instant>) -> Option<Instant> {
        let due = match (self.soon, also) {
            (Some(soon), Some(also)) => soon.min(also),
            (due, None) | (None, due) => due?,
        };
        Some(
            [self.not_before, self.unanswered_until]
                .into_iter()
                .flatten()
                .fold(due, Instant::max),
        )
    }

    /// Due at once, a backoff notwithstanding.
    pub(crate) const fn again_at(&mut self, now: Instant) {
        self.soon = Some(now);
        self.not_before = None;
        self.unanswered_until = None;
    }

    pub(crate) const fn succeeded(&mut self) {
        self.wait = Duration::ZERO;
        self.not_before = None;
        self.unanswered_until = None;
    }

    /// Backs off, believing a wait the Hub stated within
    /// [`HISTORY_BACKOFF`], and is due again then.
    fn failed(&mut self, stated: Option<Duration>, now: Instant) {
        self.back_off(HISTORY_BACKOFF.failed(self.wait, stated), now);
    }

    /// Backs off as [`Self::failed`] does, but takes a wait the Hub stated
    /// whole, however long: it is never asked again sooner than it said.
    pub(crate) fn failed_honoring(&mut self, stated: Option<Duration>, now: Instant) {
        let doubled = HISTORY_BACKOFF.doubled(self.wait);
        self.back_off(stated.map_or(doubled, |stated| stated.max(doubled)), now);
    }

    fn back_off(&mut self, wait: Duration, now: Instant) {
        self.wait = wait;
        self.unanswered_until = None;
        self.not_before = Some(now + wait);
        self.soon = self.not_before;
    }

    /// Ended unanswered while leave stood: due again after the shortest
    /// wait.
    pub(crate) fn unanswered(&mut self, now: Instant) {
        let until = now + HISTORY_BACKOFF.shortest;
        self.unanswered_until = Some(until);
        self.soon = Some(until);
    }

    /// Leave was withdrawn with no ticket out: what ended unanswered is due
    /// when it returns.
    pub(crate) const fn withdrawn(&mut self, now: Instant) {
        if self.unanswered_until.take().is_some() {
            self.soon = Some(now);
        }
    }
}

/// The read pass under way, between its pages.
#[derive(Clone, Copy, Debug, Default)]
struct ReadPass {
    pages: u32,
    /// It forgot where reading stood: it may not again.
    forgot: bool,
}

/// When the next upload pass and the next page are due, for the leave the
/// host follows.
#[derive(Debug, Default)]
pub(crate) struct Pace {
    /// Leave to upload and read as last published.
    current: Option<HistoryPermit>,
    /// The last leave given. Leave withdrawn and given again unchanged, as
    /// around a clear, a Save that fails or the host's windows going and
    /// coming back, keeps what was due and the backoffs; a new one starts
    /// over.
    last: Option<HistoryPermit>,
    /// The earliest anything of the run goes: [`HISTORY_FIRST_WAIT`] after
    /// the first catalog, which nothing is asked for before.
    earliest: Option<Instant>,
    /// The last successful check of the saved Hub taken in.
    last_contact: Option<Instant>,
    /// A check of the saved settings has succeeded in this run, as last
    /// published. No read is asked for before one: the upload pass asks
    /// for the check.
    contacted: bool,
    /// A successful check was taken in while a ticket was out.
    contact_while_asking: bool,
    /// The ticket out.
    asking: Option<Ticket>,
    /// Leave was withdrawn while the ticket was out, whether or not it
    /// came back before the ticket ended.
    withdrawn_while_asking: bool,
    upload: Lane,
    /// The pass a growth of Watch History asks for, which each growth
    /// moves later.
    grew_due: Option<Instant>,
    read: Lane,
    reading: Option<ReadPass>,
    /// The passes in a row that stopped at [`READ_PASS_PAGES`].
    capped: u32,
}

impl Pace {
    /// Follows the Hub's state: leave given, withdrawn or given anew, and
    /// a successful check, after which an upload pass and a read are due at
    /// once, a backoff notwithstanding. One taken in while a ticket is out
    /// is kept for the ticket's end to weigh.
    pub(crate) fn follow(&mut self, state: &HubState, now: Instant) {
        if self.took_in(state.last_contact()) {
            if self.asking.is_some() {
                self.contact_while_asking = true;
            } else if self.ready() {
                self.upload.again_at(now);
                self.read.again_at(now);
            }
        }
        self.contacted = state.last_contact().is_some();
        let permit = state.history_permit();
        if permit == self.current {
            return;
        }
        self.current = permit;
        match permit {
            // What ended unanswered and then saw leave withdrawn was ended
            // by the withdrawal, whichever the driver took in first: it is
            // due when leave returns.
            None if self.asking.is_some() => self.withdrawn_while_asking = true,
            None => {
                self.upload.withdrawn(now);
                self.read.withdrawn(now);
            }
            Some(permit) if self.last != Some(permit) => {
                self.last = Some(permit);
                self.asking = None;
                self.withdrawn_while_asking = false;
                self.contact_while_asking = false;
                self.grew_due = None;
                self.reading = None;
                self.capped = 0;
                let first = self.ready().then_some(now + HISTORY_FIRST_WAIT);
                self.upload = Lane::starting(first);
                self.read = Lane::starting(first);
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

    /// The first catalog is in: the first pass and the first read wait
    /// [`HISTORY_FIRST_WAIT`], the pass first.
    pub(crate) fn catalog_ready(&mut self, now: Instant) {
        if !self.ready() {
            self.earliest = Some(now + HISTORY_FIRST_WAIT);
            self.upload.soon = self.earliest;
            self.read.soon = self.earliest;
        }
    }

    /// Watch History grew: a pass is due [`UPLOAD_GREW_WAIT`] after the
    /// last growth. It never moves a pass due sooner.
    pub(crate) fn grew(&mut self, now: Instant) {
        self.grew_due = Some(now + UPLOAD_GREW_WAIT);
    }

    fn upload_due(&self) -> Option<Instant> {
        self.upload.due(self.grew_due)
    }

    fn read_due(&self) -> Option<Instant> {
        self.read.due(None).filter(|_| self.contacted)
    }

    /// When the host's timer should fire, never before a backoff ends or
    /// the run's first wait: `None` while nothing may be asked for, as
    /// while a ticket is out, so no timer runs. Nothing is due before the
    /// first catalog, a growth of Watch History included.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.current?;
        let earliest = self.earliest?;
        if self.asking.is_some() {
            return None;
        }
        let due = [self.upload_due(), self.read_due()]
            .into_iter()
            .flatten()
            .min()?;
        Some(due.max(earliest))
    }

    /// The timer fired: a ticket for what is due, an upload pass before a
    /// page.
    pub(crate) fn fired(&mut self, now: Instant) -> Option<Ticket> {
        let permit = self.current?;
        if self.due()? > now {
            return None;
        }
        let is_due = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        let ticket = if is_due(self.upload_due()) {
            self.upload.soon = None;
            self.grew_due = None;
            Ticket::Upload(UploadTicket(permit))
        } else {
            self.read.soon = None;
            let first = self.reading.is_none();
            let pass = self.reading.get_or_insert_default();
            Ticket::Read(ReadTicket {
                permit,
                first,
                may_forget: !pass.forgot,
            })
        };
        self.asking = Some(ticket);
        self.withdrawn_while_asking = false;
        Some(ticket)
    }

    /// The ticket out ended: whether it was `ticket`, and whether a check
    /// succeeded or leave was withdrawn while it was out. A check that
    /// succeeded meanwhile makes the other kind due at once, as it would
    /// have with no ticket out.
    fn ended(&mut self, ticket: Ticket, now: Instant) -> Option<(bool, bool)> {
        if self.asking != Some(ticket) {
            return None;
        }
        self.asking = None;
        let checked_meanwhile = std::mem::take(&mut self.contact_while_asking);
        let withdrawn = std::mem::take(&mut self.withdrawn_while_asking);
        if checked_meanwhile {
            self.lane(Self::other(ticket)).again_at(now);
        }
        Some((checked_meanwhile, withdrawn))
    }

    const fn other(ticket: Ticket) -> Kind {
        match ticket {
            Ticket::Upload(_) => Kind::Read,
            Ticket::Read(_) => Kind::Upload,
        }
    }

    const fn lane(&mut self, kind: Kind) -> &mut Lane {
        match kind {
            Kind::Upload => &mut self.upload,
            Kind::Read => &mut self.read,
        }
    }

    /// Takes in a successful check a ticket reported: when it is a later
    /// one than any before, the other kind is due at once.
    fn reported(&mut self, contact: Option<Instant>, ticket: Ticket, now: Instant) {
        if self.took_in(contact) {
            self.lane(Self::other(ticket)).again_at(now);
        }
    }

    /// What ran for upload `ticket`: `None` when nothing was admitted or it
    /// was ended unanswered. After a check that succeeded a pass, and a
    /// read, are due at once. A pass or check that failed backs off and is
    /// asked again then; one ended unanswered is asked again after the
    /// shortest wait while leave stands, and when leave returns if it was
    /// withdrawn. But a pass that failed or was ended unanswered while a
    /// check succeeded is asked again at once: the Hub was just shown to
    /// answer.
    ///
    /// The checks a pass reports are taken in here, and a pass's failure
    /// is weighed against the latest check this pace has seen, so what
    /// this decides does not depend on whether the driver took in the
    /// Hub's state before or after the pass's end.
    pub(crate) fn completed(&mut self, ticket: UploadTicket, ran: Option<Ran>, now: Instant) {
        let ticket = Ticket::Upload(ticket);
        let Some((checked_meanwhile, withdrawn)) = self.ended(ticket, now) else {
            return;
        };
        match ran {
            Some(Ran::Checked(Ok(contact))) => {
                self.reported(Some(contact), ticket, now);
                self.upload.again_at(now);
            }
            // A check asked for only when none had succeeded in this run,
            // so one taken in meanwhile is a later one.
            Some(Ran::Checked(Err(_))) if checked_meanwhile => self.upload.again_at(now),
            Some(Ran::Checked(Err(_))) => self.upload.failed(None, now),
            Some(Ran::Passed(passed)) => {
                self.reported(passed.contact_ended, ticket, now);
                match passed.outcome {
                    Ok(()) => self.upload.succeeded(),
                    Err(failure) => {
                        self.failed(Kind::Upload, passed.contact_began, failure, now);
                    }
                }
            }
            None => self.unanswered(Kind::Upload, checked_meanwhile, withdrawn, now),
        }
    }

    /// How page `ticket` ended: `None` when nothing was admitted or it was
    /// ended unanswered. A page kept is followed at once by the next, until
    /// the Hub holds no more, when the next pass is due [`READ_INTERVAL`]
    /// later, or the pass has read [`READ_PASS_PAGES`], when it is due
    /// [`READ_ON_WAIT`] later, or [`READ_INTERVAL`] once [`READ_ON_PASSES`]
    /// in a row have stopped so. A pass that forgot where reading stood reads
    /// again from the start at once. Only a pass that ends so ends a
    /// backoff: a Hub that answers some pages and refuses the next is
    /// still failing. A page that failed ends the pass and backs off,
    /// unless a check succeeded while it ran; one ended unanswered ends the
    /// pass, which is due again as an upload pass would be. Checks are
    /// weighed as for an upload pass.
    pub(crate) fn paged(
        &mut self,
        ticket: ReadTicket,
        read: Option<Passed<ReadOutcome>>,
        now: Instant,
    ) {
        let ticket = Ticket::Read(ticket);
        let Some((checked_meanwhile, withdrawn)) = self.ended(ticket, now) else {
            return;
        };
        let pass = self.reading.take();
        let Some(passed) = read else {
            self.unanswered(Kind::Read, checked_meanwhile, withdrawn, now);
            return;
        };
        self.reported(passed.contact_ended, ticket, now);
        let paged = match passed.outcome {
            Ok(paged) => paged,
            Err(failure) => {
                self.failed(Kind::Read, passed.contact_began, failure, now);
                return;
            }
        };
        let mut pass = pass.unwrap_or_default();
        pass.pages += 1;
        pass.forgot |= paged == Paged::Forgot;
        let next = if paged == Paged::Done {
            self.capped = 0;
            READ_INTERVAL
        } else if pass.pages >= READ_PASS_PAGES {
            self.capped = self.capped.saturating_add(1);
            if self.capped < READ_ON_PASSES {
                READ_ON_WAIT
            } else {
                READ_INTERVAL
            }
        } else {
            self.reading = Some(pass);
            self.read.soon = Some(now);
            return;
        };
        self.read.succeeded();
        self.read.soon = Some(now + next);
    }

    /// A pass or page that `began` with that check as the last successful
    /// one failed. One that succeeded after, whether the request saw it or
    /// the driver took it in first, makes it due again at once; else it
    /// backs off.
    fn failed(
        &mut self,
        kind: Kind,
        began: Option<Instant>,
        failure: HistoryFailure,
        now: Instant,
    ) {
        let later = self.last_contact > began;
        let lane = self.lane(kind);
        if later {
            lane.again_at(now);
        } else {
            lane.failed(failure.wait, now);
        }
    }

    /// A request of `kind` ended unanswered: due again at once when a check
    /// succeeded meanwhile, when leave returns if it was withdrawn, which
    /// is no failure, and else after the shortest wait.
    fn unanswered(&mut self, kind: Kind, checked_meanwhile: bool, withdrawn: bool, now: Instant) {
        let lane = self.lane(kind);
        if checked_meanwhile {
            lane.again_at(now);
        } else if withdrawn {
            lane.soon = Some(now);
        } else {
            lane.unanswered(now);
        }
    }
}

#[cfg(test)]
mod tests;
