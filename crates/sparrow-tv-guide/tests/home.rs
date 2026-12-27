mod support;

use std::collections::HashSet;

use chrono::{DateTime, FixedOffset, TimeDelta};
use sparrow_tv_guide::{
    home::{Home, HomeAction, HomeFocus, HomeIntent, HomeItem, HomeRow, HomeTab, Taste},
    now_focus::Direction::{Down, Left, Right, Up},
};

const CATALOG: &str = "#EXTM3U
#EXTINF:-1 group-title=\"Arena SE\",19:00 Dortmund ‧ Leverkusen Arena SE 19/12
https://fixture.invalid/1.ts
#EXTINF:-1 group-title=\"Arena SE\",20:00 Liverpool ‧ Chelsea Arena SE 19/12
https://fixture.invalid/2.ts
#EXTINF:-1 group-title=\"Kampen SE\",20:00 Liverpool ‧ Chelsea Kampen SE 19/12
https://fixture.invalid/3.ts
#EXTINF:-1 group-title=\"Kampen SE\",20:00 Malmö FF ‧ AIK Kampen SE 19/12
https://fixture.invalid/4.ts
#EXTINF:-1 group-title=\"Arena SE\",21:00 Barcelona ‧ Sevilla Arena SE 19/12
https://fixture.invalid/5.ts
#EXTINF:-1 group-title=\"Arena SE\",23:00 Inter ‧ Roma Arena SE 19/12
https://fixture.invalid/6.ts
#EXTINF:-1 group-title=\"News\",News SE
https://fixture.invalid/7.ts
";

fn clock(time: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-12-19T{time}:00+01:00")).unwrap()
}

async fn home_at(time: &str) -> Home {
    home_with(CATALOG, time).await
}

async fn home_with(catalog: &str, time: &str) -> Home {
    let fixture = support::open(catalog.into(), None).await;
    let core = fixture.core();
    let generation = core.status().generation().unwrap();
    let mut home = Home::default();
    home.set_clock(clock(time).to_utc());
    let events = core.sports_events(generation, &clock(time)).unwrap();
    home.set_events(generation, events);
    home
}

fn title(home: &Home, item: Option<HomeItem>) -> &str {
    match item {
        Some(HomeItem::Event(index)) => &home.events()[index].title,
        other => panic!("an event, not {other:?}"),
    }
}

fn row(home: &Home, row: HomeRow) -> Vec<&str> {
    (0..home.len(row))
        .map(|index| title(home, home.item(row, index)))
        .collect()
}

fn follow(team: &str) -> Taste {
    Taste {
        teams: HashSet::from([team.to_owned()]),
        ..Taste::default()
    }
}

#[tokio::test]
async fn home_opens_on_the_match_that_most_people_or_this_viewer_would_watch() {
    let mut home = home_at("20:30").await;
    assert_eq!(title(&home, home.selected()), "Liverpool ‧ Chelsea");
    assert_eq!(home.focus(), HomeFocus::Action(0));
    let later = ["Barcelona ‧ Sevilla", "Inter ‧ Roma"];
    assert_eq!(row(&home, HomeRow::Later), later);

    home.set_taste(follow("Malmö FF"));
    assert_eq!(title(&home, home.selected()), "Malmö FF ‧ AIK");
    assert_eq!(row(&home, HomeRow::Live)[0], "Malmö FF ‧ AIK");

    // A followed team that plays soon goes before everything that is on.
    home.set_taste(follow("Barcelona"));
    assert_eq!(title(&home, home.selected()), "Barcelona ‧ Sevilla");
}

#[tokio::test]
async fn a_quiet_morning_shows_the_best_match_of_the_evening() {
    let catalog = "#EXTM3U
#EXTINF:-1 group-title=\"Arena SE\",12:00 Highlights Arena SE 19/12
https://fixture.invalid/1.ts
#EXTINF:-1 group-title=\"Arena SE\",12:30 [U16 Cup] Frölunda ‧ Färjestad Arena SE 19/12
https://fixture.invalid/2.ts
#EXTINF:-1 group-title=\"Arena SE\",21:00 Barcelona ‧ Sevilla Arena SE 19/12
https://fixture.invalid/3.ts
";
    let home = home_with(catalog, "10:00").await;
    // What only one service shows, without a known first team, is left to the Guide.
    assert_eq!(row(&home, HomeRow::Later), ["Barcelona ‧ Sevilla"]);
    assert_eq!(title(&home, home.selected()), "Barcelona ‧ Sevilla");

    let only_minor = catalog
        .split("#EXTINF:-1 group-title=\"Arena SE\",21")
        .next();
    let home = home_with(only_minor.unwrap(), "10:00").await;
    let later = ["Highlights", "Frölunda ‧ Färjestad"];
    assert_eq!(row(&home, HomeRow::Later), later);
}

#[tokio::test]
async fn a_live_match_goes_before_a_bigger_one_that_starts_in_hours() {
    let mut catalog = "#EXTM3U\n".to_owned();
    for (group, listed) in [
        ("Arena SE", "15:00 Coventry ‧ Chelsea"),
        ("Arena SE", "17:30 Man United ‧ Nottingham Forest"),
        ("Kampen SE", "17:30 Man United ‧ Nottingham Forest"),
        ("Extra SE", "17:30 Man United ‧ Nottingham Forest"),
    ] {
        catalog += &format!(
            "#EXTINF:-1 group-title=\"{group}\",{listed} {group} 19/12\nhttps://fixture.invalid/{}.ts\n",
            catalog.len()
        );
    }
    let mut home = home_with(&catalog, "15:10").await;
    assert_eq!(title(&home, home.selected()), "Coventry ‧ Chelsea");
    home.set_clock(clock("17:05").to_utc());
    let next = "Man United ‧ Nottingham Forest";
    assert_eq!(title(&home, home.selected()), next);
}

#[tokio::test]
async fn a_followed_team_goes_before_a_match_that_every_service_shows() {
    let mut catalog = "#EXTM3U\n".to_owned();
    let mut list = |group: &str, listed: &str| {
        catalog += &format!(
            "#EXTINF:-1 group-title=\"{group}\",{listed} {group} 19/12\nhttps://fixture.invalid/{}.ts\n",
            catalog.len()
        );
    };
    list("Arena SE", "19:00 Malmö FF ‧ AIK");
    list("Arena SE", "23:00 Barcelona ‧ Sevilla");
    for service in 0..60 {
        list(&format!("Kampen{service} SE"), "20:30 Liverpool ‧ Chelsea");
    }
    let mut home = home_with(&catalog, "20:40").await;
    assert_eq!(title(&home, home.selected()), "Liverpool ‧ Chelsea");

    // Even in its last minutes.
    home.set_taste(follow("Malmö FF"));
    assert_eq!(title(&home, home.selected()), "Malmö FF ‧ AIK");
    assert_eq!(row(&home, HomeRow::Live)[0], "Malmö FF ‧ AIK");

    // One that is hours away leaves room for the big match until then.
    home.set_taste(follow("Barcelona"));
    assert_eq!(title(&home, home.selected()), "Liverpool ‧ Chelsea");
    home.set_clock(clock("21:00").to_utc());
    assert_eq!(title(&home, home.selected()), "Barcelona ‧ Sevilla");
}

#[tokio::test]
async fn what_starts_soon_is_shown_however_many_big_matches_follow() {
    let mut catalog = "#EXTM3U\n".to_owned();
    let mut list = |group: &str, listed: &str| {
        catalog += &format!(
            "#EXTINF:-1 group-title=\"{group}\",{listed} {group} 19/12\nhttps://fixture.invalid/{}.ts\n",
            catalog.len()
        );
    };
    list("Arena SE", "13:30 Alpint (D) Slalom");
    list("Kampen SE", "13:30 Alpint (D) Slalom");
    let clubs = [
        "Arsenal",
        "Chelsea",
        "Liverpool",
        "Everton",
        "Fulham",
        "Inter",
        "Juventus",
        "Roma",
        "Lazio",
        "Napoli",
        "Milan",
        "Torino",
        "Dortmund",
        "Leipzig",
    ];
    for club in clubs {
        for service in ["Arena SE", "Kampen SE", "Extra SE"] {
            list(service, &format!("21:00 {club} ‧ Hamnens IK"));
        }
    }
    list("Arena SE", "23:00 Malmö FF ‧ AIK");
    let mut home = home_with(&catalog, "13:20").await;
    let slalom = "Alpint (D) Slalom";
    assert_eq!(row(&home, HomeRow::Later)[0], slalom);
    assert_eq!(home.len(HomeRow::Later), 12);
    assert!(!row(&home, HomeRow::Later).contains(&"Malmö FF ‧ AIK"));

    home.set_taste(follow("Malmö FF"));
    let later = row(&home, HomeRow::Later);
    assert_eq!((later[0], later[11]), (slalom, "Malmö FF ‧ AIK"));
}

#[tokio::test]
async fn earlier_viewing_lifts_sports_and_clubs_that_are_in_no_table() {
    let catalog = "#EXTM3U
#EXTINF:-1 group-title=\"Arena SE\",20:00 Alpint (D) Slalom Arena SE 19/12
https://fixture.invalid/1.ts
#EXTINF:-1 group-title=\"Arena SE\",22:00 Alpint (H) Super-G Arena SE 19/12
https://fixture.invalid/2.ts
#EXTINF:-1 group-title=\"Arena SE\",20:00 Hamnens IK ‧ Uddens HC Arena SE 19/12
https://fixture.invalid/3.ts
#EXTINF:-1 group-title=\"Arena SE\",22:00 Strandens BK ‧ Hamnens IK Arena SE 19/12
https://fixture.invalid/4.ts
#EXTINF:-1 group-title=\"Arena SE\",22:00 Arsenal ‧ Chelsea Arena SE 19/12
https://fixture.invalid/5.ts
";
    let mut home = home_with(catalog, "20:30").await;
    assert_eq!(row(&home, HomeRow::Later), ["Arsenal ‧ Chelsea"]);

    for (watched, next) in [
        ("Alpint (D) Slalom", "Alpint (H) Super-G"),
        ("Hamnens IK ‧ Uddens HC", "Strandens BK ‧ Hamnens IK"),
    ] {
        let event = home.events().iter().find(|event| event.title == watched);
        let habits = home.habits(event.unwrap().ways[0].channel.id());
        home.set_taste(Taste {
            minutes: habits.into_iter().map(|habit| (habit, 90.)).collect(),
            ..Taste::default()
        });
        let later = row(&home, HomeRow::Later);
        assert!(later.contains(&next), "{next} in {later:?}");
        assert_eq!(later.len(), 2);
    }
}

#[tokio::test]
async fn earlier_viewing_lifts_the_same_teams_and_competitions() {
    let mut home = home_at("20:30").await;
    let watched = home
        .events()
        .iter()
        .find(|event| event.title == "Dortmund ‧ Leverkusen")
        .unwrap();
    let habits = home.habits(watched.ways[0].channel.id());
    // Tomorrow this Channel shows another match, so it is no habit itself.
    assert_eq!(
        habits,
        [
            "team/Borussia Dortmund",
            "team/Bayer Leverkusen",
            "competition/Bundesliga"
        ]
    );
    assert_eq!(row(&home, HomeRow::Live)[0], "Liverpool ‧ Chelsea");

    home.set_taste(Taste {
        minutes: habits.into_iter().map(|habit| (habit, 90.)).collect(),
        ..Taste::default()
    });
    assert_eq!(row(&home, HomeRow::Live)[0], "Dortmund ‧ Leverkusen");
}

#[tokio::test]
async fn the_remote_reaches_everything_and_a_later_match_offers_its_services_first() {
    let mut home = home_at("20:30").await;
    assert!(home.move_focus(Up));
    assert_eq!(home.focus(), HomeFocus::Tab(HomeTab::Home));
    assert!(!home.move_focus(Left) && !home.move_focus(Up));
    assert!(home.move_focus(Right));
    assert_eq!(home.activate(), HomeIntent::Open(HomeTab::Guide));

    home.move_focus(Down);
    home.move_focus(Down);
    home.move_focus(Right);
    assert_eq!(home.focus(), HomeFocus::Card(HomeRow::Live, 1));
    let selected = home.selected();
    assert_eq!(selected, home.item(HomeRow::Live, 1));
    assert!(matches!(
        home.activate(),
        HomeIntent::Act(HomeAction::Watch { .. })
    ));

    home.move_focus(Down);
    assert_eq!(home.focus(), HomeFocus::Card(HomeRow::Later, 0));
    assert_eq!(home.activate(), HomeIntent::None);
    assert_eq!(home.focus(), HomeFocus::Action(0));
    assert_eq!(title(&home, home.selected()), "Barcelona ‧ Sevilla");

    home.move_focus(Down);
    // The row remembers its card.
    assert_eq!(home.focus(), HomeFocus::Card(HomeRow::Live, 1));
    assert_eq!(home.selected(), selected);
}

#[tokio::test]
async fn a_match_that_starts_keeps_the_focus_and_one_that_ends_goes_away() {
    let mut home = home_at("20:50").await;
    home.set_focus(HomeFocus::Card(HomeRow::Later, 0));

    home.set_clock(clock("21:00").to_utc());
    let HomeFocus::Card(HomeRow::Live, index) = home.focus() else {
        panic!("still on the card, not {:?}", home.focus())
    };
    let focused = home.item(HomeRow::Live, index);
    assert_eq!(title(&home, focused), "Barcelona ‧ Sevilla");
    assert_eq!(home.selected(), focused);
    assert!(!row(&home, HomeRow::Live).contains(&"Dortmund ‧ Leverkusen"));

    // Nothing on Home leads to a match that is over.
    home.set_focus(HomeFocus::Action(0));
    home.set_clock(clock("23:30").to_utc());
    assert_eq!(title(&home, home.selected()), "Inter ‧ Roma");

    home.set_clock(clock("21:00").to_utc() + TimeDelta::days(1));
    assert!(!home.is_available());
}

#[tokio::test]
async fn a_new_catalog_leaves_the_focus_on_the_same_action() {
    let mut home = home_at("20:30").await;
    let action = |home: &Home| match home.focus() {
        HomeFocus::Action(index) => home.actions().swap_remove(index),
        other => panic!("an action, not {other:?}"),
    };
    home.set_focus(HomeFocus::Action(2));
    let focused = action(&home);
    assert!(matches!(focused, HomeAction::Follow { .. }));

    let mut events = home.events().to_vec();
    for event in &mut events {
        event.ways.truncate(1);
    }
    home.set_events(home.generation().unwrap(), events);
    assert_eq!(action(&home), focused);
}

#[tokio::test]
async fn services_in_hidden_groups_come_last() {
    let mut home = home_at("20:30").await;
    let services = |home: &Home| -> Vec<String> {
        let label = |action| match action {
            HomeAction::Watch { label, .. } => Some(label),
            HomeAction::Follow { .. } => None,
        };
        home.actions().into_iter().filter_map(label).collect()
    };
    assert_eq!(services(&home), ["Arena SE", "Kampen SE"]);
    home.set_hidden_groups(&HashSet::from(["Arena SE".to_owned()]));
    assert_eq!(services(&home), ["Kampen SE", "Arena SE"]);
}
