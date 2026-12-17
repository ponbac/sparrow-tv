mod support;

use std::collections::HashSet;

use chrono::{DateTime, Datelike, TimeDelta, Utc};
use chrono_tz::Europe::Stockholm;
use sparrow_core::{CatalogAccess, ChannelId};
use sparrow_tv_guide::{
    guide_screen::{ScreenKey, ToolbarFocus},
    home::{
        CarrierFocus, ChipLines, HomeAction, HomeFocus, HomeHistory, HomeJump, HomeMetrics,
        HomeRead, HomeRow, HomeScreen, HomeState, HomeTune, Viewed, ViewedSubject,
    },
    now_focus::Direction,
};

const ORBIT: &str = "Orbit Play XYZ SE";
const TIDE: &str = "Tidecast XYZ SE";
const PLAIN: &str = "XYZ Events SE";
const SOLO: &str = "Solo XYZ SE";
/// Television geometry: four cards to a row, about 2.7 rows.
const METRICS: HomeMetrics = HomeMetrics {
    height: 636.,
    row_pitch: 234.,
    width: 1824.,
    card_width: 420.,
    card_pitch: 431.,
    footer: 104.,
    chips: ChipLines::ONE_LINE,
};

/// The fixture clock: noon UTC on the 15th of the real month.
///
/// [`listing`] names Stockholm wall-clock time with no offset, which is
/// ambiguous in the autumn hour that repeats and missing in the spring
/// gap. Both fall on a month's last Sunday, ten days or more from the 15th
/// and further than any listing here reaches. The month follows the real
/// clock because listings name no year: the catalog reads them in the year
/// nearest the moment it acquired them.
fn fixture_now() -> DateTime<Utc> {
    let today = Utc::now().date_naive();
    today
        .with_day(FIXTURE_DAY)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
}

const FIXTURE_DAY: u32 = 15;

/// An Event Channel name for a Listing at `at`, read in a Central European
/// zone by its `XYZSE` tag.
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

fn titles(home: &HomeScreen, row: HomeRow) -> Vec<String> {
    home.rows()
        .iter()
        .find(|view| view.kind == row)
        .map(|view| {
            view.cards
                .iter()
                .map(|card| {
                    card.sides()
                        .map_or_else(|| card.title().to_owned(), |(home, _)| home.to_owned())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn kinds(home: &HomeScreen) -> Vec<HomeRow> {
    home.rows().iter().map(|view| view.kind).collect()
}

fn press(home: &mut HomeScreen, key: ScreenKey) -> HomeAction {
    home.press(key, None)
}

fn arrow(home: &mut HomeScreen, direction: Direction) {
    assert_eq!(press(home, ScreenKey::Arrow(direction)), HomeAction::None);
}

fn channel(home: &HomeScreen, row: HomeRow, entry: usize, member: usize) -> ChannelId {
    home.card(row, 0).unwrap().entries()[entry].members()[member]
        .channel()
        .id()
        .clone()
}

fn tuned(action: HomeAction) -> ChannelId {
    match action {
        HomeAction::Tune(HomeTune { channel, .. }) => channel,
        other => panic!("expected a tune, got {other:?}"),
    }
}

fn watched(
    now: DateTime<Utc>,
    home: &str,
    away: &str,
    group: &str,
    label: &str,
    days_ago: i64,
) -> Viewed {
    Viewed {
        ended_at: now - TimeDelta::days(days_ago),
        watched_seconds: 3_600,
        group: group.into(),
        subject: Some(ViewedSubject {
            title: format!("{home} {away}"),
            sides: Some((home.into(), away.into())),
            label: Some(label.into()),
            starts_at: now - TimeDelta::days(days_ago) - TimeDelta::hours(2),
        }),
    }
}

fn history(records: Vec<Viewed>) -> HomeHistory {
    HomeHistory::Ready(records.into())
}

#[tokio::test]
async fn only_rows_with_cards_are_drawn_and_each_holds_its_starts() {
    let now = fixture_now();
    let minute = TimeDelta::minutes(1);
    let hours = TimeDelta::hours;
    let sided = |name: &str, at| (PLAIN, listing(at, &format!("{name} ‧ Rival FC")));
    let titled = |name: &str, at| (PLAIN, listing(at, name));
    let fixture = support::open(
        m3u(&[
            sided("Edge FC", now),
            sided("Inside FC", now - hours(3) + minute),
            sided("Gone FC", now - hours(3)),
            titled("Inside Gala", now - hours(2) + minute),
            titled("Gone Gala", now - hours(2)),
            sided("Soon FC", now + minute),
            sided("Two FC", now + hours(2)),
            sided("After FC", now + hours(2) + minute),
            sided("Day FC", now + hours(24)),
            sided("Past FC", now + hours(24) + minute),
        ]),
        None,
    )
    .await;
    let home = open_home(fixture.core(), now);

    assert_eq!(home.state(), HomeState::Ready);
    assert_eq!(
        kinds(&home),
        [HomeRow::StartedRecently, HomeRow::NextUp, HomeRow::Later]
    );
    // Started recently shows the latest start first.
    assert_eq!(
        titles(&home, HomeRow::StartedRecently),
        ["Edge FC", "Inside Gala", "Inside FC"]
    );
    assert_eq!(titles(&home, HomeRow::NextUp), ["Soon FC", "Two FC"]);
    assert_eq!(titles(&home, HomeRow::Later), ["After FC", "Day FC"]);
    assert_eq!(home.diagnostics().rows, [0, 3, 2, 2]);
}

#[tokio::test]
async fn carriers_fold_by_service_and_quality_and_every_feed_stays_reachable() {
    let now = fixture_now();
    let minute = TimeDelta::minutes(1);
    let start = now - TimeDelta::minutes(5);
    let fixture = support::open(
        m3u(&[
            (ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play")),
            (ORBIT, listing(start, "4K: Alpha FC ‧ Beta FC Orbit Play")),
            (TIDE, listing(start, "Alpha FC ‧ Beta FC Tidecast")),
            // One minute earlier, so the row's order is not a tie.
            (PLAIN, listing(start - minute, "Gamma FC ‧ Delta FC")),
            (PLAIN, listing(start - minute, "Gamma FC ‧ Delta FC")),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::StartedRecently;
    assert_eq!(titles(&home, row), ["Alpha FC", "Gamma FC"]);

    let alpha = home.card(row, 0).unwrap();
    let entries = alpha.entries();
    assert_eq!(
        entries.len(),
        2,
        "a plain Carrier and its 4K copy are one entry"
    );
    let chips: Vec<_> = entries[0]
        .members()
        .iter()
        .map(|member| member.chip())
        .collect();
    assert_eq!(
        chips,
        ["Standard", "UHD"],
        "the Guide's and the player's labels"
    );
    assert_eq!(entries[0].label(), Some("Orbit Play"));
    assert_eq!(entries[1].label(), Some("Tidecast"));
    assert_eq!((entries[0].number(), entries[1].number()), (None, None));
    // The highest quality is the default.
    assert_eq!(alpha.default_member().unwrap().chip(), "UHD");
    assert_eq!(alpha.more(), 2);

    // Two unlabelled feeds of one quality are two numbered entries.
    let gamma = home.card(row, 1).unwrap();
    let numbers: Vec<_> = gamma.entries().iter().map(|entry| entry.number()).collect();
    assert_eq!(numbers.len(), 2);
    assert!(numbers.iter().all(Option::is_some));
    assert_ne!(numbers[0], numbers[1]);
    let second = gamma.entries()[1].members()[0].channel().id().clone();

    // Both are reachable through "+N".
    assert!(home.set_focus(HomeFocus::More { row, index: 1 }));
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::None);
    assert!(home.chooser().is_some());
    arrow(&mut home, Direction::Down);
    assert_eq!(tuned(press(&mut home, ScreenKey::Activate)), second);
    assert!(
        home.chooser().is_none(),
        "choosing a member closes the sheet"
    );
}

#[tokio::test]
async fn one_group_with_two_services_holds_two_entries() {
    let now = fixture_now();
    let group = "Orbit Play | Tidecast XYZ SE";
    let fixture = support::open(
        m3u(&[
            (group, listing(now, "Alpha FC ‧ Beta FC Orbit Play")),
            (group, listing(now, "4K: Alpha FC ‧ Beta FC Tidecast")),
        ]),
        None,
    )
    .await;
    let home = open_home(fixture.core(), now);
    let card = home.card(HomeRow::StartedRecently, 0).unwrap();
    let labels: Vec<_> = card.entries().iter().map(|entry| entry.label()).collect();
    assert_eq!(labels, [Some("Orbit Play"), Some("Tidecast")]);
}

#[tokio::test]
async fn a_started_member_is_the_default_and_hiding_it_moves_the_card() {
    let now = fixture_now();
    let early = now - TimeDelta::minutes(10);
    let late = now + TimeDelta::minutes(35);
    let fixture = support::open(
        m3u(&[
            (ORBIT, listing(early, "Alpha FC ‧ Beta FC Orbit Play")),
            (TIDE, listing(late, "Alpha FC ‧ Beta FC Tidecast")),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    // The later service is the one watched most.
    home.set_history(history(vec![watched(
        now, "Other FC", "Else FC", TIDE, "Tidecast", 1,
    )]));
    let row = HomeRow::StartedRecently;
    let card = home
        .card(row, 0)
        .expect("the card starts with its earliest Carrier");
    assert_eq!(card.starts_at(), early);
    assert_eq!(card.entries().len(), 2);
    let orbit = channel(&home, row, 0, 0);
    assert_eq!(tuned(press(&mut home, ScreenKey::Activate)), orbit);

    // Without the early Carrier the card starts later, in Next up, and has
    // no member to tune yet.
    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    assert_eq!(kinds(&home), [HomeRow::NextUp]);
    let card = home.card(HomeRow::NextUp, 0).unwrap();
    assert_eq!(card.starts_at(), late);
    assert!(card.default_member().is_none());
    // Its footer still names the member the rules would pick.
    assert_eq!(card.shown_member().channel().group(), TIDE);
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::None);
    assert!(
        home.chooser().is_some(),
        "a card that has not started opens the sheet"
    );
}

#[tokio::test]
async fn a_member_within_fifteen_minutes_tunes_and_a_later_one_opens_the_sheet() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                ORBIT,
                listing(
                    now + TimeDelta::minutes(30),
                    "Later FC ‧ Beta FC Orbit Play",
                ),
            ),
            (
                ORBIT,
                listing(now + TimeDelta::minutes(10), "Soon FC ‧ Beta FC Orbit Play"),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::NextUp;
    assert_eq!(titles(&home, row), ["Soon FC", "Later FC"]);
    let soon = channel(&home, row, 0, 0);
    assert_eq!(tuned(press(&mut home, ScreenKey::Activate)), soon);

    arrow(&mut home, Direction::Right);
    assert_eq!(home.focus(), HomeFocus::Card { row, index: 1 });
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::None);
    let (chooser, card) = home.chooser().unwrap();
    assert_eq!(
        chooser.focus(),
        &CarrierFocus::Member(card.entries()[0].members()[0].channel().id().clone()),
        "the sheet focuses the first member when none is the default"
    );
    assert!(home.close_chooser());
}

#[tokio::test]
async fn the_playing_channel_wins_on_the_card_but_not_in_the_sheet() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(20);
    let fixture = support::open(
        m3u(&[
            (ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play")),
            (ORBIT, listing(start, "4K: Alpha FC ‧ Beta FC Orbit Play")),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::StartedRecently;
    let plain = channel(&home, row, 0, 0);
    let uhd = channel(&home, row, 0, 1);

    assert_eq!(tuned(home.press(ScreenKey::Activate, Some(&plain))), plain);
    // Failed or stopping playback is passed as nothing: the default applies.
    assert_eq!(tuned(home.press(ScreenKey::Activate, None)), uhd);

    // A member chosen in the sheet is tuned as chosen while another plays.
    arrow(&mut home, Direction::Right);
    assert_eq!(home.focus(), HomeFocus::More { row, index: 0 });
    assert_eq!(
        home.press(ScreenKey::Activate, Some(&uhd)),
        HomeAction::None
    );
    arrow(&mut home, Direction::Left);
    assert_eq!(tuned(home.press(ScreenKey::Activate, Some(&uhd))), plain);
}

#[tokio::test]
async fn the_sheet_keeps_its_member_across_an_exclusion_and_closes_when_its_event_leaves() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(20);
    let fixture = support::open(
        m3u(&[
            (PLAIN, listing(start, "Alpha FC ‧ Beta FC")),
            (ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play")),
            (TIDE, listing(start, "Alpha FC ‧ Beta FC Tidecast")),
            (TIDE, listing(start, "4K: Alpha FC ‧ Beta FC Tidecast")),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::StartedRecently;
    let tide = channel(&home, row, 2, 1);
    assert!(home.set_focus(HomeFocus::More { row, index: 0 }));
    press(&mut home, ScreenKey::Activate);
    arrow(&mut home, Direction::Down);
    arrow(&mut home, Direction::Down);
    arrow(&mut home, Direction::Right);
    assert_eq!(
        home.chooser().unwrap().0.focus(),
        &CarrierFocus::Member(tide.clone())
    );

    // The first entry leaves, so every index moves; focus does not.
    home.set_exclusions(HashSet::from([PLAIN.to_owned()]));
    let (chooser, card) = home.chooser().unwrap();
    assert_eq!(chooser.focus(), &CarrierFocus::Member(tide));
    assert_eq!(chooser.position(card), Some((1, 1)));

    // Hiding every Carrier takes the Event off Home, and the sheet with it.
    home.set_exclusions(HashSet::from([
        PLAIN.to_owned(),
        ORBIT.to_owned(),
        TIDE.to_owned(),
    ]));
    assert!(home.chooser().is_none());
    assert_eq!(home.state(), HomeState::Empty);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
}

#[tokio::test]
async fn a_new_generation_leaves_old_rows_unavailable_and_drops_old_reads() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(20);
    let first = support::open(
        m3u(&[
            (ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play")),
            (ORBIT, listing(start, "4K: Alpha FC ‧ Beta FC Orbit Play")),
        ]),
        None,
    )
    .await;
    let second = support::open(
        m3u(&[(TIDE, listing(start, "Gamma FC ‧ Delta FC Tidecast"))]),
        None,
    )
    .await;
    assert_ne!(
        first.core().status().generation(),
        second.core().status().generation()
    );

    // A newer catalog replaces a read not yet taken.
    let mut quick = HomeScreen::new(now);
    quick.catalog_status(&first.core().status());
    quick.catalog_status(&second.core().status());
    assert_eq!(quick.take_reads().len(), 1);

    let mut home = HomeScreen::new(now);
    home.set_metrics(METRICS);
    assert_eq!(home.state(), HomeState::Loading, "no generation yet");
    home.catalog_status(&first.core().status());
    assert_eq!(
        home.state(),
        HomeState::Loading,
        "the first read is outstanding"
    );
    settle(&mut home, first.core());
    let row = HomeRow::StartedRecently;
    assert!(home.set_focus(HomeFocus::More { row, index: 0 }));
    press(&mut home, ScreenKey::Activate);
    assert!(home.chooser().is_some());

    home.catalog_status(&second.core().status());
    assert!(
        home.chooser().is_none(),
        "the sheet closes on a generation change"
    );
    assert_eq!(
        titles(&home, row),
        ["Alpha FC"],
        "old rows stay until the read"
    );
    assert!(home.set_focus(HomeFocus::Card { row, index: 0 }));
    assert_eq!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Unavailable
    );

    // A read of the old catalog is dropped; the new one is accepted.
    let reads = home.take_reads();
    assert_eq!(reads.len(), 1);
    let HomeRead::Events(read) = reads.into_iter().next().unwrap() else {
        panic!("an Events read");
    };
    let stale = read.run(first.core());
    home.events_completed(stale);
    assert!(
        home.take_reads()
            .iter()
            .any(|read| matches!(read, HomeRead::Status)),
        "a stale page asks for the status"
    );
    // The old rows could only answer Unavailable: Home waits for the
    // status instead.
    assert!(home.rows().is_empty());
    assert_eq!(home.state(), HomeState::Loading);
    // An answer that never comes is asked for again on the next tick.
    home.set_clock(now + TimeDelta::minutes(1));
    assert!(
        home.take_reads()
            .iter()
            .any(|read| matches!(read, HomeRead::Status)),
        "the tick asks again"
    );
    home.catalog_status(&second.core().status());
    settle(&mut home, second.core());
    assert_eq!(titles(&home, row), ["Gamma FC"]);
    assert!(matches!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Tune(_)
    ));
}

#[tokio::test]
async fn reads_are_made_again_hourly_and_once_after_a_long_gap() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[(
            ORBIT,
            listing(now + TimeDelta::hours(1), "Alpha FC ‧ Beta FC Orbit Play"),
        )]),
        None,
    )
    .await;
    let core = fixture.core();
    let mut home = HomeScreen::new(now);
    home.catalog_status(&core.status());
    assert_eq!(settle(&mut home, core), 1);

    home.set_clock(now + TimeDelta::minutes(1));
    assert_eq!(settle(&mut home, core), 0, "no read a minute later");
    home.set_clock(now + TimeDelta::hours(1));
    assert_eq!(settle(&mut home, core), 1, "a read an hour later");
    home.set_clock(now + TimeDelta::hours(11));
    home.set_clock(now + TimeDelta::hours(11) + TimeDelta::minutes(1));
    assert_eq!(settle(&mut home, core), 1, "one read after a long gap");

    // A failed read is made again on the next tick.
    let later = now + TimeDelta::hours(12) + TimeDelta::minutes(2);
    home.set_clock(later);
    let Some(HomeRead::Events(read)) = home.take_reads().into_iter().next() else {
        panic!("an Events read");
    };
    home.events_completed(read.unavailable());
    home.set_clock(later + TimeDelta::minutes(1));
    assert_eq!(settle(&mut home, core), 1, "a failed read again");

    // A clock set back reads again.
    home.set_clock(now + TimeDelta::hours(12));
    assert_eq!(
        settle(&mut home, core),
        1,
        "a read after the clock moved back"
    );
}

#[tokio::test]
async fn a_cold_read_finds_an_event_whose_hidden_carrier_started_before_the_window() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                ORBIT,
                listing(
                    now - TimeDelta::minutes(210),
                    "Alpha FC ‧ Beta FC Orbit Play",
                ),
            ),
            (
                TIDE,
                listing(now - TimeDelta::minutes(170), "Alpha FC ‧ Beta FC Tidecast"),
            ),
        ]),
        None,
    )
    .await;
    let mut home = HomeScreen::new(now);
    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    home.catalog_status(&fixture.core().status());
    settle(&mut home, fixture.core());
    let card = home
        .card(HomeRow::StartedRecently, 0)
        .expect("the visible Carrier");
    assert_eq!(card.starts_at(), now - TimeDelta::minutes(170));
}

#[tokio::test]
async fn a_failed_start_or_read_shows_the_failure_and_the_next_tick_retries() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[(ORBIT, listing(now, "Alpha FC ‧ Beta FC Orbit Play"))]),
        None,
    )
    .await;
    let mut home = HomeScreen::new(now);
    home.catalog_open_failed();
    assert_eq!(home.state(), HomeState::ReadFailed);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);

    home.catalog_status(&fixture.core().status());
    let Some(HomeRead::Events(read)) = home.take_reads().into_iter().next() else {
        panic!("an Events read");
    };
    // A read whose worker cannot start completes as failed.
    home.events_completed(read.unavailable());
    assert_eq!(home.state(), HomeState::ReadFailed);
    home.set_clock(now + TimeDelta::minutes(1));
    settle(&mut home, fixture.core());
    assert_eq!(home.state(), HomeState::Ready);
}

#[tokio::test]
async fn history_arriving_moves_untouched_focus_and_keeps_touched_focus_in_place() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                ORBIT,
                listing(
                    now + TimeDelta::minutes(30),
                    "Alpha FC ‧ Beta FC Orbit Play",
                ),
            ),
            (
                ORBIT,
                listing(
                    now + TimeDelta::minutes(40),
                    "Gamma FC ‧ Delta FC Orbit Play",
                ),
            ),
            // A third row, so the page can scroll a row's height.
            (
                ORBIT,
                listing(now + TimeDelta::hours(3), "Zeta FC ‧ Omega FC Orbit Play"),
            ),
        ]),
        None,
    )
    .await;
    let watched_alpha = || {
        history(vec![
            watched(now, "Alpha FC", "Rival FC", ORBIT, "Orbit Play", 3),
            watched(now, "Other FC", "Alpha FC", ORBIT, "Orbit Play", 10),
        ])
    };
    let short = HomeMetrics {
        height: 300.,
        ..METRICS
    };

    let mut home = open_home(fixture.core(), now);
    home.set_metrics(short);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::NextUp,
            index: 0
        }
    );
    home.set_history(watched_alpha());
    assert_eq!(
        kinds(&home),
        [HomeRow::ForYou, HomeRow::NextUp, HomeRow::Later]
    );
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::ForYou,
            index: 0
        }
    );
    assert_eq!(home.scroll_offset(), 0.);

    let mut home = open_home(fixture.core(), now);
    home.set_metrics(short);
    arrow(&mut home, Direction::Right);
    let gamma = HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 1,
    };
    assert_eq!(home.focus(), gamma);
    let before = home.scroll_offset();
    home.set_history(watched_alpha());
    assert_eq!(home.focus(), gamma, "focus keeps its card");
    assert_eq!(
        home.scroll_offset(),
        before + METRICS.row_pitch,
        "and its place on screen"
    );
}

#[tokio::test]
async fn for_you_puts_what_can_be_watched_now_first_then_the_most_watched() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                ORBIT,
                listing(now + TimeDelta::hours(5), "Alpha FC ‧ Beta FC Orbit Play"),
            ),
            (
                ORBIT,
                listing(now + TimeDelta::hours(1), "Gamma FC ‧ Rival FC Orbit Play"),
            ),
            (
                ORBIT,
                listing(now - TimeDelta::hours(1), "Delta FC ‧ Rival FC Orbit Play"),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_history(history(vec![
        // Alpha is watched most, Delta more than Gamma.
        watched(now, "Alpha FC", "One FC", ORBIT, "Orbit Play", 1),
        watched(now, "Alpha FC", "Two FC", ORBIT, "Orbit Play", 2),
        watched(now, "Alpha FC", "Three FC", ORBIT, "Orbit Play", 3),
        watched(now, "Delta FC", "One FC", ORBIT, "Orbit Play", 1),
        watched(now, "Delta FC", "Two FC", ORBIT, "Orbit Play", 2),
        // Gamma is watched more recently, but less.
        watched(now, "Gamma FC", "One FC", ORBIT, "Orbit Play", 0),
        watched(now, "Gamma FC", "Two FC", ORBIT, "Orbit Play", 60),
    ]));
    assert_eq!(
        titles(&home, HomeRow::ForYou),
        ["Delta FC", "Gamma FC", "Alpha FC"]
    );
    // An Event in For you stays in its time row.
    assert_eq!(titles(&home, HomeRow::NextUp), ["Gamma FC"]);
}

/// Viewings fade from the latest one, not from the clock, so a clock that
/// steps back past a viewing does not change which Event weighs more.
#[tokio::test]
async fn for_you_orders_the_same_with_a_viewing_after_the_clock() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (PLAIN, listing(now + TimeDelta::hours(1), "Old Cup")),
            (PLAIN, listing(now + TimeDelta::hours(2), "New Cup")),
        ]),
        None,
    )
    .await;
    let viewed = |title: &str, minutes: u32, ended_at| Viewed {
        ended_at,
        watched_seconds: minutes * 60,
        group: PLAIN.into(),
        subject: Some(ViewedSubject {
            title: title.into(),
            sides: None,
            label: None,
            starts_at: ended_at - TimeDelta::hours(2),
        }),
    };
    // Old Cup's hour ended thirty-five days before New Cup's forty minutes,
    // a little more than one half-life: New Cup weighs more. The clock
    // reads twenty days before New Cup's viewing ended.
    let new_ended = now + TimeDelta::days(20);
    let mut home = open_home(fixture.core(), now);
    home.set_history(history(vec![
        viewed("Old Cup", 60, new_ended - TimeDelta::days(35)),
        viewed("New Cup", 40, new_ended),
    ]));
    assert_eq!(titles(&home, HomeRow::ForYou), ["New Cup", "Old Cup"]);
}

#[tokio::test]
async fn a_full_row_keeps_watched_services_then_displays_by_start() {
    let now = fixture_now();
    let at = |index: i64| now + TimeDelta::minutes(150 + 30 * index);
    let mut channels: Vec<(&str, String)> = (0..25)
        .map(|index| {
            (
                PLAIN,
                listing(at(index), &format!("Team{index} ‧ Rival FC")),
            )
        })
        .collect();
    channels.push((TIDE, listing(at(25), "Watched FC ‧ Rival FC Tidecast")));
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_history(history(vec![watched(
        now, "Some FC", "Else FC", TIDE, "Tidecast", 1,
    )]));

    let later = titles(&home, HomeRow::Later);
    assert_eq!(later.len(), 24);
    let expected: Vec<String> = (0..23)
        .map(|index| format!("Team{index}"))
        .chain(["Watched FC".to_owned()])
        .collect();
    assert_eq!(
        later, expected,
        "the two furthest unwatched Events are left out"
    );
}

#[tokio::test]
async fn arrows_keep_the_slot_reach_the_toolbar_and_come_back() {
    let now = fixture_now();
    let mut channels = Vec::new();
    for index in 0..6 {
        channels.push((
            PLAIN,
            listing(
                now - TimeDelta::minutes(10 + index),
                &format!("Started{index} ‧ Rival FC"),
            ),
        ));
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::minutes(30 + index),
                &format!("Next{index} ‧ Rival FC"),
            ),
        ));
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    let started = HomeRow::StartedRecently;

    // A row scrolled by a card and a half shows its third card first.
    assert!(home.scroll_row_by(started, 1.5 * METRICS.card_pitch));
    assert!(home.set_focus(HomeFocus::Card {
        row: started,
        index: 3
    }));
    arrow(&mut home, Direction::Down);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::NextUp,
            index: 1
        }
    );

    // Up from the first row reaches the toolbar, and Down comes back.
    arrow(&mut home, Direction::Up);
    arrow(&mut home, Direction::Up);
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Search));
    arrow(&mut home, Direction::Left);
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Switch));
    arrow(&mut home, Direction::Down);
    let card = home.focus();
    assert!(matches!(card, HomeFocus::Card { row, .. } if row == started));

    // Switch shows the Guide; shown again, Home's focus is on its content.
    arrow(&mut home, Direction::Up);
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Switch));
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);
    home.focus_content();
    assert_eq!(home.focus(), card);
    assert!(matches!(
        press(&mut home, ScreenKey::Activate),
        HomeAction::Tune(_)
    ));
}

#[tokio::test]
async fn a_reorder_under_focus_keeps_the_cards_slot() {
    let now = fixture_now();
    let channels: Vec<_> = (0..7)
        .map(|index| {
            let group = match index {
                1 => ORBIT,
                5 => TIDE,
                _ => PLAIN,
            };
            (
                group,
                listing(
                    now + TimeDelta::minutes(30 + index),
                    &format!("Next{index} ‧ Rival FC"),
                ),
            )
        })
        .collect();
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::NextUp;
    for _ in 0..5 {
        arrow(&mut home, Direction::Right);
    }
    assert_eq!(home.focus(), HomeFocus::Card { row, index: 5 });
    let first = home.rows()[0].first;
    assert_eq!(
        first, 2.,
        "four cards fit, so the sixth is the fourth shown"
    );

    // Hiding an Event before the focused one moves it left by one card.
    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    assert_eq!(home.focus(), HomeFocus::Card { row, index: 4 });
    assert_eq!(
        home.rows()[0].first,
        first - 1.,
        "it keeps its slot on screen"
    );
    assert_eq!(titles(&home, row)[4], "Next5");

    // The focused Event leaving takes focus to the card now in its place.
    home.set_exclusions(HashSet::from([ORBIT.to_owned(), TIDE.to_owned()]));
    assert_eq!(home.focus(), HomeFocus::Card { row, index: 4 });
    assert_eq!(titles(&home, row)[4], "Next6");
}

/// The focused card's row leaving takes focus to the following row at the
/// same on-screen slot, counted from that row's own scroll, which stays.
#[tokio::test]
async fn focus_falls_to_the_next_row_at_its_own_scroll() {
    let now = fixture_now();
    let mut channels = Vec::new();
    for index in 0..6 {
        channels.push((
            ORBIT,
            listing(
                now - TimeDelta::minutes(10 + index),
                &format!("Started{index} ‧ Rival FC"),
            ),
        ));
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::minutes(30 + index),
                &format!("Next{index} ‧ Rival FC"),
            ),
        ));
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    let (started, next) = (HomeRow::StartedRecently, HomeRow::NextUp);
    assert_eq!(kinds(&home), [started, next]);
    // Started recently shows from its second card, Next up from halfway
    // through its second.
    assert!(home.scroll_row_by(started, METRICS.card_pitch));
    assert!(home.scroll_row_by(next, 1.5 * METRICS.card_pitch));
    assert!(home.set_focus(HomeFocus::Card {
        row: started,
        index: 2
    }));

    home.set_exclusions(HashSet::from([ORBIT.to_owned()]));
    assert_eq!(kinds(&home), [next]);
    // The second card shown in Started recently; the second fully shown
    // in Next up is its fourth.
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: next,
            index: 3
        }
    );
    assert_eq!(home.rows()[0].first, 1.5, "Next up keeps its own scroll");
}

#[tokio::test]
async fn the_empty_state_offers_the_guide_between_toolbar_moves() {
    let now = fixture_now();
    let fixture = support::open(m3u(&[(PLAIN, "Linear One".to_owned())]), None).await;
    let mut home = open_home(fixture.core(), now);
    assert_eq!(home.state(), HomeState::Empty);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    arrow(&mut home, Direction::Left);
    arrow(&mut home, Direction::Right);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    arrow(&mut home, Direction::Up);
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Search));
    arrow(&mut home, Direction::Down);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);
}

#[tokio::test]
async fn debug_output_and_diagnostics_hold_no_event_or_service_text() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(5);
    let fixture = support::open(
        m3u(&[
            (ORBIT, listing(start, "Marker FC ‧ Beta FC Orbit Play")),
            (ORBIT, listing(start, "4K: Marker FC ‧ Beta FC Orbit Play")),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_history(history(vec![watched(
        now,
        "Marker FC",
        "Beta FC",
        ORBIT,
        "Orbit Play",
        1,
    )]));
    let row = HomeRow::StartedRecently;
    let card = home.card(row, 0).unwrap().clone();
    assert!(home.set_focus(HomeFocus::More { row, index: 0 }));
    press(&mut home, ScreenKey::Activate);
    let (chooser, _) = home.chooser().unwrap();
    let diagnostics = home.diagnostics();
    let shown = format!(
        "{card:?} {:?} {chooser:?} {diagnostics:?} {:?}",
        card.entries()[0],
        history(vec![watched(
            now,
            "Marker FC",
            "Beta FC",
            ORBIT,
            "Orbit Play",
            1
        )]),
    );
    // Normalized text is text too.
    let shown = shown.to_lowercase();
    for marker in ["marker", "beta", "orbit"] {
        assert!(!shown.contains(marker), "{marker} in {shown}");
    }
    assert!(!shown.contains("record"), "not even how many: {shown}");
    assert_eq!(diagnostics.carriers, Some(Some((0, 1))));
    assert_eq!(diagnostics.history, "ready");
}

/// Six Events in Started recently and six in Next up.
fn two_full_rows(now: DateTime<Utc>) -> String {
    let mut channels = Vec::new();
    for index in 0..6 {
        channels.push((
            PLAIN,
            listing(
                now - TimeDelta::minutes(10 + index),
                &format!("Started{index} ‧ Rival FC"),
            ),
        ));
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::minutes(30 + index),
                &format!("Next{index} ‧ Rival FC"),
            ),
        ));
    }
    m3u(&channels)
}

fn first_read(home: &mut HomeScreen) -> sparrow_tv_guide::home::EventsRead {
    let reads = home.take_reads();
    let mut events = reads.into_iter().filter_map(|read| match read {
        HomeRead::Events(read) => Some(read),
        HomeRead::Status => None,
    });
    let read = events.next().expect("an Events read");
    assert!(events.next().is_none(), "one Events read at a time");
    read
}

fn events_reads(home: &mut HomeScreen) -> usize {
    home.take_reads()
        .iter()
        .filter(|read| matches!(read, HomeRead::Events(_)))
        .count()
}

#[tokio::test]
async fn a_row_leaving_above_focus_never_scrolls_past_the_top() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                ORBIT,
                listing(now + TimeDelta::minutes(5), "Alpha FC ‧ Beta FC Orbit Play"),
            ),
            (
                ORBIT,
                listing(
                    now + TimeDelta::minutes(6),
                    "Gamma FC ‧ Delta FC Orbit Play",
                ),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_history(history(vec![
        watched(now, "Alpha FC", "One FC", ORBIT, "Orbit Play", 1),
        watched(now, "Alpha FC", "Two FC", ORBIT, "Orbit Play", 2),
    ]));
    assert_eq!(kinds(&home), [HomeRow::ForYou, HomeRow::NextUp]);
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 1
    }));
    assert_eq!(home.scroll_offset(), 0.);

    // Watch History is cleared: For you leaves above the focused row.
    home.set_history(HomeHistory::Off);
    assert_eq!(kinds(&home), [HomeRow::NextUp]);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::NextUp,
            index: 1
        }
    );
    assert_eq!(home.scroll_offset(), 0., "the rows start at the top");
}

#[tokio::test]
async fn a_new_generations_failed_first_read_shows_the_failure_and_a_failed_reread_keeps_rows() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(20);
    let first = support::open(
        m3u(&[(ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play"))]),
        None,
    )
    .await;
    let second = support::open(
        m3u(&[(TIDE, listing(start, "Gamma FC ‧ Delta FC Tidecast"))]),
        None,
    )
    .await;
    let mut home = open_home(first.core(), now);
    assert_eq!(home.state(), HomeState::Ready);

    // A failed re-read of the same generation keeps its rows.
    home.set_clock(now + TimeDelta::hours(1));
    let read = first_read(&mut home);
    home.events_completed(read.unavailable());
    assert_eq!(home.state(), HomeState::Ready);
    assert_eq!(titles(&home, HomeRow::StartedRecently), ["Alpha FC"]);

    // The next generation's first read fails: the old rows could only answer
    // Unavailable, so the failure and its button show instead.
    home.catalog_status(&second.core().status());
    let before = home.revision();
    let read = first_read(&mut home);
    home.events_completed(read.unavailable());
    assert_ne!(home.revision(), before, "the drawn section sees it");
    assert_eq!(home.state(), HomeState::ReadFailed);
    assert!(home.rows().is_empty());
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);

    // The next tick reads again.
    home.set_clock(now + TimeDelta::hours(1) + TimeDelta::minutes(1));
    settle(&mut home, second.core());
    assert_eq!(titles(&home, HomeRow::StartedRecently), ["Gamma FC"]);
}

#[tokio::test]
async fn a_catalog_still_loading_is_loading_and_a_failed_load_or_start_fails() {
    let now = fixture_now();
    let loading = support::open_loading().await;
    let mut home = HomeScreen::new(now);
    home.catalog_status(&loading.core().status());
    assert_eq!(home.state(), HomeState::Loading);
    assert_eq!(home.focus(), HomeFocus::None, "nothing to activate yet");

    let unreachable = support::open_unreachable().await;
    home.catalog_status(&unreachable.core().status());
    assert_eq!(home.state(), HomeState::ReadFailed);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);

    let mut started = HomeScreen::new(now);
    started.catalog_open_failed();
    assert_eq!(started.state(), HomeState::ReadFailed);
}

#[tokio::test]
async fn a_stale_first_read_stays_loading_and_waits_for_the_status() {
    let now = fixture_now();
    let start = now - TimeDelta::minutes(20);
    let first = support::open(
        m3u(&[(ORBIT, listing(start, "Alpha FC ‧ Beta FC Orbit Play"))]),
        None,
    )
    .await;
    let second = support::open(
        m3u(&[(TIDE, listing(start, "Gamma FC ‧ Delta FC Tidecast"))]),
        None,
    )
    .await;
    let mut home = HomeScreen::new(now);
    home.catalog_status(&first.core().status());
    // The read runs against a catalog that has moved on.
    let read = first_read(&mut home);
    home.events_completed(read.run(second.core()));
    assert_eq!(home.state(), HomeState::Loading);
    assert!(
        home.take_reads()
            .iter()
            .any(|read| matches!(read, HomeRead::Status))
    );
    home.set_clock(now + TimeDelta::minutes(1));
    home.set_clock(now + TimeDelta::minutes(2));
    assert_eq!(
        events_reads(&mut home),
        0,
        "no read of a generation known to be gone"
    );
    assert_eq!(home.state(), HomeState::Loading);

    home.catalog_status(&second.core().status());
    settle(&mut home, second.core());
    assert_eq!(titles(&home, HomeRow::StartedRecently), ["Gamma FC"]);
}

#[tokio::test]
async fn a_failed_reread_is_retried_after_the_clock_steps_back() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[(ORBIT, listing(now, "Alpha FC ‧ Beta FC Orbit Play"))]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    home.set_clock(now + TimeDelta::hours(1));
    let read = first_read(&mut home);
    home.events_completed(read.unavailable());
    // Back inside the hour after the accepted read.
    home.set_clock(now + TimeDelta::minutes(30));
    assert_eq!(events_reads(&mut home), 1);
}

#[tokio::test]
async fn a_tick_that_moves_nothing_leaves_every_row_where_it_was() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    let started = HomeRow::StartedRecently;
    assert!(home.scroll_row_by(started, 1.5 * METRICS.card_pitch));
    assert!(home.set_focus(HomeFocus::Card {
        row: started,
        index: 3
    }));
    home.set_clock(now + TimeDelta::minutes(1));
    assert_eq!(home.rows()[0].first, 1.5);

    // The last card brings the row to its end and no further.
    for _ in 0..2 {
        arrow(&mut home, Direction::Right);
    }
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: started,
            index: 5
        }
    );
    let end = home.rows()[0].first;
    home.set_clock(now + TimeDelta::minutes(2));
    assert_eq!(home.rows()[0].first, end, "no snap back on the next tick");
}

#[tokio::test]
async fn row_ends_skip_the_chip_and_a_page_keeps_the_slot() {
    let now = fixture_now();
    let mut channels = Vec::new();
    for index in 0..3 {
        channels.push((
            PLAIN,
            listing(
                now - TimeDelta::minutes(10 + index),
                &format!("Started{index} ‧ Rival FC"),
            ),
        ));
    }
    // The row's last card has a second Carrier, so a "+N" chip.
    channels.push((
        PLAIN,
        listing(now - TimeDelta::minutes(20), "Last FC ‧ Rival FC"),
    ));
    channels.push((
        TIDE,
        listing(now - TimeDelta::minutes(20), "Last FC ‧ Rival FC"),
    ));
    for index in 0..3 {
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::minutes(30 + index),
                &format!("Next{index} ‧ Rival FC"),
            ),
        ));
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::hours(3 + index),
                &format!("Later{index} ‧ Rival FC"),
            ),
        ));
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    let started = HomeRow::StartedRecently;
    assert_eq!(titles(&home, started)[3], "Last FC");

    assert!(home.jump(HomeJump::RowEnd));
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: started,
            index: 3
        }
    );
    assert!(!home.jump(HomeJump::RowEnd), "already there");
    assert!(home.jump(HomeJump::RowStart));
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: started,
            index: 0
        }
    );

    // Two rows fit a screen, so a page moves two rows, at the same slot.
    arrow(&mut home, Direction::Right);
    assert!(home.jump(HomeJump::PageDown));
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: HomeRow::Later,
            index: 1
        }
    );
    assert!(home.jump(HomeJump::PageUp));
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: started,
            index: 1
        }
    );
}

#[tokio::test]
async fn returning_from_the_toolbar_brings_the_focused_card_into_view() {
    let now = fixture_now();
    let mut channels = Vec::new();
    for (index, hours) in [-1, 1, 3].into_iter().enumerate() {
        channels.push((
            PLAIN,
            listing(
                now + TimeDelta::hours(hours),
                &format!("Row{index} ‧ Rival FC"),
            ),
        ));
    }
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    assert_eq!(home.rows().len(), 3);
    let card = home.focus();
    assert!(home.scroll_by(500.));
    assert!(home.scroll_offset() > 0.);
    assert!(home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Search)));
    home.focus_content();
    assert_eq!(home.focus(), card);
    assert_eq!(home.scroll_offset(), 0., "the first row shows again");
}

#[tokio::test]
async fn focus_on_plus_n_does_not_pass_to_the_card_that_takes_its_place() {
    let now = fixture_now();
    let fixture = support::open(
        m3u(&[
            (
                SOLO,
                listing(now + TimeDelta::minutes(5), "Alpha FC ‧ Beta FC"),
            ),
            (
                SOLO,
                listing(now + TimeDelta::minutes(5), "Alpha FC ‧ Beta FC"),
            ),
            (
                ORBIT,
                listing(
                    now + TimeDelta::minutes(6),
                    "Gamma FC ‧ Delta FC Orbit Play",
                ),
            ),
            (
                TIDE,
                listing(now + TimeDelta::minutes(6), "Gamma FC ‧ Delta FC Tidecast"),
            ),
            (
                PLAIN,
                listing(now + TimeDelta::minutes(6), "Gamma FC ‧ Delta FC"),
            ),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::NextUp;
    assert!(home.set_focus(HomeFocus::More { row, index: 0 }));
    // Alpha leaves; Gamma, which also has a chip, takes its place.
    home.set_exclusions(HashSet::from([SOLO.to_owned()]));
    assert_eq!(titles(&home, row), ["Gamma FC"]);
    assert_eq!(home.focus(), HomeFocus::Card { row, index: 0 });

    // Focus on the chip of an Event that stays, stays.
    home.set_exclusions(HashSet::new());
    assert!(home.set_focus(HomeFocus::More { row, index: 1 }));
    home.set_clock(now + TimeDelta::minutes(1));
    assert_eq!(home.focus(), HomeFocus::More { row, index: 1 });
}

#[tokio::test]
async fn a_carrier_without_group_or_label_reads_ungrouped() {
    let now = fixture_now();
    let fixture = support::open(
        format!(
            "#EXTM3U\n#EXTINF:-1,{}\nhttps://fixture.invalid/0.ts\n",
            listing(now, "Alpha FC ‧ Beta FC")
        ),
        None,
    )
    .await;
    let home = open_home(fixture.core(), now);
    let card = home.card(HomeRow::StartedRecently, 0).unwrap();
    assert_eq!(card.shown_entry().name(), "Ungrouped");
}

#[tokio::test]
async fn for_you_breaks_ties_by_start_then_event_keeps_twelve_and_looks_seventy_two_hours_ahead() {
    let now = fixture_now();
    let minute = TimeDelta::minutes(1);
    let horizon = TimeDelta::hours(72);
    let titled = |name: &str, at| (PLAIN, listing(at, name));
    // Fourteen watched titles: two tie on weight, two more on weight and
    // start, the least watched is the thirteenth, and one sits on the
    // horizon.
    let mut channels = vec![
        titled("Tie Late", now + TimeDelta::hours(5)),
        titled("Tie Early", now + TimeDelta::hours(4)),
        titled("Edge In", now + horizon - minute),
        titled("Edge Out", now + horizon),
    ];
    // Two at one start and of one weight: the Event key decides.
    channels.push(titled("Twin A", now + TimeDelta::hours(5)));
    channels.push(titled("Twin B", now + TimeDelta::hours(5)));
    for index in 0..8 {
        channels.push(titled(
            &format!("Race {index}"),
            now + TimeDelta::hours(6 + index),
        ));
    }
    let viewed = |title: &str, minutes: u32| Viewed {
        ended_at: now - TimeDelta::days(1),
        watched_seconds: minutes * 60,
        group: PLAIN.into(),
        subject: Some(ViewedSubject {
            title: title.into(),
            sides: None,
            label: None,
            starts_at: now - TimeDelta::days(1),
        }),
    };
    let mut records = vec![
        viewed("Tie Late", 80),
        viewed("Tie Early", 80),
        viewed("Edge In", 70),
        viewed("Edge Out", 85),
    ];
    records.push(viewed("Twin A", 75));
    records.push(viewed("Twin B", 75));
    for index in 0..8 {
        records.push(viewed(&format!("Race {index}"), 60 - index));
    }
    let mut rows = Vec::new();
    for order in [false, true] {
        let mut listed = channels.clone();
        if order {
            listed.reverse();
        }
        let fixture = support::open(m3u(&listed), None).await;
        let mut home = open_home(fixture.core(), now);
        home.set_history(history(records.clone()));
        let row = titles(&home, HomeRow::ForYou);
        assert_eq!(row.len(), 12, "For you holds twelve");
        assert_eq!(&row[..2], ["Tie Early", "Tie Late"]);
        assert_eq!(row[4], "Edge In");
        assert!(!row.contains(&"Edge Out".to_owned()), "the horizon is out");
        assert_eq!(row[11], "Race 6", "the least watched are left out");
        rows.push(row);
    }
    assert_eq!(rows[0], rows[1], "catalog order never decides");
}

/// Ties in For you go to the latest contributing viewing, then the earliest
/// visible start, then the Event key. A Carrier in a hidden group starts
/// before an Event's visible Carriers, so the catalog's own start order is
/// not the visible one.
#[tokio::test]
async fn for_you_ties_go_to_the_latest_viewing_then_the_visible_start_then_the_key() {
    const HIDDEN: &str = "Hidden XYZ SE";
    let now = fixture_now();
    let ended = now - TimeDelta::days(1);
    let viewed = |title: &str, minutes: u32, ended_at: DateTime<Utc>| Viewed {
        ended_at,
        watched_seconds: minutes * 60,
        group: PLAIN.into(),
        subject: Some(ViewedSubject {
            title: title.into(),
            sides: None,
            label: None,
            starts_at: ended_at - TimeDelta::hours(2),
        }),
    };
    let records = vec![
        // Weigh 60 each.
        viewed("Shown Early", 60, ended),
        viewed("Shown Late", 60, ended),
        // Weigh 50 each.
        viewed("Twin A", 50, ended),
        viewed("Twin B", 50, ended),
        // Weigh 45 each: Older Cup's ninety minutes ended one half-life
        // before Recent Cup's forty-five.
        viewed("Recent Cup", 45, ended),
        viewed("Older Cup", 90, ended - TimeDelta::days(30)),
    ];
    let base = now + TimeDelta::hours(4);
    let minutes = |minutes: i64| base + TimeDelta::minutes(minutes);
    let channels = [
        (PLAIN, listing(minutes(0), "Older Cup")),
        (PLAIN, listing(minutes(60), "Recent Cup")),
        (HIDDEN, listing(minutes(120), "Shown Late")),
        (PLAIN, listing(minutes(128), "Shown Late")),
        (PLAIN, listing(minutes(125), "Shown Early")),
        // The twins start together once Twin A's hidden Carrier is left
        // out, so only the key is left to order them.
        (HIDDEN, listing(minutes(230), "Twin A")),
        (PLAIN, listing(minutes(240), "Twin A")),
        (PLAIN, listing(minutes(240), "Twin B")),
    ];
    let fixture = support::open(m3u(&channels), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_exclusions(HashSet::from([HIDDEN.to_owned()]));
    home.set_history(history(records));
    let row = titles(&home, HomeRow::ForYou);
    let key = |title: &str| {
        let index = row.iter().position(|shown| shown == title).unwrap();
        home.card(HomeRow::ForYou, index).unwrap().key().clone()
    };
    // Keys are digests, so which twin's is smaller depends on the dates
    // in the listing: read it rather than assume it.
    let twins = if key("Twin A") < key("Twin B") {
        ["Twin A", "Twin B"]
    } else {
        ["Twin B", "Twin A"]
    };
    assert_eq!(
        row,
        [
            "Shown Early",
            "Shown Late",
            twins[0],
            twins[1],
            "Recent Cup",
            "Older Cup"
        ]
    );
}

#[tokio::test]
async fn without_a_switch_open_the_guide_follows_the_last_row() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    let next = HomeRow::NextUp;
    assert!(home.set_focus(HomeFocus::Card {
        row: next,
        index: 2
    }));
    // The toolbar draws the Switch: the last row is the end.
    arrow(&mut home, Direction::Down);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: next,
            index: 2
        }
    );
    assert!(!home.set_focus(HomeFocus::OpenGuide));

    home.set_toolbar(&[ToolbarFocus::Search, ToolbarFocus::Sources]);
    arrow(&mut home, Direction::Down);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    let bottom = 2. * METRICS.row_pitch + METRICS.footer - METRICS.height;
    assert_eq!(home.scroll_offset(), bottom.max(0.), "the button shows");
    home.set_clock(now + TimeDelta::minutes(1));
    assert_eq!(home.focus(), HomeFocus::OpenGuide, "a tick keeps it");
    assert_eq!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);
    arrow(&mut home, Direction::Up);
    assert_eq!(
        home.focus(),
        HomeFocus::Card {
            row: next,
            index: 0
        }
    );
}

/// A window too short for two rows and the footer.
const SHORT: HomeMetrics = HomeMetrics {
    height: 400.,
    ..METRICS
};

#[tokio::test]
async fn the_switch_returning_takes_focus_and_scroll_off_the_footer() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_metrics(SHORT);
    home.set_toolbar(&[ToolbarFocus::Search, ToolbarFocus::Sources]);
    assert!(home.set_focus(HomeFocus::OpenGuide));
    // Scrolled to the bottom, below the last row.
    home.scroll_by(1_000.);
    let rows = 2. * SHORT.row_pitch - SHORT.height;
    assert_eq!(home.scroll_offset(), rows + SHORT.footer);

    let before = home.revision();
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    assert_ne!(
        home.revision(),
        before,
        "the drawn section sees the footer go"
    );
    assert!(
        home.scroll_offset() <= rows,
        "the scroll ends at the last row"
    );
    assert!(matches!(home.focus(), HomeFocus::Card { .. }));
    assert_ne!(press(&mut home, ScreenKey::Activate), HomeAction::ShowGuide);
}

#[tokio::test]
async fn the_switch_returning_clamps_a_scroll_past_the_last_row() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_metrics(SHORT);
    home.set_toolbar(&[ToolbarFocus::Search, ToolbarFocus::Sources]);
    // The first row's card, which the scroll leaves partly in view.
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0
    }));
    home.scroll_by(1_000.);
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    assert_eq!(home.scroll_offset(), 2. * SHORT.row_pitch - SHORT.height);
}

/// The Update pill belongs to the band: its coming and going changes
/// nothing Home draws, so neither its scroll nor its revision moves.
#[tokio::test]
async fn the_update_pill_leaves_homes_scroll_alone() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_metrics(SHORT);
    let plain = [
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ];
    home.set_toolbar(&plain);
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0
    }));
    assert!(home.scroll_by(1_000.));
    let (offset, revision) = (home.scroll_offset(), home.revision());
    for controls in [
        &[
            ToolbarFocus::Switch,
            ToolbarFocus::Search,
            ToolbarFocus::Update,
            ToolbarFocus::Sources,
        ][..],
        &plain,
    ] {
        home.set_toolbar(controls);
        assert_eq!(home.scroll_offset(), offset);
        assert_eq!(home.revision(), revision);
    }
}

/// New metrics clamp the scroll, and follow focus only where the viewer
/// left it in place.
#[tokio::test]
async fn new_metrics_follow_focus_only_where_it_was_in_place() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    home.set_metrics(SHORT);
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0
    }));
    // The viewer scrolled away from focus: a resize only clamps.
    home.scroll_by(1_000.);
    let bottom = home.scroll_offset();
    // Shorter: nothing moves.
    home.set_metrics(HomeMetrics {
        height: 300.,
        ..METRICS
    });
    assert_eq!(home.scroll_offset(), bottom);
    // Taller: the scroll is clamped to the new bottom.
    home.set_metrics(HomeMetrics {
        height: 420.,
        ..METRICS
    });
    assert_eq!(home.scroll_offset(), 2. * METRICS.row_pitch - 420.);

    // Focus in place: a shorter window that would hide its row brings the
    // row back.
    home.set_metrics(METRICS);
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0
    }));
    home.scroll_by(-1_000.);
    home.set_metrics(HomeMetrics {
        height: 200.,
        ..METRICS
    });
    // The row is taller than the window, so its top is shown.
    assert_eq!(home.scroll_offset(), METRICS.row_pitch);
}

#[tokio::test]
async fn a_narrower_row_keeps_its_focused_card_in_view() {
    let now = fixture_now();
    let fixture = support::open(two_full_rows(now), None).await;
    let mut home = open_home(fixture.core(), now);
    let row = HomeRow::NextUp;
    assert!(home.set_focus(HomeFocus::Card { row, index: 3 }));
    let first = |home: &HomeScreen| {
        home.rows()
            .iter()
            .find(|view| view.kind == row)
            .unwrap()
            .first
    };
    assert_eq!(first(&home), 0., "four cards fit");

    let before = home.revision();
    // Two cards fit.
    home.set_metrics(HomeMetrics {
        width: 900.,
        ..METRICS
    });
    assert_ne!(home.revision(), before);
    assert_eq!(first(&home), 2., "the focused card is the last in view");

    // A card pressed while only partly in view is not in place, since a
    // press does not scroll: a narrowing that hides it only clamps.
    home.set_metrics(METRICS);
    home.scroll_row_by(row, -10_000.);
    assert!(home.set_focus(HomeFocus::Card { row, index: 4 }));
    assert_eq!(first(&home), 0., "the fifth card shows only in part");
    home.set_metrics(HomeMetrics {
        width: 900.,
        ..METRICS
    });
    assert_eq!(first(&home), 0.);
}

/// A shorter window that would leave only the heading of the focused card's
/// row in view brings the whole row back.
#[tokio::test]
async fn a_resize_that_would_leave_only_a_rows_heading_shows_its_card() {
    let now = fixture_now();
    let sided = |name: &str, at| (PLAIN, listing(at, &format!("{name} ‧ Rival FC")));
    let fixture = support::open(
        m3u(&[
            sided("Began FC", now - TimeDelta::minutes(10)),
            sided("Soon FC", now + TimeDelta::minutes(30)),
            sided("After FC", now + TimeDelta::hours(3)),
        ]),
        None,
    )
    .await;
    let mut home = open_home(fixture.core(), now);
    assert_eq!(
        kinds(&home),
        [HomeRow::StartedRecently, HomeRow::NextUp, HomeRow::Later]
    );
    home.set_toolbar(&[
        ToolbarFocus::Switch,
        ToolbarFocus::Search,
        ToolbarFocus::Sources,
    ]);
    let tall = HomeMetrics {
        height: 3. * METRICS.row_pitch,
        ..METRICS
    };
    home.set_metrics(tall);
    assert!(home.set_focus(HomeFocus::Card {
        row: HomeRow::Later,
        index: 0
    }));
    assert_eq!(home.scroll_offset(), 0.);
    // The third row starts just above the new bottom.
    let height = 2. * METRICS.row_pitch + 17.;
    home.set_metrics(HomeMetrics { height, ..METRICS });
    let offset = home.scroll_offset();
    let row = 2. * METRICS.row_pitch..3. * METRICS.row_pitch;
    assert!(
        offset <= row.start && offset + height >= row.end,
        "{offset}"
    );
}
