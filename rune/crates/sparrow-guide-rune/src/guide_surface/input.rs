use super::Guide;
use rune::{Key, KeyEvent, Tx};
use sparrow_tv_guide::{
    guide_screen::{ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
};
impl Guide {
    pub(super) fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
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
        if self.activation.is_some() && self.screen.set_focus(ScreenFocus::Board(focus)) {
            self.layout.focus_visible = false;
            self.press(ScreenKey::Activate, tx);
        }
    }

    fn press(&mut self, key: ScreenKey, tx: &mut Tx) {
        self.rollover = None;
        self.icons.navigate();
        if key == ScreenKey::Activate
            && matches!(
                self.screen.focus(),
                ScreenFocus::Toolbar(ToolbarFocus::Sources | ToolbarFocus::Update)
            )
        {
            self.open_sources();
            if self.update.enabled()
                && self.screen.focus() == ScreenFocus::Toolbar(ToolbarFocus::Update)
            {
                self.source.sheet.as_mut().unwrap().focus = super::source_flow::SourceFocus::Update;
            }
        } else if key != ScreenKey::Activate || matches!(self.screen.focus(), ScreenFocus::Board(_))
        {
            let now = chrono::DateTime::<chrono::Local>::from(tx.wall_time());
            let action = self.screen.press(key, now.to_utc(), *now.offset());
            if key == ScreenKey::Activate && matches!(action, ScreenAction::Unavailable) {
                self.tune();
            }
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
