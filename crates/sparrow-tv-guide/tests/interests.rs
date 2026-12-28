mod support;

use chrono::DateTime;
use sparrow_tv_guide::{
    home::{Home, Interest, Taste},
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
";

async fn home(taste: Taste) -> Home {
    let fixture = support::open(CATALOG.into(), None).await;
    let core = fixture.core();
    let now = DateTime::parse_from_rfc3339("2026-12-19T18:00:00+01:00").unwrap();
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
        interests: interests.map(|&(key, i)| (key.to_owned(), i)).collect(),
        ..Taste::default()
    }
}

/// The rows of a section with how many events there are today.
fn rows(page: &Interests, home: &Home, section: InterestSection) -> Vec<(String, usize)> {
    let today = EventsToday::new(home);
    let (_, rows) = page.sections().find(|(s, _)| *s == section).unwrap();
    let rows = rows.iter();
    rows.map(|row| (row.name.clone(), row.events_today(&today)))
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
    let page = Interests::new(&home);
    let rows = |section| rows(&page, &home, section);
    // The match of tomorrow morning is not of today.
    let expected = [("Barcelona", 0), ("Frölunda HC", 1)];
    assert_eq!(
        rows(InterestSection::Teams),
        expected.map(|(n, c)| (n.to_owned(), c))
    );
    let hockey = rows(InterestSection::IceHockey);
    assert_eq!(hockey[0], ("All ice hockey".into(), 2));
    assert!(hockey.contains(&("Liiga".into(), 1)) && hockey.contains(&("SHL".into(), 1)));
    let football = rows(InterestSection::Football);
    assert!(
        football.contains(&("Primeira Liga".into(), 1)),
        "{football:?}"
    );
    assert!(football.contains(&("Ligue 1".into(), 0)));
    let others = rows(InterestSection::Others);
    assert!(others.contains(&("Golf".into(), 1)) && others.contains(&("Shooting".into(), 0)));
}

#[tokio::test]
async fn ok_goes_through_the_choices_and_a_team_stays_listed() {
    let mut home = home(taste(&["Barcelona"], &[])).await;
    let mut page = Interests::new(&home);
    let mut press = |page: &Interests| {
        let mut taste = home.taste().clone();
        page.activate(&taste).apply(&mut taste);
        home.prefer(taste);
        page.row().interest(home.taste())
    };
    assert_eq!(press(&page), None);
    assert_eq!(page.row().name, "Barcelona");
    assert_eq!(press(&page), Some(Interest::Follow));

    page.move_focus(Right, false);
    assert_eq!(page.row().name, "All football");
    assert_eq!(press(&page), Some(Interest::Follow));
    assert_eq!(press(&page), Some(Interest::Hide));
    // Its leagues go with it, until one has a choice of its own.
    page.move_focus(Down, false);
    let hidden_with = |page: &Interests, home: &Home| {
        let sport = page.row().hidden_with(home.taste());
        sport.map(str::to_owned)
    };
    assert_eq!(hidden_with(&page, &home).as_deref(), Some("Football"));
}

#[tokio::test]
async fn arrows_reach_every_row_in_columns_and_below_each_other() {
    let home = home(Taste::default()).await;
    let mut page = Interests::new(&home);
    // Without a team that section has nothing to go to.
    assert_eq!(page.row().name, "All football");
    assert!(!page.move_focus(Left, false) && !page.move_focus(Up, false));
    while page.move_focus(Down, false) {}
    let last = page.place();
    assert_eq!(last.0, InterestSection::Football as usize);
    // The next column can be shorter.
    page.move_focus(Right, false);
    assert_eq!(page.row().name, "NHL");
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
