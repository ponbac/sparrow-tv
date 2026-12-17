//! When the Follows driver ([`crate::Hub::follows_driver`]) asks for a
//! round. Pure, as the history pace is, and keeping leave, checks and its
//! ticket as that one does ([`Leave`]): the driver passes its monotonic
//! time in, runs one cancellable timer at [`FollowsPace::due`] and asks
//! for what [`FollowsPace::fired`] gives when it fires. One round runs at
//! a time, and while one is out no timer runs.

use std::time::{Duration, Instant};

use super::{FollowsPermit, FollowsRan, Weighed};
use crate::pace::{Given, HISTORY_FIRST_WAIT, Lane, Leave, Stated, UPLOAD_GREW_WAIT};

/// The wait from the first catalog, or from leave being given, to the
/// first round: as for Watch History.
const FOLLOWS_FIRST_WAIT: Duration = HISTORY_FIRST_WAIT;
/// The wait from the viewer's last edit to a round: a burst of presses is
/// one round, half a minute after it stops.
const FOLLOWS_PRESS_WAIT: Duration = UPLOAD_GREW_WAIT;
/// The wait from a round that went through to the next. Every round reads
/// the Hub's whole list, every tombstone included, and Follows change
/// rarely: start-up, the viewer's edits and Test cover what matters.
const FOLLOWS_IDLE: Duration = Duration::from_secs(2 * 60 * 60);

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
    leave: Leave<FollowsPermit, FollowsTicket>,
    /// Follows were read and are on: nothing is asked for, and no timer
    /// runs, while they are being read or are off.
    follows_ready: bool,
    lane: Lane,
    /// The round the viewer's last edit asks for, which each edit moves
    /// later.
    pressed_due: Option<Instant>,
}

impl FollowsPace {
    /// Follows the Hub's state: leave given, withdrawn or given anew, and
    /// a successful check, after which a round is due at once, a backoff
    /// or a hold notwithstanding.
    pub(crate) fn follow(&mut self, state: &crate::HubState, now: Instant) {
        let followed = self.leave.follow(
            state.last_contact(),
            state.follows_permit(),
            FOLLOWS_FIRST_WAIT,
            now,
        );
        if followed.contact {
            self.lane.again_at(now);
        }
        match followed.leave {
            Given::Same => {}
            Given::Withdrawn => self.lane.withdrawn(now),
            Given::New { first } => {
                self.pressed_due = None;
                self.lane = Lane::starting(first);
            }
        }
    }

    /// The first catalog is in: the first round waits
    /// [`FOLLOWS_FIRST_WAIT`].
    pub(crate) fn catalog_ready(&mut self, now: Instant) {
        if let Some(first) = self.leave.catalog_ready(FOLLOWS_FIRST_WAIT, now) {
            self.lane.due_at(first);
        }
    }

    /// Whether Follows were read and are on.
    pub(crate) const fn follows_ready(&mut self, ready: bool) {
        self.follows_ready = ready;
    }

    /// The viewer edited Follows: a round is due [`FOLLOWS_PRESS_WAIT`]
    /// after the last edit. It never moves a round due sooner, nor one held
    /// back after a list over the cap.
    pub(crate) fn pressed(&mut self, now: Instant) {
        self.pressed_due = Some(now + FOLLOWS_PRESS_WAIT);
    }

    /// When the host's timer should fire, never before a backoff or a hold
    /// ends or the run's first wait: `None` while nothing may be asked
    /// for, so no timer runs.
    pub(crate) fn due(&self) -> Option<Instant> {
        let earliest = self.leave.open()?;
        if !self.follows_ready {
            return None;
        }
        Some(self.lane.due(self.pressed_due)?.max(earliest))
    }

    /// The timer fired: a ticket for the round due. It takes in every edit
    /// made before it, so none of them makes another due.
    pub(crate) fn fired(&mut self, now: Instant) -> Option<FollowsTicket> {
        let permit = self.leave.current()?;
        if self.due()? > now {
            return None;
        }
        self.lane.fired();
        self.pressed_due = None;
        let ticket = FollowsTicket(permit);
        self.leave.ask(ticket);
        Some(ticket)
    }

    /// What ran for `ticket`: `None` when nothing was admitted or it was
    /// ended unanswered. After a check that succeeded a round is due at
    /// once. A round that went through is due again [`FOLLOWS_IDLE`]
    /// later, and one that found the Hub's list too long too, then
    /// whatever the viewer presses: each would read a list that long for
    /// nothing. But a check that succeeded after the round's GET went out
    /// makes one more round due at once, as the Test that made it asks. A
    /// failure backs off, taking a wait the Hub stated whole, wherever it
    /// came, unless a check succeeded since; one ended unanswered is due
    /// again as an upload pass would be.
    pub(crate) fn completed(
        &mut self,
        ticket: FollowsTicket,
        ran: Option<FollowsRan>,
        now: Instant,
    ) {
        let Some((checked_meanwhile, withdrawn)) = self.leave.ended(ticket) else {
            return;
        };
        match ran {
            Some(FollowsRan::Checked(Ok(contact))) => {
                self.leave.took_in(Some(contact));
                self.lane.again_at(now);
            }
            Some(FollowsRan::Checked(Err(failure))) => {
                (self.lane).failed(checked_meanwhile, Stated::Whole(failure.wait), now);
            }
            Some(FollowsRan::Round(passed)) => {
                self.leave.took_in(passed.contact_ended);
                let checked_since = self.leave.last_contact() > passed.contact_began;
                match passed.outcome.weighed() {
                    Weighed::Failed { wait } => {
                        self.lane.failed(checked_since, Stated::Whole(wait), now);
                    }
                    went => {
                        self.lane.succeeded();
                        if checked_since {
                            self.lane.again_at(now);
                        } else if went == Weighed::Over {
                            self.lane.held_until(now + FOLLOWS_IDLE);
                        } else {
                            self.lane.due_at(now + FOLLOWS_IDLE);
                        }
                    }
                }
            }
            None => self.lane.unanswered(checked_meanwhile, withdrawn, now),
        }
    }
}

#[cfg(test)]
mod tests;
