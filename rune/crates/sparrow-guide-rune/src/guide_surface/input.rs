use super::Guide;
use rune::{Key, KeyEvent, Tx};
use sparrow_tv_guide::{
    guide_screen::{ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
};
impl Guide {
    pub(super) fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.activation.is_none() || self.desktop.fullscreen {
            return false;
        }
        if self.search_key(event, tx) {
            return true;
        }
        if self.search.flow.state().view() != sparrow_tv_guide::search::SearchView::Closed {
            return false;
        }
        let key = match event.key {
            Key::Enter if !tx.key_repeat() => ScreenKey::Activate,
            Key::Escape if !tx.key_repeat() => {
                if self.screen.focus() != ScreenFocus::Toolbar(ToolbarFocus::Search) {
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
        self.press(key, tx);
        true
    }

    pub(crate) fn click(&mut self, focus: NowFocus, tx: &mut Tx) {
        self.click_screen(ScreenFocus::Board(focus), tx);
    }

    pub(crate) fn click_screen(&mut self, focus: ScreenFocus, tx: &mut Tx) {
        if self.activation.is_some() && self.screen.set_focus(focus) {
            self.layout.focus_visible = false;
            self.press(ScreenKey::Activate, tx);
        }
    }

    pub(super) fn press(&mut self, key: ScreenKey, tx: &mut Tx) {
        if key == ScreenKey::Activate
            && self.screen.focus() == ScreenFocus::Toolbar(ToolbarFocus::Search)
        {
            self.open_search(tx);
            return;
        }
        self.rollover = None;
        self.icons.navigate();
        if key != ScreenKey::Activate || !matches!(self.screen.focus(), ScreenFocus::Toolbar(_)) {
            let now = chrono::DateTime::<chrono::Local>::from(tx.wall_time());
            let action = self.screen.press(key, now.to_utc(), *now.offset());
            if key == ScreenKey::Activate && matches!(action, ScreenAction::Unavailable) {
                self.tune();
            }
        }
        self.sync(tx.clock());
    }

    pub(crate) fn wheel(&mut self, dy: f32, tx: &mut Tx) -> bool {
        self.scroll_board(0., dy, false, tx)
    }

    pub(crate) fn scroll_board(&mut self, dx: f32, dy: f32, notch: bool, tx: &mut Tx) -> bool {
        if self.activation.is_none() {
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
        true
    }
}
