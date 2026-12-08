//! When the Follows driver ([`crate::Hub::follows_driver`]) asks for a
//! round. Pure, as the history pace is: the driver passes its monotonic
//! time in, runs one cancellable timer at [`FollowsPace::due`] and asks
//! for what [`FollowsPace::fired`] gives when it fires. One round runs at
//! a time, and while one is out no timer runs.

use std::time::{Duration, Instant};

use super::{FollowsPermit, FollowsRan, RoundOutcome};
use crate::{
    HubState,
    pace::{HISTORY_FIRST_WAIT, Lane, UPLOAD_GREW_WAIT},
};

/// The wait from the first catalog, or from leave being given, to the
/// first round: as for Watch History.
const FOLLOWS_FIRST_WAIT: Duration = HISTORY_FIRST_WAIT;
/// The wait from the viewer's last edit to a round: a burst of presses is
/// one round, half a minute after it stops.
pub(crate) const FOLLOWS_PRESS_WAIT: Duration = UPLOAD_GREW_WAIT;
/// The wait from a round that went through to the next. Every round reads
/// the Hub's whole list, every tombstone included, and Follows change
/// rarely: start-up, the viewer's edits and Test cover what matters.
pub(crate) const FOLLOWS_IDLE: Duration = Duration::from_secs(2 * 60 * 60);

/// A round the host asked for, under the leave it was asked under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FollowsTicket(FollowsPermit);

impl FollowsTicket {
    pub(crate) const fn permit(self) -> FollowsPermit {
        self.0
    }
}

/// When the next round is due, for the leave the host follows.
#[derive(Debug, Default)]
pub(crate) struct FollowsPace {
    /// Leave to sync as last published.
    current: Option<FollowsPermit>,
    /// The last leave given. Leave withdrawn and given again unchanged, as
    /// when the host's windows go and come back, keeps what was due and
    /// the backoff; a new one starts over.
    last: Option<FollowsPermit>,
    /// The earliest a round goes: [`FOLLOWS_FIRST_WAIT`] after the first
    /// catalog, which nothing is asked for before.
    earliest: Option<Instant>,
    /// Follows were read and are on: nothing is asked for, and no timer
    /// runs, while they are being read or are off.
    follows_ready: bool,
    /// The last successful check of the saved Hub taken in.
    last_contact: Option<Instant>,
    /// A successful check was taken in while a ticket was out.
    contact_while_asking: bool,
    asking: Option<FollowsTicket>,
    /// Leave was withdrawn while the ticket was out.
    withdrawn_while_asking: bool,
    lane: Lane,
    /// The round the viewer's last edit asks for, which each edit moves
    /// later.
    pressed_due: Option<Instant>,
}

impl FollowsPace {
    /// Follows the Hub's state: leave given, withdrawn or given anew, and
    /// a successful check, after which a round is due at once, a backoff
    /// notwithstanding.
    pub(crate) fn follow(&mut self, state: &HubState, now: Instant) {
        if self.took_in(state.last_contact()) {
            if self.asking.is_some() {
                self.contact_while_asking = true;
            } else if self.ready() {
                self.lane.again_at(now);
            }
        }
        let permit = state.follows_permit();
        if permit == self.current {
            return;
        }
        self.current = permit;
        match permit {
            None if self.asking.is_some() => self.withdrawn_while_asking = true,
            None => self.lane.withdrawn(now),
            Some(permit) if self.last != Some(permit) => {
                self.last = Some(permit);
                self.asking = None;
                self.withdrawn_while_asking = false;
                self.contact_while_asking = false;
                self.pressed_due = None;
                self.lane = Lane::starting(self.ready().then_some(now + FOLLOWS_FIRST_WAIT));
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

    /// The first catalog is in: the first round waits
    /// [`FOLLOWS_FIRST_WAIT`].
    pub(crate) fn catalog_ready(&mut self, now: Instant) {
        if !self.ready() {
            self.earliest = Some(now + FOLLOWS_FIRST_WAIT);
            self.lane.soon = self.earliest;
        }
    }

    /// Whether Follows were read and are on.
    pub(crate) const fn follows_ready(&mut self, ready: bool) {
        self.follows_ready = ready;
    }

    /// The viewer edited Follows and left something to send: a round is
    /// due [`FOLLOWS_PRESS_WAIT`] after the last such edit. It never moves
    /// a round due sooner.
    pub(crate) fn pressed(&mut self, now: Instant) {
        self.pressed_due = Some(now + FOLLOWS_PRESS_WAIT);
    }

    /// When the host's timer should fire, never before a backoff ends or
    /// the run's first wait: `None` while nothing may be asked for, so no
    /// timer runs.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.current?;
        let earliest = self.earliest?;
        if !self.follows_ready || self.asking.is_some() {
            return None;
        }
        Some(self.lane.due(self.pressed_due)?.max(earliest))
    }

    /// The timer fired: a ticket for the round due. It takes in every edit
    /// made before it, so none of them makes another due.
    pub(crate) fn fired(&mut self, now: Instant) -> Option<FollowsTicket> {
        let permit = self.current?;
        if self.due()? > now {
            return None;
        }
        self.lane.soon = None;
        self.pressed_due = None;
        let ticket = FollowsTicket(permit);
        self.asking = Some(ticket);
        self.withdrawn_while_asking = false;
        Some(ticket)
    }

    /// What ran for `ticket`: `None` when nothing was admitted or it was
    /// ended unanswered. After a check that succeeded a round is due at
    /// once. A round that went through, found the Hub's list too long or
    /// found Follows off is due again [`FOLLOWS_IDLE`] later. One that
    /// failed backs off, taking a wait the Hub stated whole, unless a check
    /// succeeded while it ran; one ended unanswered is due again as an
    /// upload pass would be.
    pub(crate) fn completed(
        &mut self,
        ticket: FollowsTicket,
        ran: Option<FollowsRan>,
        now: Instant,
    ) {
        if self.asking != Some(ticket) {
            return;
        }
        self.asking = None;
        let checked_meanwhile = std::mem::take(&mut self.contact_while_asking);
        let withdrawn = std::mem::take(&mut self.withdrawn_while_asking);
        match ran {
            Some(FollowsRan::Checked(Ok(contact))) => {
                self.took_in(Some(contact));
                self.lane.again_at(now);
            }
            Some(FollowsRan::Checked(Err(_))) if checked_meanwhile => self.lane.again_at(now),
            Some(FollowsRan::Checked(Err(_))) => self.lane.failed_honoring(None, now),
            Some(FollowsRan::Round(passed)) => {
                self.took_in(passed.contact_ended);
                match passed.outcome {
                    RoundOutcome::Synced | RoundOutcome::Over | RoundOutcome::Off => {
                        self.lane.succeeded();
                        self.lane.soon = Some(now + FOLLOWS_IDLE);
                    }
                    RoundOutcome::Failed { .. } if self.last_contact > passed.contact_began => {
                        self.lane.again_at(now);
                    }
                    RoundOutcome::Failed { wait } => self.lane.failed_honoring(wait, now),
                }
            }
            None if checked_meanwhile => self.lane.again_at(now),
            None if withdrawn => self.lane.soon = Some(now),
            None => self.lane.unanswered(now),
        }
    }
}

#[cfg(test)]
mod tests;
