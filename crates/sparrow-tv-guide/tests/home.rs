mod support;

use std::collections::HashSet;

use chrono::{DateTime, FixedOffset, TimeDelta};
use sparrow_core::ChannelId;
use sparrow_core::Interest;
use sparrow_tv_guide::{
    home::{
        Home, HomeAction, HomeFocus, HomeIntent, HomeItem, HomeRow, HomeSection, HomeShape,
        HomeTab, Taste, Topic,
    },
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

/// A playlist with one Channel for each service and event.
fn listed(events: &[(&str, &[&str])]) -> String {
    let mut catalog = "#EXTM3U\n".to_owned();
    for (event, services) in events {
        for service in *services {
            catalog += &format!(
                "#EXTINF:-1 group-title=\"{service}\",{event} {service} 19/12\nhttps://fixture.invalid/{}.ts\n",
                catalog.len()
            );
        }
    }
    catalog
}

fn event(home: &Home, title: &str) -> usize {
    let mut events = home.events().iter();
    events.position(|event| event.title == title).unwrap()
}

fn card(home: &Home, title: &str) -> HomeFocus {
    HomeFocus::Card(HomeItem::Event(event(home, title)))
}

fn focused(home: &Home) -> &str {
    match home.focus() {
        HomeFocus::Card(item) => title(home, Some(item)),
        other => panic!("a card, not {other:?}"),
    }
}

/// The names of the Channels to choose from.
fn services(home: &Home, title: &str) -> Vec<String> {
    let label = |action| match action {
        HomeAction::Watch { label, .. } => Some(label),
        HomeAction::Follow { .. } => None,
    };
    let choices = home.choices(event(home, title));
    choices.into_iter().filter_map(label).collect()
}

/// Lets a Channel for this event play, the best one first.
fn play(home: &mut Home, title: &str, way: usize) {
    let way = &home.events()[event(home, title)].ways[way];
    let channel = way.channel.id().clone();
    home.set_playing(vec![channel]);
}

/// A Channel that no event has.
fn unlisted(home: &Home) -> ChannelId {
    let known = home.events()[0].ways[0].channel.id().as_str();
    let end = if known.ends_with('0') { "1" } else { "0" };
    ChannelId::parse(format!("{}{end}", &known[..known.len() - 1])).unwrap()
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
    assert_eq!(focused(&home), "Liverpool ‧ Chelsea");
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
async fn a_round_of_a_small_league_is_left_to_the_guide() {
    let two = ["Arena SE", "Kampen SE"];
    let catalog = listed(&[
        ("18:30 Ilves ‧ Tappara", &["Arena SE"]),
        ("18:30 [SM-liiga] Lukko ‧ Ässät", &two),
        ("18:30 Hamnens IK ‧ Uddens HC", &two),
        ("17:30 Strandens BK ‧ Vikens HC", &two),
        ("18:30 Alpint (D) Slalom", &two),
        ("18:30 Sverige ‧ Finland", &["Arena SE"]),
        ("20:00 [Copa del Rey] Barcelona ‧ Sevilla", &["Arena SE"]),
        ("21:00 Liverpool ‧ Chelsea", &SERVICES),
    ]);
    let mut home = home_with(&catalog, "18:00").await;
    let mut later = row(&home, HomeRow::Later);
    later.sort_unstable();
    let shown = [
        "Alpint (D) Slalom",
        "Barcelona ‧ Sevilla",
        "Liverpool ‧ Chelsea",
        "Sverige ‧ Finland",
    ];
    assert_eq!(later, shown);
    assert_eq!(home.len(HomeRow::Live), 0);

    home.set_taste(follow("Tappara"));
    let later = row(&home, HomeRow::Later);
    assert!(later.contains(&"Ilves ‧ Tappara") && !later.contains(&"Lukko ‧ Ässät"));
}

#[tokio::test]
async fn a_known_name_alone_does_not_make_an_event_big() {
    let one = ["Arena SE"];
    let catalog = listed(&[
        // A junior tournament with a national team, with and without the sport.
        ("20:00 Hungary ‧ Hamnens IK", &one),
        ("20:00 Ishockey: Norge ‧ Uddens HC", &one),
        ("20:00 Sverige ‧ Finland", &one),
        // Football or hockey, but certainly two clubs.
        ("20:00 AIK ‧ Kalmar", &one),
        // Its handball team, for all that this says.
        ("20:00 Dalens HK ‧ Hammarby", &one),
        ("20:00 Fotboll: Malmö FF ‧ Vikens BK", &one),
        ("20:00 Biljard: Hamnen Open", &one),
        ("20:00 Golf: Fixture Open", &one),
        ("20:00 Fjordens Open", &["Arena SE", "Kampen SE"]),
        ("21:00 Liverpool ‧ Chelsea", &SERVICES),
    ]);
    let mut home = home_with(&catalog, "18:00").await;
    let mut events = home.events().to_vec();
    for event in events.iter_mut().filter(|event| event.sides.is_none()) {
        if event.ways.len() == 1 {
            // An ordinary Channel shows it too.
            event.appeal += 1;
        }
    }
    home.set_events(home.generation().unwrap(), events);

    let mut later = row(&home, HomeRow::Later);
    later.sort_unstable();
    let shown = [
        "AIK ‧ Kalmar",
        "Fjordens Open",
        "Golf: Fixture Open",
        "Liverpool ‧ Chelsea",
        "Malmö FF ‧ Vikens BK",
        "Sverige ‧ Finland",
    ];
    assert_eq!(later, shown);
}

#[tokio::test]
async fn a_round_that_starts_soon_leaves_room_for_others_and_the_evening() {
    let four = ["Arena SE", "Kampen SE", "Extra SE", "Final SE"];
    // A small league that has many viewers today.
    let mut round = Vec::from([
        "Ilves ‧ Tappara",
        "Lukko ‧ Ässät",
        "Jukurit ‧ Kärpät",
        "HIFK ‧ JYP",
        "KalPa ‧ KooKoo",
        "Pelicans ‧ SaiPa",
    ]);
    let others = [
        "Uddens",
        "Vikens",
        "Strandens",
        "Fjordens",
        "Bergens",
        "Dalens",
    ];
    let others = others.map(|name| format!("{name} HC ‧ Hamnens IK"));
    round.extend(others.iter().map(String::as_str));
    let round: Vec<_> = round.iter().map(|sides| format!("14:00 {sides}")).collect();
    let clubs = [
        "Inter", "Juventus", "Roma", "Lazio", "Napoli", "Milan", "Torino",
    ];
    let evening = clubs.map(|club| format!("20:45 {club} ‧ Hamnens IK"));
    let mut events: Vec<(&str, &[&str])> = vec![
        ("13:30 Alpint (D) Slalom", &four[..2]),
        ("13:45 Sverige ‧ Finland", &four[..1]),
    ];
    events.extend(round.iter().map(|event| (&**event, &four[..3])));
    events.extend(evening.iter().map(|event| (&**event, &four[..])));

    let home = home_with(&listed(&events), "13:20").await;
    let later = row(&home, HomeRow::Later);
    assert_eq!(later[..2], ["Alpint (D) Slalom", "Sverige ‧ Finland"]);
    let of = |events: &[String]| {
        let shown = |title: &&&str| events.iter().any(|event| event.ends_with(**title));
        later.iter().filter(shown).count()
    };
    assert_eq!((of(&round), of(&evening)), (5, 5));
}

#[tokio::test]
async fn two_sessions_of_a_tournament_take_one_large_place() {
    let darts = "World Darts Championship";
    let four = ["Arena SE", "Kampen SE", "Extra SE", "Final SE"];
    let catalog = listed(&[
        ("13:00 World Darts Championship", &four[..2]),
        ("19:00 World Darts Championship", &four),
        ("20:00 Barcelona ‧ Sevilla", &four),
    ]);
    let mut home = home_with(&catalog, "14:40").await;
    home.set_shape(HomeShape::Page {
        columns: 3,
        stage: true,
    });
    assert_eq!(large(&home), ["Barcelona ‧ Sevilla", darts]);
    assert_eq!(home.cells().len(), 3);

    // The evening is the large one when the viewer plays the afternoon.
    home.move_focus(Right);
    play(&mut home, darts, 0);
    assert_eq!(large(&home), [darts, "Barcelona ‧ Sevilla"]);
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

const SERVICES: [&str; 3] = ["Arena SE", "Kampen SE", "Extra SE"];

/// Football at these times.
fn matches(times: &[&str]) -> String {
    const CLUBS: [&str; 16] = [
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
        "Barcelona",
        "Sevilla",
    ];
    let names = times.iter().enumerate().map(|(index, time)| {
        let away = CLUBS[(index + index / 16 + 1) % 16];
        format!("{time} {} ‧ {away}", CLUBS[index % 16])
    });
    let names: Vec<_> = names.collect();
    let events: Vec<_> = names.iter().map(|name| (&**name, &SERVICES[..])).collect();
    listed(&events)
}

/// Every item that the arrow keys lead to.
fn reached(home: &mut Home) -> HashSet<HomeItem> {
    let mut found = HashSet::new();
    let mut next = vec![home.focus()];
    while let Some(focus) = next.pop() {
        let HomeFocus::Card(item) = focus else {
            continue;
        };
        if found.insert(item) {
            for direction in [Up, Down, Left, Right] {
                home.set_focus(focus);
                home.move_focus(direction);
                next.push(home.focus());
            }
        }
    }
    found
}

fn page(columns: usize) -> HomeShape {
    HomeShape::Page {
        columns,
        stage: false,
    }
}

#[tokio::test]
async fn down_from_the_right_feature_visits_a_full_width_live_row() {
    let events = matches(&[
        "14:00", "14:00", "14:00", "14:00", "18:00", "18:30", "19:00",
    ]);
    let mut home = home_with(&events, "14:40").await;
    home.set_shape(page(3));
    let live = home.shelves()[0][0].items[0];
    assert_eq!(home.shelves()[0][0].items.len(), 1);
    home.set_focus(HomeFocus::Card(home.cells()[2].item));
    assert!(home.move_focus(Down));
    assert_eq!(home.focus(), HomeFocus::Card(live));
}

#[tokio::test]
async fn every_item_has_one_place_and_the_arrows_reach_it() {
    let morning = ["15:00", "18:30"];
    let evening = [
        "14:00", "14:30", "13:30", "13:45", "15:00", "15:30", "17:30", "18:00", "20:00", "21:00",
    ];
    let mut busy = vec!["14:00"; 20];
    busy.extend(["15:00"; 12]);
    for times in [&morning[..], &evening, &busy] {
        let mut home = home_with(&matches(times), "14:40").await;
        for shape in [page(3), page(2), page(1), HomeShape::Over] {
            home.set_shape(shape);
            let items: HashSet<_> = home.cells().iter().map(|cell| cell.item).collect();
            let count = home.len(HomeRow::Live) + home.len(HomeRow::Later);
            assert_eq!((items.len(), home.cells().len()), (count, count));
            if shape == HomeShape::Over {
                // Nothing plays, so nothing has the focus yet.
                home.set_focus(HomeFocus::Card(home.cells()[0].item));
            }
            assert_eq!(reached(&mut home), items, "{shape:?} with {count}");
            for (index, a) in home.cells().iter().enumerate() {
                for b in &home.cells()[..index] {
                    let apart = a.x.end <= b.x.start
                        || b.x.end <= a.x.start
                        || a.y.end <= b.y.start
                        || b.y.end <= a.y.start;
                    assert!(apart, "{a:?} and {b:?}");
                }
            }
        }
    }
}

#[tokio::test]
async fn the_remote_moves_by_what_is_in_view() {
    let mut home = home_at("20:30").await;
    assert!(home.move_focus(Up));
    assert_eq!(home.focus(), HomeFocus::Tab(HomeTab::Home));
    assert!(!home.move_focus(Left) && !home.move_focus(Up));
    assert!(home.move_focus(Right));
    assert_eq!(home.activate(), HomeIntent::Open(HomeTab::Guide));
    home.move_focus(Down);
    assert_eq!(focused(&home), "Liverpool ‧ Chelsea");

    // The lead with two others beside it, and below them what is on, then tonight.
    let sections = home.shelves()[0].iter().map(|block| block.section);
    assert!(sections.eq([HomeSection::Now, HomeSection::Tonight]));
    let side = [&home.cells()[1], &home.cells()[2]].map(|cell| cell.item);
    home.move_focus(Right);
    assert_eq!(home.focus(), HomeFocus::Card(side[0]));
    home.move_focus(Down);
    assert_eq!(home.focus(), HomeFocus::Card(side[1]));
    home.move_focus(Left);
    assert_eq!(focused(&home), "Liverpool ‧ Chelsea");
    home.move_focus(Down);
    let below = home.shelves()[0][0].items[0];
    assert_eq!(home.focus(), HomeFocus::Card(below));
    // The large match is not the one that the viewer walked to.
    assert_eq!(title(&home, home.selected()), "Liverpool ‧ Chelsea");
    assert!(!home.move_focus(Down));
}

#[tokio::test]
async fn a_live_match_plays_and_a_later_one_opens_its_choices() {
    let mut home = home_at("20:30").await;
    home.set_focus(card(&home, "Dortmund ‧ Leverkusen"));
    let live = &home.events()[event(&home, "Dortmund ‧ Leverkusen")];
    let watch = HomeIntent::Watch {
        item: HomeItem::Event(event(&home, "Dortmund ‧ Leverkusen")),
        channel: live.ways[0].channel.id().clone(),
    };
    assert_eq!(home.activate(), watch);

    let later = card(&home, "Barcelona ‧ Sevilla");
    home.set_focus(later);
    assert_eq!(home.activate(), HomeIntent::None);
    assert_eq!(home.opened(), Some(event(&home, "Barcelona ‧ Sevilla")));
    // Its only Channel is made for the match, so there is just a team to follow.
    assert_eq!(home.focus(), HomeFocus::Choice(0));
    assert!(matches!(home.activate(), HomeIntent::Follow { .. }));
    assert!(!home.move_focus(Down) && !home.move_focus(Up));
    assert!(home.close() && !home.close());
    assert_eq!(home.focus(), later);
}

#[tokio::test]
async fn channels_made_for_a_match_open_ten_minutes_before_it() {
    let mut home = home_with(
        &listed(&[("21:00 Barcelona ‧ Sevilla", &SERVICES)]),
        "20:30",
    )
    .await;
    let mut events = home.events().to_vec();
    // One ordinary Channel after two that are made for the match.
    events[0].ways[2].dedicated = false;
    home.set_events(home.generation().unwrap(), events);
    let match_ = "Barcelona ‧ Sevilla";
    let opens = |home: &Home| home.opens(&home.events()[0]);

    home.set_clock(clock("20:49").to_utc());
    assert_eq!(services(&home, match_).len(), 1);
    assert_eq!(opens(&home), Some(clock("20:50").to_utc()));

    // The focus stays on the team when Channels appear in front of it.
    home.set_focus(card(&home, match_));
    home.activate();
    home.move_focus(Right);
    let action = |home: &Home| match home.focus() {
        HomeFocus::Choice(index) => home.choices(0).swap_remove(index),
        other => panic!("a choice, not {other:?}"),
    };
    let team = action(&home);
    assert!(matches!(team, HomeAction::Follow { .. }));
    for time in ["20:50", "21:00"] {
        home.set_clock(clock(time).to_utc());
        assert_eq!(services(&home, match_).len(), 3);
        assert_eq!(opens(&home), None);
        assert_eq!(action(&home), team);
    }

    home.set_clock(clock("23:30").to_utc());
    assert_eq!(home.opened(), None);
}

#[tokio::test]
async fn a_match_with_many_channels_still_offers_an_ordinary_one() {
    let names = ["A1 SE", "B2 SE", "C3 SE", "D4 SE", "E5 SE", "F6 SE"];
    let catalog = listed(&[("20:00 Barcelona ‧ Sevilla", &names)]);
    let mut home = home_with(&catalog, "20:30").await;
    let mut events = home.events().to_vec();
    events[0].ways[5].dedicated = false;
    home.set_events(home.generation().unwrap(), events);
    let label = |home: &Home, way: usize| home.events()[0].ways[way].label.clone();
    let expected = [0, 1, 2, 5].map(|way| label(&home, way));
    assert_eq!(services(&home, "Barcelona ‧ Sevilla"), expected);
    // What plays is among them once, whatever it is.
    for way in 0..6 {
        play(&mut home, "Barcelona ‧ Sevilla", way);
        let mut expected = expected.to_vec();
        if !expected.contains(&label(&home, way)) {
            expected.push(label(&home, way));
        }
        assert_eq!(services(&home, "Barcelona ‧ Sevilla"), expected);
        assert_eq!(marked(&home), [label(&home, way)]);
    }
}

/// The Channels of the first event that are marked as playing.
fn marked(home: &Home) -> Vec<String> {
    let label = |action| match action {
        HomeAction::Watch {
            label,
            playing: true,
            ..
        } => Some(label),
        _ => None,
    };
    home.choices(0).into_iter().filter_map(label).collect()
}

#[tokio::test]
async fn another_quality_of_what_plays_is_still_a_choice() {
    let catalog = listed(&[("20:00 Barcelona ‧ Sevilla", &["Arena SE", "Kampen SE"])]);
    let mut home = home_with(&catalog, "20:30").await;
    let ways = home.events()[0].ways.clone();
    let [first, second] = [0, 1].map(|way| ways[way].channel.id().clone());
    // Both are the same Channel, and the second one plays.
    home.set_playing(vec![second.clone(), first.clone()]);
    assert_eq!(marked(&home), [ways[1].label.clone()]);
    assert_eq!(home.choose(1), HomeIntent::AlreadyPlaying);
    assert!(matches!(home.choose(0), HomeIntent::Watch { channel, .. } if channel == first));
    home.set_playing(vec![first, second]);
    assert_eq!(marked(&home), [ways[0].label.clone()]);
}

#[tokio::test]
async fn home_knows_which_match_plays() {
    let mut home = home_at("20:30").await;
    home.set_shape(HomeShape::Over);
    play(&mut home, "Liverpool ‧ Chelsea", 1);
    assert_eq!(
        home.playing_item(),
        Some(HomeItem::Event(event(&home, "Liverpool ‧ Chelsea")))
    );
    assert_eq!(focused(&home), "Liverpool ‧ Chelsea");
    assert_eq!(home.activate(), HomeIntent::AlreadyPlaying);
    assert_eq!(home.choose(1), HomeIntent::AlreadyPlaying);
    assert!(matches!(home.choose(0), HomeIntent::Watch { .. }));

    // The focus stays on another card when what plays changes.
    home.move_focus(Right);
    let other = home.focus();
    play(&mut home, "Dortmund ‧ Leverkusen", 0);
    assert_eq!(home.focus(), other);
    home.reset();
    assert_eq!(focused(&home), "Dortmund ‧ Leverkusen");

    // A Channel without a match gets a card of its own.
    home.set_playing(vec![unlisted(&home)]);
    home.reset();
    assert_eq!(home.focus(), HomeFocus::Card(HomeItem::Playing));
    assert_eq!(home.activate(), HomeIntent::AlreadyPlaying);
    assert_eq!(home.find(HomeItem::Playing), None);
}

/// The large items, the largest first.
fn large(home: &Home) -> Vec<&str> {
    let cells = home.cells().iter().take_while(|cell| cell.shelf == 0);
    cells.map(|cell| title(home, Some(cell.item))).collect()
}

/// Home at 20:30 where what plays is the largest item, and its large items.
async fn stage() -> (Home, [String; 3]) {
    let mut home = home_at("20:30").await;
    home.set_shape(HomeShape::Page {
        columns: 3,
        stage: true,
    });
    let top: Vec<_> = large(&home).into_iter().map(str::to_owned).collect();
    (home, top.try_into().unwrap())
}

#[tokio::test]
async fn what_plays_trades_places_with_the_largest_item() {
    let (mut home, [first, second, third]) = stage().await;
    let listed = "Inter ‧ Roma";
    assert!(![&first, &second, &third].contains(&&listed.to_owned()));

    // One of the medium items.
    home.set_focus(card(&home, &third));
    home.follow_playing();
    play(&mut home, &third, 0);
    assert_eq!(large(&home), [&*third, &second, &first]);
    assert_eq!(focused(&home), third);

    // One in a list, for which only the largest item goes away.
    home.set_focus(card(&home, listed));
    home.follow_playing();
    play(&mut home, listed, 0);
    assert_eq!(large(&home), [listed, &second, &first]);
    assert_eq!(focused(&home), listed);
    let below = home.shelves().iter().flatten();
    let mut below = below.flat_map(|block| &block.items);
    assert!(below.any(|&item| title(&home, Some(item)) == third));

    // It stays there afterwards, and new data leaves it there.
    home.set_playing(Vec::new());
    home.set_clock(clock("20:31").to_utc());
    assert_eq!(large(&home), [listed, &second, &first]);
    assert_eq!(focused(&home), listed);
}

#[tokio::test]
async fn the_focus_follows_what_plays_until_the_viewer_moves() {
    let (mut home, [first, second, third]) = stage().await;
    home.set_focus(HomeFocus::Tab(HomeTab::Search));
    home.follow_playing();
    play(&mut home, &first, 0);
    assert_eq!(focused(&home), first);
    home.move_focus(Right);
    assert_eq!(focused(&home), second);
    play(&mut home, &third, 0);
    assert_eq!(large(&home)[0], third);
    assert_eq!(focused(&home), second);
    assert!(home.return_to_stage());
    assert_eq!(focused(&home), third);
    assert!(!home.return_to_stage());
    // From the picture a step to another Channel stays there.
    play(&mut home, &first, 0);
    assert_eq!(focused(&home), first);
}

#[tokio::test]
async fn a_channel_without_a_match_is_the_largest_item_while_it_plays() {
    // Only a page with a stage has a card for it.
    let mut page = home_at("20:30").await;
    let focus = page.focus();
    page.follow_playing();
    page.set_playing(vec![unlisted(&page)]);
    assert_eq!(page.focus(), focus);

    let (mut home, [first, second, _]) = stage().await;
    home.follow_playing();
    home.set_playing(vec![unlisted(&home)]);
    assert_eq!(home.selected(), Some(HomeItem::Playing));
    assert_eq!(home.focus(), HomeFocus::Card(HomeItem::Playing));
    assert!(!home.move_focus(Left));
    home.move_focus(Right);
    assert_eq!(focused(&home), first);

    // Another one takes its place, and the others stay in theirs.
    let listed = "Inter ‧ Roma";
    play(&mut home, listed, 0);
    assert_eq!(large(&home), [listed, &first, &second]);
    // Also when its match leaves the catalog.
    let mut events = home.events().to_vec();
    events.retain(|event| event.title != listed);
    home.set_events(home.generation().unwrap(), events);
    let others: Vec<_> = home.cells()[1..3].iter().map(|cell| cell.item).collect();
    let others = others.into_iter().map(|item| title(&home, Some(item)));
    assert!(others.eq([&*first, &second]));
    assert_eq!(home.staged(), Some(HomeItem::Playing));
    home.set_playing(Vec::new());
    assert!(
        !home
            .cells()
            .iter()
            .any(|cell| cell.item == HomeItem::Playing)
    );
    assert_eq!(focused(&home), first);
}

#[tokio::test]
async fn the_choices_beside_the_picture_are_left_of_it() {
    let (mut home, _) = stage().await;
    let match_ = "Liverpool ‧ Chelsea";
    assert!(!home.move_focus(Left));
    play(&mut home, match_, 1);
    // First the Channel that plays.
    assert!(home.move_focus(Left));
    assert_eq!(home.focus(), HomeFocus::Choice(1));
    assert_eq!(home.opened(), None);
    assert!(!home.move_focus(Left) && home.move_focus(Up));
    assert!(matches!(home.activate(), HomeIntent::Watch { .. }));
    play(&mut home, match_, 0);
    assert_eq!(home.focus(), HomeFocus::Choice(0));
    assert_eq!(home.activate(), HomeIntent::AlreadyPlaying);

    // The same choice in a new catalog.
    home.move_focus(Down);
    let mut events = home.events().to_vec();
    events.reverse();
    home.set_events(home.generation().unwrap(), events);
    assert_eq!(home.focus(), HomeFocus::Choice(1));

    // Beyond the first and the last one, and to the side.
    let last = home.choices(event(&home, match_)).len() - 1;
    home.set_focus(HomeFocus::Choice(last));
    home.move_focus(Down);
    assert_eq!(home.focus(), HomeFocus::Card(home.shelves()[0][0].items[0]));
    home.set_focus(HomeFocus::Choice(0));
    home.move_focus(Up);
    assert_eq!(home.focus(), HomeFocus::Tab(HomeTab::Home));
    home.set_focus(HomeFocus::Choice(0));
    home.move_focus(Right);
    assert_eq!(focused(&home), match_);

    // Back goes to the picture, also from a list.
    home.move_focus(Down);
    home.set_focus(HomeFocus::Choice(0));
    assert!(home.close());
    assert_eq!(focused(&home), match_);

    // They leave with the picture.
    home.set_focus(HomeFocus::Choice(0));
    home.set_playing(Vec::new());
    assert_eq!((home.opened(), focused(&home)), (None, match_));
}

#[tokio::test]
async fn an_ordinary_channel_shows_a_match_only_while_it_is_on() {
    let catalog = listed(&[
        ("19:00 Dortmund ‧ Leverkusen", &["Arena SE"]),
        ("22:00 Barcelona ‧ Sevilla", &["Kampen SE"]),
    ]);
    let mut home = home_with(&catalog, "20:00").await;
    let mut events = home.events().to_vec();
    let (now, later) = (
        event(&home, "Dortmund ‧ Leverkusen"),
        event(&home, "Barcelona ‧ Sevilla"),
    );
    events[later].ways[0].dedicated = false;
    events[now].ways = events[later].ways.clone();
    home.set_events(home.generation().unwrap(), events);

    home.set_focus(HomeFocus::Card(HomeItem::Event(later)));
    home.activate();
    let HomeIntent::Watch { item, channel } = home.activate() else {
        panic!("the ordinary Channel is open at any time");
    };
    assert_eq!(item, HomeItem::Event(later));
    home.set_playing(vec![channel]);
    assert_eq!(home.playing_event(), Some(now));
    home.set_clock(clock("21:45").to_utc());
    assert_eq!(home.playing_event(), None);
    home.set_clock(clock("22:00").to_utc());
    assert_eq!(home.playing_event(), Some(later));
}

#[tokio::test]
async fn a_match_that_starts_keeps_the_focus_and_one_that_ends_goes_away() {
    let mut home = home_at("20:50").await;
    home.set_focus(card(&home, "Barcelona ‧ Sevilla"));
    let top: Vec<_> = home.cells()[..3].iter().map(|cell| cell.item).collect();

    home.set_clock(clock("21:00").to_utc());
    assert_eq!(focused(&home), "Barcelona ‧ Sevilla");
    assert!(row(&home, HomeRow::Live).contains(&"Barcelona ‧ Sevilla"));
    assert!(!row(&home, HomeRow::Live).contains(&"Dortmund ‧ Leverkusen"));
    // What is large stays large while the viewer looks around.
    let ended = HomeItem::Event(event(&home, "Dortmund ‧ Leverkusen"));
    let kept: Vec<_> = top.into_iter().filter(|&item| item != ended).collect();
    let now: Vec<_> = home.cells()[..3].iter().map(|cell| cell.item).collect();
    assert_eq!(now[..kept.len()], kept);

    // Nothing on Home leads to a match that is over.
    home.set_clock(clock("23:30").to_utc());
    assert_eq!(title(&home, home.selected()), "Inter ‧ Roma");
    assert_eq!(focused(&home), "Inter ‧ Roma");

    home.set_clock(clock("21:00").to_utc() + TimeDelta::days(1));
    assert!(!home.is_available());
}

#[tokio::test]
async fn a_new_catalog_leaves_everything_where_it_was() {
    let mut home = home_at("20:30").await;
    home.set_focus(card(&home, "Inter ‧ Roma"));
    home.activate();
    let titles = |home: &Home| -> Vec<String> {
        let cells = home.cells().iter();
        cells
            .map(|cell| title(home, Some(cell.item)).to_owned())
            .collect()
    };
    let before = titles(&home);
    let mut events = home.events().to_vec();
    events.reverse();
    home.set_events(home.generation().unwrap(), events);
    assert_eq!(titles(&home), before);
    assert_eq!(home.opened(), Some(event(&home, "Inter ‧ Roma")));
    home.close();
    assert_eq!(focused(&home), "Inter ‧ Roma");
}

#[tokio::test]
async fn services_in_hidden_groups_come_last() {
    let mut home = home_at("20:30").await;
    let match_ = "Liverpool ‧ Chelsea";
    assert_eq!(services(&home, match_), ["Arena SE", "Kampen SE"]);
    home.set_hidden_groups(&HashSet::from(["Arena SE".to_owned()]));
    assert_eq!(services(&home, match_), ["Kampen SE", "Arena SE"]);
}

#[tokio::test]
async fn the_parts_of_a_day_of_tennis_share_a_card() {
    let service: &[_] = &["Arena SE"];
    // Each is taken to last two hours.
    let catalog = listed(&[
        ("17:00 Racket Open", service),
        ("19:00 Racket Open", service),
        ("21:00 Racket Open", service),
    ]);
    for (time, live) in [("16:00", 0), ("18:00", 1), ("20:00", 1)] {
        let mut home = home_with(&catalog, time).await;
        let mut events = home.events().to_vec();
        for event in &mut events {
            event.competition = Some("Tennis");
        }
        home.set_events(home.generation().unwrap(), events);
        let cards = [HomeRow::Live, HomeRow::Later].map(|row| home.len(row));
        assert_eq!(cards, [live, 1 - live], "{time}");
    }
    // Two sessions of darts are two events, and so are two squads of one club.
    let home = home_with(&catalog, "18:00").await;
    assert_eq!(home.len(HomeRow::Later), 2);
}

#[tokio::test]
async fn a_channel_for_one_match_plays_the_part_of_the_day_that_is_on() {
    let catalog = listed(&[
        ("17:00 Racket Open", &["Arena SE"]),
        ("19:00 Racket Open", &["Arena SE"]),
    ]);
    let mut home = home_with(&catalog, "18:50").await;
    let mut events = home.events().to_vec();
    for event in &mut events {
        event.competition = Some("Tennis");
    }
    events[1].ways = events[0].ways.clone();
    let channel = events[0].ways[0].channel.id().clone();
    home.set_events(home.generation().unwrap(), events);
    let whole = home.events()[0].starts_at..home.events()[1].ends_at;
    assert!(home.events().iter().all(|part| home.whole(part) == whole));
    home.set_playing(vec![channel]);
    assert_eq!(home.playing_event(), Some(0));
    home.set_clock(clock("19:10").to_utc());
    assert_eq!(home.playing_event(), Some(1));

    // A match that is over leaves the card to the rest of the day.
    let mut events = home.events().to_vec();
    events[1].ways = home_with(&catalog, "18:50").await.events()[1].ways.clone();
    home.set_events(home.generation().unwrap(), events);
    assert_eq!(home.playing_event(), None);
}

const SHL: &str = "Frölunda ‧ Luleå";
const LIIGA: &str = "Tappara ‧ HIFK";
const YOUTH: &str = "Vita Hästen ‧ Tranås";
const GOLF: &str = "Golf: Fixture Open";

/// Two leagues and a youth match in ice hockey, and golf.
async fn hockey_night() -> Home {
    let services: &[&str] = &["Arena", "Kampen", "Rinken", "Stream", "Direkt"];
    let catalog = listed(&[
        (&format!("19:00 {SHL}"), &services[..3]),
        (&format!("19:05 {LIIGA}"), &services[..2]),
        (&format!("19:10 J18 ishockey: {YOUTH}"), &services[..1]),
        (&format!("19:15 {GOLF}"), services),
    ]);
    home_with(&catalog, "18:45").await
}

fn interests(choices: &[(&str, Interest)]) -> Taste {
    let interests = choices
        .iter()
        .map(|&(key, choice)| (Topic::from_key(key).unwrap(), choice));
    Taste {
        interests: interests.collect(),
        ..Taste::default()
    }
}

#[tokio::test]
async fn the_closest_choice_decides_what_home_leaves_out() {
    use Interest::{Follow, Hide};
    let mut home = hockey_night().await;
    assert_eq!(row(&home, HomeRow::Later), [SHL, GOLF]);

    let hockey = "sport/Ice hockey";
    let [shl, liiga] = ["SHL", "Liiga"].map(|league| format!("league/Ice hockey/{league}"));
    for (choices, expected) in [
        (&[(&*shl, Hide)][..], &[GOLF][..]),
        (&[(hockey, Hide)], &[GOLF]),
        (&[(hockey, Hide), (&*shl, Follow)], &[SHL, GOLF]),
        (&[(hockey, Follow), (&*shl, Hide)], &[LIIGA, GOLF]),
        // A league can be as small as it likes, but a whole sport has too many of them.
        (&[(&*liiga, Follow)], &[SHL, LIIGA, GOLF]),
        (&[(hockey, Follow)], &[SHL, LIIGA, GOLF]),
        // The smallest matches fill Home only when there is nothing else.
        (&[(hockey, Hide), ("sport/Golf", Hide)], &[]),
        (
            &[(&*shl, Hide), (&*liiga, Hide), ("sport/Golf", Hide)],
            &[YOUTH],
        ),
    ] {
        home.set_taste(interests(choices));
        assert_eq!(row(&home, HomeRow::Later), expected, "{choices:?}");
        // The choice can always be undone.
        assert!(home.is_available(), "{choices:?}");
    }

    // A followed team shows wherever it plays.
    let mut taste = interests(&[(hockey, Hide)]);
    taste.teams.insert("Tappara".into());
    home.set_taste(taste);
    assert_eq!(row(&home, HomeRow::Later), [LIIGA, GOLF]);
    // The followed match stays out of the hidden hockey count.
    assert_eq!(
        home.hidden_sports().collect::<Vec<_>>(),
        [(sparrow_core::Sport::IceHockey, 2)]
    );
    home.set_taste(Taste::default());
    assert_eq!(home.hidden_events(), 0);
}

#[tokio::test]
async fn an_explicit_choice_also_changes_the_large_items() {
    let mut home = hockey_night().await;
    home.set_focus(HomeFocus::Tab(HomeTab::Interests));
    assert_eq!(large(&home), [SHL, GOLF]);
    home.prefer(interests(&[("sport/Golf", Interest::Follow)]));
    assert_eq!(large(&home), [GOLF, SHL]);
    home.prefer(interests(&[("sport/Ice hockey", Interest::Hide)]));
    assert_eq!(large(&home), [GOLF]);
    // What the viewer let go comes back to its place, and the focus stays on the tab.
    home.prefer(Taste::default());
    assert_eq!(large(&home), [SHL, GOLF]);
    assert_eq!(home.focus(), HomeFocus::Tab(HomeTab::Interests));
}
