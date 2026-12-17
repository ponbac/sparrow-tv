use super::{Guide, source_flow::EditEnd};
use rune::{Key, KeyEvent, Tx};
use sparrow_guide_session::Shown;
use sparrow_tv_guide::{
    guide_screen::{ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
};
/// Whether a modifier makes the key a shortcut, or nothing. Shift does not.
pub(super) fn chorded(event: &KeyEvent) -> bool {
    event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo
}

impl Guide {
    pub(crate) fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.activation.is_none() {
            return self.inactive_key(&event.key, tx);
        }
        if self.source.editor.is_some() {
            if event.key == Key::Escape && !tx.key_repeat() {
                self.finish_edit(EditEnd::Dropped, tx);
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
        if self.screen.group_chooser().is_none() && !self.choosing_carrier() {
            if self.search_key(event, tx) {
                return true;
            }
            if self.search.flow.state().view() != sparrow_tv_guide::search::SearchView::Closed {
                return false;
            }
            if self.player_key(event, tx) {
                return true;
            }
            if self.fullscreen() || self.playback.menu.is_some() {
                return false;
            }
        }
        // Watch covers the screen. It takes the keys that act there, so that they
        // reach neither the hidden screen nor Rune's own focus.
        if self.watching() && event.key != Key::Escape {
            return matches!(
                event.key,
                Key::Enter | Key::Down | Key::Up | Key::Left | Key::Right
            );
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
                if self.choosing_carrier() {
                    self.close_carriers(tx.clock());
                    return true;
                }
                if self.watching() {
                    self.leave_watch();
                    self.sync(tx.clock());
                    return true;
                }
                if self.hour_focus.take().is_some() {
                    return true;
                }
                return self.screen_back(tx.clock());
            }
            _ if chorded(event) => return false,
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
        if self.shown == Shown::Home {
            return self.home_press(key, tx);
        }
        if self.hour_key(key, tx) {
            return;
        }
        self.rollover = None;
        self.icons.navigate();
        let previous = (self.screen.mode(), self.screen.selected_lane());
        let now = chrono::DateTime::<chrono::Local>::from(tx.wall_time());
        let action = self.screen.press(key, now.to_utc(), *now.offset());
        self.band.slide.change(previous, &self.screen, tx);
        if key == ScreenKey::Activate && action == ScreenAction::Unavailable {
            match self.screen.focus() {
                ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => self.tune(),
                ScreenFocus::Toolbar(ToolbarFocus::Switch) => {
                    return self.show(Shown::Home, tx.clock());
                }
                ScreenFocus::Toolbar(ToolbarFocus::Search) => self.open_search(tx),
                ScreenFocus::Toolbar(ToolbarFocus::Update) => self.open_sources_on_update(),
                ScreenFocus::Toolbar(ToolbarFocus::Sources) => self.open_sources(),
                _ => {}
            }
        }
        self.group_action(action, tx);
        if self.screen.group_chooser().is_none()
            && let ScreenFocus::GroupLane(lane) = self.screen.focus()
            && let Some(i) = crate::guide_view::lane::index(lane)
        {
            let prefix = if self.screen.timeline().is_some() {
                "timeline-group"
            } else {
                "lane"
            };
            tx.scroll_into_view(format!("{prefix}-{i}"));
        }
        self.sync(tx.clock());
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
        true
    }
}
