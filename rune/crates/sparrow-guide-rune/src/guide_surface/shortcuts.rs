use super::{Guide, Message};
use rune::{Key, KeyEvent, MediaKey, Tx};
use sparrow_core::{CatalogGeneration, ChannelDirection};
use sparrow_installed_playback::tv::{
    TvPlaybackCommand as Command, TvPlaybackPhase as Phase, TvTuneTarget,
};
use sparrow_tv_guide::{
    group_chooser::GroupChooserIntent,
    guide_screen::{GuideMode, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
    timeline_focus::TimelineFocus,
};

impl Guide {
    pub(super) fn shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.activation.is_none() || tx.text_focused() || event.mods.logo || event.mods.alt {
            return false;
        }
        let control = event.mods.ctrl || event.mods.cmd;
        let sheet = self.screen.group_chooser().is_some();
        let first = !tx.key_repeat();
        let text = match &event.key {
            Key::Text(text) => text.as_str(),
            _ => "",
        };
        if !control && first && (event.key == Key::Escape || text.eq_ignore_ascii_case("g")) {
            if sheet {
                self.screen.group_chooser_intent(GroupChooserIntent::Close);
                self.sync(tx.clock());
                return true;
            }
            if self.desktop.fullscreen {
                return self.send_command(Command::ExitFullscreen);
            }
            return false;
        }
        if sheet {
            return false;
        }
        if (!control && text == "/") || event.is_command('f') || event.is_command('k') {
            if self.desktop.fullscreen {
                self.send_command(Command::ExitFullscreen);
            }
            return self.focus_region(ScreenFocus::Toolbar(ToolbarFocus::Search), tx);
        }
        if control {
            return match event.key {
                Key::Up if !self.desktop.fullscreen => self.channel_key(ChannelDirection::Previous),
                Key::Down if !self.desktop.fullscreen => self.channel_key(ChannelDirection::Next),
                _ => false,
            };
        }
        if let Key::Media(key) = event.key {
            return match key {
                MediaKey::Next => self.channel_key(ChannelDirection::Next),
                MediaKey::Previous => self.channel_key(ChannelDirection::Previous),
                MediaKey::Play if first => self.send_command(Command::Resume),
                MediaKey::Pause if first => self.send_command(Command::Pause),
                MediaKey::PlayPause if first => self.pause_key(),
                MediaKey::Stop if first => self.external_playback(Command::Stop),
                _ => false,
            };
        }
        if !text.is_empty() {
            let Some(runner) = self.catalog.runner() else {
                return false;
            };
            let updates = runner.subscribe();
            let state = updates.borrow();
            if state.selected.is_none() {
                return false;
            }
            let command = match text {
                "f" | "F" if first => {
                    if state.controls.fullscreen {
                        Command::ExitFullscreen
                    } else {
                        Command::Fullscreen
                    }
                }
                "m" | "M" if first => Command::ToggleMute,
                " " if first => return self.pause_key(),
                "-" | "=" | "+" => Command::SetVolume(
                    (state.controls.volume + if text == "-" { -0.05 } else { 0.05 }).clamp(0., 1.),
                ),
                _ => return false,
            };
            return runner.commands().try_send(command).is_ok();
        }
        if self.desktop.fullscreen {
            return false;
        }
        match event.key {
            Key::PageUp | Key::PageDown => {
                let metrics = self.screen.board_metrics();
                let geometry = metrics.board(self.screen.mode());
                let rows = (metrics.surface_height - geometry.top) / geometry.pitch;
                let direction = if event.key == Key::PageUp {
                    Direction::Up
                } else {
                    Direction::Down
                };
                self.layout.focus_visible = true;
                self.hover = None;
                for _ in 0..(rows.floor() as usize).max(1) {
                    self.press(ScreenKey::Arrow(direction), tx);
                }
                true
            }
            Key::Home | Key::End => {
                let Some(last) = self.screen.families().len().checked_sub(1) else {
                    return false;
                };
                let home = event.key == Key::Home;
                let focus = self.board_focus(if home { 0 } else { last });
                if !self.screen.set_focus(focus) {
                    return false;
                }
                self.screen
                    .scroll_by(if home { f32::MIN } else { f32::MAX });
                self.reveal_focus(tx);
                true
            }
            Key::Tab => self.next_region(event.mods.shift, tx),
            _ => false,
        }
    }

    fn pause_key(&self) -> bool {
        let Some(runner) = self.catalog.runner() else {
            return false;
        };
        let command = match runner.subscribe().borrow().phase {
            Phase::Paused(_) => Command::Resume,
            Phase::Playing => Command::Pause,
            _ => return false,
        };
        runner.commands().try_send(command).is_ok()
    }

    fn board_focus(&self, family: usize) -> ScreenFocus {
        match self.screen.mode() {
            GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(family)),
            GuideMode::Timeline => ScreenFocus::TimelineBoard(TimelineFocus::Channel(family)),
        }
    }

    fn reveal_focus(&mut self, tx: &mut Tx) {
        self.layout.focus_visible = true;
        self.hover = None;
        self.sync(tx.clock());
    }

    fn focus_region(&mut self, focus: ScreenFocus, tx: &mut Tx) -> bool {
        if !self.screen.set_focus(focus) {
            return false;
        }
        self.reveal_focus(tx);
        true
    }

    fn next_region(&mut self, backwards: bool, tx: &mut Tx) -> bool {
        let regions = [
            ScreenFocus::Toolbar(ToolbarFocus::Search),
            ScreenFocus::GroupLane(self.screen.selected_lane()),
            self.board_focus(self.screen.visible_families(0).start),
        ];
        let current = match self.screen.focus() {
            ScreenFocus::Toolbar(_) => 0,
            ScreenFocus::GroupLane(_) => 1,
            _ => 2,
        };
        let offsets = if backwards { [2, 1] } else { [1, 2] };
        offsets
            .into_iter()
            .any(|offset| self.focus_region(regions[(current + offset) % 3], tx))
    }

    fn channel_key(&self, direction: ChannelDirection) -> bool {
        let (Some(activation), Some(generation), Some(runner)) = (
            self.activation,
            self.screen.generation(),
            self.catalog.runner(),
        ) else {
            return false;
        };
        let updates = runner.subscribe();
        let state = updates.borrow();
        let Some(subject) = state.pending_zap.as_ref().or(state.selected.as_ref()) else {
            return false;
        };
        let channel = subject.channel.clone();
        let excluded = self.screen.exclusions().clone();
        let preferences = self.screen.variant_preferences().clone();
        let Some(query) = self.catalog.playback_query(move |core| {
            let number = core.channel_number(generation, &channel).ok()??;
            let family = core
                .adjacent_channel_family(generation, number, direction, &excluded)
                .ok()??;
            let first = family.variants().first()?;
            let wanted = preferences.quality(
                first.group(),
                first
                    .variant()
                    .map_or_else(|| first.name(), |v| v.base_name()),
            );
            let selected = family.variants().iter().max_by_key(|row| {
                let quality = row.variant().map(|v| v.quality());
                (quality.is_some() && quality == wanted, quality)
            })?;
            Some(TvTuneTarget::from_family(&family, selected))
        }) else {
            return false;
        };
        let sender = self.sender.clone();
        let revision = self.tune_revision;
        let zap_revision = state.zap_revision;
        self.catalog.runtime().unwrap().spawn(async move {
            if let Ok(Some(Some(target))) = query.await {
                sender.send(Message::Channel(ChannelChange {
                    activation,
                    generation,
                    revision,
                    zap_revision,
                    target,
                }));
            }
        });
        true
    }

    pub(super) fn finish_channel(&self, change: ChannelChange) {
        if self.activation == Some(change.activation)
            && self.screen.generation() == Some(change.generation)
            && self.tune_revision == change.revision
        {
            self.send_command(Command::Zap {
                target: change.target,
                revision: change.zap_revision,
            });
        }
    }
}

pub(crate) struct ChannelChange {
    activation: u64,
    generation: CatalogGeneration,
    revision: u64,
    zap_revision: u64,
    target: TvTuneTarget,
}
