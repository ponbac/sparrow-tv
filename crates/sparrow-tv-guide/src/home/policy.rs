//! The numbers Home is built from, each with the reason for its value.

use std::time::Duration;

use chrono::TimeDelta;
use sparrow_core::HubBackoff;

/// How long after its start an Event with two sides stays on Home. A
/// listing states a start and no end; three hours covers a match with extra
/// time and the build-up before it.
pub const SIDED_SHOWN_FOR: TimeDelta = TimeDelta::hours(3);
/// How long after its start an Event with a title alone stays on Home. A
/// titled listing, such as a race or a show, is usually shorter than a
/// match, so it leaves sooner.
pub const TITLED_SHOWN_FOR: TimeDelta = TimeDelta::hours(2);
/// How far apart the Carriers of one sided Event may start, as the catalog
/// matches them. The read reaches back by this much more, because the
/// catalog filters on the Event's earliest start while Home shows its
/// earliest visible one.
pub const SIDED_START_SPREAD: TimeDelta = TimeDelta::minutes(45);
/// Next up holds Events starting within this: what can be planned for the
/// next sitting.
pub const NEXT_UP_WITHIN: TimeDelta = TimeDelta::hours(2);
/// Later holds Events starting after Next up and within this: the rest of
/// today and tonight.
pub const LATER_WITHIN: TimeDelta = TimeDelta::hours(24);
/// For you looks this far ahead, so a weekend's fixtures show from Friday.
pub const EVENT_HORIZON: TimeDelta = TimeDelta::hours(72);
/// A read covers this much past the horizon and is made again this often.
/// Rows move with the clock between reads, so an hourly read only has to
/// bring in Events that crossed the horizon.
pub const EVENT_REREAD_AFTER: TimeDelta = TimeDelta::hours(1);
/// A Carrier this close to its start counts as open: Activate tunes it.
/// Services open Event Channels a little before the listed start; fifteen
/// minutes is a guess that no provider has been measured against.
pub const EARLY_OPEN: TimeDelta = TimeDelta::minutes(15);
/// The most Events one read keeps, which bounds the read's memory and time
/// on a Shield with a large catalog.
pub const MAX_EVENTS_READ: usize = 4_000;
/// One viewing counts at most this long, about one match, so a Channel left
/// playing all night does not outweigh what was chosen to be watched.
pub const VIEWING_CAP: TimeDelta = TimeDelta::minutes(90);
/// A viewing's weight halves over this, so For you follows a season as it
/// turns without forgetting a team after one quiet week.
pub const FADE_HALF_LIFE: TimeDelta = TimeDelta::days(30);
/// A side counts once it appears in this many watched Events. One match
/// names the opponent as well as the team followed; a side seen in two
/// different matches is one the owner comes back to. Watched Events are
/// distinct recorded side-and-start pairs, so the same match watched again
/// after a refresh moved its start counts twice.
pub const SIDE_MIN_EVENTS: usize = 2;
/// A title counts once it appears in this many watched Events. A titled
/// Event, such as a race series, names nothing else, so one viewing is
/// already a choice.
pub const TITLE_MIN_EVENTS: usize = 1;
/// Row caps keep every card within a few presses along its row; For you
/// is shorter because it is the first row and the others sit below it.
pub const FOR_YOU_CAP: usize = 12;
/// Watched before holds as many Channels as For you holds Events.
pub const WATCHED_CAP: usize = 12;
pub const STARTED_CAP: usize = 24;
pub const NEXT_UP_CAP: usize = 24;
pub const LATER_CAP: usize = 24;
/// Home asks about this many Events at most: the cards it draws, then the
/// Events For you could take, one request's worth.
pub const SPORT_CANDIDATES: usize = 200;
/// The first Sports read waits this long after the first Events read, so
/// it never competes with the first frames, the first tune or a refresh.
pub const SPORT_FIRST_WAIT: Duration = Duration::from_secs(5);
/// Every Sports read waits this long after the last answer at least, so a
/// Hub answering at once is never asked in a loop.
pub const SPORT_SHORTEST_WAIT: Duration = Duration::from_secs(10);
/// No wait between Sports reads is longer: the Hub asks for an hour when
/// its model is unavailable.
pub const SPORT_LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);
/// How Sports reads back off between [`SPORT_SHORTEST_WAIT`] and
/// [`SPORT_LONGEST_WAIT`].
pub const SPORT_BACKOFF: HubBackoff = HubBackoff {
    shortest: SPORT_SHORTEST_WAIT,
    longest: SPORT_LONGEST_WAIT,
};
/// The most answers kept. Past it only those Home presents and every
/// rejection are kept, so hourly reads of new Events cannot grow the book
/// without bound; rejections alone can pass it, and if they do, Home stops
/// asking until the Hub changes.
pub const SPORT_BOOK_CAP: usize = 1_000;
