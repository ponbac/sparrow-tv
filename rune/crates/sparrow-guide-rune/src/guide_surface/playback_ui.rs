use super::{AbortOnDrop, Deadline, Guide, HOST, Message, PlayingMarker, due};
use chrono::{DateTime, Utc};
use rune::{Key, KeyEvent, Pixels, Tx};
use sparrow_core::{
    CatalogGeneration, ChannelDirection, ChannelFamily, ChannelId, ChannelQuality, ChannelSummary,
    Page, PageLimit, PageRequest, ProgrammeSummary, ScheduleQuery,
};
use sparrow_installed_playback::{
    AudioTrack,
    tv::{
        TvPlaybackCommand as Command, TvPlaybackFailure, TvPlaybackPhase, TvPlaybackSnapshot,
        TvTuneTarget,
    },
};
use sparrow_tv_guide::guide_screen::{ScreenFocus, ToolbarFocus};
use std::{collections::VecDeque, fmt::Write, sync::Arc};
mod tuning;
pub(crate) use tuning::{Tune, Zap};

#[derive(Default)]
pub(crate) struct PlaybackUi {
    pub ambient: crate::guide_view::ambient::Ambient,
    pub state: TvPlaybackSnapshot,
    subject: Option<PlaybackSubject>,
    subject_task: Option<AbortOnDrop>,
    subject_revision: u64,
    pub recovery: Option<Pixels>,
    zap_keys: VecDeque<ChannelDirection>,
    zap_target: Option<TvTuneTarget>,
    zap_running: bool,
    last_zap: Option<f64>,
    pub roll: Option<ChannelDirection>,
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
    Transport,
    Restart,
    More,
    Fullscreen,
    Mute,
    AudioTrack,
    Quality,
    CopyDiagnostics,
    Stop,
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
#[derive(Default, PartialEq)]
pub(crate) enum DiagnosticCopy {
    #[default]
    Ready,
    Pending(u64),
    Copied,
    Unavailable,
}

impl DiagnosticCopy {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Ready => "Copy diagnostics",
            Self::Pending(_) => "Copying…",
            Self::Copied => "Diagnostics copied",
            Self::Unavailable => "Clipboard unavailable",
        }
    }
}

pub(crate) struct PlaybackSubject {
    id: ChannelId,
    pub title: String,
    pub family: ChannelFamily,
    schedule: Option<Page<ProgrammeSummary>>,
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
    // Rows can appear and disappear as tracks load. Keep focus on the action.
    More(Control),
}

impl PlayerMenu {
    fn control(&self) -> Control {
        match self {
            Self::Audio(_) => Control::AudioTrack,
            Self::Quality(_) => Control::Quality,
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
    pub fn fullscreen(&self) -> bool {
        self.state.controls.fullscreen && self.state.selected.is_some()
    }
    pub fn shown(&self) -> Option<&TvTuneTarget> {
        shown(&self.state)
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

    pub fn shown_number(&self, target: &TvTuneTarget) -> u32 {
        self.subject_for(target)
            .map_or(target.number, |subject| subject.family.number())
    }

    fn reset_zap(&mut self) {
        self.roll = None;
        self.last_zap = None;
        self.zap_keys.clear();
        self.zap_target = None;
        self.zap_running = false;
    }
    pub fn stage(&self) -> Stage {
        if self.state.pending_zap.is_some()
            || (self.state.phase == TvPlaybackPhase::Stopping && self.state.selected.is_some())
        {
            return Stage::Tuning;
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
            actions.push(Control::Mute);
            if self.selected_audio_track().is_some() {
                actions.push(Control::AudioTrack);
            }
            if self
                .shown_subject()
                .is_some_and(|s| s.family.variants().len() > 1)
            {
                actions.push(Control::Quality);
            }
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
    pub fn feedback(&self) -> Option<&'static str> {
        match self.state.phase {
            TvPlaybackPhase::Recovering { failure, .. }
            | TvPlaybackPhase::Failed { failure, .. } => Some(failure_label(failure)),
            _ if self.state.quality_fallback.is_some() => {
                Some("Switched to a lower Quality Variant.")
            }
            _ => None,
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
    fn arm(&mut self, clock: f64) {
        self.cursor_idle = false;
        self.idle = (self.fullscreen()
            && self.stage() == Stage::Playing
            && self.menu.is_none()
            && self.control.is_none())
        .then_some(((), clock + if self.dial { 2. } else { 4. }));
    }
    pub(super) fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if due(&mut self.idle, clock, tx).is_none() {
            return false;
        }
        if !self.dial && self.visible && tx.is_hovered("player-island") {
            return false;
        }
        self.cursor_idle = true;
        self.dial = false;
        std::mem::take(&mut self.visible)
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
    pub fn reveal(&mut self, clock: f64) {
        self.visible = true;
        self.dial = false;
        self.control = None;
        self.arm(clock);
    }
    pub fn leave_island(&mut self, clock: f64) {
        if self.visible {
            self.arm(clock);
        }
    }
}

impl Guide {
    pub fn with_ambient(mut self, ambient: crate::guide_view::ambient::Ambient) -> Self {
        self.playback.ambient = ambient;
        self
    }
    pub fn fullscreen(&self) -> bool {
        self.playback.fullscreen()
    }
    /// The window host also checks window focus and pointer presence.
    pub fn player_cursor_idle(&self) -> bool {
        self.playback.cursor_idle
    }
    pub fn reveal_player_controls(&mut self, clock: f64) {
        if self.fullscreen() {
            self.playback.reveal(clock);
        }
    }
    pub fn toggle_fullscreen(&self) -> bool {
        self.playback.state.selected.is_some()
            && self.send_playback(if self.fullscreen() {
                Command::ExitFullscreen
            } else {
                Command::Fullscreen
            })
    }
    pub fn toggle_pause(&self) -> bool {
        self.send_playback(match self.playback.state.phase {
            TvPlaybackPhase::Playing => Command::Pause,
            TvPlaybackPhase::Paused(_) => Command::Resume,
            _ => return false,
        })
    }
    pub fn toggle_mute(&self) -> bool {
        self.playback.state.selected.is_some() && self.send_playback(Command::ToggleMute)
    }
    pub fn set_volume_step(&self, step: f32) -> bool {
        self.set_volume(self.playback.state.controls.volume + step)
    }
    pub(crate) fn set_volume(&self, volume: f32) -> bool {
        self.playback.state.selected.is_some()
            && self.send_playback(Command::SetVolume(volume.clamp(0., 1.)))
    }
    /// Agent Control and Stop supersede outstanding Guide tune and zap reads.
    pub fn external_playback_intent(&mut self, command: Command) -> bool {
        if matches!(command, Command::Tune { .. }) && self.activation.is_none() {
            return false;
        }
        if !self.send_playback(command) {
            return false;
        }
        self.cancel_zap();
        true
    }
    pub(super) fn send_playback(&self, command: Command) -> bool {
        self.catalog
            .runner()
            .is_some_and(|r| r.commands().try_send(command).is_ok())
    }
    pub(super) fn viewports(&self, scale: f32) {
        if let Some(host) = self.catalog.playback() {
            let l = self.layout;
            let physical = |v| (l.px(v) * scale).round() as i32;
            host.set_picture_bounds(
                HOST,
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
            || zap
            || image
            || old.controls != snapshot.controls
            || old.recovery_attempts != snapshot.recovery_attempts
            || old.quality_fallback != snapshot.quality_fallback
            || (audio && (p.menu.is_some() || self.layout.compact_pocket()));
        let subject_changed = p.shown().map(|t| &t.channel) != shown(&snapshot).map(|t| &t.channel);
        let reset = old.zap_revision != snapshot.zap_revision;
        p.state = snapshot;
        if reset {
            p.reset_zap();
        }
        if !redraw {
            return false;
        }
        if image {
            p.recovery = p.state.recovery_frame.as_ref().map(|frame| {
                let mut pixels = frame.bgra.clone();
                for px in pixels.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
                Pixels::from_rgba(frame.width, frame.height, pixels)
            });
        }
        self.marker = PlayingMarker::new(p);
        let full = p.fullscreen();
        if changed || was_full != full {
            p.copy = DiagnosticCopy::Ready;
        }
        if full || p.state.selected.is_none() {
            p.dock_focus = false;
        }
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
            } else if p.control.is_some_and(|c| !actions.contains(&c)) {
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
        if was_full
            && !full
            && self.search.flow.state().view() == sparrow_tv_guide::search::SearchView::Closed
        {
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
            if key == &Key::Left
                && p.state.selected.is_some()
                && self.screen.focus() == ScreenFocus::Toolbar(ToolbarFocus::Search)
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
                return self.toggle_fullscreen();
            };
            if menu.control() != Control::More {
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
            let actions = p.actions();
            match key {
                Key::Up => {
                    p.control = None;
                    p.visible = p.stage() != Stage::Playing;
                }
                Key::Down => return false,
                Key::Left | Key::Right => {
                    let next = if key == &Key::Left {
                        actions.first()
                    } else {
                        actions.last()
                    }
                    .copied();
                    if next == p.control {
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
            p.control = p.actions().first().copied();
        }
        p.arm(clock);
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
                    self.tune_channel(channel, true);
                }
            }
            None => return,
        }
        self.playback.arm(tx.clock());
    }
    pub(crate) fn activate_player(&mut self, c: Control, tx: &mut Tx) {
        let p = &mut self.playback;
        match c {
            Control::Transport => {
                self.toggle_pause();
            }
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
                            DiagnosticCopy::Unavailable
                        };
                    }
                });
            }
        }
        self.playback.arm(tx.clock());
    }
}
fn channel_title(channel: &ChannelSummary) -> &str {
    channel
        .variant()
        .map_or_else(|| channel.name(), |variant| variant.base_name())
}

fn family_order<'a>(
    channel: &'a ChannelSummary,
    variants: &'a [ChannelSummary],
) -> impl Iterator<Item = &'a ChannelSummary> {
    std::iter::once(channel).chain(
        variants
            .iter()
            .filter(move |candidate| candidate.id() != channel.id()),
    )
}

pub(crate) fn quality_name(quality: ChannelQuality) -> &'static str {
    match quality {
        ChannelQuality::Sd => "SD",
        ChannelQuality::Hd => "HD",
        ChannelQuality::Fhd => "FHD",
        ChannelQuality::Uhd => "UHD",
    }
}

fn playback_diagnostics(state: &TvPlaybackSnapshot) -> Option<String> {
    let TvPlaybackPhase::Failed {
        failure,
        can_restart,
    } = state.phase
    else {
        return None;
    };
    let failure = match failure {
        TvPlaybackFailure::ChannelUnavailable => "channel-unavailable",
        TvPlaybackFailure::SourceRejected => "source-rejected",
        TvPlaybackFailure::SourceTimeout => "source-timeout",
        TvPlaybackFailure::SourceUnavailable => "source-unavailable",
        TvPlaybackFailure::InvalidSource => "invalid-source",
        TvPlaybackFailure::UnsupportedMedia => "unsupported-media",
        TvPlaybackFailure::StreamInterrupted => "stream-interrupted",
        TvPlaybackFailure::Ended => "ended",
        TvPlaybackFailure::PresentationUnavailable => "presentation-unavailable",
        TvPlaybackFailure::PlayerUnavailable => "player-unavailable",
        TvPlaybackFailure::CleanupUnconfirmed => "cleanup-unconfirmed",
    };
    let mut text = format!(
        "sparrow-safe-playback-diagnostics/v1\nplayback.phase=failed\nplayback.failure={failure}\nplayback.can-restart={can_restart}"
    );
    if let Some(audio) = &state.audio {
        write!(text, "\naudio.track-count={}", audio.tracks.len()).ok()?;
    }
    if let Some(status) = state.status {
        write!(
            text,
            "\nvideo.decoded-frames={}\nvideo.dropped-frames={}",
            status.decoded_frames(),
            status.dropped_frames()
        )
        .ok()?;
    }
    Some(text)
}

fn failure_label(failure: TvPlaybackFailure) -> &'static str {
    match failure {
        TvPlaybackFailure::ChannelUnavailable => "This Channel is unavailable.",
        TvPlaybackFailure::SourceRejected => "The Playback Source rejected the connection.",
        TvPlaybackFailure::SourceTimeout => "The Playback Source took too long to respond.",
        TvPlaybackFailure::SourceUnavailable => "The Playback Source is unavailable.",
        TvPlaybackFailure::InvalidSource => "The Playback Source is invalid.",
        TvPlaybackFailure::UnsupportedMedia => "This video or audio format is unsupported.",
        TvPlaybackFailure::StreamInterrupted => "The stream was interrupted.",
        TvPlaybackFailure::Ended => "The stream ended.",
        TvPlaybackFailure::PlayerUnavailable => "The player is unavailable.",
        TvPlaybackFailure::PresentationUnavailable => "The player didn’t respond.",
        TvPlaybackFailure::CleanupUnconfirmed => {
            "The previous Playback Session could not be released."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparrow_installed_playback::{
        AudioSelection,
        android::{AndroidPlaybackAudio, AndroidPlaybackPhase, AndroidPlaybackStatus},
        tv::TvPlaybackAudio,
    };
    #[test]
    fn playback_clipboard_diagnostics_are_allowlisted() {
        let channel = ChannelId::parse(format!("ch1_{}", "abc12345".repeat(8))).unwrap();
        let snapshot = TvPlaybackSnapshot {
            selected: Some(TvTuneTarget::new(channel, 37)),
            audio: Some(TvPlaybackAudio {
                tracks: Vec::new(),
                selection: AudioSelection::None,
                preference_status: None,
            }),
            status: Some(AndroidPlaybackStatus::from_sample(
                AndroidPlaybackPhase::Failed,
                113,
                7,
                98_765,
                true,
                AndroidPlaybackAudio::Absent,
            )),
            phase: TvPlaybackPhase::Failed {
                failure: TvPlaybackFailure::StreamInterrupted,
                can_restart: true,
            },
            ..Default::default()
        };

        assert_eq!(
            playback_diagnostics(&snapshot).as_deref(),
            Some(concat!(
                "sparrow-safe-playback-diagnostics/v1\n",
                "playback.phase=failed\n",
                "playback.failure=stream-interrupted\n",
                "playback.can-restart=true\n",
                "audio.track-count=0\n",
                "video.decoded-frames=113\n",
                "video.dropped-frames=7",
            )),
        );
    }
}
