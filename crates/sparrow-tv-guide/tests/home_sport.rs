//! Sport on Home: what Home asks its Hub, how it paces the asking, and
//! what the answers may change.

mod support;

use std::{
    collections::HashSet,
    ops::{Deref, DerefMut},
    time::{Duration, Instant},
};

use chrono::{DateTime, Datelike, FixedOffset, TimeDelta, Utc};
use chrono_tz::Europe::Stockholm;
use sparrow_core::{
    CatalogAccess, EventText, FollowState, FollowTarget, FollowText, Follows, Sport, SportAnswer,
    SportsFailure,
};
use sparrow_tv_guide::{
    guide_screen::{ScreenKey, ToolbarFocus},
    home::{
        CarrierFocus, ChipLines, HomeAction, HomeCard, HomeFocus, HomeFollows, HomeHistory,
        HomeMetrics, HomeRead, HomeRow, HomeScreen, SportsCompletion, SportsRead, Viewed,
        ViewedSubject,
    },
    now_focus::Direction,
};

const PLAIN: &str = "XYZ Events SE";
const ORBIT: &str = "Orbit Play XYZ SE";
const UTC: FixedOffset = FixedOffset::east_opt(0).unwrap();
const METRICS: HomeMetrics = HomeMetrics {
    height: 636.,
    row_pitch: 234.,
    width: 1824.,
    card_width: 420.,
    card_pitch: 431.,
    footer: 104.,
    chips: ChipLines::ONE_LINE,
};
const FIRST_WAIT: Duration = Duration::from_secs(5);
const SHORTEST: Duration = Duration::from_secs(10);
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// Noon UTC on the 15th of the real month, as the Home tests fix it.
fn fixture_now() -> DateTime<Utc> {
    Utc::now()
        .date_naive()
        .with_day(15)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
}

fn listing(at: DateTime<Utc>, body: &str) -> String {
    let local = at.with_timezone(&Stockholm);
    format!(
        "{} {body} {}/{} XYZSE",
        local.format("%H:%M"),
        local.day(),
        local.month()
    )
}

fn m3u(channels: &[(&str, String)]) -> String {
    let mut m3u = String::from("#EXTM3U\n");
    for (index, (group, name)) in channels.iter().enumerate() {
        m3u.push_str(&format!(
            "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://fixture.invalid/{index}.ts\n"
        ));
    }
    m3u
}

/// A match `minutes` from now, or a titled Event when `away` is empty.
fn event(now: DateTime<Utc>, home: &str, away: &str, minutes: i64) -> (&'static str, String) {
    let body = if away.is_empty() {
        home.to_owned()
    } else {
        format!("{home} ‧ {away}")
    };
    (PLAIN, listing(now + TimeDelta::minutes(minutes), &body))
}

/// Runs the catalog reads Home queues and returns the Sports reads.
fn settle(home: &mut HomeScreen, core: &CatalogAccess) -> Vec<SportsRead> {
    let mut sports = Vec::new();
    loop {
        let reads = home.take_reads();
        if reads.is_empty() {
            return sports;
        }
        for read in reads {
            match read {
                HomeRead::Status => home.catalog_status(&core.status()),
                HomeRead::Events(read) => home.events_completed(read.run(core)),
                HomeRead::Watched(read) => home.watched_completed(read.run(core)),
                HomeRead::Sports(read) => sports.push(read),
            }
        }
    }
}

/// Home and the host's monotonic clock, which a test moves by hand: Home
/// never reads a clock itself.
struct Host {
    home: HomeScreen,
    now: Instant,
}

impl Deref for Host {
    type Target = HomeScreen;

    fn deref(&self) -> &HomeScreen {
        &self.home
    }
}

impl DerefMut for Host {
    fn deref_mut(&mut self) -> &mut HomeScreen {
        &mut self.home
    }
}

impl Host {
    fn new(now: DateTime<Utc>) -> Self {
        let mut home = HomeScreen::new(now);
        home.set_metrics(METRICS);
        Self {
            home,
            now: Instant::now(),
        }
    }

    /// How long until the wake Home wants, if it wants one.
    fn wait(&mut self) -> Option<Duration> {
        let now = self.now;
        (self.home.arm_sports_timer(now)).map(|at| at.saturating_duration_since(now))
    }

    /// Ends the wait Home asked for, which must be `after`, and returns the
    /// Sports read it then makes.
    fn wake(&mut self, after: Duration) -> Option<SportsRead> {
        assert_eq!(self.wait(), Some(after));
        self.now += after;
        let now = self.now;
        self.home.sports_timer_fired(now);
        let mut reads = self.home.take_reads().into_iter().map(|read| match read {
            HomeRead::Sports(read) => read,
            other => panic!("only a Sports read, not {other:?}"),
        });
        let read = reads.next();
        assert!(reads.next().is_none(), "one read at a time");
        read
    }

    fn complete(&mut self, completion: SportsCompletion) {
        let now = self.now;
        self.home.sports_completed(completion, now);
    }

    /// Answers `read`, all of it sent, by each Event's name. The answers
    /// go in the reverse order: each is filed under its text, not its
    /// place.
    fn answer(&mut self, read: SportsRead, answer: impl Fn(&str) -> SportAnswer) {
        let answers = (read.events().iter().rev())
            .map(|text| (text.clone(), answer(name(text))))
            .collect();
        let sent = read.events().len();
        self.complete(read.completed(sent, Ok(answers)));
    }

    /// Fails `read`, all of it sent.
    fn fail(&mut self, read: SportsRead, wait: Option<Duration>) {
        let sent = read.events().len();
        self.fail_after(read, sent, wait);
    }

    /// Fails `read` after a request that held only its first `sent`.
    fn fail_after(&mut self, read: SportsRead, sent: usize, wait: Option<Duration>) {
        self.complete(read.completed(sent, Err(SportsFailure { wait })));
    }
}

fn open_home(core: &CatalogAccess, now: DateTime<Utc>, hub: bool) -> Host {
    let mut home = Host::new(now);
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    if hub {
        home.start_sports();
    }
    home.catalog_status(&core.status());
    assert!(settle(&mut home, core).is_empty(), "no Sports read yet");
    home
}

/// The name a test gives an Event: its home side, or its title.
fn name(text: &EventText) -> &str {
    text.sides().map_or(text.title(), |(home, _)| home).as_str()
}

fn names(read: &SportsRead) -> Vec<&str> {
    read.events().iter().map(name).collect()
}

fn football(name: &str) -> SportAnswer {
    match name {
        "Grand Prix" => SportAnswer::Ready(Sport::Motorsport),
        _ => SportAnswer::Ready(Sport::Football),
    }
}

fn titles(home: &HomeScreen, row: HomeRow) -> Vec<String> {
    home.rows()
        .iter()
        .find(|view| view.kind == row)
        .map(|view| {
            view.cards
                .iter()
                .filter_map(HomeCard::event)
                .map(|card| {
                    card.sides()
                        .map_or_else(|| card.title().to_owned(), |(home, _)| home.to_owned())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every drawn card's row, name and Sport.
fn drawn(home: &HomeScreen) -> Vec<(HomeRow, String, Option<Sport>)> {
    home.rows()
        .iter()
        .flat_map(|view| {
            view.cards.iter().filter_map(HomeCard::event).map(|card| {
                let name = card
                    .sides()
                    .map_or_else(|| card.title().to_owned(), |(home, _)| home.to_owned());
                (view.kind, name, card.sport())
            })
        })
        .collect()
}

fn subject(now: DateTime<Utc>, home: &str, away: &str, days_ago: i64) -> Viewed {
    Viewed {
        ended_at: now - TimeDelta::days(days_ago),
        watched_seconds: 3_600,
        group: PLAIN.into(),
        name: format!("{home} {away}"),
        subject: Some(ViewedSubject {
            title: format!("{home} - {away}"),
            sides: Some((home.into(), away.into())),
            label: None,
            starts_at: now - TimeDelta::days(days_ago) - TimeDelta::hours(2),
        }),
    }
}

/// Alpha FC watched in two matches, so its matches score; and a match
/// only Watch History knows.
fn watched_alpha(now: DateTime<Utc>) -> HomeHistory {
    HomeHistory::Ready(
        vec![
            subject(now, "Alpha FC", "One FC", 1),
            subject(now, "Two FC", "Alpha FC", 2),
            subject(now, "Ghost FC", "Phantom FC", 3),
        ]
        .into(),
    )
}

/// Alpha at +90 min, Gamma at +30 min, a titled Grand Prix at +60 min.
async fn three_events(now: DateTime<Utc>) -> support::Fixture {
    support::open(
        m3u(&[
            event(now, "Alpha FC", "Beta FC", 90),
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Grand Prix", "", 60),
        ]),
        None,
    )
    .await
}

#[tokio::test]
async fn without_a_hub_or_with_one_that_never_helps_home_is_the_same() {
    let now = fixture_now();
    let fixture = three_events(now).await;
    let mut plain = open_home(fixture.core(), now, false);
    plain.set_history(watched_alpha(now));
    assert!(plain.wait().is_none(), "no Hub, no timer");
    assert!(plain.take_reads().is_empty());

    let mut helped = open_home(fixture.core(), now, true);
    helped.set_history(watched_alpha(now));
    let read = helped.wake(FIRST_WAIT).unwrap();
    helped.fail(read, None);
    let read = helped.wake(SHORTEST).unwrap();
    helped.fail(read, Some(SHORTEST));
    let read = helped.wake(SHORTEST * 2).unwrap();
    helped.answer(read, |name| match name {
        "Alpha FC" => SportAnswer::Ready(Sport::OtherSport),
        "Gamma FC" => SportAnswer::Ready(Sport::NotSport),
        _ => SportAnswer::Unknown,
    });
    for home in [&mut plain, &mut helped] {
        home.set_clock(now + TimeDelta::minutes(1), UTC);
    }
    assert_eq!(drawn(&helped), drawn(&plain));
    assert_eq!(helped.diagnostics(), plain.diagnostics());
    assert_eq!(helped.diagnostics().sports, 0);
    assert_eq!(titles(&plain, HomeRow::ForYou), ["Alpha FC"]);

    // The same after the viewer moves.
    for home in [&mut plain, &mut helped] {
        home.press(ScreenKey::Arrow(Direction::Down), None);
        home.press(ScreenKey::Arrow(Direction::Right), None);
    }
    assert_eq!(helped.diagnostics(), plain.diagnostics());
    assert_eq!(helped.scroll_offset(), plain.scroll_offset());
}

#[tokio::test]
async fn the_first_read_waits_for_the_first_events_read_and_five_seconds() {
    let now = fixture_now();
    let fixture = three_events(now).await;
    let mut home = Host::new(now);
    home.start_sports();
    assert!(home.wait().is_none(), "no Events read yet");
    home.catalog_status(&fixture.core().status());
    assert!(home.wait().is_none(), "the Events read is queued");
    assert!(settle(&mut home, fixture.core()).is_empty());
    let read = home.wake(FIRST_WAIT).expect("a read once woken");
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);
}

#[tokio::test]
async fn one_read_at_a_time_paced_by_the_hubs_waits_and_by_what_settles() {
    let now = fixture_now();
    let fixture = three_events(now).await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    // In flight: no timer and no second read, whatever Home rebuilds.
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    home.set_history(watched_alpha(now));
    assert!(home.wait().is_none());
    assert!(home.take_reads().is_empty());

    // Each wait is ten seconds at least, and the Hub's shortest.
    home.answer(read, |name| match name {
        "Gamma FC" => SportAnswer::Ready(Sport::Football),
        "Alpha FC" => SportAnswer::Pending {
            retry_after: Duration::from_secs(3),
        },
        _ => SportAnswer::Pending {
            retry_after: Duration::from_secs(30),
        },
    });
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Alpha FC"], "a later wait is not due yet");
    home.answer(read, |_| SportAnswer::Pending {
        retry_after: Duration::from_secs(25),
    });
    // That settled nothing: twice the wait before it, and the Hub asked for
    // more. Both are due; Grand Prix has waited longer.
    let read = home.wake(Duration::from_secs(25)).unwrap();
    assert_eq!(names(&read), ["Grand Prix", "Alpha FC"]);

    // A read that settles nothing waits twice as long as the one before,
    // whether the Hub answered or the request failed, to an hour.
    let mut waits = Vec::new();
    let mut read = read;
    for _ in 0..3 {
        home.answer(read, |_| SportAnswer::Pending {
            retry_after: Duration::from_secs(60),
        });
        let wait = home.wait().unwrap();
        waits.push(wait.as_secs());
        read = home.wake(wait).unwrap();
    }
    for _ in 0..5 {
        home.fail(read, None);
        let wait = home.wait().unwrap();
        waits.push(wait.as_secs());
        read = home.wake(wait).unwrap();
    }
    assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 3600, 3600]);
    // One that settles something goes back to the floor.
    home.answer(read, |name| match name {
        "Alpha FC" => SportAnswer::Unknown,
        _ => SportAnswer::Pending {
            retry_after: Duration::from_secs(1),
        },
    });
    assert_eq!(names(&home.wake(SHORTEST).unwrap()), ["Grand Prix"]);
}

#[tokio::test]
async fn a_failure_that_states_a_wait_is_believed_within_ten_seconds_and_an_hour() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    home.fail(read, Some(Duration::from_secs(30)));
    let read = home.wake(Duration::from_secs(30)).unwrap();
    // A stated wait never shortens the doubling.
    home.fail(read, Some(Duration::from_secs(1)));
    let read = home.wake(Duration::from_secs(60)).unwrap();
    // The hour a misconfigured Hub asks for, and no longer.
    home.fail(read, Some(LONGEST * 5));
    let read = home.wake(LONGEST).unwrap();
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
}

#[tokio::test]
async fn an_event_that_leaves_home_and_returns_is_asked_about_when_its_wait_ends() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (ORBIT, event(now, "Alpha FC", "Beta FC", 90).1),
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Grand Prix", "", 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);
    home.answer(read, |name| match name {
        "Alpha FC" => SportAnswer::Pending {
            retry_after: Duration::from_secs(600),
        },
        "Gamma FC" => SportAnswer::Pending {
            retry_after: Duration::from_secs(20),
        },
        _ => SportAnswer::Unknown,
    });
    // Alpha leaves Home, the other settles, and nothing more is due.
    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    let read = home.wake(Duration::from_secs(20)).unwrap();
    assert_eq!(names(&read), ["Gamma FC"]);
    home.answer(read, |_| SportAnswer::Unknown);
    assert_eq!(home.wait(), None);

    // Back on Home, Alpha is asked about when its wait ends.
    home.set_exclusions(HashSet::new());
    let read = home.wake(Duration::from_secs(600 - 20)).unwrap();
    assert_eq!(names(&read), ["Alpha FC"]);
}

/// A pending Event that leaves Home and comes back keeps when it was last
/// asked: an Event never asked about still goes first.
#[tokio::test]
async fn a_pending_event_off_home_keeps_when_it_was_last_asked() {
    const OTHER: &str = "Delta Play XYZ SE";
    let now = fixture_now();
    let (_, alpha) = event(now, "Alpha FC", "Beta FC", 30);
    let (_, gamma) = event(now, "Gamma FC", "Delta FC", 90);
    let fixture = support::open(m3u(&[(ORBIT, alpha), (OTHER, gamma)]), None).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_exclusions(HashSet::from([OTHER.to_owned()]));
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Alpha FC"]);
    home.answer(read, |_| SportAnswer::Pending {
        retry_after: SHORTEST,
    });
    // Alpha leaves Home, and Home looks at what it presents again.
    home.set_exclusions(HashSet::from([ORBIT.to_owned(), OTHER.to_owned()]));
    assert_eq!(home.wait(), None);
    // Back, beside Gamma, which was never asked about.
    home.set_exclusions(HashSet::new());
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Alpha FC"]);
}

#[tokio::test]
async fn only_the_events_home_presents_are_asked_about_drawn_first_two_hundred_at_most() {
    let now = fixture_now();
    let mut channels = vec![
        event(now, "Alpha FC", "Beta FC", 90),
        event(now, "Gamma FC", "Delta FC", 30),
    ];
    // Beyond Later's day and within For you's three, never drawn.
    for index in 0..230 {
        channels.push(event(
            now,
            &format!("Cup {index:03}"),
            "",
            25 * 60 + index * 10,
        ));
    }
    // Beyond For you's horizon.
    channels.push(event(now, "Far Cup", "", 73 * 60));
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(watched_alpha(now));
    let read = home.wake(FIRST_WAIT).unwrap();
    let asked = names(&read);
    assert_eq!(asked.len(), 200);
    assert_eq!(
        asked[..4],
        ["Alpha FC", "Gamma FC", "Cup 000", "Cup 001"],
        "For you, Next up, then the rest by start"
    );
    assert!(!asked.contains(&"Far Cup"));
    for text in read.events() {
        // The text itself: `Screened` prints none of it.
        let all = format!(
            "{} {:?} {:?} {}",
            text.title().as_str(),
            text.sides()
                .map(|(home, away)| (home.as_str(), away.as_str())),
            text.label().map(|label| label.as_str()),
            text.group().as_str(),
        );
        assert!(!all.contains("Ghost"), "Watch History is never sent: {all}");
        assert!(!all.contains("Phantom"), "{all}");
    }
    // One request's worth in all: the rest is never asked.
    home.answer(read, |_| SportAnswer::Unknown);
    assert!(home.wait().is_none());
}

#[tokio::test]
async fn a_ready_sport_labels_its_cards_and_nothing_else_does() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Alpha FC", "Beta FC", 20),
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Kappa FC", "Lambda FC", 40),
            event(now, "Mu FC", "Nu FC", 50),
            event(now, "Omicron FC", "Pi FC", 60),
            event(now, "Rho FC", "Sigma FC", 70),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    home.answer(read, |name| match name {
        "Alpha FC" => SportAnswer::Ready(Sport::IceHockey),
        "Gamma FC" => SportAnswer::Ready(Sport::OtherSport),
        "Kappa FC" => SportAnswer::Ready(Sport::NotSport),
        "Mu FC" => SportAnswer::Unknown,
        "Omicron FC" => SportAnswer::Rejected,
        _ => SportAnswer::Pending {
            retry_after: SHORTEST,
        },
    });
    let sports: Vec<Option<Sport>> = drawn(&home).into_iter().map(|(.., sport)| sport).collect();
    assert_eq!(
        sports,
        [Some(Sport::IceHockey), None, None, None, None, None]
    );
    assert_eq!(home.diagnostics().sports, 1);
}

#[tokio::test]
async fn labels_already_learned_stay_when_a_later_read_fails() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    home.answer(read, |name| match name {
        "Grand Prix" => SportAnswer::Pending {
            retry_after: SHORTEST,
        },
        _ => SportAnswer::Ready(Sport::Football),
    });
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    let before = drawn(&home);
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Grand Prix"]);
    home.fail(read, None);
    assert_eq!(drawn(&home), before);
    home.set_clock(now + TimeDelta::minutes(2), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
}

#[tokio::test]
async fn for_you_gives_a_watched_sport_only_the_places_teams_and_titles_leave() {
    let now = fixture_now();
    let fixture = three_events(now).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(watched_alpha(now));
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    let read = home.wake(FIRST_WAIT).unwrap();
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    // Football weighs what Alpha weighs; motorsport, with no team or title
    // watched, nothing. Alpha goes first, though Gamma starts first.
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    // Both stay in their time row.
    assert_eq!(
        titles(&home, HomeRow::NextUp),
        ["Gamma FC", "Grand Prix", "Alpha FC"]
    );

    // A full row of watched titles, later than anything in Next up, keeps
    // its twelve places: a guess never evicts what history chose.
    let mut channels = vec![
        event(now, "Alpha FC", "Beta FC", 90),
        event(now, "Gamma FC", "Delta FC", 30),
    ];
    let mut records = vec![
        subject(now, "Alpha FC", "One FC", 1),
        subject(now, "Two FC", "Alpha FC", 2),
    ];
    for index in 0..11 {
        let title = format!("Race {index:02}");
        channels.push(event(now, &title, "", 5 * 60 + index * 30));
        records.push(Viewed {
            subject: Some(ViewedSubject {
                title: title.clone(),
                sides: None,
                label: None,
                starts_at: now - TimeDelta::days(1),
            }),
            ..subject(now, &title, "", 1)
        });
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(HomeHistory::Ready(records.into()));
    let full = titles(&home, HomeRow::ForYou);
    assert_eq!(full.len(), 12);
    let read = home.wake(FIRST_WAIT).unwrap();
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), full);
}

/// Follows of these teams, as the store would publish them.
fn following(now: DateTime<Utc>, teams: &[&str]) -> HomeFollows {
    let mut follows = Follows::default();
    for team in teams {
        let target = FollowTarget::Team(FollowText::stored(team).unwrap());
        assert_eq!(follows.set(&target, FollowState::Active, now), Ok(true));
    }
    HomeFollows::ready(&follows)
}

#[tokio::test]
async fn for_you_orders_followed_then_scored_then_sport_after_what_can_be_watched_now() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Alpha FC", "Beta FC", 90),
            event(now, "Omega FC", "Rho FC", 60),
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Kappa FC", "Lambda FC", 45),
            event(now, "Late FC", "Rho FC", 5 * 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(HomeHistory::Ready(
        vec![
            subject(now, "Alpha FC", "One FC", 1),
            subject(now, "Two FC", "Alpha FC", 2),
            // Gamma is watched more than Alpha, so it would lead Scored.
            subject(now, "Gamma FC", "One FC", 1),
            subject(now, "Two FC", "Gamma FC", 1),
            subject(now, "Gamma FC", "Three FC", 1),
        ]
        .into(),
    ));
    home.set_follows(following(now, &["Alpha FC", "Omega FC", "Late FC"]));
    let read = home.wake(FIRST_WAIT).unwrap();
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    // Followed with a weight, followed without one though it starts
    // first, Scored, the Sport fill; then a followed Event that cannot be
    // watched soon. Alpha, followed and scored, is there once.
    assert_eq!(
        titles(&home, HomeRow::ForYou),
        ["Alpha FC", "Omega FC", "Gamma FC", "Kappa FC", "Late FC"]
    );

    // Following feeds no Sport weight: with no team watched, followed
    // football matches give Kappa no place.
    home.set_history(HomeHistory::Ready(Vec::new().into()));
    assert_eq!(
        titles(&home, HomeRow::ForYou),
        ["Omega FC", "Alpha FC", "Late FC"]
    );
}

/// Opens Home with Alpha's history and a Hub, ready to answer its first
/// read.
async fn answering(now: DateTime<Utc>) -> (support::Fixture, Host, SportsRead) {
    let fixture = three_events(now).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(watched_alpha(now));
    let read = home.wake(FIRST_WAIT).unwrap();
    (fixture, home, read)
}

/// An answer labels the drawn cards in place and moves nothing: who is in
/// For you changes at the next rebuild Home makes anyway, here the minute.
#[tokio::test]
async fn an_answer_labels_cards_in_place_and_for_you_follows_at_the_next_rebuild() {
    let now = fixture_now();
    let later = now + TimeDelta::minutes(1);

    // Untouched: the labels are drawn, and For you is as it was.
    let (_fixture, mut home, read) = answering(now).await;
    let focus = home.focus();
    let revision = home.revision();
    home.answer(read, football);
    assert_ne!(home.revision(), revision, "labels are drawn");
    assert!(
        drawn(&home)
            .iter()
            .any(|(.., sport)| *sport == Some(Sport::Football))
    );
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    assert_eq!(home.focus(), focus);
    home.set_clock(later, UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);

    // The viewer moved focus: the rebuild keeps the focused card's Event.
    let (_fixture, mut home, read) = answering(now).await;
    home.press(ScreenKey::Arrow(Direction::Down), None);
    home.press(ScreenKey::Arrow(Direction::Right), None);
    home.answer(read, football);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    home.set_clock(later, UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    let HomeFocus::Card { row, index } = home.focus() else {
        panic!("focus left the cards");
    };
    assert_eq!(row, HomeRow::NextUp);
    assert_eq!(
        titles(&home, row)[index],
        "Grand Prix",
        "focus keeps its Event"
    );

    // The Carrier sheet is open.
    let (_fixture, mut home, read) = answering(now).await;
    // Alpha starts later than a Carrier opens: Activate opens its sheet.
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::ForYou,
        index: 0
    }));
    assert_eq!(home.press(ScreenKey::Activate, None), HomeAction::None);
    let sheet = home.chooser().map(|(chooser, _)| chooser.focus().clone());
    assert!(matches!(sheet, Some(CarrierFocus::Member(_))));
    home.answer(read, football);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    assert_eq!(
        home.chooser().map(|(chooser, _)| chooser.focus().clone()),
        sheet
    );

    // The viewer scrolled away.
    let (_fixture, mut home, read) = answering(now).await;
    home.set_metrics(HomeMetrics {
        height: 300.,
        ..METRICS
    });
    assert!(home.scroll_by(200.));
    let offset = home.scroll_offset();
    home.answer(read, football);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    assert_eq!(home.scroll_offset(), offset);
}

#[tokio::test]
async fn the_focused_card_at_the_cap_keeps_its_place() {
    let now = fixture_now();
    let mut channels = vec![event(now, "Gamma FC", "Delta FC", 30)];
    let mut records = vec![];
    for index in 0..12 {
        let title = format!("Race {index:02}");
        channels.push(event(now, &title, "", 5 * 60 + index * 30));
        records.push(Viewed {
            subject: Some(ViewedSubject {
                title: title.clone(),
                sides: None,
                label: None,
                starts_at: now - TimeDelta::days(1),
            }),
            ..subject(now, &title, "", 1)
        });
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now, true);
    home.set_history(HomeHistory::Ready(records.into()));
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::ForYou,
        index: 11
    }));
    let row = titles(&home, HomeRow::ForYou);
    let read = home.wake(FIRST_WAIT).unwrap();
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), row);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::ForYou,
            index: 11
        }
    );
}

#[tokio::test]
async fn an_answer_that_changes_no_label_changes_nothing_drawn() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    let revision = home.revision();
    home.answer(read, |_| SportAnswer::Unknown);
    assert_eq!(home.revision(), revision);

    // A label on an Event that is not drawn changes nothing drawn.
    let fixture = support::open(
        m3u(&[
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Far Cup", "", 25 * 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Far Cup"]);
    let revision = home.revision();
    home.answer(read, |name| match name {
        "Far Cup" => SportAnswer::Ready(Sport::Football),
        _ => SportAnswer::Unknown,
    });
    assert_eq!(home.revision(), revision);
}

#[tokio::test]
async fn an_event_the_hub_rejected_is_never_asked_about_again() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
    // A rejection for one; the others have no answer and stay due.
    let gamma = read.events()[1].clone();
    home.complete(read.completed(3, Ok(vec![(gamma.clone(), SportAnswer::Rejected)])));
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Alpha FC", "Grand Prix"]);

    // An answer under a text the read did not ask about is not filed.
    let mut answers: Vec<_> = (read.events().iter())
        .map(|text| (text.clone(), SportAnswer::Unknown))
        .collect();
    answers.push((gamma, SportAnswer::Ready(Sport::Football)));
    home.complete(read.completed(2, Ok(answers)));
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert!(drawn(&home).iter().all(|(.., sport)| sport.is_none()));
}

#[tokio::test]
async fn stopping_forgets_every_answer_and_starting_starts_over() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    assert!(home.wait().is_none(), "nothing is due");

    // The labels go in place; For you follows at the next rebuild.
    let revision = home.revision();
    home.stop_sports();
    assert_ne!(home.revision(), revision);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    assert!(drawn(&home).iter().all(|(.., sport)| sport.is_none()));
    assert!(home.wait().is_none());
    home.set_clock(now + TimeDelta::minutes(2), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);

    // On again, it starts over; an answer to an earlier read changes
    // nothing, also when Home was already on.
    home.start_sports();
    let read = home.wake(FIRST_WAIT).unwrap();
    home.start_sports();
    assert!(home.take_reads().is_empty());
    let revision = home.revision();
    home.answer(read, football);
    assert_eq!(home.revision(), revision);
    assert!(drawn(&home).iter().all(|(.., sport)| sport.is_none()));
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
    home.answer(read, football);
    home.set_clock(now + TimeDelta::minutes(3), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);

    // Starting over while on forgets the answers too, in place, and asks
    // about what Home presents after the first wait.
    let revision = home.revision();
    home.start_sports();
    assert_ne!(home.revision(), revision);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC", "Gamma FC"]);
    assert!(drawn(&home).iter().all(|(.., sport)| sport.is_none()));
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
    home.set_clock(now + TimeDelta::minutes(4), UTC);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
}

#[tokio::test]
async fn a_sports_read_prints_no_event_text() {
    let now = fixture_now();
    let (_fixture, _home, read) = answering(now).await;
    let shown = format!("{:?}", HomeRead::Sports(read));
    for text in ["Alpha", "Gamma", "Grand", "XYZ"] {
        assert!(!shown.contains(text), "{shown}");
    }
}

#[tokio::test]
async fn an_event_newly_presented_is_asked_about_after_a_wait_never_by_the_rebuild() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Far Cup", "", 73 * 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Gamma FC"]);
    home.answer(read, |_| SportAnswer::Unknown);
    assert!(home.wait().is_none(), "nothing is due");

    // Two hours on, For you's horizon holds the Far Cup. It waits the
    // shortest wait from when Home first presents it, however long ago the
    // last read was.
    home.now += Duration::from_secs(2 * 60 * 60);
    home.set_clock(now + TimeDelta::hours(2), UTC);
    assert!(
        settle(&mut home, fixture.core()).is_empty(),
        "the rebuild asks nothing"
    );
    assert_eq!(names(&home.wake(SHORTEST).unwrap()), ["Far Cup"]);
}

#[tokio::test]
async fn an_event_never_asked_about_goes_before_those_still_pending() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Gamma FC", "Delta FC", 3 * 60),
            event(now, "Far Cup", "", 73 * 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Gamma FC"]);
    home.answer(read, |_| SportAnswer::Pending {
        retry_after: SHORTEST,
    });
    home.set_clock(now + TimeDelta::hours(2), UTC);
    assert!(settle(&mut home, fixture.core()).is_empty());
    // Home presents Gamma first, but the Far Cup was never asked about: a
    // request that holds only the first Events still reaches it.
    assert_eq!(
        names(&home.wake(SHORTEST).unwrap()),
        ["Far Cup", "Gamma FC"]
    );
}

/// What a request held is stamped as asked when it goes, whatever comes
/// back: of the Events due, those never asked go first, then the longest
/// unasked. A request that holds only the first ones and keeps failing
/// cannot keep the rest waiting.
#[tokio::test]
async fn the_events_a_request_held_go_to_the_back_whatever_came_back() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
    // The request held only Alpha, and failed.
    home.fail_after(read, 1, None);
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);

    // All three pending, asked together, so in Home's order; then a
    // request that held only Alpha fails.
    let pending = |_: &str| SportAnswer::Pending {
        retry_after: Duration::from_secs(30),
    };
    home.answer(read, pending);
    let read = home.wake(Duration::from_secs(30)).unwrap();
    assert_eq!(names(&read), ["Alpha FC", "Gamma FC", "Grand Prix"]);
    home.fail_after(read, 1, None);
    let read = home.wake(Duration::from_secs(60)).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);
}

/// A read the Hub client turned away (a Save waiting, another request
/// running) sent nothing, so it asked nothing: what is due keeps its
/// order.
#[tokio::test]
async fn a_read_no_request_went_out_for_leaves_the_order_as_it_was() {
    let now = fixture_now();
    let (_fixture, mut home, read) = answering(now).await;
    // A request held only Alpha, which is pending.
    let alpha = read.events()[0].clone();
    let pending = SportAnswer::Pending {
        retry_after: SHORTEST,
    };
    home.complete(read.completed(1, Ok(vec![(alpha, pending)])));
    let read = home.wake(SHORTEST).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);
    home.fail_after(read, 0, None);
    let read = home.wake(SHORTEST * 2).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Grand Prix", "Alpha FC"]);
}

#[tokio::test]
async fn after_a_read_that_settles_something_the_next_waits_only_the_shortest_wait() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Alpha FC", "Beta FC", 90),
            event(now, "Far Cup", "", 73 * 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now, true);
    let read = home.wake(FIRST_WAIT).unwrap();
    assert_eq!(names(&read), ["Gamma FC", "Alpha FC"]);
    home.answer(read, |name| match name {
        "Alpha FC" => SportAnswer::Pending {
            retry_after: Duration::from_secs(900),
        },
        _ => SportAnswer::Unknown,
    });
    assert_eq!(home.wait(), Some(Duration::from_secs(900)));
    // An Event presented now is not held back by Alpha's long wait.
    home.set_clock(now + TimeDelta::hours(2), UTC);
    assert!(settle(&mut home, fixture.core()).is_empty());
    assert_eq!(names(&home.wake(SHORTEST).unwrap()), ["Far Cup"]);
}
