//! Picks a TV on the network, and tracks what plays there.

use super::{
    AbortOnDrop, Deadline, Guide, Message, due,
    playback_ui::{PlaybackUi, PlayerMenu},
};
use rune::Tx;
use sparrow_installed_playback::tv::{CastDevice, CastLink, CastProblem, CastState, Casting};
use sparrow_language::{Language, say, text};
use std::sync::Arc;

/// Long enough to look down from the TV and read it.
const PROBLEM_SECONDS: f64 = 30.;
/// TVs answer within a second or two. After this there probably isn't one.
const SEARCH_SECONDS: f64 = 6.;

#[derive(Default)]
pub(crate) struct CastUi {
    casting: Option<Arc<dyn Casting>>,
    updates: Option<AbortOnDrop>,
    pub(super) state: CastState,
    problem: Deadline<CastProblem>,
    search: Search,
}

/// The search this window asked for.
#[derive(Clone, Copy, Default, PartialEq)]
enum Search {
    #[default]
    Off,
    /// Until this time, having found nothing says nothing.
    Fresh(f64),
    /// Still looking, since a TV may be starting up.
    Overdue,
}

/// Why the picker lists no TVs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoTvs {
    Looking,
    NoneFound,
    Failed,
}

#[derive(Clone, Copy)]
pub(crate) enum CastChoice<'a> {
    Stop(&'a CastDevice),
    Play(&'a CastDevice),
}

impl CastUi {
    pub fn available(&self) -> bool {
        self.casting.is_some()
    }

    pub fn device(&self) -> Option<&CastDevice> {
        self.state.link.device()
    }

    /// Whether the picture is on the TV instead of here.
    pub fn holds_playback(&self) -> bool {
        self.state.link.holds_playback()
    }

    pub fn volume(&self) -> Option<f32> {
        self.state
            .volume
            .filter(|_| self.holds_playback())
            .map(|volume| volume.level as f32)
    }

    pub fn choices(&self) -> Vec<CastChoice<'_>> {
        let current = self.device();
        current
            .map(CastChoice::Stop)
            .into_iter()
            .chain(
                self.state
                    .devices
                    .iter()
                    .filter(|device| current.is_none_or(|current| current.id != device.id))
                    .map(CastChoice::Play),
            )
            .collect()
    }

    /// What to say while there is no TV to choose.
    pub fn no_tvs(&self) -> NoTvs {
        if self.state.problem == Some(CastProblem::SearchFailed) {
            NoTvs::Failed
        } else if self.search == Search::Overdue {
            NoTvs::NoneFound
        } else {
            NoTvs::Looking
        }
    }

    pub fn feedback(&self, language: Language) -> Option<String> {
        if let Some((problem, _)) = self.problem {
            let problem = match problem {
                CastProblem::Unreachable => text("The TV didn’t answer.", "Tv:n svarade inte."),
                CastProblem::Isolated => text(
                    "The TV can’t reach this phone. Avoid guest Wi-Fi.",
                    "Tv:n når inte telefonen. Undvik gästnätverk.",
                ),
                CastProblem::Lost => text(
                    "Lost the connection to the TV.",
                    "Anslutningen till tv:n bröts.",
                ),
                CastProblem::TakenOver => text(
                    "Casting was stopped on the TV.",
                    "Castningen stoppades på tv:n.",
                ),
                CastProblem::SearchFailed => text(
                    "Couldn’t look for TVs on this network.",
                    "Kunde inte söka efter tv-apparater på nätverket.",
                ),
            };
            return Some(problem.get(language).to_owned());
        }
        match &self.state.link {
            CastLink::Connecting(tv) => Some(say!(
                language,
                "Connecting to {}…",
                "Ansluter till {}…",
                tv.name
            )),
            CastLink::Reconnecting(tv) => Some(say!(
                language,
                "Reconnecting to {}…",
                "Återansluter till {}…",
                tv.name
            )),
            CastLink::Off | CastLink::Connected(_) => None,
        }
    }

    pub(super) fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let overdue = match self.search {
            Search::Fresh(until) if clock >= until => {
                self.search = Search::Overdue;
                true
            }
            Search::Fresh(until) => {
                tx.wake_at(until);
                false
            }
            Search::Off | Search::Overdue => false,
        };
        due(&mut self.problem, clock, tx).is_some() | overdue
    }

    /// The host stops the search when this window goes away.
    pub(super) fn window_changed(&mut self) {
        self.search = Search::Off;
        self.updates = None;
    }
}

impl PlaybackUi {
    /// The volume of whatever makes the sound.
    pub fn volume(&self) -> f32 {
        self.cast.volume().unwrap_or(self.state.controls.volume)
    }
}

impl Guide {
    pub(super) fn observe_cast(&mut self, clock: f64) {
        if self.form != sparrow_guide_session::FormFactor::Handheld {
            return;
        }
        let (Some(rt), Some(activation), Some(casting)) = (
            self.catalog.runtime(),
            self.activation,
            self.catalog.playback().and_then(|host| host.casting()),
        ) else {
            return;
        };
        let mut updates = casting.state();
        let state = updates.borrow_and_update().clone();
        let sender = self.sender.clone();
        let task = rt.spawn(async move {
            while updates.changed().await.is_ok() {
                let state = updates.borrow_and_update().clone();
                sender.send(Message::Cast(activation, Box::new(state)));
            }
        });
        if self.playback.cast.available() {
            self.cast_update(state, clock);
        } else {
            // A new window needn't hear about a problem from before it opened.
            self.playback.cast.state = state;
        }
        self.playback.cast.updates = Some(AbortOnDrop(task.abort_handle()));
        self.playback.cast.casting = Some(casting);
    }

    pub(super) fn cast_update(&mut self, state: CastState, clock: f64) -> bool {
        let cast = &mut self.playback.cast;
        if cast.state == state {
            return false;
        }
        if cast.state.problem != state.problem {
            cast.problem = state
                .problem
                .map(|problem| (problem, clock + PROBLEM_SECONDS));
        }
        cast.state = state;
        true
    }

    /// Looks for TVs while the picker is open.
    pub(super) fn sync_cast_search(&mut self, clock: f64, tx: &mut Tx) {
        let wanted = matches!(self.playback.menu, Some(PlayerMenu::Cast(_)));
        let cast = &mut self.playback.cast;
        if (cast.search != Search::Off) != wanted
            && let Some(casting) = &cast.casting
        {
            casting.search(wanted);
            cast.search = if wanted {
                let until = clock + SEARCH_SECONDS;
                tx.wake_at(until);
                Search::Fresh(until)
            } else {
                Search::Off
            };
        }
    }

    /// Asks every TV again at once. A running search asks ever less often.
    pub(crate) fn search_again(&mut self) {
        let cast = &mut self.playback.cast;
        if let Some(casting) = &cast.casting {
            casting.search(false);
            // The picker is open, so this starts a new search.
            cast.search = Search::Off;
        }
    }

    /// Casts to this TV, or stops casting.
    pub(crate) fn pick_cast(&mut self, device: Option<&str>, tx: &Tx) {
        if let Some(casting) = &self.playback.cast.casting {
            match device {
                Some(device) => casting.connect(device),
                None => casting.disconnect(),
            }
        }
        self.playback.menu = None;
        self.playback.arm(tx.clock());
    }

    /// Returns whether the TV took it.
    pub(super) fn set_cast_volume(&self, volume: f32) -> bool {
        let cast = &self.playback.cast;
        cast.volume().is_some()
            && cast.casting.as_ref().is_some_and(|casting| {
                casting.set_volume(volume.into());
                true
            })
    }
}
