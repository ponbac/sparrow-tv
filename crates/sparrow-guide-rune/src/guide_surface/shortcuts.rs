use super::{Guide, source_flow::EditEnd};
use rune::{Key, KeyEvent, MediaKey, Tx};
use sparrow_core::ChannelDirection;
use sparrow_guide_session::Shown;
use sparrow_installed_playback::tv::TvPlaybackCommand as Command;
use sparrow_tv_guide::{
    group_chooser::GroupChooserIntent,
    guide_screen::{GuideMode, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
    timeline_focus::TimelineFocus,
};

impl Guide {
    pub(super) fn shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        // Any other key ends the press of OK that waits.
        let pressed = self.centre_press.take();
        if self.confirmation_key(event) {
            return true;
        }
        // Nothing else in the sheet takes Rune's focus, so Tab in either
        // direction would leave a Hub field's editor open with what is typed.
        if event.key == Key::Tab && self.source.editing_hub() {
            self.finish_edit(EditEnd::Left, tx);
            return true;
        }
        let tv = self.form == sparrow_guide_session::FormFactor::Television;
        if tv {
            // A held Center can start in the Guide and end in a newly focused editor.
            if event.key == Key::Enter && tx.key_repeat() {
                // The first repeat spends the press that waited, so the rest of
                // the hold and its release press nothing in the sheet it opens.
                if pressed.is_some() && pressed == self.centre_card() {
                    self.open_follow_sheet(tx);
                }
                return true;
            }
            if tx.text_focused() {
                if event.key == Key::Tab && !event.mods.shift && self.source.editor.is_some() {
                    self.finish_edit(EditEnd::Entered, tx);
                    return true;
                }
                if event.key == Key::Escape && self.source.editor.is_none() {
                    tx.blur();
                    return true;
                }
                return false;
            }
            if matches!(
                event.key,
                Key::Left | Key::Right | Key::Up | Key::Down | Key::Enter
            ) {
                if !event.mods.ctrl && !event.mods.alt && !event.mods.logo {
                    if event.key == Key::Enter {
                        self.centre_press = self.centre_card();
                    }
                    if self.centre_press.is_none() {
                        self.key(event, tx);
                    }
                }
                return true;
            }
        }
        if self.setup.is_some() || self.source.editor.is_some() {
            return false;
        }
        if self.activation.is_none() || tx.text_focused() || event.mods.logo || event.mods.alt {
            return false;
        }
        let searching =
            self.search.flow.state().view() != sparrow_tv_guide::search::SearchView::Closed;
        let control = event.mods.ctrl || event.mods.cmd;
        let choosing = self.screen.group_chooser().is_some() || self.choosing_carrier();
        let first = !tx.key_repeat();
        let text = match &event.key {
            Key::Text(text) => text.as_str(),
            _ => "",
        };
        if !control && first && text.eq_ignore_ascii_case("g") {
            if self.open_list().is_some() {
                self.close_follows(tx);
                return true;
            }
            if self.source.sheet.is_some() {
                self.close_sources(tx);
                return true;
            }
            if searching {
                self.dismiss_search(tx);
                return true;
            }
            if self.choosing_carrier() {
                self.close_carriers(tx.clock());
                return true;
            }
            if choosing {
                self.choose(GroupChooserIntent::Close, tx);
                return true;
            }
            return self.fullscreen() && self.toggle_fullscreen();
        }
        let overlay = self.source.sheet.is_some() || searching || choosing;
        if let Key::Media(key) = event.key {
            if tv {
                if matches!(key, MediaKey::Next | MediaKey::Previous)
                    && (overlay || self.playback.menu.is_some())
                {
                    return true;
                }
                if key == MediaKey::PlayPause && first {
                    let paused = matches!(
                        self.playback.state.phase,
                        sparrow_installed_playback::tv::TvPlaybackPhase::Paused(_)
                    );
                    return self.send_playback(if paused {
                        Command::Resume
                    } else {
                        Command::Pause
                    });
                }
            } else if overlay || control {
                return false;
            }
            return match key {
                MediaKey::Next => self.zap(ChannelDirection::Next, !first, tx.clock()),
                MediaKey::Previous => self.zap(ChannelDirection::Previous, !first, tx.clock()),
                MediaKey::Play if first => self.send_playback(Command::Resume),
                MediaKey::Pause if first => self.send_playback(Command::Pause),
                MediaKey::PlayPause if first => self.toggle_pause(),
                MediaKey::Stop if first => self.external_playback_intent(Command::Stop),
                _ => false,
            };
        }
        if overlay || control {
            return false;
        }
        // The remote's menu key and the desktop's I. Home reads them alike.
        if event.key == Key::ContextMenu || text.eq_ignore_ascii_case("i") {
            return first && self.open_follow_sheet(tx);
        }
        if !text.is_empty() {
            let handled = match text {
                "f" | "F" if first => return self.toggle_fullscreen(),
                " " if first => return self.toggle_pause(),
                "m" | "M" if first => self.toggle_mute(),
                "-" | "=" | "+" => self.set_volume_step(if text == "-" { -0.05 } else { 0.05 }),
                _ => false,
            };
            if handled {
                self.reveal_player_controls(tx.clock());
            }
            return handled;
        }
        if self.fullscreen() || self.playback.menu.is_some() {
            return false;
        }
        if self.watching() {
            return matches!(
                event.key,
                Key::PageUp | Key::PageDown | Key::Home | Key::End | Key::Tab
            );
        }
        if self.shown == Shown::Home {
            return self.home_shortcut(event, tx);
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
                self.hour_focus = None;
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

    fn board_focus(&self, family: usize) -> ScreenFocus {
        match self.screen.mode() {
            GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(family)),
            GuideMode::Timeline => ScreenFocus::TimelineBoard(TimelineFocus::Channel(family)),
        }
    }

    fn reveal_focus(&mut self, tx: &mut Tx) {
        self.layout.focus_visible = true;
        self.hour_focus = None;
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
}
