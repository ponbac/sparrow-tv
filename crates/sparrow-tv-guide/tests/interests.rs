mod support;

use chrono::{Local, NaiveDateTime};
use sparrow_core::Interest;
use sparrow_language::Language::{English, Swedish};
use sparrow_tv_guide::{
    home::{Home, Taste, Topic},
    interests::{EventsToday, InterestSection, Interests},
    now_focus::Direction::{Down, Left, Right, Up},
};

const CATALOG: &str = "#EXTM3U
#EXTINF:-1 group-title=\"Arena SE\",19:00 Tappara ‧ HIFK Arena SE 19/12
https://fixture.invalid/1.ts
#EXTINF:-1 group-title=\"Arena SE\",20:00 Frölunda ‧ Luleå Arena SE 19/12
https://fixture.invalid/2.ts
#EXTINF:-1 group-title=\"Arena SE\",20:15 Porto ‧ Benfica Arena SE 19/12
https://fixture.invalid/3.ts
#EXTINF:-1 group-title=\"Arena SE\",21:00 Golf: Fixture Open Arena SE 19/12
https://fixture.invalid/4.ts
#EXTINF:-1 group-title=\"Arena SE\",09:00 Luleå ‧ Frölunda Arena SE 20/12
https://fixture.invalid/5.ts
#EXTINF:-1 group-title=\"Arena SE\",02:00 Buffalo ‧ Detroit Arena SE 20/12
https://fixture.invalid/6.ts
";

async fn home(taste: Taste) -> Home {
    home_at(taste, "2026-12-19T18:00:00").await
}

async fn home_at(taste: Taste, now: &str) -> Home {
    let fixture = support::open(CATALOG.into(), None).await;
    let core = fixture.core();
    // Home tells the evening from the morning by the time of the device.
    let now: NaiveDateTime = now.parse().unwrap();
    let now = now.and_local_timezone(Local).unwrap();
    let generation = core.status().generation().unwrap();
    let mut home = Home::default();
    home.set_taste(taste);
    home.set_clock(now.to_utc());
    home.set_events(generation, core.sports_events(generation, &now).unwrap());
    home
}

fn taste(teams: &[&str], interests: &[(&str, Interest)]) -> Taste {
    let interests = interests.iter();
    Taste {
        teams: teams.iter().map(|&team| team.to_owned()).collect(),
        interests: interests
            .map(|&(key, i)| (Topic::from_key(key).unwrap(), i))
            .collect(),
        ..Taste::default()
    }
}

/// The rows of a section with how many events there are today.
fn rows(page: &Interests, home: &Home, section: InterestSection) -> Vec<(String, usize)> {
    let today = EventsToday::new(home);
    let (_, rows) = page.sections().find(|(s, _)| *s == section).unwrap();
    let rows = rows.iter();
    rows.map(|row| (row.name(English).to_owned(), row.events_today(&today)))
        .collect()
}

#[tokio::test]
async fn the_page_lists_the_known_what_is_on_today_and_what_was_chosen() {
    let home = home(taste(
        &["Frölunda HC", "Barcelona"],
        &[
            ("league/Football/Ligue 1", Interest::Hide),
            ("sport/Shooting", Interest::Hide),
        ],
    ))
    .await;
    let page = Interests::new(&home, English);
    let rows = |section| rows(&page, &home, section);
    // The match of tomorrow morning is not of today.
    let expected = [("Barcelona", 0), ("Frölunda HC", 1)];
    assert_eq!(
        rows(InterestSection::Teams),
        expected.map(|(n, c)| (n.to_owned(), c))
    );
    let hockey = rows(InterestSection::IceHockey);
    assert_eq!(hockey[0], ("Ice hockey".into(), 3));
    assert!(hockey.contains(&("Liiga".into(), 1)) && hockey.contains(&("SHL".into(), 1)));
    let football = rows(InterestSection::Football);
    assert!(
        football.contains(&("Primeira Liga".into(), 1)),
        "{football:?}"
    );
    assert!(football.contains(&("Ligue 1".into(), 0)));
    let others = rows(InterestSection::Others);
    assert!(others.contains(&("Golf".into(), 1)) && others.contains(&("Shooting".into(), 0)));
    // These are out of season for months.
    assert!(others.contains(&("Tennis".into(), 0)) && others.contains(&("Athletics".into(), 0)));
}

#[tokio::test]
async fn ok_goes_through_the_choices_and_a_team_stays_listed() {
    let mut home = home(taste(&["Barcelona"], &[])).await;
    let mut page = Interests::new(&home, English);
    let mut press = |page: &Interests| {
        let mut taste = home.taste().clone();
        page.activate(&taste).apply(&mut taste);
        home.prefer(taste);
        page.row().interest(home.taste())
    };
    assert_eq!(press(&page), None);
    assert_eq!(page.row().name(English), "Barcelona");
    assert_eq!(press(&page), Some(Interest::Follow));

    page.move_focus(Right, false);
    assert_eq!(page.row().name(English), "Football");
    assert_eq!(press(&page), Some(Interest::Follow));
    assert_eq!(press(&page), Some(Interest::Hide));
    // Its leagues go with it.
    page.move_focus(Down, false);
    assert_eq!(press(&page), Some(Interest::Follow));
    page.move_focus(Up, false);
    assert_eq!(press(&page), None);
}

#[tokio::test]
async fn a_choice_in_swedish_is_saved_under_the_english_name() {
    let home = home(Taste::default()).await;
    let mut page = Interests::new(&home, Swedish);
    let others = InterestSection::Others as usize;
    page.set_place((others, 0));
    while page.row().name(Swedish) != "Friidrott" {
        assert!(page.move_focus(Down, false));
    }
    let mut taste = Taste::default();
    page.activate(&taste).apply(&mut taste);
    let saved: Vec<_> = taste.interests.keys().map(Topic::key).collect();
    assert_eq!(saved, ["sport/Athletics"]);
}

#[tokio::test]
async fn the_page_counts_the_events_until_the_morning_and_not_only_what_home_shows() {
    let day = "2026-12-19T07:00:00";
    let home = home_at(Taste::default(), day).await;
    let page = Interests::new(&home, English);
    let hockey = rows(&page, &home, InterestSection::IceHockey);
    // A match late at night is of this day, and one of the next morning is not.
    assert!(hockey.contains(&("NHL".into(), 1)), "{hockey:?}");
    assert_eq!(hockey[0], ("Ice hockey".into(), 3));
}

#[tokio::test]
async fn arrows_reach_every_row_in_columns_and_below_each_other() {
    let home = home(Taste::default()).await;
    let mut page = Interests::new(&home, English);
    // Without a team that section has nothing to go to.
    assert_eq!(page.row().name(English), "Football");
    assert!(!page.move_focus(Left, false) && !page.move_focus(Up, false));
    while page.move_focus(Down, false) {}
    let last = page.place();
    assert_eq!(last.0, InterestSection::Football as usize);
    // The next column can be shorter.
    page.move_focus(Right, false);
    assert_eq!(page.row().name(English), "NHL");
    assert!(page.move_focus(Right, false) && !page.move_focus(Right, false));

    page.set_place((InterestSection::Football as usize, 0));
    let mut reached = 1;
    while page.move_focus(Down, true) {
        reached += 1;
    }
    let all: usize = page.sections().map(|(_, rows)| rows.len()).sum();
    assert_eq!(reached, all);
    while page.move_focus(Up, true) {
        reached -= 1;
    }
    assert_eq!(reached, 1);
}
