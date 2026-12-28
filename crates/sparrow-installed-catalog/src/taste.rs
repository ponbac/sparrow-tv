//! What a viewer follows and watches, which orders Home. It never leaves the device.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sparrow_core::Interest;

/// Viewing counts half as much after this many days.
const HALF_LIFE_DAYS: f32 = 30.;
const MAX_HABITS: usize = 200;

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HomeTaste {
    teams: BTreeSet<String>,
    /// By the key of a sport or a league.
    interests: BTreeMap<String, Interest>,
    habits: BTreeMap<String, Habit>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
struct Habit {
    minutes: u32,
    /// The day `minutes` was last brought up to date, counted from 1970.
    day: u32,
}

impl Habit {
    fn on(self, day: u32) -> f32 {
        let age = day.saturating_sub(self.day) as f32;
        self.minutes as f32 * 0.5_f32.powf(age / HALF_LIFE_DAYS)
    }
}

impl HomeTaste {
    pub fn teams(&self) -> impl Iterator<Item = &str> {
        self.teams.iter().map(String::as_str)
    }

    pub fn interests(&self) -> impl Iterator<Item = (&str, Interest)> {
        self.interests
            .iter()
            .map(|(key, &value)| (key.as_str(), value))
    }

    /// Minutes watched by key, where older ones count for less.
    pub fn habits(&self, day: u32) -> impl Iterator<Item = (&str, f32)> {
        self.habits
            .iter()
            .map(move |(key, habit)| (key.as_str(), habit.on(day)))
    }

    pub(crate) fn follow(&mut self, team: String, follow: bool) {
        if follow {
            self.teams.insert(team);
        } else {
            self.teams.remove(&team);
        }
    }

    /// Without an interest, the viewer has no wish about it.
    pub(crate) fn set_interest(&mut self, key: String, interest: Option<Interest>) {
        match interest {
            Some(interest) => self.interests.insert(key, interest),
            None => self.interests.remove(&key),
        };
    }

    pub(crate) fn watched(&mut self, keys: Vec<String>, minutes: u32, day: u32) {
        for key in keys {
            let habit = self.habits.entry(key).or_insert(Habit { minutes: 0, day });
            *habit = Habit {
                minutes: habit.on(day).round() as u32 + minutes,
                day,
            };
        }
        while self.habits.len() > MAX_HABITS {
            let weakest = self
                .habits
                .iter()
                .min_by(|a, b| a.1.on(day).total_cmp(&b.1.on(day)))
                .map(|(key, _)| key.clone());
            weakest.and_then(|key| self.habits.remove(&key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HomeTaste, MAX_HABITS};

    #[test]
    fn old_viewing_fades_and_the_weakest_habit_makes_room() {
        let mut taste = HomeTaste::default();
        taste.watched(vec!["old".into()], 100, 1000);
        taste.watched(vec!["old".into(), "new".into()], 5, 1030);
        let habits: Vec<_> = taste.habits(1030).collect();
        assert_eq!(habits, [("new", 5.), ("old", 55.)]);

        for n in 0..MAX_HABITS {
            taste.watched(vec![format!("channel {n}")], 10, 1030);
        }
        assert_eq!(taste.habits(1030).count(), MAX_HABITS);
        assert!(taste.habits(1030).all(|(key, _)| key != "new"));
    }
}
