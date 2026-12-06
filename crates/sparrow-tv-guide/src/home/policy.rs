//! The numbers Home is built from. ADR 0016 records why each has its value.

use chrono::TimeDelta;

/// How long after its start an Event with two sides stays on Home.
pub const SIDED_SHOWN_FOR: TimeDelta = TimeDelta::hours(3);
/// How long after its start an Event with a title alone stays on Home.
pub const TITLED_SHOWN_FOR: TimeDelta = TimeDelta::hours(2);
/// How far apart the Carriers of one sided Event may start (ADR 0013).
/// The read reaches back by this much more, because the catalog filters on
/// the Event's earliest start while Home shows its earliest visible one.
pub const SIDED_START_SPREAD: TimeDelta = TimeDelta::minutes(45);
/// Next up holds Events starting within this.
pub const NEXT_UP_WITHIN: TimeDelta = TimeDelta::hours(2);
/// Later holds Events starting after Next up and within this.
pub const LATER_WITHIN: TimeDelta = TimeDelta::hours(24);
/// For you looks this far ahead.
pub const EVENT_HORIZON: TimeDelta = TimeDelta::hours(72);
/// A read covers this much past the horizon and is made again this often.
pub const EVENT_REREAD_AFTER: TimeDelta = TimeDelta::hours(1);
/// A Carrier this close to its start counts as open: Activate tunes it.
pub const EARLY_OPEN: TimeDelta = TimeDelta::minutes(15);
/// The most Events one read keeps.
pub const MAX_EVENTS_READ: usize = 4_000;
/// One viewing counts at most this long.
pub const VIEWING_CAP: TimeDelta = TimeDelta::minutes(90);
/// A viewing's weight halves over this.
pub const FADE_HALF_LIFE: TimeDelta = TimeDelta::days(30);
/// A side counts once it appears in this many watched Events.
pub const SIDE_MIN_EVENTS: usize = 2;
/// A title counts once it appears in this many watched Events.
pub const TITLE_MIN_EVENTS: usize = 1;
pub const FOR_YOU_CAP: usize = 12;
pub const STARTED_CAP: usize = 24;
pub const NEXT_UP_CAP: usize = 24;
pub const LATER_CAP: usize = 24;
