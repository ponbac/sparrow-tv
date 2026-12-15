use super::Guide;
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
        self.activate_control(ScreenFocus::Board(focus), tx);
    }

    pub(super) fn press(&mut self, key: ScreenKey, tx: &mut Tx) {
        self.rollover = None;
        self.icons.navigate();
        let previous = (self.screen.mode(), self.screen.selected_lane());
        let now = chrono::DateTime::<chrono::Local>::from(tx.wall_time());
        let action = self.screen.press(key, now.to_utc(), *now.offset());
        self.band.slide.change(previous, &self.screen, tx);
        if key == ScreenKey::Activate && action == ScreenAction::Unavailable {
            match self.screen.focus() {
                ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => self.tune(),
                ScreenFocus::Toolbar(target) => {
                    tx.dispatch_action(crate::guide_view::band::toolbar_action(target))
                }
                _ => {}
            }
        }
        self.group_action(action, tx);
        if self.screen.group_chooser().is_none()
            && let ScreenFocus::GroupLane(lane) = self.screen.focus()
            && let Some(i) = crate::guide_view::lane::index(lane)
        {
            tx.scroll_into_view(format!("lane-{i}"));
        }
        self.sync(tx.clock());
    }

    pub(crate) fn wheel(&mut self, dy: f32, tx: &mut Tx) -> bool {
        if self.activation.is_none() || !self.screen.scroll_by(-dy / self.layout.unit) {
            return false;
        }
        self.layout.focus_visible = false;
        self.rollover = None;
        self.icons.navigate();
        self.sync(tx.clock());
        true
    }
}
