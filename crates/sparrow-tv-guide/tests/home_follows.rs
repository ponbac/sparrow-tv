//! Follows on Home: which cards they mark, where For you and the time rows
//! place them, the Event sheet's Follow rows, and when Home takes a new
//! publication.

mod support;

use std::collections::HashSet;

use chrono::{DateTime, Datelike, FixedOffset, TimeDelta, Utc};
use chrono_tz::Europe::Stockholm;
use sparrow_core::{CatalogAccess, EventKey, FollowState, FollowTarget, FollowText, Follows};
use sparrow_tv_guide::{
    guide_screen::{ScreenKey, ToolbarFocus},
    home::{
        CarrierFocus, CarrierPosition, ChipLines, FollowLabel, FollowNote, FollowPress,
        FollowRowState, HomeAction, HomeCard, HomeFocus, HomeFollows, HomeHistory, HomeMetrics,
        HomeRead, HomeRow, HomeScreen, SheetFollows, Viewed, ViewedSubject,
    },
    now_focus::Direction,
};

const PLAIN: &str = "XYZ Events SE";
const ORBIT: &str = "Orbit Play XYZ SE";
const TIDE: &str = "Tidecast XYZ SE";
const LINEAR: &str = "XYZ SE";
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

/// Runs every queued read against the catalog. Returns how many Events
/// reads ran.
fn settle(home: &mut HomeScreen, core: &CatalogAccess) -> usize {
    let mut events = 0;
    loop {
        let reads = home.take_reads();
        if reads.is_empty() {
            return events;
        }
        for read in reads {
            match read {
                HomeRead::Status => home.catalog_status(&core.status()),
                HomeRead::Events(read) => {
                    events += 1;
                    home.events_completed(read.run(core));
                }
                HomeRead::Watched(read) => home.watched_completed(read.run(core)),
                HomeRead::Sports(_) => unreachable!("Home has no Hub here"),
            }
        }
    }
}

fn open_home(core: &CatalogAccess, now: DateTime<Utc>) -> HomeScreen {
    let mut home = HomeScreen::new(now);
    home.set_metrics(METRICS);
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    home.catalog_status(&core.status());
    settle(&mut home, core);
    home
}

fn team(text: &str) -> FollowTarget {
    FollowTarget::Team(FollowText::stored(text).unwrap())
}

fn phrase(text: &str) -> FollowTarget {
    FollowTarget::Phrase(FollowText::stored(text).unwrap())
}

/// Follows of these targets, as the store would publish them.
fn following(targets: &[FollowTarget]) -> HomeFollows {
    let mut follows = Follows::default();
    for target in targets {
        assert_eq!(
            follows.set(target, FollowState::Active, fixture_now()),
            Ok(true)
        );
    }
    HomeFollows::ready(&follows)
}

/// A card's name: its home side, or its title.
fn name(card: &sparrow_tv_guide::home::EventCard) -> String {
    card.sides()
        .map_or_else(|| card.title().to_owned(), |(home, _)| home.to_owned())
}

fn titles(home: &HomeScreen, row: HomeRow) -> Vec<String> {
    home.rows()
        .iter()
        .find(|view| view.kind == row)
        .map(|view| {
            view.cards
                .iter()
                .filter_map(HomeCard::event)
                .map(name)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the cards named `wanted` are drawn with the mark: every one of
/// them alike, in every row.
fn marked(home: &HomeScreen, wanted: &str) -> bool {
    let marks: HashSet<bool> = (home.rows().iter().flat_map(|row| &row.cards))
        .filter_map(HomeCard::event)
        .filter(|card| name(card) == wanted)
        .map(|card| card.followed())
        .collect();
    assert_eq!(marks.len(), 1, "{wanted} is drawn, alike everywhere");
    marks.contains(&true)
}

fn press(home: &mut HomeScreen, key: ScreenKey) -> HomeAction {
    home.press(key, None)
}

fn arrow(home: &mut HomeScreen, direction: Direction) {
    assert_eq!(press(home, ScreenKey::Arrow(direction)), HomeAction::None);
}

fn sheet_focus(home: &HomeScreen) -> CarrierFocus {
    home.chooser().unwrap().0.focus().clone()
}

/// The Event whose sheet is open.
fn sheet_event(home: &HomeScreen) -> EventKey {
    home.chooser().unwrap().0.event().clone()
}

fn sheet(home: &HomeScreen) -> SheetFollows {
    home.sheet_follows().unwrap()
}

/// Each row's label and kind of state, in order.
fn rows(home: &HomeScreen) -> Vec<(FollowLabel, &'static str)> {
    sheet(home)
        .rows()
        .iter()
        .map(|row| {
            let state = match row.state {
                FollowRowState::Loading => "loading",
                FollowRowState::CannotFollow => "cannot",
                FollowRowState::Follow(_) => "follow",
                FollowRowState::Following(_) => "following",
            };
            (row.label.clone(), state)
        })
        .collect()
}

fn side(text: &str) -> FollowLabel {
    FollowLabel::Side(text.to_owned())
}

fn watched(now: DateTime<Utc>, home: &str, away: &str, days_ago: i64) -> Viewed {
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

#[tokio::test]
async fn a_phrase_matches_a_whole_word_run_of_a_title_and_nothing_else() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Grand Cup Final Night", "", 30),
            event(now, "Cup Final", "", 31),
            event(now, "Cup Finals", "", 32),
            event(now, "Supercup Final", "", 33),
            // A side named like the phrase, and a title holding it.
            event(now, "Cup Final", "Beta FC", 34),
            (
                ORBIT,
                listing(now + TimeDelta::minutes(35), "Gala Night Orbit Play"),
            ),
            (
                "Cup Final",
                listing(now + TimeDelta::minutes(36), "Quiz Night"),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let gala = (home.rows().iter().flat_map(|row| &row.cards))
        .filter_map(HomeCard::event)
        .find(|card| card.title() == "Gala Night")
        .expect("the Service Label is not in the title");
    assert_eq!(gala.entries()[0].label(), Some("Orbit Play"));
    home.set_follows(following(&[
        phrase("cup final"),
        phrase("Orbit Play"),
        phrase("XYZ Events SE"),
    ]));
    for (title, followed) in [
        ("Grand Cup Final Night", true),
        ("Cup Final", true),
        ("Cup Finals", false),
        ("Supercup Final", false),
        ("Gala Night", false),
        ("Quiz Night", false),
    ] {
        let card = (home.rows().iter().flat_map(|row| &row.cards))
            .filter_map(HomeCard::event)
            .find(|card| card.title() == title && card.sides().is_none())
            .unwrap();
        assert_eq!(card.followed(), followed, "{title}");
    }
    let sided = (home.rows().iter().flat_map(|row| &row.cards))
        .filter_map(HomeCard::event)
        .find(|card| card.sides().is_some())
        .unwrap();
    assert!(!sided.followed(), "a phrase never matches a side");
}

#[tokio::test]
async fn following_nothing_builds_home_as_before() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Alpha FC", "Beta FC", -20),
            event(now, "Gamma FC", "Delta FC", 30),
            event(now, "Grand Prix", "", 60 * 5),
        ]),
        None,
    )
    .await;
    let history = || {
        HomeHistory::Ready(
            vec![
                watched(now, "Alpha FC", "One FC", 1),
                watched(now, "Two FC", "Alpha FC", 2),
            ]
            .into(),
        )
    };
    let mut before = open_home(fixture.core(), now);
    before.set_history(history());
    for follows in [
        HomeFollows::Loading,
        HomeFollows::Off,
        following(&[]),
        // Followed, but on no card.
        following(&[team("Omega FC")]),
    ] {
        let mut home = open_home(fixture.core(), now);
        home.set_history(history());
        home.set_follows(follows.clone());
        assert_eq!(home.diagnostics(), before.diagnostics(), "{follows:?}");
        for row in HomeRow::ALL {
            assert_eq!(titles(&home, row), titles(&before, row), "{follows:?}");
        }
    }
}

#[tokio::test]
async fn twelve_later_followed_events_take_every_place_from_a_scored_one_on_now() {
    let now = fixture_now();
    let mut channels = vec![event(now, "Alpha FC", "Beta FC", -20)];
    let mut followed = Vec::new();
    for index in 0..12 {
        let side = format!("Team{index:02} FC");
        channels.push(event(now, &side, "Rival FC", 5 * 60 + index * 10));
        followed.push(team(&side));
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_history(HomeHistory::Ready(
        vec![
            watched(now, "Alpha FC", "One FC", 1),
            watched(now, "Two FC", "Alpha FC", 2),
        ]
        .into(),
    ));
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
    home.set_follows(following(&followed));
    // Followed Events are admitted first and fill the twelve places, so
    // the scored Event that can be watched now is left out.
    let expected: Vec<String> = (0..12).map(|index| format!("Team{index:02} FC")).collect();
    assert_eq!(titles(&home, HomeRow::ForYou), expected);
}

#[tokio::test]
async fn a_full_time_row_keeps_followed_events_then_the_earliest_of_them() {
    let now = fixture_now();
    let channels: Vec<_> = (0..26)
        .map(|index| {
            event(
                now,
                &format!("Team{index} FC"),
                "Rival FC",
                150 + 30 * index,
            )
        })
        .collect();
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    // The two furthest would be left out.
    home.set_follows(following(&[team("Team24 FC"), team("Team25 FC")]));
    let expected: Vec<String> = (0..22)
        .chain([24, 25])
        .map(|index| format!("Team{index} FC"))
        .collect();
    assert_eq!(titles(&home, HomeRow::Later), expected);

    // Every one followed: the earliest are kept.
    let every: Vec<_> = (0..26)
        .map(|index| team(&format!("Team{index} FC")))
        .collect();
    home.set_follows(following(&every));
    let expected: Vec<String> = (0..24).map(|index| format!("Team{index} FC")).collect();
    assert_eq!(titles(&home, HomeRow::Later), expected);
}

/// Alpha starts after Gamma, so it leads Started recently and holds focus.
async fn two_matches(now: DateTime<Utc>) -> support::Fixture {
    support::open(
        m3u(&[
            (
                ORBIT,
                listing(
                    now - TimeDelta::minutes(10),
                    "Alpha FC ‧ Beta FC Orbit Play",
                ),
            ),
            (
                TIDE,
                listing(now - TimeDelta::minutes(30), "Gamma FC ‧ Delta FC Tidecast"),
            ),
        ]),
        None,
    )
    .await
}

#[tokio::test]
async fn the_sheet_offers_each_side_home_then_away_and_reads_the_newest_follows() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    // Still loading: dimmed, and nothing takes focus.
    assert!(home.open_follow_sheet());
    assert_eq!(
        rows(&home),
        [(side("Alpha FC"), "loading"), (side("Beta FC"), "loading")]
    );
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
    arrow(&mut home, Direction::Down);
    assert!(matches!(sheet_focus(&home), CarrierFocus::Member(_)));
    assert!(home.close_chooser());

    home.set_follows(following(&[team("BETA fc")]));
    assert!(home.open_follow_sheet());
    assert_eq!(
        rows(&home),
        [(side("Alpha FC"), "follow"), (side("Beta FC"), "following")]
    );
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(0));
    assert_eq!(sheet(&home).note(), None);

    // Close, the rows top to bottom, then the entries; Left and Right do
    // nothing on a row, and Up from the first entry reaches the last row.
    arrow(&mut home, Direction::Up);
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
    arrow(&mut home, Direction::Down);
    arrow(&mut home, Direction::Down);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(1));
    arrow(&mut home, Direction::Left);
    arrow(&mut home, Direction::Right);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(1));
    arrow(&mut home, Direction::Down);
    assert_eq!(
        home.diagnostics().carriers,
        Some(CarrierPosition::Member(0, 0))
    );
    arrow(&mut home, Direction::Up);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(1));

    // Activate captures the target and the state wanted, and keeps the
    // sheet open. The row waits for the store: it is never optimistic.
    assert_eq!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Follow {
            press: FollowPress {
                target: team("Beta FC"),
                want: FollowState::Removed,
            },
            event: sheet_event(&home),
        }
    );
    arrow(&mut home, Direction::Up);
    assert_eq!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Follow {
            press: FollowPress {
                target: team("Alpha FC"),
                want: FollowState::Active,
            },
            event: sheet_event(&home),
        }
    );
    assert!(home.chooser().is_some());
    assert_eq!(rows(&home)[0], (side("Alpha FC"), "follow"));

    // Follows that cannot be read: no rows, and the entries as today.
    home.set_follows(HomeFollows::Off);
    assert_eq!(sheet(&home), SheetFollows::Off);
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
    arrow(&mut home, Direction::Down);
    assert!(matches!(sheet_focus(&home), CarrierFocus::Member(_)));
    arrow(&mut home, Direction::Up);
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
}

#[tokio::test]
async fn two_sides_with_one_key_give_one_row_and_a_side_the_screen_refuses_cannot_be_followed() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Alpha FC", "ALPHA  fc", -10),
            event(now, "Gamma FC", "www.gamma.invalid", -30),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    assert!(home.open_follow_sheet());
    assert_eq!(rows(&home), [(side("Alpha FC"), "follow")]);
    assert!(home.close_chooser());

    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 1,
    }));
    assert!(home.open_follow_sheet());
    assert_eq!(
        rows(&home),
        [
            (side("Gamma FC"), "follow"),
            (side("www.gamma.invalid"), "cannot"),
        ]
    );
    // The dimmed row takes no focus: Down passes it to the entries.
    arrow(&mut home, Direction::Down);
    assert!(matches!(sheet_focus(&home), CarrierFocus::Member(_)));
    assert!(!home.set_chooser_focus(CarrierFocus::Follow(1)));
}

#[tokio::test]
async fn a_title_row_notes_another_phrase_that_matches_without_naming_it() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Grand Cup Final Night", "", -10),
            event(now, "Show www.show.invalid", "", -20),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[phrase("Cup Final")]));
    assert!(home.open_follow_sheet());
    assert_eq!(rows(&home), [(FollowLabel::Title, "follow")]);
    assert_eq!(sheet(&home).note(), Some(FollowNote::MatchesAnother));

    home.set_follows(following(&[
        phrase("Cup Final"),
        phrase("grand cup final night"),
    ]));
    assert_eq!(rows(&home), [(FollowLabel::Title, "following")]);
    assert_eq!(sheet(&home).note(), Some(FollowNote::AlsoMatchesAnother));

    home.set_follows(following(&[phrase("grand cup final night")]));
    assert_eq!(sheet(&home).note(), None);
    assert!(home.close_chooser());

    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 1,
    }));
    assert!(home.open_follow_sheet());
    assert_eq!(rows(&home), [(FollowLabel::Title, "cannot")]);
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
}

/// Home with the sheet open on Alpha, and Alpha and Gamma followed since:
/// held, so no card is marked or moved yet.
async fn held(now: DateTime<Utc>) -> (support::Fixture, HomeScreen) {
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    assert!(home.open_follow_sheet());
    home.set_follows(following(&[team("Alpha FC"), team("Gamma FC")]));
    assert_eq!(rows(&home)[0], (side("Alpha FC"), "following"));
    assert!(!marked(&home, "Alpha FC"));
    assert!(titles(&home, HomeRow::ForYou).is_empty());

    // Not through the minute, nor an Events read.
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    home.set_clock(now + TimeDelta::minutes(61), UTC);
    assert_eq!(settle(&mut home, fixture.core()), 1);
    assert!(home.chooser().is_some());
    assert!(!marked(&home, "Alpha FC"));
    assert!(!marked(&home, "Gamma FC"));
    assert!(titles(&home, HomeRow::ForYou).is_empty());
    assert_eq!(home.diagnostics().followed, 0);
    (fixture, home)
}

fn applied(home: &HomeScreen) {
    assert!(home.chooser().is_none());
    assert!(marked(home, "Gamma FC"));
}

#[tokio::test]
async fn held_follows_are_applied_once_no_sheet_is_open() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[team("Delta FC")]));
    assert!(marked(&home, "Gamma FC"), "at once with no sheet open");
    assert_eq!(titles(&home, HomeRow::ForYou), ["Gamma FC"]);
    // In For you and Started recently.
    assert_eq!(home.diagnostics().followed, 2);
}

#[tokio::test]
async fn closing_the_sheet_applies_held_follows() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    let focus = home.focus();
    assert!(home.close_chooser());
    applied(&home);
    assert!(marked(&home, "Alpha FC"));
    assert_eq!(titles(&home, HomeRow::ForYou), ["Gamma FC", "Alpha FC"]);
    // The focused card keeps its identity and place.
    assert_eq!(home.focus(), focus);
}

#[tokio::test]
async fn activate_on_the_close_button_applies_held_follows() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    assert!(home.set_chooser_focus(CarrierFocus::Close));
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::None);
    applied(&home);
}

#[tokio::test]
async fn a_tune_from_an_entry_applies_held_follows() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    arrow(&mut home, Direction::Down);
    arrow(&mut home, Direction::Down);
    assert!(matches!(sheet_focus(&home), CarrierFocus::Member(_)));
    assert!(matches!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Tune(_)
    ));
    applied(&home);
}

#[tokio::test]
async fn a_generation_change_applies_held_follows() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    let second = support::open(
        m3u(&[(TIDE, listing(now, "Omega FC ‧ Rho FC Tidecast"))]),
        None,
    )
    .await;
    home.catalog_status(&second.core().status());
    // The old rows stay until the new generation's read.
    applied(&home);
}

#[tokio::test]
async fn the_rebuild_that_closes_a_sheet_whose_card_left_applies_held_follows() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    applied(&home);
}

/// Follows staged as they arrive from a Hub move no card at once; the
/// next rebuild Home makes anyway takes them.
#[tokio::test]
async fn staged_follows_wait_for_the_next_rebuild() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    let revision = home.revision();
    assert!(!home.stage_follows(following(&[team("Gamma FC")])));
    assert_eq!(home.revision(), revision, "nothing redrawn");
    assert!(!marked(&home, "Gamma FC"));
    assert!(titles(&home, HomeRow::ForYou).is_empty());

    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert!(marked(&home, "Gamma FC"), "the minute takes them");
    assert_eq!(titles(&home, HomeRow::ForYou), ["Gamma FC"]);
}

/// An Event sheet opened over staged Follows reads them, so its star is
/// true; it holds them while open, and its close takes them, once.
#[tokio::test]
async fn a_sheet_opened_over_staged_follows_reads_them_and_takes_them_once() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    home.stage_follows(following(&[team("Alpha FC"), team("Gamma FC")]));
    assert!(home.open_follow_sheet());
    assert_eq!(rows(&home)[0], (side("Alpha FC"), "following"));
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert!(!marked(&home, "Alpha FC"), "never under the sheet");
    assert!(!marked(&home, "Gamma FC"));

    assert!(home.close_chooser());
    applied(&home);
    assert!(marked(&home, "Alpha FC"));
    // Taken once: Follows set since are not undone by a later rebuild.
    home.set_follows(following(&[]));
    home.set_clock(now + TimeDelta::minutes(2), UTC);
    assert!(!marked(&home, "Gamma FC"));
}

/// The sheet opens on the staged set's rows: focus goes where those rows
/// take it, not where the rows of the set Home still ranks from would.
#[tokio::test]
async fn a_sheet_opens_focused_on_the_staged_sets_rows() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(HomeFollows::Loading);
    home.stage_follows(following(&[]));
    assert!(home.open_follow_sheet());
    assert!(
        matches!(sheet_focus(&home), CarrierFocus::Follow(_)),
        "on a Follow row, which rows still loading would not take"
    );
}

/// Staging under an open sheet holds the Follows as any publication then
/// is; Follows set at once replace staged ones.
#[tokio::test]
async fn staging_under_a_sheet_holds_and_setting_drops_what_was_staged() {
    let now = fixture_now();
    let (_fixture, mut home) = held(now).await;
    home.stage_follows(following(&[team("Gamma FC")]));
    assert_eq!(rows(&home)[0], (side("Alpha FC"), "follow"), "held at once");
    assert!(home.close_chooser());
    applied(&home);
    assert!(!marked(&home, "Alpha FC"), "the newest held set");

    home.stage_follows(following(&[team("Delta FC")]));
    assert!(home.set_follows(following(&[team("Alpha FC")])));
    assert!(marked(&home, "Alpha FC") && !marked(&home, "Gamma FC"));
    home.set_clock(now + TimeDelta::minutes(62), UTC);
    assert!(marked(&home, "Alpha FC"), "the staged set was dropped");
    assert!(!marked(&home, "Gamma FC"), "Delta FC's card");
}

#[tokio::test]
async fn unfollowing_the_only_reason_a_card_is_on_home_keeps_its_sheet_until_it_closes() {
    let now = fixture_now();
    // Past every time row, so only For you holds it.
    let fixture = support::open(m3u(&[event(now, "Far FC", "Rho FC", 30 * 60)]), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[team("Far FC")]));
    assert_eq!(titles(&home, HomeRow::ForYou), ["Far FC"]);
    assert!(home.open_follow_sheet());
    assert_eq!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Follow {
            press: FollowPress {
                target: team("Far FC"),
                want: FollowState::Removed,
            },
            event: sheet_event(&home),
        }
    );
    home.set_follows(following(&[]));
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert!(home.chooser().is_some(), "the sheet stays");
    assert_eq!(rows(&home)[0], (side("Far FC"), "follow"));
    assert_eq!(titles(&home, HomeRow::ForYou), ["Far FC"]);

    assert!(home.close_chooser());
    assert!(home.rows().is_empty());
}

#[tokio::test]
async fn focus_on_a_follow_row_keeps_its_slot_and_goes_to_close_when_the_row_goes() {
    let now = fixture_now();
    let fixture = two_matches(now).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    assert!(home.open_follow_sheet());
    arrow(&mut home, Direction::Down);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(1));

    home.set_follows(following(&[team("Beta FC")]));
    home.set_clock(now + TimeDelta::minutes(1), UTC);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(1));
    assert_eq!(rows(&home)[1], (side("Beta FC"), "following"));
    assert_eq!(
        home.diagnostics().carriers,
        Some(CarrierPosition::Follow(1))
    );

    home.set_follows(HomeFollows::Off);
    assert_eq!(sheet_focus(&home), CarrierFocus::Close);
    assert_eq!(home.diagnostics().carriers, Some(CarrierPosition::Close));
}

#[tokio::test]
async fn the_follow_sheet_opens_only_on_a_current_event_card_with_no_sheet_open() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (LINEAR, "Orbit One".to_owned()),
            (
                ORBIT,
                listing(
                    now - TimeDelta::minutes(10),
                    "Alpha FC ‧ Beta FC Orbit Play",
                ),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[]));
    home.set_history(HomeHistory::Ready(
        vec![Viewed {
            ended_at: now - TimeDelta::days(1),
            watched_seconds: 1_800,
            group: LINEAR.into(),
            name: "Orbit One".into(),
            subject: None,
        }]
        .into(),
    ));
    settle(&mut home, fixture.core());
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::Watched,
        index: 0,
    }));
    assert!(!home.open_follow_sheet(), "a Channel card");

    // A secondary press finds the same places, checked before it moves
    // focus: only an Event card's own face opens its sheet.
    let started = HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0,
    };
    let pressed = [
        (home.focus(), "a Channel card"),
        (HomeFocus::Toolbar(ToolbarFocus::Search), "the toolbar"),
        (HomeFocus::OpenGuide, "Open the guide"),
        (
            HomeFocus::More {
                row: HomeRow::StartedRecently,
                index: 0,
            },
            "the +N chip",
        ),
    ];
    // From the toolbar, so a press that moved focus before turning down
    // would show it.
    let before = HomeFocus::Toolbar(ToolbarFocus::Search);
    assert!(home.set_focus(before));
    for (focus, place) in pressed {
        assert!(!home.open_follow_sheet_at(focus), "{place}");
        assert_eq!(home.focus(), before, "{place}: focus stays");
    }
    assert!(home.open_follow_sheet_at(started));
    assert_eq!(home.focus(), started);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(0));
    let opened = sheet_focus(&home);
    assert!(!home.open_follow_sheet_at(started), "a sheet already open");
    assert_eq!(sheet_focus(&home), opened);
    assert!(home.close_chooser());

    assert!(home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Search)));
    assert!(!home.open_follow_sheet(), "the toolbar");

    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0,
    }));
    assert!(home.open_follow_sheet());
    let opened = sheet_focus(&home);
    arrow(&mut home, Direction::Down);
    assert!(!home.open_follow_sheet(), "a sheet already open");
    assert_ne!(sheet_focus(&home), opened, "the open sheet keeps its focus");
    assert!(home.close_chooser());

    // A card kept from an older generation until the new one's read.
    let second = support::open(
        m3u(&[(TIDE, listing(now, "Omega FC ‧ Rho FC Tidecast"))]),
        None,
    )
    .await;
    home.catalog_status(&second.core().status());
    assert_eq!(titles(&home, HomeRow::StartedRecently), ["Alpha FC"]);
    assert!(!home.open_follow_sheet(), "a stale card");
    assert!(home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Search)));
    assert!(
        !home.open_follow_sheet_at(started),
        "a press on a stale card"
    );
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Search));
}

#[tokio::test]
async fn debug_output_and_diagnostics_hold_no_follow_text() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Marker FC", "Beta FC", -10),
            event(now, "Marker Gala", "", -20),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let follows = following(&[team("Marker FC"), phrase("Marker")]);
    home.set_follows(follows.clone());
    assert!(home.open_follow_sheet());
    let sheet = sheet(&home);
    let action = press(&mut home, ScreenKey::Activate);
    assert!(matches!(action, HomeAction::Follow { .. }));
    let diagnostics = home.diagnostics();
    assert_eq!(diagnostics.carriers, Some(CarrierPosition::Follow(0)));
    assert!(diagnostics.followed >= 2);
    let shown = format!(
        "{follows:?} {sheet:?} {:?} {action:?} {diagnostics:?} {:?}",
        sheet.rows(),
        home.chooser().unwrap().0,
    )
    .to_lowercase();
    for marker in ["marker", "beta", "gala"] {
        assert!(!shown.contains(marker), "{marker} in {shown}");
    }
}

/// A publication that matches what Home already matches moves nothing:
/// Loading, Off and an empty list all follow nothing, so none takes a
/// staged history at a moment the viewer did not choose.
#[tokio::test]
async fn follows_that_match_nothing_new_rebuild_nothing() {
    let now = fixture_now();
    let fixture = support::open(m3u(&[event(now, "Alpha FC", "Beta FC", 30)]), None).await;
    let mut home = open_home(fixture.core(), now);
    assert!(titles(&home, HomeRow::ForYou).is_empty());
    home.stage_history(HomeHistory::Ready(
        vec![
            watched(now, "Alpha FC", "One FC", 1),
            watched(now, "Two FC", "Alpha FC", 2),
        ]
        .into(),
    ));
    let revision = home.revision();
    for follows in [following(&[]), HomeFollows::Off, following(&[])] {
        home.set_follows(follows);
        assert_eq!(home.revision(), revision, "nothing rebuilt");
        assert!(titles(&home, HomeRow::ForYou).is_empty());
    }
    // The sheet still reads the newest publication.
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0,
    }));
    assert!(home.open_follow_sheet());
    assert_eq!(
        rows(&home),
        [(side("Alpha FC"), "follow"), (side("Beta FC"), "follow")]
    );
    assert!(home.close_chooser());
    assert_eq!(home.revision(), revision, "closing rebuilds nothing");

    // A Follow that matches rebuilds at once, and takes the staged history.
    home.set_follows(following(&[team("Alpha FC")]));
    assert_ne!(home.revision(), revision);
    assert_eq!(titles(&home, HomeRow::ForYou), ["Alpha FC"]);
}

/// The same Follows made again in another order, under an open sheet,
/// match as before: closing the sheet rebuilds nothing and leaves a staged
/// history staged.
#[tokio::test]
async fn the_same_follows_in_another_order_rebuild_nothing() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            event(now, "Alpha FC", "Beta FC", 30),
            event(now, "Cup Final", "", 60),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[phrase("Cup Final"), phrase("Cup Heat")]));
    home.stage_history(HomeHistory::Ready(
        vec![
            watched(now, "Alpha FC", "One FC", 1),
            watched(now, "Two FC", "Alpha FC", 2),
        ]
        .into(),
    ));
    let before = titles(&home, HomeRow::ForYou);
    assert!(!before.contains(&"Alpha FC".to_owned()), "{before:?}");
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0,
    }));
    assert!(home.open_follow_sheet());
    // Cup Final unfollowed and followed again: now after Cup Heat.
    home.set_follows(following(&[phrase("Cup Heat")]));
    home.set_follows(following(&[phrase("Cup Heat"), phrase("Cup Final")]));
    assert!(home.close_chooser());
    assert_eq!(
        titles(&home, HomeRow::ForYou),
        before,
        "the history stays staged"
    );
}

/// Follows published again unchanged, as a reply follows the publication
/// it answers, change nothing: with no sheet and under an open one, Home's
/// revision stays and its host is told there is nothing to redraw. A
/// publication that changes the sheet's rows does.
#[tokio::test]
async fn follows_published_again_unchanged_change_nothing() {
    let now = fixture_now();
    let fixture = support::open(m3u(&[event(now, "Alpha FC", "Beta FC", 30)]), None).await;
    let mut home = open_home(fixture.core(), now);
    assert!(home.set_follows(following(&[team("Alpha FC")])));
    let revision = home.revision();
    assert!(!home.set_follows(following(&[team("Alpha FC")])));
    assert_eq!(home.revision(), revision, "no sheet");
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0,
    }));
    assert!(home.open_follow_sheet());
    let revision = home.revision();
    assert!(home.set_follows(following(&[team("Alpha FC"), team("Beta FC")])));
    let published = home.revision();
    assert_ne!(published, revision, "the rows changed");
    assert!(!home.set_follows(following(&[team("Beta FC"), team("Alpha FC")])));
    assert_eq!(home.revision(), published, "under the open sheet");
}

/// Two sides of one key, one of them too long to follow: the row takes
/// the spelling that can be followed, so a followed card's Follow can be
/// removed from its own sheet.
#[tokio::test]
async fn two_sides_of_one_key_take_the_spelling_that_can_be_followed() {
    let now = fixture_now();
    let long = format!("Alpha FC{}", "!".repeat(300));
    let fixture = support::open(m3u(&[event(now, &long, "Alpha FC", -10)]), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_follows(following(&[team("Alpha FC")]));
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0,
    }));
    let Some(HomeCard::Event(card)) = home.focused_card() else {
        panic!("the Event card");
    };
    assert!(card.followed());
    assert!(home.open_follow_sheet());
    assert_eq!(rows(&home), [(side("Alpha FC"), "following")]);
    assert_eq!(sheet_focus(&home), CarrierFocus::Follow(0));
}
