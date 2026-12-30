use super::DiagnosticCopy;
use super::{
    AbortOnDrop, Deadline, Guide, Message, PlayingMarker,
    cast_ui::{CastChoice, CastUi, NoTvs},
    due,
};
use crate::guide_view::home;
use chrono::{DateTime, Utc};
use rune::{Key, KeyEvent, Pixels, Tx};
use sparrow_core::{
    CatalogGeneration, ChannelDirection, ChannelFamily, ChannelId, Page, PageLimit, PageRequest,
    ProgrammeSummary, ScheduleQuery,
};
use sparrow_guide_session::FormFactor;
use sparrow_guide_session::playback::{
    channel_title, failure_label, family_order, playback_diagnostics,
};
use sparrow_installed_playback::{
    AudioTrack,
    tv::{
        TvPlaybackCommand as Command, TvPlaybackPhase, TvPlaybackSnapshot, TvRecoveryFrame,
        TvTuneTarget,
    },
};
use sparrow_language::{Language, text};
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    home::HomeAction,
};
use std::{borrow::Cow, collections::VecDeque, sync::Arc, time::Instant};
mod growth;
mod tuning;
pub(crate) use growth::Growth;
pub(crate) use tuning::{Tune, Zap};

/// Long enough for the number to finish rolling when its first frame is late.
const ROLL: f64 = 0.5;
const LANDING: f64 = 0.8;
const RESUME_GRACE: f64 = 0.5;

#[derive(Default)]
pub(crate) struct PlaybackUi {
    pub enter_pip: Option<Box<dyn Fn()>>,
    pub cast: CastUi,
    pub ambient: crate::guide_view::ambient::Ambient,
    pub state: TvPlaybackSnapshot,
    subject: Option<PlaybackSubject>,
    subject_task: Option<AbortOnDrop>,
    subject_revision: u64,
    pub recovery: Option<Pixels>,
    // Media3 moves its SurfaceView directly to the destination. Keep the last
    // clean frame in Rune while the picture bounds animate there.
    clean_frame: Option<Arc<TvRecoveryFrame>>,
    pub flight: Deadline<Pixels>,
    pub growth: Growth,
    /// The system already animates a phone's rotation.
    pub(super) cut: bool,
    placed: Option<bool>,
    pub(super) tune_revision: u64,
    zap_keys: VecDeque<ChannelDirection>,
    zap_target: Option<TvTuneTarget>,
    zap_running: bool,
    last_zap: Option<f64>,
    /// A single channel step that has not changed the shown number yet.
    pub(super) turn: Option<ChannelDirection>,
    /// The number rolls only while a step changes it, not whenever it is mounted.
    pub roll: Deadline<ChannelDirection>,
    /// The signal lands once for each picture, not whenever the dock comes back.
    pub landing: Deadline<()>,
    landed: Option<Instant>,
    /// Resuming usually takes a moment. Show it as tuning only once it takes longer.
    resuming: Deadline<()>,
    /// A direct tune covers the old picture before the player clears it.
    retuning: Deadline<TvTuneTarget>,
    pub dock_focus: bool,
    pub visible: bool,
    pub dial: bool,
    pub control: Option<Control>,
    pub menu: Option<PlayerMenu>,
    idle: Deadline<()>,
    cursor_idle: bool,
    pointer: Option<[f32; 2]>,
    copy_sequence: u64,
    pub copy: DiagnosticCopy,
}
pub(crate) struct SubjectResult {
    activation: u64,
    generation: CatalogGeneration,
    revision: u64,
    subject: Option<PlaybackSubject>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Control {
    PictureInPicture,
    Cast,
    Transport,
    Restart,
    More,
    Fullscreen,
    Mute,
    AudioTrack,
    Quality,
    CopyDiagnostics,
    Stop,
    /// One of the choices for the match that plays.
    Choice(usize),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stage {
    Playing,
    Paused,
    Tuning,
    Reconnecting,
    Failed,
    Stopping,
}
pub(crate) struct PlaybackSubject {
    id: ChannelId,
    pub title: String,
    pub family: ChannelFamily,
    pub schedule: Option<Page<ProgrammeSummary>>,
    pub reel: [Option<(u32, String)>; 2],
}

impl PlaybackSubject {
    pub fn next(&self, now: DateTime<Utc>) -> Option<&ProgrammeSummary> {
        self.schedule
            .as_ref()?
            .items()
            .iter()
            .find(|slot| slot.starts_at() > now)
    }
    pub fn current(&self, now: DateTime<Utc>) -> Option<&ProgrammeSummary> {
        self.schedule
            .as_ref()?
            .items()
            .iter()
            .find(|slot| slot.starts_at() <= now && now < slot.ends_at())
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PlayerMenu {
    Audio(usize),
    Quality(usize),
    Cast(usize),
    // Rows can appear and disappear as tracks load. Keep focus on the action.
    More(Control),
}

impl PlayerMenu {
    fn control(&self) -> Control {
        match self {
            Self::Audio(_) => Control::AudioTrack,
            Self::Quality(_) => Control::Quality,
            Self::Cast(_) => Control::Cast,
            Self::More(_) => Control::More,
        }
    }
}

fn shown(state: &TvPlaybackSnapshot) -> Option<&TvTuneTarget> {
    state
        .pending_zap
        .as_ref()
        .or(state.selected.as_ref())
        .or_else(|| {
            state
                .last_played
                .as_ref()
                .filter(|_| state.phase == TvPlaybackPhase::Stopping)
        })
}

impl PlaybackUi {
    pub(crate) fn fullscreen(&self) -> bool {
        self.state.controls.fullscreen && self.state.selected.is_some()
    }
    pub fn shown(&self) -> Option<&TvTuneTarget> {
        match &self.retuning {
            Some((target, _)) => Some(target),
            None => shown(&self.state),
        }
    }

    fn subject_for(&self, target: &TvTuneTarget) -> Option<&PlaybackSubject> {
        self.subject
            .as_ref()
            .filter(|subject| subject.id == target.channel)
    }

    pub fn shown_subject(&self) -> Option<&PlaybackSubject> {
        self.subject_for(self.shown()?)
    }

    pub fn station(&self) -> Option<&PlaybackSubject> {
        if self.state.pending_zap.is_some()
            || self
                .zap_target
                .as_ref()
                .is_some_and(|target| Some(target) == self.shown())
        {
            self.subject.as_ref()
        } else {
            self.shown_subject()
        }
    }

    pub(super) fn loads_subject(&self) -> bool {
        self.subject_task.is_some()
    }

    pub fn shown_number(&self, target: &TvTuneTarget) -> u32 {
        self.subject_for(target)
            .map_or(target.number, |subject| subject.family.number())
    }

    fn cancel_zap(&mut self) {
        self.tune_revision = self.tune_revision.wrapping_add(1);
        self.reset_zap();
    }
    fn reset_zap(&mut self) {
        self.turn = None;
        self.last_zap = None;
        self.zap_keys.clear();
        self.zap_target = None;
        self.zap_running = false;
    }
    pub fn stage(&self) -> Stage {
        if self.state.pending_zap.is_some()
            || self.retuning.is_some()
            || (self.state.phase == TvPlaybackPhase::Stopping && self.state.selected.is_some())
        {
            return Stage::Tuning;
        }
        if self.resuming.is_some() {
            return Stage::Paused;
        }
        match self.state.phase {
            TvPlaybackPhase::Idle | TvPlaybackPhase::Starting | TvPlaybackPhase::ReplacingAudio => {
                Stage::Tuning
            }
            TvPlaybackPhase::Playing => Stage::Playing,
            TvPlaybackPhase::Pausing | TvPlaybackPhase::Paused(_) => Stage::Paused,
            TvPlaybackPhase::Recovering { .. } => Stage::Reconnecting,
            TvPlaybackPhase::Stopping => Stage::Stopping,
            TvPlaybackPhase::Failed { .. } => Stage::Failed,
        }
    }

    pub fn selected_audio_track(&self) -> Option<&AudioTrack> {
        self.state.transport_token?;
        let audio = self.state.audio.as_ref()?;
        if audio.tracks.len() < 2 {
            return None;
        }
        audio.tracks.iter().find(|track| track.selected())
    }

    pub fn actions(&self) -> Vec<Control> {
        let mut actions = match self.stage() {
            Stage::Playing | Stage::Paused => vec![Control::Transport],
            Stage::Failed
                if matches!(
                    self.state.phase,
                    TvPlaybackPhase::Failed {
                        can_restart: true,
                        ..
                    }
                ) =>
            {
                vec![Control::Restart]
            }
            _ => vec![],
        };
        actions.push(Control::More);
        actions
    }
    pub fn more_actions(&self) -> Vec<Control> {
        let mut actions = vec![Control::Fullscreen];
        if matches!(self.stage(), Stage::Playing | Stage::Paused) {
            if self.enter_pip.is_some() && !self.cast.holds_playback() {
                actions.push(Control::PictureInPicture);
            }
            actions.push(Control::Mute);
            if self.selected_audio_track().is_some() {
                actions.push(Control::AudioTrack);
            }
        }
        if self.cast.available() && self.stage() != Stage::Stopping {
            actions.push(Control::Cast);
        }
        // The player is the only place to change quality, so offer it while a
        // stream is failing too, unless the player cannot tune.
        let can_tune = !matches!(
            self.state.phase,
            TvPlaybackPhase::Failed {
                can_restart: false,
                ..
            }
        );
        if self.stage() != Stage::Stopping
            && can_tune
            && self
                .shown_subject()
                .is_some_and(|s| s.family.variants().len() > 1)
        {
            actions.push(Control::Quality);
        }
        if matches!(self.stage(), Stage::Playing | Stage::Paused) {
            actions.push(Control::Restart);
        }
        if self.stage() == Stage::Failed {
            actions.push(Control::CopyDiagnostics);
        }
        if self.stage() != Stage::Stopping {
            actions.push(Control::Stop);
        }
        actions
    }
    pub fn feedback(&self, language: Language) -> Option<String> {
        match self.state.phase {
            TvPlaybackPhase::Recovering { failure, .. }
            | TvPlaybackPhase::Failed { failure, .. } => {
                Some(failure_label(failure).get(language).to_owned())
            }
            _ => self.cast.feedback(language).or_else(|| {
                let lower = text(
                    "Switched to a lower Quality Variant.",
                    "Bytte till en lägre kvalitet.",
                );
                let switched = self.state.quality_fallback;
                switched.then(|| lower.get(language).to_owned())
            }),
        }
    }
    pub fn menu_index(&self, menu: PlayerMenu) -> usize {
        match menu {
            PlayerMenu::More(c) => self
                .more_actions()
                .iter()
                .position(|a| *a == c)
                .unwrap_or_default(),
            PlayerMenu::Audio(i) | PlayerMenu::Quality(i) => i,
            // TVs come and go while the menu is open.
            PlayerMenu::Cast(i) => i.min(self.cast.choices().len().saturating_sub(1)),
        }
    }
    fn reconcile_menu(&mut self, retire: bool) {
        if let Some(menu) = self.menu {
            let required = if let PlayerMenu::More(c) = menu {
                c
            } else {
                menu.control()
            };
            if retire || !self.more_actions().contains(&required) {
                self.menu = None;
            }
        }
    }
    pub(super) fn arm(&mut self, clock: f64) {
        self.cursor_idle = false;
        self.idle = (self.fullscreen() && self.stage() == Stage::Playing && self.menu.is_none())
            .then_some(((), clock + if self.dial { 2. } else { 4. }));
    }
    pub(super) fn poll(&mut self, clock: f64, tx: &mut Tx, tv: bool) -> bool {
        let growth = self.growth;
        if self.growth.advance(clock) {
            tx.wake_at(clock);
        }
        let landed = (growth != self.growth)
            | due(&mut self.roll, clock, tx).is_some()
            | due(&mut self.landing, clock, tx).is_some()
            | due(&mut self.resuming, clock, tx).is_some()
            | due(&mut self.retuning, clock, tx).is_some()
            | self.cast.poll(clock, tx)
            | if let Some((_, end)) = &self.flight {
                let release = if self.placed == Some(self.fullscreen()) {
                    *end
                } else {
                    *end + 1.
                };
                if clock >= release && self.growth.landed() {
                    self.flight = None;
                    true
                } else {
                    tx.wake_at(release);
                    false
                }
            } else {
                false
            };
        if !tv && self.control.is_some() {
            self.idle = None;
            return landed;
        }
        if due(&mut self.idle, clock, tx).is_none() {
            return landed;
        }
        if !tv && !self.dial && self.visible && tx.is_hovered("player-island") {
            self.arm(clock);
            due(&mut self.idle, clock, tx);
            return landed;
        }
        self.control = None;
        self.cursor_idle = true;
        self.dial = false;
        std::mem::take(&mut self.visible) || landed
    }
    pub fn pointer_move(&mut self, point: [f32; 2], clock: f64) {
        if self
            .pointer
            .is_none_or(|[x, y]| (point[0] - x).abs() + (point[1] - y).abs() > 3.)
        {
            self.pointer = Some(point);
            self.reveal(clock);
        } else {
            self.arm(clock);
        }
    }
    pub(crate) fn tap_picture(&mut self, clock: f64) {
        if !self.dial && self.visible && self.menu.is_none() && self.stage() == Stage::Playing {
            self.visible = false;
            self.control = None;
            self.idle = None;
        } else {
            self.menu = None;
            self.reveal(clock);
        }
    }

    pub fn reveal(&mut self, clock: f64) {
        self.visible = true;
        self.dial = false;
        self.control = None;
        self.arm(clock);
    }
    pub(super) fn conceal(&mut self) {
        self.visible = self.stage() != Stage::Playing;
        self.control = None;
    }
    pub fn leave_island(&mut self, clock: f64) {
        if self.visible {
            self.arm(clock);
        }
    }
}

fn still_pixels(frame: &TvRecoveryFrame) -> Pixels {
    let mut pixels = frame.bgra.clone();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Pixels::from_rgba(frame.width, frame.height, pixels)
}

impl Guide {
    pub fn picture_placed(&mut self, fullscreen: bool) {
        self.playback.placed = Some(fullscreen);
    }

    pub fn picture_sample(&mut self, frame: Arc<TvRecoveryFrame>) {
        if self.activation.is_none()
            || self.playback.state.pending_zap.is_some()
            || self.playback.state.selected.is_none()
            || !(1..=640).contains(&frame.width)
            || !(1..=360).contains(&frame.height)
            || frame.bgra.len() != (frame.width * frame.height * 4) as usize
        {
            return;
        }
        if !self.fullscreen() && self.ambient_light() {
            self.playback.ambient.sample_frame(&frame);
        }
        self.playback.clean_frame = Some(frame);
    }

    pub fn with_ambient(mut self, ambient: crate::guide_view::ambient::Ambient) -> Self {
        self.playback.ambient = ambient;
        self
    }
    pub(crate) fn fullscreen(&self) -> bool {
        self.playback.fullscreen()
    }
    /// The Channel that plays, and its Programme or match.
    pub(crate) fn playing_names(&self) -> (Option<&str>, Option<Cow<'_, str>>) {
        let subject = self.playback.station();
        let home = &self.home.state;
        // A Channel that the playlist made for a match is named after all that it knows
        // about the match.
        let channel = home
            .playing_way()
            .map(|way| &*way.label)
            .or(subject.map(|subject| &*subject.title));
        let event = home
            .playing_event()
            .map(|event| home::event_name(&home.events()[event]).into());
        let programme = subject.and_then(|subject| subject.current(self.now.to_utc()));
        let programme = event.or(programme.map(|slot| slot.title().into()));
        (channel, programme)
    }
    pub(crate) fn player_cursor_idle(&self) -> bool {
        self.playback.cursor_idle
    }
    pub(crate) fn reveal_player_controls(&mut self, clock: f64) {
        if self.fullscreen() {
            self.playback.reveal(clock);
        }
    }
    pub(crate) fn toggle_fullscreen(&mut self) -> bool {
        self.pocket.turned = false;
        self.playback.state.selected.is_some()
            && self.send_playback(if self.fullscreen() {
                Command::ExitFullscreen
            } else {
                Command::Fullscreen
            })
    }
    pub(crate) fn toggle_pause(&self) -> bool {
        self.playback.state.selected.is_some() && self.send_playback(Command::TogglePause)
    }
    pub(crate) fn toggle_mute(&self) -> bool {
        self.playback.state.selected.is_some() && self.send_playback(Command::ToggleMute)
    }
    pub(crate) fn set_volume_step(&self, step: f32) -> bool {
        self.set_volume(self.playback.volume() + step)
    }
    pub(crate) fn set_volume(&self, volume: f32) -> bool {
        let volume = volume.clamp(0., 1.);
        self.set_cast_volume(volume)
            || self.playback.state.selected.is_some()
                && self.send_playback(Command::SetVolume(volume))
    }
    /// Agent Control and Stop supersede outstanding Guide tune and zap reads.
    pub fn external_playback_intent(&mut self, command: Command) -> bool {
        if matches!(command, Command::Tune { .. }) && self.activation.is_none() {
            return false;
        }
        if !self.send_playback(command) {
            return false;
        }
        self.playback.cancel_zap();
        true
    }
    pub(super) fn send_playback(&self, command: Command) -> bool {
        self.catalog
            .runner()
            .is_some_and(|r| r.commands().try_send(command).is_ok())
    }
    /// Everything that the player's bar offers, from left to right.
    fn player_controls(&self) -> Vec<Control> {
        let home = &self.home.state;
        let choices = home.playing_event().map(|event| home.choices(event).len());
        let choices = (0..choices.unwrap_or_default()).map(Control::Choice);
        choices.chain(self.playback.actions()).collect()
    }

    /// The control that gets the focus first: the Channel that plays, if there is a choice,
    /// and otherwise what gets a failed one going again.
    fn first_control(&self) -> Option<Control> {
        let first = self.playback.actions().first().copied();
        if self.playback.stage() == Stage::Failed {
            return first;
        }
        let state = &self.home.state;
        let event = state.playing_event();
        let playing = event.and_then(|event| state.playing_choice(event));
        playing.map(Control::Choice).or(first)
    }

    /// Shows the bar when Home goes to fullscreen.
    pub(super) fn show_player_choices(&mut self, clock: f64) {
        self.playback.reveal(clock);
        if self.form == FormFactor::Television {
            self.playback.control = self.first_control();
        }
    }

    /// The choices when one of them has the focus, and which one.
    pub(super) fn player_choices(&self) -> Option<(usize, Vec<HomeAction>)> {
        let Some(Control::Choice(index)) = self.playback.control else {
            return None;
        };
        let home = &self.home.state;
        Some((index, home.choices(home.playing_event()?)))
    }

    pub(super) fn reveal_player_choice(&self, tx: &mut Tx) {
        if let Some(Control::Choice(index)) = self.playback.control {
            home::reveal_choice("player-choices", index, tx);
        }
    }

    pub(super) fn restore_player_choice(&mut self, choice: Option<HomeAction>) {
        if !matches!(self.playback.control, Some(Control::Choice(_))) {
            return;
        }
        let home = &self.home.state;
        let choices = home.playing_event().map(|event| home.choices(event));
        let same = choice.and_then(|choice| {
            let mut choices = choices.iter().flatten();
            choices.position(|other| other.is_same(&choice))
        });
        self.playback.control = same.map(Control::Choice).or_else(|| self.first_control());
    }

    pub(super) fn viewports(&self, scale: f32) {
        if let Some(host) = self.catalog.playback() {
            let l = self.layout;
            let physical = |v| (l.px(v) * scale).round() as i32;
            host.set_picture_bounds(
                self.host_id,
                Some(l.m.dock.map(physical)),
                Some([0, 0, physical(l.width), physical(l.height)]),
            );
        }
    }

    pub(super) fn observe_playback(&mut self) {
        let (Some(rt), Some(runner)) = (self.catalog.runtime(), self.catalog.runner()) else {
            return;
        };
        let Some(activation) = self.activation else {
            return;
        };
        let mut updates = runner.subscribe();
        let sender = self.sender.clone();
        self.playback_updates = Some(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    sender.send(Message::Playback(
                        activation,
                        Box::new(updates.borrow_and_update().clone()),
                    ));
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
    }

    pub(super) fn playback_update(&mut self, snapshot: TvPlaybackSnapshot, clock: f64) -> bool {
        let p = &mut self.playback;
        let was_full = p.fullscreen();
        let outgoing = p.stage();
        let number = p.shown().map(|t| p.shown_number(t));
        let retuned = p.retuning.take().is_some();
        let old = &p.state;
        let changed = old.phase != snapshot.phase || old.selected != snapshot.selected;
        let zap = old.pending_zap != snapshot.pending_zap;
        let audio = old.audio != snapshot.audio || old.transport_token != snapshot.transport_token;
        let image = match (&old.recovery_frame, &snapshot.recovery_frame) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        let redraw = changed
            || retuned
            || zap
            || image
            || old.controls != snapshot.controls
            || old.recovery_attempts != snapshot.recovery_attempts
            || old.quality_fallback != snapshot.quality_fallback
            || (audio && (p.menu.is_some() || self.layout.compact_pocket()));
        let resumes =
            snapshot.phase == TvPlaybackPhase::Starting && old.selected == snapshot.selected;
        let subject_changed =
            shown(old).map(|t| &t.channel) != shown(&snapshot).map(|t| &t.channel);
        let reset = old.zap_revision != snapshot.zap_revision;
        if old.selected != snapshot.selected
            || snapshot.pending_zap.is_some()
            || snapshot.recovery_frame.is_some()
        {
            p.clean_frame = None;
            p.flight = None;
        }
        p.state = snapshot;
        if reset {
            p.reset_zap();
        }
        if !resumes {
            p.resuming = None;
        } else if p.resuming.is_none() && outgoing == Stage::Paused {
            p.resuming = Some(((), clock + RESUME_GRACE));
        }
        if p.shown().map(|t| p.shown_number(t)) != number
            && let Some(direction) = p.turn.take()
        {
            p.roll = Some((direction, clock + ROLL));
        }
        if p.stage() != Stage::Playing {
            p.landing = None;
        } else if outgoing == Stage::Reconnecting || p.state.first_picture != p.landed {
            p.landed = p.state.first_picture;
            p.landing = Some(((), clock + LANDING));
        }
        if !redraw {
            return false;
        }
        if image {
            p.recovery = p.state.recovery_frame.as_deref().map(still_pixels);
        }
        self.marker = PlayingMarker::new(p);
        let full = p.fullscreen();
        // Nothing moves when the picture fills the window already, so it can stay live.
        let l = self.layout;
        let moves = l.m.dock != [0., 0., l.width, l.height];
        if was_full != full
            && moves
            && let Some(frame) = &p.clean_frame
        {
            p.flight = Some((still_pixels(frame), clock + Growth::seconds(full)));
        }
        if changed || was_full != full {
            p.copy = DiagnosticCopy::Ready;
        }
        if full || p.state.selected.is_none() {
            p.dock_focus = false;
        }
        let cut = std::mem::take(&mut p.cut) || p.state.selected.is_none();
        p.growth.retarget(full, cut, clock);
        let had_menu = p.menu.is_some();
        if was_full != full || p.shown().is_none() {
            p.pointer = None;
            p.control = None;
            p.menu = None;
            p.dial = false;
            p.visible = false;
        }
        if full {
            if zap && p.state.pending_zap.is_some() {
                p.dial = true;
                p.control = None;
                p.menu = None;
            }
            if p.stage() != Stage::Playing {
                p.visible = true;
                if p.stage() != Stage::Tuning {
                    p.dial = false;
                }
            }
            let actions = p.actions();
            if p.stage() == Stage::Failed && (changed || !was_full) {
                p.menu = None;
                p.control = actions.first().copied();
            } else if p
                .control
                .is_some_and(|c| !matches!(c, Control::Choice(_)) && !actions.contains(&c))
            {
                p.control = actions.first().copied();
            }
        }
        if p.menu.is_some() {
            p.reconcile_menu(
                subject_changed || audio && matches!(p.menu, Some(PlayerMenu::Audio(_))),
            );
        }
        if changed || zap || was_full != full || had_menu != p.menu.is_some() {
            p.arm(clock);
        }
        if was_full && !full && !self.search.flow.is_open() {
            let channel = p
                .state
                .selected
                .as_ref()
                .or(p.state.last_played.as_ref())
                .map(|t| &t.channel);
            self.screen.restore_playback_focus(channel, true);
            self.sync(clock);
        }
        if subject_changed {
            self.sync_update_toolbar();
            self.refresh_playback_subject();
        }
        true
    }

    pub(super) fn apply_subject(&mut self, result: SubjectResult, clock: f64) -> bool {
        let p = &mut self.playback;
        if result.revision != p.subject_revision
            || Some(result.activation) != self.activation
            || Some(result.generation) != self.screen.generation()
        {
            return false;
        }
        p.subject_task = None;
        let replaced = matches!(p.menu, Some(PlayerMenu::Quality(_)))
            && p.subject.as_ref().map(|s| &s.family) != result.subject.as_ref().map(|s| &s.family);
        let open = p.menu.is_some();
        p.subject = result.subject;
        p.reconcile_menu(replaced);
        if open && p.menu.is_none() {
            p.arm(clock);
        }
        true
    }
    pub(crate) fn refresh_playback_subject(&mut self) {
        self.playback.subject_revision = self.playback.subject_revision.wrapping_add(1);
        let revision = self.playback.subject_revision;
        self.playback.subject_task = None;
        let Some(channel_id) = self.playback.shown().map(|target| target.channel.clone()) else {
            self.playback.subject = None;
            return;
        };
        let (Some(activation), Some(generation)) = (self.activation, self.screen.generation())
        else {
            return;
        };
        let from = self.now.to_utc();
        let excluded = self.screen.exclusions().clone();

        let Some(query) = self.catalog.playback_subject_query(move |core| {
            let number = core.channel_number(generation, &channel_id).ok()??;
            let family = core.channel_family(generation, number).ok()??;
            let channel = family
                .variants()
                .iter()
                .find(|channel| channel.id() == &channel_id)?;
            let title = channel_title(channel).to_owned();
            let limit = PageRequest::first(PageLimit::new(2).ok()?);
            let schedule = family_order(channel, family.variants())
                .filter_map(|candidate| {
                    core.schedule(
                        ScheduleQuery::new(candidate.id().clone(), limit.clone()).with_from(from),
                    )
                    .ok()
                })
                .find(|page| page.generation() == generation && !page.items().is_empty());
            let reel = [ChannelDirection::Previous, ChannelDirection::Next].map(|direction| {
                let neighbour = core
                    .adjacent_channel_family(generation, family.number(), direction, &excluded)
                    .ok()??;
                Some((
                    neighbour.number(),
                    channel_title(neighbour.variants().first()?).to_owned(),
                ))
            });
            Some(PlaybackSubject {
                reel,
                id: channel_id,
                title,
                family,
                schedule,
            })
        }) else {
            return;
        };

        self.playback.subject_task = Some(AbortOnDrop(query.abort_handle()));
        self.deliver(async move {
            let subject = query.await.ok()??;
            Some(Message::Subject(Box::new(SubjectResult {
                activation,
                generation,
                revision,
                subject,
            })))
        });
    }
    pub(super) fn player_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let key = &event.key;
        let repeat = tx.key_repeat();
        let clock = tx.clock();
        if event.mods.alt || event.mods.logo || event.mods.shift {
            return false;
        }
        let direction = match key {
            Key::Up => Some(ChannelDirection::Previous),
            Key::Down => Some(ChannelDirection::Next),
            _ => None,
        };
        if event.mods.ctrl {
            return direction.is_some_and(|d| self.zap(d, repeat, clock));
        }
        if event.mods.cmd {
            return false;
        }
        if !matches!(
            key,
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Escape | Key::Enter
        ) || repeat && matches!(key, Key::Escape | Key::Enter)
        {
            return false;
        }
        let home = self.home_open();
        let actions = self.player_controls();
        let first = self.first_control();
        let p = &mut self.playback;
        if !p.fullscreen() && p.menu.is_none() {
            if p.dock_focus {
                p.dock_focus = false;
                self.layout.focus_visible = true;
                if key == &Key::Enter {
                    self.toggle_fullscreen();
                }
                return true;
            }
            let beside_dock = if self.screen.home_toolbar_visible() {
                ToolbarFocus::Home
            } else {
                ToolbarFocus::Guide
            };
            if key == &Key::Left
                && !home
                && p.state.selected.is_some()
                && self.screen.focus() == ScreenFocus::Toolbar(beside_dock)
            {
                p.dock_focus = true;
                self.layout.focus_visible = true;
                return true;
            }
            return false;
        }
        self.layout.focus_visible = true;
        if key == &Key::Escape {
            let Some(menu) = p.menu.take() else {
                return self.toggle_fullscreen() || self.form == FormFactor::Television;
            };
            if (p.fullscreen() || self.form != FormFactor::Handheld)
                && menu.control() != Control::More
            {
                p.menu = Some(PlayerMenu::More(menu.control()));
            }
        } else if let Some(menu) = p.menu {
            let i = p.menu_index(menu);
            let index = match key {
                Key::Left | Key::Up => i.saturating_sub(1),
                Key::Right | Key::Down => i + 1,
                _ => i,
            };
            if index == i && key != &Key::Enter {
                return false;
            }
            self.pick_player(index, key == &Key::Enter, tx);
            if key != &Key::Enter && self.playback.menu == Some(menu) {
                return false;
            }
            return true;
        } else if let Some(c) = p.control {
            match key {
                Key::Up => {
                    p.control = None;
                    p.visible = p.stage() != Stage::Playing;
                }
                Key::Down => return false,
                Key::Left | Key::Right => {
                    let index = actions.iter().position(|&other| other == c);
                    let next = match (index, key) {
                        (None, _) => first,
                        (Some(index), Key::Left) => {
                            index.checked_sub(1).map(|index| actions[index])
                        }
                        (Some(index), _) => actions.get(index + 1).copied(),
                    };
                    if next.is_none() {
                        return false;
                    }
                    p.control = next;
                }
                _ => {
                    self.activate_player(c, tx);
                    return true;
                }
            }
        } else if let Some(d) = direction {
            return self.zap(d, repeat, clock);
        } else {
            p.visible = true;
            p.dial = false;
            p.control = first;
        }
        p.arm(clock);
        self.reveal_player_choice(tx);
        true
    }
    pub(crate) fn pick_player(&mut self, index: usize, activate: bool, tx: &mut Tx) {
        let p = &mut self.playback;
        match p.menu {
            Some(PlayerMenu::More(_)) => {
                let Some(&c) = p.more_actions().get(index) else {
                    return;
                };
                p.menu = Some(PlayerMenu::More(c));
                if activate {
                    if c != Control::CopyDiagnostics {
                        p.menu = None;
                    }
                    self.activate_player(c, tx);
                }
            }
            Some(PlayerMenu::Audio(_)) => {
                let Some(track) = p.state.audio.as_ref().and_then(|a| a.tracks.get(index)) else {
                    return;
                };
                p.menu = Some(PlayerMenu::Audio(index));
                if activate && let Some(token) = p.state.transport_token {
                    let track = track.id().clone();
                    p.menu = None;
                    self.send_playback(Command::SelectAudio { token, track });
                }
            }
            Some(PlayerMenu::Quality(_)) => {
                let Some(channel) = p
                    .shown_subject()
                    .and_then(|s| s.family.variants().get(index))
                    .map(|c| c.id().clone())
                else {
                    return;
                };
                p.menu = Some(PlayerMenu::Quality(index));
                if activate {
                    p.menu = None;
                    self.tune_quality(channel);
                }
            }
            Some(PlayerMenu::Cast(_)) => {
                let Some(&choice) = p.cast.choices().get(index) else {
                    if activate && p.cast.no_tvs() != NoTvs::Looking {
                        self.search_again();
                    }
                    return;
                };
                if activate {
                    let device = match choice {
                        CastChoice::Stop(_) => None,
                        CastChoice::Play(device) => Some(Arc::clone(&device.id)),
                    };
                    return self.pick_cast(device.as_deref(), tx);
                }
                p.menu = Some(PlayerMenu::Cast(index));
            }
            None => return,
        }
        self.playback.arm(tx.clock());
    }
    pub(crate) fn activate_player(&mut self, c: Control, tx: &mut Tx) {
        let p = &mut self.playback;
        match c {
            Control::PictureInPicture => {
                p.menu = None;
                if let Some(enter) = &p.enter_pip {
                    enter();
                }
            }
            Control::Cast => p.menu = Some(PlayerMenu::Cast(0)),
            Control::Transport => {
                self.toggle_pause();
            }
            Control::Choice(choice) => self.choose_for_match(choice),
            Control::More => p.menu = Some(PlayerMenu::More(Control::Fullscreen)),
            Control::Fullscreen => {
                self.toggle_fullscreen();
            }
            Control::Restart => {
                self.send_playback(Command::Restart);
            }
            Control::Stop => {
                self.external_playback_intent(Command::Stop);
            }
            Control::Mute => {
                self.toggle_mute();
            }
            Control::AudioTrack => {
                p.menu = p
                    .state
                    .audio
                    .as_ref()
                    .and_then(|a| a.tracks.iter().position(|t| t.selected()))
                    .map(PlayerMenu::Audio);
            }
            Control::Quality => {
                p.menu = p
                    .shown_subject()
                    .and_then(|s| s.family.variants().iter().position(|c| c.id() == &s.id))
                    .map(PlayerMenu::Quality);
            }
            Control::CopyDiagnostics => {
                let Some(text) = playback_diagnostics(&p.state) else {
                    return;
                };
                p.copy_sequence = p.copy_sequence.wrapping_add(1);
                let sequence = p.copy_sequence;
                p.copy = DiagnosticCopy::Pending(sequence);
                tx.copy_then(text, move |s: &mut Guide, result, _| {
                    if s.playback.copy == DiagnosticCopy::Pending(sequence) {
                        s.playback.copy = if result.is_ok() {
                            DiagnosticCopy::Copied
                        } else {
                            DiagnosticCopy::Failed
                        };
                    }
                });
            }
        }
        self.playback.arm(tx.clock());
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn external_stop_cancels_the_queued_and_in_flight_channel_change() {
    use sparrow_desktop_host::{DesktopPlayback, DesktopScreenWake};
    let host = DesktopPlayback::new(Arc::new(DesktopScreenWake::default()));
    let (mut guide, _dir) = super::tests::seeded(Some(Arc::new(host)));
    guide.prepare_snapshot().unwrap();
    let channel = guide.screen.families()[0].variants()[0]
        .channel()
        .id()
        .clone();
    guide.playback.state.selected = Some(TvTuneTarget::new(channel, 1));
    guide.playback.state.phase = TvPlaybackPhase::Playing;
    assert!(guide.zap(ChannelDirection::Next, false, 0.));
    assert!(guide.zap(ChannelDirection::Next, true, 0.1));
    assert!(guide.playback.zap_running);
    assert_eq!(guide.playback.zap_keys.len(), 1);
    assert!(guide.external_playback_intent(Command::Stop));
    loop {
        if let Message::Zap(zap) = guide
            .inbox
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
        {
            guide.finish_zap(zap);
            break;
        }
    }
    assert!(!guide.playback.zap_running);
    assert!(guide.playback.zap_keys.is_empty());
    assert!(guide.playback.zap_target.is_none());
}
