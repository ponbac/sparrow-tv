//! Which Sport each Event on Home is, as the owner's Hub guesses it: the
//! answers kept for this run, and the pace of the reads that ask.
//!
//! Only Events Home presents are asked about, never Watch History: the Hub
//! hands text it has not seen to a hosted model, and history would tell it
//! what was watched. Nothing here is kept past the run; after a restart the
//! Hub answers from its own cache.

use std::{
    collections::{HashMap, HashSet},
    fmt::{self, Debug, Formatter},
    time::Duration,
};

use sparrow_core::{EventText, Sport, SportAnswer, SportsFailure, SportsOutcome};

use super::policy::{SPORT_BOOK_CAP, SPORT_FIRST_WAIT, SPORT_LONGEST_WAIT, SPORT_SHORTEST_WAIT};

/// One read of the Sports of `events`, the Events due an answer: those
/// never asked about first, in the order Home presents them, then those
/// asked before whose wait is over, the longest unasked first. The host
/// asks the Hub and hands back the completion this makes, with how many of
/// the Events its request held. `Debug` shows how many, never their text.
pub struct SportsRead {
    id: u64,
    events: Vec<EventText>,
}

impl SportsRead {
    pub fn events(&self) -> &[EventText] {
        &self.events
    }

    /// What the Hub made of the read: `sent`, how many of the first events
    /// the request held (none when no request went out), and its answers,
    /// each under the text it answers, or why it settled nothing. Only the
    /// Events sent count as asked; the rest, and an Event sent with no
    /// answer, stay due as they were. The count is part of the completion
    /// so that no path can hand one back without saying it.
    pub fn completed(mut self, sent: usize, outcome: SportsOutcome) -> SportsCompletion {
        self.events.truncate(sent);
        SportsCompletion {
            id: self.id,
            events: self.events,
            outcome,
        }
    }
}

impl Debug for SportsRead {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SportsRead")
            .field("events", &self.events.len())
            .finish_non_exhaustive()
    }
}

/// What a [`SportsRead`] found.
pub struct SportsCompletion {
    id: u64,
    events: Vec<EventText>,
    outcome: SportsOutcome,
}

/// What Home knows of one Event's Sport in this run.
#[derive(Clone, Copy)]
enum Known {
    Ready(Sport),
    Unknown,
    Rejected,
    /// Ask again from `due`. `asked` is when it was last sent, kept with
    /// the entry so that it lasts as long as the entry does, also while
    /// the Event is off Home: back, it still goes after an Event never
    /// asked about.
    Pending {
        due: Duration,
        asked: Duration,
    },
}

enum Pace {
    /// No Hub.
    Off,
    /// A Hub, and no wait fixed yet: the first starts when the timer is
    /// first armed after the first Events read.
    Fresh,
    /// No read before `not_before`.
    Paced { not_before: Duration },
    /// A read went out at `at`.
    Asking { id: u64, at: Duration },
    /// The Hub rejected more Events than the book holds: it is not
    /// answering sensibly, and nothing is asked until it changes.
    Stopped,
}

/// The answers of this run, keyed by the text as it is sent, and the pace
/// of the reads, on the host's clock, which Home never reads itself: a
/// moment is the time since that clock began. One read at a time. A read that settles something is followed
/// by the next after [`SPORT_SHORTEST_WAIT`]; one that settles nothing
/// waits at least twice the wait before it and the shortest wait the Hub
/// asked for, to [`SPORT_LONGEST_WAIT`]. A pending Event keeps its own
/// deadline, and an Event Home newly presents waits
/// [`SPORT_SHORTEST_WAIT`] from the first time the timer is armed after.
pub(crate) struct SportsState {
    pace: Pace,
    book: HashMap<EventText, Known>,
    /// The texts Home last presented, best first, which reads ask about.
    candidates: Vec<EventText>,
    /// When each candidate never answered may first be asked, fixed when
    /// the timer is first armed after it is presented.
    due_from: HashMap<EventText, Duration>,
    /// When each candidate with nothing in the book was last sent, though
    /// no answer came back, so the longest unasked of the due go first and
    /// a request that keeps failing does not keep the rest waiting. A
    /// pending Event's stamp is in its book entry instead.
    asked: HashMap<EventText, Duration>,
    /// Whether the candidates or the book changed since [`Self::arm`]
    /// last looked; until they do, it answers `due` again.
    changed: bool,
    /// The earliest a candidate is due, as of that look.
    due: Option<Duration>,
    /// The wait after the last read.
    wait: Duration,
    next_id: u64,
}

impl Default for SportsState {
    fn default() -> Self {
        Self {
            pace: Pace::Off,
            book: HashMap::new(),
            candidates: Vec::new(),
            due_from: HashMap::new(),
            asked: HashMap::new(),
            changed: true,
            due: None,
            wait: Duration::ZERO,
            next_id: 0,
        }
    }
}

impl SportsState {
    pub(crate) fn on(&self) -> bool {
        !matches!(self.pace, Pace::Off)
    }

    /// Starts over, forgetting every answer and the read in flight, whose
    /// completion is then ignored; asking again after the first Events
    /// read and [`SPORT_FIRST_WAIT`].
    pub(crate) fn start(&mut self) {
        self.reset();
        self.pace = Pace::Fresh;
    }

    /// Stops asking and forgets every answer.
    pub(crate) fn stop(&mut self) {
        self.reset();
    }

    fn reset(&mut self) {
        *self = Self {
            next_id: self.next_id,
            ..Self::default()
        };
    }

    /// When `text` was last sent, if ever.
    fn last_asked(&self, text: &EventText) -> Option<Duration> {
        match self.book.get(text) {
            Some(Known::Pending { asked, .. }) => Some(*asked),
            _ => self.asked.get(text).copied(),
        }
    }

    /// The Sport a card is labelled with: an answer that names one.
    pub(crate) fn sport(&self, text: &EventText) -> Option<Sport> {
        match self.book.get(text) {
            Some(Known::Ready(sport)) => sport.label().map(|_| *sport),
            _ => None,
        }
    }

    /// Takes what Home presents now. It never asks: every read waits for
    /// the timer, so a rebuild, whatever caused it (a catalog refresh, a tune,
    /// the clock), makes no Hub call.
    pub(crate) fn sync(&mut self, candidates: Vec<EventText>) {
        if self.on() && self.candidates != candidates {
            self.candidates = candidates;
            self.changed = true;
        }
    }

    /// The moment Home next wants woken, as of `now`: the earliest a
    /// candidate is due and a read may go. None while off, before the
    /// first Events read (`events_read`), while asking or stopped, or with
    /// nothing that will fall due. Not only a question: the first call
    /// after the first Events read fixes the first wait from `now`, and a
    /// call fixes when each newly presented Event may first be asked. The
    /// host asks on every frame; the candidates are looked at again only
    /// when they or the answers have changed since.
    pub(crate) fn arm(&mut self, now: Duration, events_read: bool) -> Option<Duration> {
        let first = matches!(self.pace, Pace::Fresh);
        if first {
            if !events_read {
                return None;
            }
            // `start` left `changed` set, so the first read's Events are
            // looked at below.
            self.pace = Pace::Paced {
                not_before: now + SPORT_FIRST_WAIT,
            };
        }
        let Pace::Paced { not_before } = self.pace else {
            return None;
        };
        if std::mem::take(&mut self.changed) {
            // What the first read asks waits only the first wait; an Event
            // presented later waits the shortest wait from this look.
            let from = if first {
                not_before
            } else {
                now + SPORT_SHORTEST_WAIT
            };
            self.reconcile(from);
        }
        self.due.map(|due| due.max(not_before))
    }

    /// Forgets when Events Home no longer presents were due and last
    /// asked, fixes `from` as when those newly presented may first be
    /// asked, and finds the earliest a candidate is due.
    fn reconcile(&mut self, from: Duration) {
        let present: HashSet<&EventText> = self.candidates.iter().collect();
        self.due_from.retain(|text, _| present.contains(text));
        self.asked.retain(|text, _| present.contains(text));
        for text in &self.candidates {
            if !self.book.contains_key(text) && !self.due_from.contains_key(text) {
                self.due_from.insert(text.clone(), from);
            }
        }
        self.due = (self.candidates.iter())
            .filter_map(|text| match self.book.get(text) {
                None => self.due_from.get(text).copied(),
                Some(Known::Pending { due, .. }) => Some(*due),
                Some(Known::Ready(_) | Known::Unknown | Known::Rejected) => None,
            })
            .min();
    }

    /// The timer [`Self::arm`] asked for ran out at `now`: the read to
    /// make, if a read may go and an Event is due.
    pub(crate) fn fired(&mut self, now: Duration) -> Option<SportsRead> {
        let Pace::Paced { not_before } = self.pace else {
            return None;
        };
        if now < not_before {
            return None;
        }
        // Due: never answered and its first wait over, or pending and its own
        // wait over. Those never asked go first, in the order Home presents
        // them, so Events that stay pending, or a request that keeps
        // failing, cannot keep the others out of a request that holds only
        // the first ones; then the rest, the longest unasked first.
        let due = (self.candidates.iter()).filter(|text| match self.book.get(*text) {
            None => self.due_from.get(*text).is_some_and(|from| *from <= now),
            Some(Known::Pending { due, .. }) => *due <= now,
            Some(_) => false,
        });
        let (never, mut again): (Vec<&EventText>, Vec<&EventText>) =
            due.partition(|text| self.last_asked(text).is_none());
        again.sort_by_key(|text| self.last_asked(text));
        let events: Vec<EventText> = never.into_iter().chain(again).cloned().collect();
        if events.is_empty() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.pace = Pace::Asking { id, at: now };
        Some(SportsRead { id, events })
    }

    /// Takes the completion of the read in flight at `now`, and returns
    /// whether a label changed: never for another read, which is ignored.
    pub(crate) fn complete(&mut self, completion: SportsCompletion, now: Duration) -> bool {
        let at = match self.pace {
            Pace::Asking { id, at } if id == completion.id => at,
            _ => return false,
        };
        let SportsCompletion {
            events, outcome, ..
        } = completion;
        // Stamped as sent when the read went out, whatever came back: in
        // its pending entry, if it has one, or else beside the book.
        for text in &events {
            match self.book.get_mut(text) {
                Some(Known::Pending { asked, .. }) => *asked = at,
                _ => {
                    self.asked.insert(text.clone(), at);
                }
            }
        }
        let before: Vec<Option<Sport>> = events.iter().map(|text| self.sport(text)).collect();
        let doubled = (self.wait * 2).clamp(SPORT_SHORTEST_WAIT, SPORT_LONGEST_WAIT);
        self.wait = match outcome {
            Ok(answers) => {
                let asked: HashSet<&EventText> = events.iter().collect();
                let mut settled = false;
                let mut shortest: Option<Duration> = None;
                for (text, answer) in answers {
                    if !asked.contains(&text) {
                        continue;
                    }
                    let known = match answer {
                        SportAnswer::Ready(sport) => Known::Ready(sport),
                        SportAnswer::Unknown => Known::Unknown,
                        SportAnswer::Rejected => Known::Rejected,
                        SportAnswer::Pending { retry_after } => {
                            let wait = retry_after.min(SPORT_LONGEST_WAIT);
                            shortest = Some(shortest.map_or(wait, |shortest| shortest.min(wait)));
                            Known::Pending {
                                due: now + wait,
                                asked: at,
                            }
                        }
                    };
                    settled |= !matches!(known, Known::Pending { .. });
                    self.due_from.remove(&text);
                    self.asked.remove(&text);
                    self.book.insert(text, known);
                }
                if settled {
                    // Each pending Event keeps its own deadline; one held
                    // back delays no other.
                    SPORT_SHORTEST_WAIT
                } else {
                    shortest.map_or(doubled, |shortest| shortest.max(doubled))
                }
            }
            // The labels already learned stay: a request that failed says
            // nothing of them. They go when the Hub is removed, replaced or
            // refuses the token, and Home is told to stop. A wait the Hub
            // stated for the whole request is believed, within bounds.
            Err(SportsFailure { wait }) => wait.map_or(doubled, |wait| {
                wait.clamp(SPORT_SHORTEST_WAIT, SPORT_LONGEST_WAIT)
                    .max(doubled)
            }),
        };
        self.pace = Pace::Paced {
            not_before: now + self.wait,
        };
        self.changed = true;
        self.trim();
        events
            .iter()
            .zip(before)
            .any(|(text, before)| self.sport(text) != before)
    }

    /// Past its cap, the book keeps what Home presents and every
    /// rejection, so a rejected Event is never sent again. If rejections
    /// alone pass the cap, the Hub is not answering sensibly: Home stops
    /// asking until it changes.
    fn trim(&mut self) {
        if self.book.len() <= SPORT_BOOK_CAP {
            return;
        }
        let candidates = &self.candidates;
        self.book
            .retain(|text, known| matches!(known, Known::Rejected) || candidates.contains(text));
        let rejected = self
            .book
            .values()
            .filter(|known| matches!(known, Known::Rejected))
            .count();
        if rejected > SPORT_BOOK_CAP {
            self.pace = Pace::Stopped;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cups(range: std::ops::Range<usize>) -> Vec<EventText> {
        range
            .map(|index| EventText::screen(&format!("Cup {index}"), None, None, "").unwrap())
            .collect()
    }

    /// Asks about `candidates` at once and answers each with `answer`.
    fn ask(
        state: &mut SportsState,
        now: &mut Duration,
        candidates: Vec<EventText>,
        answer: SportAnswer,
    ) -> Vec<EventText> {
        state.sync(candidates);
        let Some(wake) = state.arm(*now, true) else {
            return Vec::new();
        };
        *now = wake;
        let read = state.fired(*now).unwrap();
        let asked = read.events().to_vec();
        let answers = asked.iter().map(|text| (text.clone(), answer)).collect();
        state.complete(read.completed(asked.len(), Ok(answers)), *now);
        asked
    }

    /// Events come and go for as long as the app runs; the book keeps only
    /// what Home presents, and every rejection, once past its cap.
    #[test]
    fn the_book_stays_bounded_and_keeps_its_rejections() {
        let mut now = Duration::ZERO;
        let mut state = SportsState::default();
        state.start();
        let rejected = cups(0..1);
        assert_eq!(
            ask(
                &mut state,
                &mut now,
                rejected.clone(),
                SportAnswer::Rejected
            )
            .len(),
            1
        );
        for round in 0..6 {
            let batch = cups(1 + round * 200..1 + (round + 1) * 200);
            ask(&mut state, &mut now, batch, SportAnswer::Unknown);
            assert!(state.book.len() <= SPORT_BOOK_CAP + 1, "round {round}");
        }
        // Presented again, the rejected Event is not asked about.
        let asked = ask(
            &mut state,
            &mut now,
            [cups(0..1), cups(5_000..5_001)].concat(),
            SportAnswer::Unknown,
        );
        assert_eq!(asked, cups(5_000..5_001));
    }

    #[test]
    fn a_hub_that_rejects_more_than_the_book_holds_is_asked_nothing_more() {
        let mut now = Duration::ZERO;
        let mut state = SportsState::default();
        state.start();
        for round in 0..6 {
            let batch = cups(round * 200..(round + 1) * 200);
            ask(&mut state, &mut now, batch, SportAnswer::Rejected);
        }
        state.sync(cups(9_000..9_001));
        assert_eq!(state.arm(now, true), None);
        state.start();
        state.sync(cups(9_000..9_001));
        assert!(state.arm(now, true).is_some(), "a new Hub is asked");
    }
}
