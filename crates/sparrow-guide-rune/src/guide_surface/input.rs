use super::Guide;
use crate::guide_view::group_slide::Shown;
use rune::{Key, KeyEvent, Tx};
use sparrow_tv_guide::{
    guide_screen::{ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
};
impl Guide {
    pub(crate) fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.activation.is_none() {
            return false;
        }
        if self.source.editor.is_some() {
            if event.key == Key::Escape && !tx.key_repeat() {
                self.finish_edit(false, tx);
                return true;
            }
            return false;
        }
        if self.setup.is_some() {
            return self.setup_key(&event.key, tx);
        }
        if self.source.sheet.is_some() {
            return self.sheet_key(&event.key, tx);
        }
        if self.screen.group_chooser().is_none() {
            if self.search_key(event, tx) {
                return true;
            }
            if self.search.flow.is_open() {
                return false;
            }
            if self.interests().is_some() {
                return self.interests_key(event, tx);
            }
            if self.player_key(event, tx) {
                return true;
            }
            if self.fullscreen() || self.playback.menu.is_some() {
                return false;
            }
        }
        let key = match event.key {
            Key::Enter if !tx.key_repeat() => ScreenKey::Activate,
            Key::Escape if !tx.key_repeat() => {
                if self.screen.group_chooser().is_some() {
                    self.choose(
                        sparrow_tv_guide::group_chooser::GroupChooserIntent::Close,
                        tx,
                    );
                    return true;
                }
                if self.pocket_mode(self.layout.profile)
                    == crate::guide_view::layout::PocketMode::Watch
                {
                    self.leave_watch();
                    self.sync(tx.clock());
                    return true;
                }
                if self.home_open() {
                    return self.leave_home_part(tx);
                }
                if self.hour_focus.take().is_some() {
                    return true;
                }
                if self.form != sparrow_guide_session::FormFactor::Desktop
                    && self.home.state.is_available()
                {
                    self.show_home(true, tx);
                    return true;
                }
                if self.form == sparrow_guide_session::FormFactor::Television
                    && (self.playback.dock_focus
                        || self.screen.focus() != ScreenFocus::Toolbar(ToolbarFocus::Search))
                {
                    return false;
                }
                if !matches!(self.screen.focus(), ScreenFocus::Toolbar(_)) {
                    return false;
                }
                self.screen
                    .restore_playback_focus(self.marker.as_ref().map(|m| &m.channel), false);
                self.sync(tx.clock());
                return true;
            }
            _ if event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo => {
                return false;
            }
            Key::Down => ScreenKey::Arrow(Direction::Down),
            Key::Up => ScreenKey::Arrow(Direction::Up),
            Key::Left => ScreenKey::Arrow(Direction::Left),
            Key::Right => ScreenKey::Arrow(Direction::Right),
            _ => return false,
        };
        self.layout.focus_visible = true;
        self.hover = None;
        if self.home_open() {
            self.home_key(key, tx);
        } else {
            self.press(key, tx);
        }
        true
    }

    pub(crate) fn click(&mut self, focus: NowFocus, tx: &mut Tx) {
        self.activate_control(ScreenFocus::Board(focus), tx);
    }

    pub(super) fn press(&mut self, key: ScreenKey, tx: &mut Tx) {
        if self.hour_key(key, tx) {
            return;
        }
        self.rollover = None;
        self.icons.navigate();
        let previous = Shown::on(&self.screen);
        self.note_board_nav(matches!(key, ScreenKey::Arrow(_)), tx);
        let now = chrono::DateTime::<chrono::Local>::from(tx.wall_time());
        let action = self.screen.press(key, now.to_utc(), *now.offset());
        if Shown::on(&self.screen) != previous {
            self.clear_preview_hold();
        }
        self.band.slide.change(&previous, &self.screen, tx);
        if key == ScreenKey::Activate && action == ScreenAction::Unavailable {
            match self.screen.focus() {
                ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => self.tune(),
                ScreenFocus::Toolbar(ToolbarFocus::Home) => self.show_home(true, tx),
                ScreenFocus::Toolbar(ToolbarFocus::Interests) => {
                    self.show_home(true, tx);
                    self.open_interests(tx);
                }
                ScreenFocus::Toolbar(ToolbarFocus::Search) => self.open_search(tx),
                ScreenFocus::Toolbar(target) => {
                    self.open_sources();
                    if target == ToolbarFocus::Update
                        && let Some(sheet) = &mut self.source.sheet
                    {
                        sheet.focus = super::source_flow::SourceFocus::Update;
                    }
                }
                _ => {}
            }
        }
        self.group_action(action, tx);
        if self.screen.group_chooser().is_none()
            && let ScreenFocus::GroupLane(lane) = self.screen.focus()
        {
            crate::guide_view::lane::reveal(&self.screen, lane, tx);
        }
        self.sync(tx.clock());
        self.sync_board_scroll(tx);
    }

    pub(crate) fn wheel(&mut self, dy: f32, tx: &mut Tx) -> bool {
        self.scroll_board(0., dy, false, tx)
    }

    pub(crate) fn scroll_board(&mut self, dx: f32, dy: f32, notch: bool, tx: &mut Tx) -> bool {
        if self.activation.is_none() || self.fullscreen() {
            return false;
        }
        let mut moved = dy != 0. && self.screen.scroll_by(-dy / self.layout.unit);
        if dx != 0.
            && let Some(axis) = self.screen.timeline()
        {
            let track =
                crate::guide_view::timeline::track_width(self.layout.region(self.layout.m.guide));
            let fraction = -dx / self.layout.px(track);
            if notch {
                self.wheel_pan += fraction * 4.;
                let steps = self.wheel_pan.trunc();
                self.wheel_pan -= steps;
                moved |= self.screen.pan_timeline(steps as i64);
            } else {
                let span = (axis.ends_at() - axis.starts_at()).num_milliseconds();
                let millis = f64::from(fraction) * span as f64;
                moved |= self
                    .screen
                    .pan_timeline_by(chrono::TimeDelta::milliseconds(millis.round() as i64));
            }
        }
        if !moved {
            return false;
        }
        self.layout.focus_visible = false;
        self.rollover = None;
        self.icons.navigate();
        self.sync(tx.clock());
        self.sync_board_scroll(tx);
        true
    }
}
