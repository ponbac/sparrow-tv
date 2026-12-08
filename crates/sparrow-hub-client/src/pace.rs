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
    transport::LONGEST_RETRY,
    upload::{HistoryFailure, HistoryPermit, UploadOutcome},
};

/// The wait from the first catalog, or from leave being given, to the
/// first upload pass and the first read. Nothing of a run goes sooner
/// after the first catalog, whatever asks for it.
pub(crate) const HISTORY_FIRST_WAIT: Duration = Duration::from_secs(5);
/// The wait from the last growth of Watch History to a pass: a burst of
/// channel changes is one pass, 30 s after it stops.
pub(crate) const UPLOAD_GREW_WAIT: Duration = Duration::from_secs(30);
/// How uploads, reads and rounds of Follows that fail back off, each on
/// its own. Kept in memory only.
pub(crate) const SIDE_BACKOFF: HubBackoff = HubBackoff {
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

/// How a lane that failed takes a wait the Hub stated.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Stated {
    /// Believed within [`SIDE_BACKOFF`], as for Watch History.
    Within(Option<Duration>),
    /// Taken whole, however long, as for Follows: never asked again sooner
    /// than the Hub said.
    Whole(Option<Duration>),
}

/// When one kind of request is next due, and its backoff.
#[derive(Debug, Default)]
pub(crate) struct Lane {
    /// Due without waiting for anything else: the first, one after a
    /// check, the next page, or one after a backoff or an interval.
    soon: Option<Instant>,
    /// The backoff after the last one failed, until one succeeds.
    wait: Duration,
    /// None before this: the backoff's end, or the end of a hold.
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
    /// a backoff or a hold ends.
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

    /// Due at `at`, unless a backoff or a hold ends later.
    pub(crate) const fn due_at(&mut self, at: Instant) {
        self.soon = Some(at);
    }

    /// A ticket for it went out: nothing is due until it ends.
    pub(crate) const fn fired(&mut self) {
        self.soon = None;
    }

    /// Due at once, a backoff or a hold notwithstanding.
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

    /// Due at `until` and not before, whatever else asks for it, without
    /// backing off: the Hub answered.
    pub(crate) const fn held_until(&mut self, until: Instant) {
        self.not_before = Some(until);
        self.soon = Some(until);
    }

    /// One that began with the last successful check before
    /// `checked_since` failed. A check that succeeded since, whether the
    /// request saw it or the driver took it in first, makes it due again at
    /// once: the Hub was just shown to answer. Else it backs off, taking
    /// the Hub's stated wait as `stated` says, and is due again then.
    pub(crate) fn failed(&mut self, checked_since: bool, stated: Stated, now: Instant) {
        if checked_since {
            self.again_at(now);
            return;
        }
        let wait = match stated {
            Stated::Within(stated) => SIDE_BACKOFF.failed(self.wait, stated),
            Stated::Whole(stated) => {
                let doubled = SIDE_BACKOFF.doubled(self.wait);
                stated.map_or(doubled, |stated| stated.max(doubled))
            }
        };
        self.back_off(wait, now);
    }

    /// No wait is longer than the longest the transport takes a stated
    /// wait as, a day, so the deadline is always one a clock can hold.
    fn back_off(&mut self, wait: Duration, now: Instant) {
        self.wait = wait.min(LONGEST_RETRY);
        self.unanswered_until = None;
        self.not_before = Some(now + self.wait);
        self.soon = self.not_before;
    }

    /// One ended unanswered: due again at once when a check succeeded
    /// meanwhile, when leave returns if it was withdrawn, which is no
    /// failure, and else after the shortest wait.
    pub(crate) fn unanswered(&mut self, checked_meanwhile: bool, withdrawn: bool, now: Instant) {
        if checked_meanwhile {
            self.again_at(now);
        } else if withdrawn {
            self.soon = Some(now);
        } else {
            let until = now + SIDE_BACKOFF.shortest;
            self.unanswered_until = Some(until);
            self.soon = Some(until);
        }
    }

    /// Leave was withdrawn with no ticket out: what ended unanswered is due
    /// when it returns.
    pub(crate) const fn withdrawn(&mut self, now: Instant) {
        if self.unanswered_until.take().is_some() {
            self.soon = Some(now);
        }
    }
}

/// What a pace keeps of leave, of checks and of its ticket out, the same
/// for Watch History and for Follows: leave withdrawn and given again
/// unchanged keeps what was due and the backoffs, and a new one starts
/// over.
#[derive(Debug)]
pub(crate) struct Leave<P, T> {
    /// Leave as last published.
    current: Option<P>,
    /// The last leave given.
    last: Option<P>,
    /// The earliest anything of the run goes: the first wait after the
    /// first catalog, which nothing is asked for before.
    earliest: Option<Instant>,
    /// The last successful check of the saved Hub taken in.
    last_contact: Option<Instant>,
    /// A successful check was taken in while a ticket was out.
    contact_while_asking: bool,
    /// The ticket out.
    asking: Option<T>,
    /// Leave was withdrawn while the ticket was out, whether or not it
    /// came back before the ticket ended.
    withdrawn_while_asking: bool,
}

impl<P, T> Default for Leave<P, T> {
    fn default() -> Self {
        Self {
            current: None,
            last: None,
            earliest: None,
            last_contact: None,
            contact_while_asking: false,
            asking: None,
            withdrawn_while_asking: false,
        }
    }
}

/// What following the Hub's state asks of a pace's lanes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Followed {
    /// A later successful check, with no ticket out once the catalog is
    /// in: what is due goes at once, a backoff notwithstanding. One taken
    /// in while a ticket is out is kept for the ticket's end to weigh.
    pub(crate) contact: bool,
    pub(crate) leave: Given,
}

/// What became of leave.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Given {
    /// As it was, or withdrawn while a ticket was out, which the ticket's
    /// end weighs.
    Same,
    /// Withdrawn with no ticket out.
    Withdrawn,
    /// Given anew: the lanes start over, the first due at `first`.
    New { first: Option<Instant> },
}

impl<P: Copy + Eq, T: Copy + Eq> Leave<P, T> {
    /// Follows the Hub's last successful check and the leave it gives now.
    /// New leave is first due `first_wait` after `now`, once the catalog
    /// is in.
    pub(crate) fn follow(
        &mut self,
        contact: Option<Instant>,
        permit: Option<P>,
        first_wait: Duration,
        now: Instant,
    ) -> Followed {
        let mut later = self.took_in(contact);
        if later && self.asking.is_some() {
            self.contact_while_asking = true;
            later = false;
        }
        let contact = later && self.ready();
        if permit == self.current {
            return Followed {
                contact,
                leave: Given::Same,
            };
        }
        self.current = permit;
        let leave = match permit {
            // What ended unanswered and then saw leave withdrawn was ended
            // by the withdrawal, whichever the driver took in first: it is
            // due when leave returns.
            None if self.asking.is_some() => {
                self.withdrawn_while_asking = true;
                Given::Same
            }
            None => Given::Withdrawn,
            Some(permit) if self.last != Some(permit) => {
                self.last = Some(permit);
                self.asking = None;
                self.withdrawn_while_asking = false;
                self.contact_while_asking = false;
                Given::New {
                    first: self.ready().then_some(now + first_wait),
                }
            }
            Some(_) => Given::Same,
        };
        Followed { contact, leave }
    }

    /// Takes in a successful check: whether it is a later one than any
    /// taken in before.
    pub(crate) fn took_in(&mut self, contact: Option<Instant>) -> bool {
        let later = contact > self.last_contact;
        self.last_contact = self.last_contact.max(contact);
        later
    }

    pub(crate) const fn last_contact(&self) -> Option<Instant> {
        self.last_contact
    }

    const fn ready(&self) -> bool {
        self.earliest.is_some()
    }

    /// The first catalog is in: when the first request is due, `first_wait`
    /// from `now`. `None` for any later catalog.
    pub(crate) fn catalog_ready(&mut self, first_wait: Duration, now: Instant) -> Option<Instant> {
        if self.ready() {
            return None;
        }
        self.earliest = Some(now + first_wait);
        self.earliest
    }

    /// The earliest anything may be due, while leave stands and no ticket
    /// is out: `None` otherwise, so no timer runs.
    pub(crate) fn open(&self) -> Option<Instant> {
        self.current?;
        let earliest = self.earliest?;
        self.asking.is_none().then_some(earliest)
    }

    /// The leave in force.
    pub(crate) const fn current(&self) -> Option<P> {
        self.current
    }

    /// `ticket` went out.
    pub(crate) fn ask(&mut self, ticket: T) {
        self.asking = Some(ticket);
        self.withdrawn_while_asking = false;
    }

    /// The ticket out ended: whether it was `ticket`, and whether a check
    /// succeeded or leave was withdrawn while it was out.
    pub(crate) fn ended(&mut self, ticket: T) -> Option<(bool, bool)> {
        if self.asking != Some(ticket) {
            return None;
        }
        self.asking = None;
        let checked_meanwhile = std::mem::take(&mut self.contact_while_asking);
        let withdrawn = std::mem::take(&mut self.withdrawn_while_asking);
        Some((checked_meanwhile, withdrawn))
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
    /// Leave to upload and read, checks and the ticket out. Leave
    /// withdrawn and given again unchanged, as around a clear, a Save that
    /// fails or the host's windows going and coming back, keeps what was
    /// due and the backoffs; a new one starts over.
    leave: Leave<HistoryPermit, Ticket>,
    /// A check of the saved settings has succeeded in this run, as last
    /// published. No read is asked for before one: the upload pass asks
    /// for the check.
    contacted: bool,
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
        let followed = self.leave.follow(
            state.last_contact(),
            state.history_permit(),
            HISTORY_FIRST_WAIT,
            now,
        );
        if followed.contact {
            self.upload.again_at(now);
            self.read.again_at(now);
        }
        self.contacted = state.last_contact().is_some();
        match followed.leave {
            Given::Same => {}
            Given::Withdrawn => {
                self.upload.withdrawn(now);
                self.read.withdrawn(now);
            }
            Given::New { first } => {
                self.grew_due = None;
                self.reading = None;
                self.capped = 0;
                self.upload = Lane::starting(first);
                self.read = Lane::starting(first);
            }
        }
    }

    /// The first catalog is in: the first pass and the first read wait
    /// [`HISTORY_FIRST_WAIT`], the pass first.
    pub(crate) fn catalog_ready(&mut self, now: Instant) {
        if let Some(first) = self.leave.catalog_ready(HISTORY_FIRST_WAIT, now) {
            self.upload.due_at(first);
            self.read.due_at(first);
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
        let earliest = self.leave.open()?;
        let due = [self.upload_due(), self.read_due()]
            .into_iter()
            .flatten()
            .min()?;
        Some(due.max(earliest))
    }

    /// The timer fired: a ticket for what is due, an upload pass before a
    /// page.
    pub(crate) fn fired(&mut self, now: Instant) -> Option<Ticket> {
        let permit = self.leave.current()?;
        if self.due()? > now {
            return None;
        }
        let is_due = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        let ticket = if is_due(self.upload_due()) {
            self.upload.fired();
            self.grew_due = None;
            Ticket::Upload(UploadTicket(permit))
        } else {
            self.read.fired();
            let first = self.reading.is_none();
            let pass = self.reading.get_or_insert_default();
            Ticket::Read(ReadTicket {
                permit,
                first,
                may_forget: !pass.forgot,
            })
        };
        self.leave.ask(ticket);
        Some(ticket)
    }

    /// The ticket out ended: whether it was `ticket`, and whether a check
    /// succeeded or leave was withdrawn while it was out. A check that
    /// succeeded meanwhile makes the other kind due at once, as it would
    /// have with no ticket out.
    fn ended(&mut self, ticket: Ticket, now: Instant) -> Option<(bool, bool)> {
        let (checked_meanwhile, withdrawn) = self.leave.ended(ticket)?;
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
        if self.leave.took_in(contact) {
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
            Some(Ran::Checked(Err(_))) => {
                (self.upload).failed(checked_meanwhile, Stated::Within(None), now);
            }
            Some(Ran::Passed(passed)) => {
                self.reported(passed.contact_ended, ticket, now);
                match passed.outcome {
                    Ok(()) => self.upload.succeeded(),
                    Err(failure) => {
                        self.failed(Kind::Upload, passed.contact_began, failure, now);
                    }
                }
            }
            None => self.upload.unanswered(checked_meanwhile, withdrawn, now),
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
            self.read.unanswered(checked_meanwhile, withdrawn, now);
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
            self.read.due_at(now);
            return;
        };
        self.read.succeeded();
        self.read.due_at(now + next);
    }

    /// A pass or page that `began` with that check as the last successful
    /// one failed: due again at once if one succeeded after, whether the
    /// request saw it or the driver took it in first; else it backs off.
    fn failed(
        &mut self,
        kind: Kind,
        began: Option<Instant>,
        failure: HistoryFailure,
        now: Instant,
    ) {
        let checked_since = self.leave.last_contact() > began;
        (self.lane(kind)).failed(checked_since, Stated::Within(failure.wait), now);
    }
}

#[cfg(test)]
mod tests;
