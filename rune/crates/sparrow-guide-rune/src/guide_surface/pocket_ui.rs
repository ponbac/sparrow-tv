use super::Guide;
use chrono::{DateTime, Local, Utc};
use rune::Tx;
use sparrow_tv_guide::{
    guide_screen::{LaneFocus, ScreenFocus, ScreenKey},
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
