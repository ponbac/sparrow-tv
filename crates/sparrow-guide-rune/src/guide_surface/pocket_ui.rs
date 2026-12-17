use super::{Guide, playback_ui::Stage};
use crate::guide_view::layout::{PocketClass, PocketMode, Profile};
use sparrow_guide_session::{FormFactor, Shown};

use chrono::{DateTime, Local, Utc};
use rune::Tx;
use sparrow_installed_playback::tv::TvPlaybackCommand as Command;
use sparrow_tv_guide::{
    guide_screen::{LaneFocus, ScreenFocus, ScreenKey},
    home::HomeRow,
    now_focus::Direction,
    time::next_full_local_hours,
};

impl Guide {
    pub(crate) fn hours(&self) -> Vec<Option<DateTime<Utc>>> {
        std::iter::once(None)
            .chain(
                next_full_local_hours(self.now.to_utc(), &Local)
                    .into_iter()
                    .map(Some),
            )
            .collect()
    }

    pub(crate) fn choose_hour(&mut self, hour: Option<DateTime<Utc>>, tx: &mut Tx) {
        let now = self.now.to_utc();
        if hour.is_some() {
            self.screen.enable_extended_window(now, *self.now.offset());
        }
        self.screen.set_viewing_instant(hour, now);
        self.hour_focus = None;
        self.sync(tx.clock());
    }

    pub(super) fn hour_key(&mut self, key: ScreenKey, tx: &mut Tx) -> bool {
        if !self.layout.time_chips() || self.screen.group_chooser().is_some() {
            return false;
        }
        if let Some(i) = self.hour_focus.take() {
            let hours = self.hours();
            let last = hours.len() - 1;
            match key {
                ScreenKey::Arrow(Direction::Left) => {
                    self.hour_focus = Some(i.saturating_sub(1).min(last));
                }
                ScreenKey::Arrow(Direction::Right) => self.hour_focus = Some((i + 1).min(last)),
                ScreenKey::Activate => self.choose_hour(hours[i.min(last)], tx),
                ScreenKey::Arrow(_) => return false,
            }
            return true;
        }
        if key == ScreenKey::Activate
            && self.screen.focus() == ScreenFocus::GroupLane(LaneFocus::Phase)
        {
            self.hour_focus = Some(
                self.hours()
                    .iter()
                    .position(|&hour| hour == self.screen.viewing_instant())
                    .unwrap_or_default(),
            );
            return true;
        }
        false
    }
}

/// What a drag or a fling scrolls.
#[derive(Clone, Copy)]
pub(crate) enum Scrolls {
    Board,
    Home,
    /// One row's cards, sideways.
    HomeRow(HomeRow),
}

pub(super) struct Fling {
    scrolls: Scrolls,
    clock: f64,
    speed: f32,
}

#[derive(Default)]
pub(super) struct Pocket {
    watch: bool,
    pub(super) fling: Option<Fling>,
    pub(super) turned: bool,
    pub(super) immersed: bool,
    pub(super) immersive: Option<Box<dyn Fn(bool)>>,
}

impl Guide {
    pub fn on_immersive(&mut self, apply: impl Fn(bool) + 'static) {
        self.pocket.immersive = Some(Box::new(apply));
    }

    pub fn on_picture_in_picture(&mut self, enter: impl Fn() + 'static) {
        self.playback.enter_pip = Some(Box::new(enter));
    }

    pub(crate) fn portrait(&self, profile: Profile) -> bool {
        self.form == FormFactor::Handheld
            && matches!(profile, Profile::Pocket(PocketClass::Portrait, _))
    }

    pub(crate) fn press_pocket_picture(&mut self) {
        if self.portrait(self.layout.profile)
            && self.pocket_mode(self.layout.profile) == PocketMode::Guide
        {
            self.show_watch();
        } else {
            self.toggle_fullscreen();
        }
    }

    pub(crate) fn show_watch(&mut self) {
        if self.portrait(self.layout.profile) {
            self.pocket.watch = true;
            self.hour_focus = None;
        }
    }

    pub(crate) fn leave_watch(&mut self) {
        self.pocket.watch = false;
        self.playback.menu = None;
        if self.shown == Shown::Guide {
            self.screen
                .restore_playback_focus(self.marker.as_ref().map(|m| &m.channel), false);
        }
    }

    fn covered(&self) -> bool {
        self.setup.is_some()
            || self.source.sheet.is_some()
            || self.screen.group_chooser().is_some()
            || self.choosing_carrier()
            || self.search.flow.state().view() != sparrow_tv_guide::search::SearchView::Closed
    }

    pub(crate) fn pocket_mode(&self, profile: Profile) -> PocketMode {
        if self.pocket.watch
            && self.portrait(profile)
            && self.playback.state.selected.is_some()
            && !self.covered()
        {
            PocketMode::Watch
        } else {
            PocketMode::Guide
        }
    }

    /// Whether Watch is drawn in place of the shown screen.
    pub(crate) fn watching(&self) -> bool {
        self.pocket_mode(self.layout.profile) == PocketMode::Watch
    }

    pub(super) fn turn(&mut self, profile: Profile, height: f32) {
        if let Some(command) = self.turn_command(profile, height) {
            self.pocket.turned = matches!(command, Command::Fullscreen);
            self.playback.cut = true;
            if !self.send_playback(command) {
                self.pocket.turned = false;
                self.playback.cut = false;
            }
        }
    }

    pub(super) fn turn_command(&self, profile: Profile, height: f32) -> Option<Command> {
        // A tiny landscape window is PiP, not a sideways phone.
        if self.pocket_mode(self.layout.profile) == PocketMode::Watch
            && matches!(profile, Profile::Pocket(PocketClass::ShortLandscape, _))
            && height >= 320.
            && self.playback.stage() == Stage::Playing
            && !self.fullscreen()
        {
            Some(Command::Fullscreen)
        } else if self.pocket.turned && self.portrait(profile) {
            Some(Command::ExitFullscreen)
        } else {
            None
        }
    }

    fn scroll(&mut self, scrolls: Scrolls, travel: f32, tx: &mut Tx) -> bool {
        match scrolls {
            Scrolls::Board => self.wheel(travel, tx),
            Scrolls::Home => self.scroll_home(None, 0., travel, tx),
            Scrolls::HomeRow(row) => self.scroll_home(Some(row), travel, 0., tx),
        }
    }

    pub(crate) fn drag(&mut self, scrolls: Scrolls, drag: &mut rune::Drag, tx: &mut Tx) {
        use rune::Phase;
        let (travel, axis) = match scrolls {
            Scrolls::HomeRow(_) => (drag.dx, 0),
            Scrolls::Board | Scrolls::Home => (drag.dy, 1),
        };
        self.pocket.fling = None;
        match drag.phase {
            Phase::Down => {}
            Phase::Move => {
                self.scroll(scrolls, travel - drag.data, tx);
                drag.data = travel;
            }
            Phase::Up if self.form == FormFactor::Handheld && drag.touch() && !drag.cancelled() => {
                let speed = drag.velocity()[axis];
                if speed.abs() > 50. {
                    let clock = tx.clock();
                    self.pocket.fling = Some(Fling {
                        scrolls,
                        clock,
                        speed,
                    });
                    tx.wake_at(clock);
                }
            }
            Phase::Up => {}
        }
    }

    pub(super) fn poll_fling(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some(fling) = self.pocket.fling.take() else {
            return false;
        };
        if self.pocket_mode(self.layout.profile) == PocketMode::Watch || self.covered() {
            return false;
        }
        let dt = (clock - fling.clock) as f32;
        // Integrate exponential decay independently of the display refresh rate.
        let next = fling.speed * (-5. * dt).exp();
        let moved = dt > 0. && self.scroll(fling.scrolls, (fling.speed - next) / 5., tx);
        if (moved || dt <= 0.) && next.abs() > 12. {
            self.pocket.fling = Some(Fling {
                clock,
                speed: next,
                ..fling
            });
            tx.wake_at(clock + 1. / 120.);
        }
        moved
    }
}
