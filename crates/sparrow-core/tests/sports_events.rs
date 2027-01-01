mod support;

use chrono::DateTime;
use chrono_tz::Europe::Stockholm;
use sparrow_core::{SourceConfigurationInput, SparrowCore, SportsEvent};
use support::{MemorySnapshotStore, ScriptedSource, adapters};

/// `channels` are pairs of a Channel Group and a Channel name, which can end with "@" and
/// the Channel whose guide it shares. The guide has one
/// entry per Channel that its Programme names, from "202612192000" to the end of the
/// day or to the hour in "202612192000-21".
async fn events(
    now: &str,
    channels: &[(&str, &str)],
    programmes: &[(&str, &str, &str, &str)],
) -> Vec<SportsEvent> {
    let mut m3u = "#EXTM3U\n".to_owned();
    for (index, (group, name)) in channels.iter().enumerate() {
        let (name, guide) = name.split_once('@').unwrap_or((name, name));
        m3u += &format!(
            "#EXTINF:-1 tvg-id=\"{guide}\" group-title=\"{group}\",{name}\nhttps://stream.fixture.invalid/{index}.ts\n"
        );
    }
    let mut epg = "<tv>".to_owned();
    for (channel, times, title, description) in programmes {
        let (start, end) = times.split_once('-').unwrap_or((times, "23"));
        epg += &format!(
            "<channel id=\"{channel}\"><display-name>{channel}</display-name></channel>\
             <programme start=\"{start}00 +0100\" stop=\"{}5900 +0100\" channel=\"{channel}\">\
             <title>{title}</title><desc>{description}</desc></programme>",
            start[..8].to_owned() + end
        );
    }
    epg += "</tv>";
    let source = ScriptedSource::from_bytes(m3u.into_bytes()).with_epg_bytes(epg.into_bytes());
    let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "https://source.fixture.invalid/list",
        Some("https://guide.fixture.invalid/guide"),
    ))
    .unwrap();
    let core = SparrowCore::bootstrap(
        Some(configuration),
        adapters(source, MemorySnapshotStore::default()),
    )
    .await
    .unwrap();
    let generation = core.status().generation().unwrap();
    let now = DateTime::parse_from_rfc3339(now).unwrap();
    core.sports_events(generation, &now.with_timezone(&Stockholm))
        .unwrap()
}

fn labels(event: &SportsEvent) -> Vec<&str> {
    event.ways.iter().map(|way| way.label.as_str()).collect()
}

const SATURDAY: &str = "2026-12-19T18:00:00+01:00";

#[tokio::test]
async fn one_match_joins_its_services_and_what_the_guide_says_about_it() {
    let events = events(
        SATURDAY,
        &[
            ("Arena Play SE", "20:55 Barcelona ‧ Man City Arena SE 19/12"),
            (
                "Arena Play SE",
                "20:55 4K: Barcelona ‧ Man City Arena SE 19/12",
            ),
            (
                "Kampen NO",
                "20:15 FC Barcelona - Manchester City Kampen NO 19/12",
            ),
            ("Sport", "Sporten SE"),
            ("Sport", "Sporten PL"),
            ("Sport", "News SE"),
        ],
        &[
            (
                "Sporten PL",
                "202612192100",
                "Liga Mistrzów: FC Barcelona - Manchester City",
                "Barcelona gra z Manchester City w Champions League.",
            ),
            (
                "Sporten SE",
                "202612192050",
                "Champions League: Barcelona-Manchester City",
                "Barcelona tar emot Manchester City.",
            ),
            ("News SE", "202612192100", "Barcelona today", "City life."),
        ],
    )
    .await;

    let [event] = &events[..] else {
        panic!("one match, not {events:?}")
    };
    // The latest listing is the closest to the kick-off, five minutes later.
    assert_eq!(event.starts_at.to_rfc3339(), "2026-12-19T20:00:00+00:00");
    assert_eq!(event.competition, Some("Champions League"));
    assert_eq!(
        event.description.as_deref(),
        Some("Barcelona tar emot Manchester City.")
    );
    assert_eq!(
        labels(event),
        [
            "Arena SE",
            "Arena SE",
            "Kampen NO",
            "Sporten SE",
            "Sporten PL"
        ]
    );
    let uhd: Vec<_> = event.ways.iter().map(|way| way.uhd).collect();
    assert_eq!(uhd, [false, true, false, false, false]);
    let dedicated = event.ways.iter().filter(|way| way.dedicated).count();
    assert_eq!(dedicated, 3);
    let teams = event.sides.as_ref().unwrap().each_ref();
    assert_eq!(
        teams.map(|side| side.team.unwrap().name()),
        ["Barcelona", "Manchester City"]
    );
}

#[tokio::test]
async fn another_squad_of_a_club_does_not_pass_for_the_first_team() {
    let events = events(
        SATURDAY,
        &[
            ("Arena Play SE", "13:00 Man City ‧ Everton Arena SE 19/12"),
            (
                "Arena Play SE",
                "14:00 [U16 Harbour Cup] Frölunda HC vs Färjestad BK Arena SE 19/12",
            ),
            ("Arena Play SE", "15:00 Arsenal ‧ Chelsea Arena SE 19/12"),
            ("Arena Play SE", "18:30 Man City ‧ Arsenal Arena SE 19/12"),
            ("Sport", "Sporten SE"),
        ],
        &[(
            "Sporten SE",
            "202612191830",
            "Premier League: Manchester City - Arsenal",
            "",
        )],
    )
    .await;

    // Both clubs play the late match, so other squads play the early ones.
    let found: Vec<_> = events
        .iter()
        .map(|event| (event.competition, event.other_squad))
        .collect();
    assert_eq!(
        found,
        [
            (None, true),
            (Some("Youth"), true),
            (None, true),
            (Some("Premier League"), false)
        ]
    );
}

#[tokio::test]
async fn a_replay_of_a_match_is_still_the_first_team() {
    let events = events(
        SATURDAY,
        &[
            ("Arena Play SE", "10:00 Barcelona ‧ Sevilla Arena SE 19/12"),
            ("Arena Play SE", "21:00 Barcelona ‧ Sevilla Arena SE 19/12"),
            ("Kampen NO", "23:30 Sevilla - FC Barcelona Kampen NO 19/12"),
        ],
        &[],
    )
    .await;

    let found: Vec<_> = events
        .iter()
        .map(|event| (event.competition, event.other_squad))
        .collect();
    assert_eq!(found, [(Some("La Liga"), false); 3]);
}

#[tokio::test]
async fn names_are_read_the_way_services_write_them() {
    let events = events(
        "2026-12-31T20:00:00+01:00",
        &[
            (
                "KINO PLUS SE",
                "20:30 Falcons ‧ Harbour Hawks KINO 31/12 PLUSSE",
            ),
            ("KINO PLUS SE", "21:00 studio: Matchday KINO 31/12 PLUSSE"),
            (
                "KINO PLUS SE",
                "01:30 Toronto Raptors ‧ Houston Rockets NBA Grunnserien KINO 01/01 PLUSSE",
            ),
            ("Harbour News SE", "02:00 Inter ‧ Lazio HNTV 01/01"),
            (
                "KINO PLUS SE",
                "03:00 Hamnen IS ‧ Udden IS KINO 01/01 PLUSSE",
            ),
            ("KINO PLUS SE", "24 Hours of news"),
        ],
        &[],
    )
    .await;

    let [handball, studio, basketball, football, hockey] = &events[..] else {
        panic!("five events, not {events:?}")
    };
    assert_eq!(hockey.title, "Hamnen IS ‧ Udden IS");
    assert_eq!(labels(hockey), ["KINO SE"]);
    assert_eq!(football.title, "Inter ‧ Lazio");
    assert_eq!(football.competition, Some("Serie A"));
    let [falcons, _] = handball.sides.as_ref().unwrap();
    assert!(falcons.team.is_none(), "these are not the Atlanta Falcons");

    assert_eq!(
        (studio.title.as_str(), &studio.sides),
        ("Studio: Matchday", &None)
    );

    assert_eq!(basketball.title, "Toronto Raptors ‧ Houston Rockets");
    assert_eq!(basketball.competition, Some("NBA"));
    // Next year, as seen from New Year's Eve.
    assert_eq!(
        basketball.starts_at.to_rfc3339(),
        "2027-01-01T00:30:00+00:00"
    );
}

#[tokio::test]
async fn a_date_can_have_one_digit_and_a_title_can_look_like_one() {
    let events = events(
        "2027-01-01T17:00:00+01:00",
        &[
            (
                "KINO PLUS SE",
                "20:00 World Darts Championship (SVE) KINO 1/1 PLUSSE",
            ),
            ("KINO PLUS SE", "21:00 Leeds ‧ Everton KINO 1/1 PLUSSE"),
            ("KINO PLUS SE", "22:00 Semifinal 1/2 KINO 2/1 PLUSSE"),
            ("Sport", "Pilen SE"),
            ("Sport", "News UK"),
        ],
        // The playlist has this day, so it is not taken from the guide.
        &[
            (
                "Pilen SE",
                "202701011600-17",
                "Premier League: Sunderland - Hull City",
                "",
            ),
            (
                "News UK",
                "202701011600-17",
                "Premier League: Sunderland v Hull City",
                "",
            ),
        ],
    )
    .await;

    let found: Vec<_> = events
        .iter()
        .map(|event| (event.starts_at.to_rfc3339(), event.title.as_str()))
        .collect();
    let expected = [
        ("2027-01-01T19:00:00+00:00", "World Darts Championship"),
        ("2027-01-01T20:00:00+00:00", "Leeds ‧ Everton"),
        ("2027-01-02T21:00:00+00:00", "Semifinal 1/2"),
    ];
    assert_eq!(found, expected.map(|(at, title)| (at.to_owned(), title)));
    assert_eq!(labels(&events[0]), ["KINO SE (SVE)"]);
}

#[tokio::test]
async fn a_tournament_joins_its_languages_and_lasts_as_long_as_the_guide_says() {
    let events = events(
        SATURDAY,
        &[
            (
                "Arena Play SE",
                "20:00 World Darts Championship (SVE) Arena SE 19/12",
            ),
            (
                "Arena Play SE",
                "20:00 World Darts Championship (ENG) Arena SE 19/12",
            ),
            (
                "Kampen NO",
                "20:00 World Darts Championship Kampen NO 19/12",
            ),
            ("Sport", "Pilen SE"),
            ("Sport", "Pilen UK"),
            ("Sport", "News UK"),
        ],
        &[
            (
                "Pilen SE",
                "202612192000",
                "World Darts Championship",
                "World Darts Championship.",
            ),
            (
                "Pilen UK",
                "202612192000",
                "PDC World Darts Championship",
                "Day 9 of the World Darts Championship.",
            ),
            (
                "News UK",
                "202612192000",
                "News",
                "Results from the World Darts Championship.",
            ),
        ],
    )
    .await;

    let [darts] = &events[..] else {
        panic!("one event, not {events:?}")
    };
    assert_eq!(darts.title, "World Darts Championship");
    let services = [
        "Arena SE (SVE)",
        "Arena SE (ENG)",
        "Kampen NO",
        "Pilen SE",
        "Pilen UK",
    ];
    assert_eq!(labels(darts), services);
    assert_eq!(darts.ends_at.to_rfc3339(), "2026-12-19T22:59:00+00:00");
    // Not the entry that only repeats the title.
    assert_eq!(
        darts.description.as_deref(),
        Some("Day 9 of the World Darts Championship.")
    );
}

#[tokio::test]
async fn matches_that_only_share_a_word_stay_apart() {
    let listed = [
        "20:00 Arsenal Women ‧ Chelsea Women",
        "20:00 Liverpool Women ‧ Everton Women",
        "20:00 NBA: Boston ‧ Toronto",
        "20:00 NHL: Boston ‧ Toronto",
        "20:00 Арсенал ‧ Челси",
        "20:00 Зенит ‧ Спартак",
    ];
    let names = listed.map(|name| format!("{name} Arena SE 19/12"));
    let mut channels = names
        .each_ref()
        .map(|name| ("Arena SE", name.as_str()))
        .to_vec();
    channels.push((
        "Kampen NO",
        "20:00 Arsenal Women FC - Chelsea Women Kampen NO 19/12",
    ));
    channels.push(("Sport", "Extra SE"));
    channels.push(("Sport", "City SE"));
    let events = events(
        SATURDAY,
        &channels,
        &[
            (
                "Extra SE",
                "202612192000",
                "NBA: Boston Celtics - Toronto Raptors",
                "",
            ),
            ("City SE", "202612192000", "Women at work", "Portraits."),
        ],
    )
    .await;

    let mut found: Vec<_> = events
        .iter()
        .map(|event| (event.title.as_str(), event.competition, event.ways.len()))
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("Arsenal Women ‧ Chelsea Women", None, 2),
            ("Boston ‧ Toronto", Some("NBA"), 2),
            ("Boston ‧ Toronto", Some("NHL"), 1),
            ("Liverpool Women ‧ Everton Women", None, 1),
            ("Арсенал ‧ Челси", None, 1),
            ("Зенит ‧ Спартак", None, 1),
        ]
    );
}

#[tokio::test]
async fn a_city_alone_does_not_make_a_programme_the_match() {
    let events = events(
        SATURDAY,
        &[
            (
                "Arena SE",
                "20:00 New York Rangers ‧ New York Islanders Arena SE 19/12",
            ),
            ("Sport", "City SE"),
            ("Sport", "Extra SE HD"),
        ],
        &[
            (
                "City SE",
                "202612192000",
                "New York News",
                "The day in New York.",
            ),
            (
                "Extra SE HD",
                "202612192000",
                "NHL: New York Rangers - New York Islanders",
                "",
            ),
        ],
    )
    .await;
    assert_eq!(labels(&events[0]), ["Arena SE", "Extra SE"]);
}

#[tokio::test]
async fn a_match_after_the_clocks_change_keeps_its_own_time() {
    let events = events(
        "2026-03-28T22:00:00+01:00",
        &[("Arena SE", "12:00 Arsenal ‧ Chelsea Arena SE 29/03")],
        &[],
    )
    .await;
    assert_eq!(
        events[0].starts_at.to_rfc3339(),
        "2026-03-29T10:00:00+00:00"
    );
}

#[tokio::test]
async fn a_world_cup_race_that_no_playlist_lists_comes_from_the_guide() {
    const LANGLAUF: &str = "Langlauf: Weltcup Davos";
    let events = events(
        SATURDAY,
        &[
            // Something else, which tells that the viewer is Swedish.
            ("Arena Play SE", "20:00 Arsenal ‧ Chelsea Arena SE 19/12"),
            ("Sport", "Vinter SE"),
            ("Sport", "Kanal 1 NO"),
            ("Sport", "DE: Alpen 1"),
            ("Sport", "DE: Alpen 2"),
            ("Sport", "Loipe AT"),
        ],
        &[
            // The same replay on two Channels of one broadcaster.
            ("DE: Alpen 1", "202612190900-09", LANGLAUF, ""),
            ("DE: Alpen 2", "202612190900-09", LANGLAUF, ""),
            ("DE: Alpen 1", "202612191745-19", LANGLAUF, "Aus Davos."),
            ("Loipe AT", "202612191750-19", "Langlauf Weltcup", ""),
            (
                "Vinter SE",
                "202612191755-19",
                "Längdskidor: Världscupen",
                "Sprint i Davos.",
            ),
            ("Kanal 1 NO", "202612191755-19", "V-cup langrenn", ""),
        ],
    )
    .await;

    let races: Vec<_> = events
        .iter()
        .filter(|event| event.sides.is_none())
        .collect();
    let [race] = &races[..] else {
        panic!("one race, not {races:?}")
    };
    assert_eq!(race.title, "Längdskidor: Världscupen");
    assert_eq!(race.competition, Some("Cross-country skiing"));
    assert_eq!(race.starts_at.to_rfc3339(), "2026-12-19T17:00:00+00:00");
    assert_eq!(race.description.as_deref(), Some("Sprint i Davos."));
    assert_eq!(labels(race)[..2], ["Vinter SE", "Kanal 1 NO"]);
    assert_eq!(race.ways.len(), 4);
}

#[tokio::test]
async fn an_athletics_meet_comes_from_the_guide_without_its_replay() {
    let channels = ["Arena SE", "Kampen NO", "DE: Alpen 1"].map(|channel| ("Sport", channel));
    let mut programmes = vec![
        (
            "Arena SE",
            "202612192000-21",
            "Friidrott: Diamond League",
            "",
        ),
        ("Kampen NO", "202612192000-21", "Friidrett: Oslo", ""),
        ("DE: Alpen 1", "202612192015-21", "Leichtathletik", ""),
    ];
    for (_, channel) in &channels[..2] {
        programmes.push((channel, "202612201000-11", "Diamond League", ""));
    }
    let events = events(SATURDAY, &channels, &programmes).await;

    let [meet] = &events[..] else {
        panic!("one meet, not {events:?}")
    };
    assert_eq!(meet.title, "Friidrott: Diamond League");
    assert_eq!(meet.sport, Some(sparrow_core::Sport::Athletics));
    assert_eq!(meet.ways.len(), 3);
}

#[tokio::test]
async fn a_listed_meet_offers_every_feed_of_a_service() {
    let channels = [
        (
            "Arena Play SE",
            "20:00 Diamond League – Oslo Arena Play 19/12",
        ),
        (
            "Arena Play SE",
            "20:05 Friidrott: Höjdhopp Arena Play 19/12",
        ),
        ("Kampen Play NO", "20:00 Friidrett: Oslo Kampen Play 19/12"),
        (
            "Kampen Play NO",
            "20:00 4K: Friidrett: Oslo Kampen Play 19/12",
        ),
        ("Sport", "Arena SE"),
        ("Sport", "Kampen NO"),
        ("Sport", "DE: Alpen 1"),
    ];
    // One Programme for the whole day is no loop of replays.
    let programmes = ["Arena SE", "Kampen NO", "DE: Alpen 1"]
        .map(|channel| (channel, "202612192000-23", "Atletik", ""));
    let mut day = programmes.map(|(channel, ..)| (channel, "202612201000-18", "Atletik", ""));
    day[0].2 = "Friidrotts-EM";
    let programmes = [programmes, day].concat();
    let events = events(SATURDAY, &channels, &programmes).await;

    let [meet, championship] = &events[..] else {
        panic!("two meets, not {events:?}")
    };
    assert_eq!(meet.title, "Diamond League – Oslo");
    let expected = [
        "Diamond League – Oslo · Arena Play SE",
        "Friidrott: Höjdhopp · Arena Play SE",
        "Kampen Play NO",
    ];
    assert_eq!(labels(meet)[..3], expected);
    assert_eq!(championship.title, "Friidrotts-EM");
    assert_eq!(championship.ways.len(), 3);
}

#[tokio::test]
async fn a_race_that_is_listed_by_its_place_gets_the_title_of_the_guide() {
    let channels = [
        ("Arena Play DK", "13:20 Namur (k) Arena Play 19/12"),
        ("Arena Play DK", "17:00 Studio Arena Play 19/12"),
        ("Sport", "Arena DK"),
    ];
    let programmes = [
        ("Arena DK", "202612191325-14", "Cyklecross: Namur (k)", ""),
        ("Arena DK", "202612191700-18", "Studio cykling og ski", ""),
    ];
    let events = events("2026-12-19T12:00:00+01:00", &channels, &programmes).await;

    let titles: Vec<_> = events.iter().map(|event| &event.title).collect();
    assert_eq!(titles, ["Cyklecross: Namur (k)", "Studio"]);
    assert_eq!(events[0].sport, Some(sparrow_core::Sport::Cycling));
}

#[tokio::test]
async fn one_race_joins_the_words_of_each_service_and_the_channels_that_show_it() {
    let events = events(
        SATURDAY,
        &[
            (
                "Arena Play SE",
                "14:20 Skidskytte (D) Sprint Arena SE 19/12",
            ),
            (
                "Arena Play NO",
                "14:25 Skiskyting (K) Sprint Arena NO 19/12",
            ),
            (
                "Arena Play SE",
                "15:05 Skidskytte (H) Sprint Arena SE 19/12",
            ),
            (
                "Arena Play SE",
                "14:30 Nordisk kombination (H) Längd 10km Arena SE 19/12",
            ),
            ("Sport", "Vinter SE"),
        ],
        &[(
            "Vinter SE",
            "202612191425-15",
            "Skidskytte: Världscupen",
            "",
        )],
    )
    .await;

    let found: Vec<_> = events
        .iter()
        .map(|event| (event.title.as_str(), event.competition, labels(event)))
        .collect();
    let women = vec!["Arena SE", "Arena NO", "Vinter SE"];
    assert_eq!(
        found,
        [
            ("Skidskytte (D) Sprint", Some("Biathlon"), women),
            ("Nordisk kombination (H) Längd 10km", None, vec!["Arena SE"]),
            ("Skidskytte (H) Sprint", Some("Biathlon"), vec!["Arena SE"]),
        ]
    );
}

#[tokio::test]
async fn age_groups_and_the_first_team_of_two_clubs_play_matches_of_their_own() {
    let events = events(
        SATURDAY,
        &[
            (
                "Arena Play SE",
                "17:45 [U16 Regional] Rögle BK vs Malmö Redhawks Arena SE 19/12",
            ),
            (
                "Arena Play SE",
                "18:30 [J20 Nationell] Rögle BK vs Malmö Redhawks Arena SE 19/12",
            ),
            (
                "Arena Play SE",
                "19:00 Rögle ‧ Malmö Redhawks Arena SE 19/12",
            ),
            ("Kampen SE", "19:00 Rögle ‧ Malmö Redhawks Kampen SE 19/12"),
            // One match, though only one of the two says whose it is.
            (
                "Arena Play SE",
                "12:00 [U14P] Brynäs vs Timrå Arena SE 19/12",
            ),
            ("Kampen SE", "12:00 Brynäs ‧ Timrå Kampen SE 19/12"),
        ],
        &[],
    )
    .await;

    let found: Vec<_> = events
        .iter()
        .map(|event| (event.competition, event.ways.len()))
        .collect();
    let youth = Some("Youth");
    assert_eq!(
        found,
        [(youth, 2), (youth, 1), (youth, 1), (Some("SHL"), 2)]
    );
}

#[tokio::test]
async fn hockey_clubs_with_the_name_of_a_football_club_show_their_own_crest() {
    let events = events(
        SATURDAY,
        &[
            ("Arena Play SE", "15:15 AIK ‧ Kalmar HC Arena SE 19/12"),
            ("Arena Play SE", "18:00 Rögle BK ‧ HV 71 Arena SE 19/12"),
            ("Arena Play SE", "20:00 AIK ‧ Kalmar FF Arena SE 19/12"),
            // A cup is not a match in the league of the two.
            (
                "Arena Play SE",
                "21:00 [Hamnpucken] Timrå IK vs Brynäs IF Arena SE 19/12",
            ),
        ],
        &[],
    )
    .await;

    let found: Vec<_> = events
        .iter()
        .map(|event| {
            let sides = event.sides.as_ref().unwrap();
            let teams = sides.each_ref().map(|side| side.team.unwrap().name());
            (event.competition, teams)
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some("HockeyAllsvenskan"), ["AIK Hockey", "Kalmar HC"]),
            (Some("SHL"), ["Rögle BK", "HV71"]),
            (Some("Allsvenskan"), ["AIK", "Kalmar FF"]),
            (None, ["Timrå IK", "Brynäs IF"]),
        ]
    );
}

#[tokio::test]
async fn the_sport_that_a_listing_names_decides_which_club_and_league_it_is() {
    let events = events(
        SATURDAY,
        &[
            (
                "Arena Play SE",
                "15:00 Ishockey: AIK ‧ Kalmar Arena SE 19/12",
            ),
            // Both names are in Allsvenskan and in HockeyAllsvenskan.
            ("Arena Play SE", "16:30 AIK ‧ Kalmar Arena SE 19/12"),
            (
                "Arena Play SE",
                "17:00 [SM-liiga] Lukko ‧ Ässät Arena SE 19/12",
            ),
            (
                "Hockeyettan SE",
                "18:00 Hamnens HC ‧ Uddens IK Hockeyettan SE 19/12",
            ),
            ("Arena Play SE", "19:00 Hannover ‧ Magdeburg Arena SE 19/12"),
            ("Sport", "Kanal 1 SE"),
            ("Arena Play SE", "20:00 Sverige ‧ Finland Arena SE 19/12"),
            ("Arena Play SE", "21:00 Barcelona ‧ Sevilla Arena SE 19/12"),
            ("Arena Play SE", "22:00 Premier League Darts Arena SE 19/12"),
            ("Arena Play SE", "23:00 Buffalo ‧ Detroit Arena SE 19/12"),
        ],
        &[(
            "Kanal 1 SE",
            "202612191855-21",
            "Handboll: Hannover - Magdeburg",
            "",
        )],
    )
    .await;

    let found = events.iter().map(|event| {
        let sides = event.sides.iter().flatten();
        let teams = sides.map(|side| side.team.map_or("", |team| team.name()));
        (event.sport, event.competition, teams.collect::<Vec<_>>())
    });
    use sparrow_core::Sport::*;
    assert_eq!(
        found.collect::<Vec<_>>(),
        [
            (
                Some(IceHockey),
                Some("HockeyAllsvenskan"),
                vec!["AIK Hockey", "Kalmar HC"]
            ),
            (None, None, vec!["AIK", "Kalmar FF"]),
            (Some(IceHockey), Some("Liiga"), vec!["Lukko", "Ässät"]),
            (Some(IceHockey), Some("Hockeyettan"), vec!["", ""]),
            (Some(Handball), None, vec!["", ""]),
            (None, None, vec!["Sweden", "Finland"]),
            (
                Some(Football),
                Some("La Liga"),
                vec!["Barcelona", "Sevilla"]
            ),
            (Some(Darts), None, vec![]),
            (
                Some(IceHockey),
                Some("NHL"),
                vec!["Buffalo Sabres", "Detroit Red Wings"]
            ),
        ]
    );
}

#[tokio::test]
async fn what_a_listing_says_counts_more_than_the_names_of_the_clubs() {
    let listings = [
        "13:00 League One: AFC Wimbledon ‧ Barnsley Arena SE 19/12",
        "14:00 Fotboll: Le Mans ‧ Lens Arena SE 19/12",
        "15:00 WSL: Arsenal ‧ Chelsea Arena SE 19/12",
        "16:00 U18: Liverpool ‧ Everton Arena SE 19/12",
        "17:00 FA Cup: Fulham ‧ Brentford Arena SE 19/12",
        "18:00 Veikkausliiga: HJK ‧ KuPS Arena SE 19/12",
        "19:00 F-liiga: Classic ‧ Happee Arena SE 19/12",
        "20:00 Korisliiga: Honka ‧ Seagulls Arena SE 19/12",
        "22:00 [Premier League] U21: Arsenal ‧ Chelsea Arena SE 19/12",
        "23:00 Ice Hockey World Championship: Sverige ‧ Finland Arena SE 19/12",
        "23:55 OKTAGON 100: Berg vs Dahl Arena SE 19/12",
    ];
    let listings = listings.map(|name| ("Arena Play SE", name));
    let events = events(
        SATURDAY,
        &[&[("Sport", "Kanal 1 SE")], &listings[..]].concat(),
        &[(
            "Kanal 1 SE",
            "202612191255-15",
            "Football: AFC Wimbledon - Barnsley",
            "",
        )],
    )
    .await;

    let found = events
        .iter()
        .map(|event| (event.sport, event.competition, event.other_squad));
    use sparrow_core::Sport::*;
    assert_eq!(
        found.collect::<Vec<_>>(),
        [
            (Some(Football), Some("League One"), false),
            (Some(Football), Some("Ligue 1"), false),
            (Some(Football), Some("Women’s Super League"), true),
            (Some(Football), Some("Youth"), true),
            (Some(Football), Some("FA Cup"), false),
            (Some(Football), None, false),
            (Some(Floorball), None, false),
            (Some(Basketball), None, false),
            (Some(Football), Some("Youth"), true),
            (Some(IceHockey), None, false),
            (Some(Fighting), None, false),
        ]
    );
    let occasions = [2, 5, 10].map(|index| events[index].occasion());
    let expected = ["Women’s Super League", "Veikkausliiga", "OKTAGON 100"];
    assert_eq!(occasions, expected.map(Some));
}

#[tokio::test]
async fn a_club_keeps_the_letters_that_look_like_a_country() {
    let events = events(
        SATURDAY,
        &[(
            "Arena Play SE",
            "17:30 Frankfurt ‧ Hamburger SV Arena SE 19/12",
        )],
        &[],
    )
    .await;
    assert_eq!(events[0].title, "Frankfurt ‧ Hamburger SV");
    assert_eq!(events[0].competition, Some("Bundesliga"));
}

#[tokio::test]
async fn live_tennis_comes_from_the_guide_and_old_matches_do_not() {
    let events = events(
        "2027-01-20T09:00:00+01:00",
        &[
            // Something else, which tells that the viewer is Swedish.
            ("Arena Play SE", "20:00 Arsenal ‧ Chelsea Arena SE 20/01"),
            ("Sport", "Racket SE"),
            ("Sport", "Kanal 1 NO"),
            ("Sport", "DE: Alpen 1"),
        ],
        &[
            (
                "Racket SE",
                "202701201000-13",
                "Tennis: Australian Open 2027",
                "Tredje dagen i Melbourne.",
            ),
            ("Kanal 1 NO", "202701200955-13", "Australian Open", ""),
            (
                "DE: Alpen 1",
                "202701201000-13",
                "Tennis: Australian Open",
                "",
            ),
            // The same evening, when it is night in Melbourne.
            (
                "Racket SE",
                "202701201800-21",
                "Tennis: Australian Open 2027",
                "",
            ),
            ("Kanal 1 NO", "202701201800-21", "Australian Open", ""),
        ],
    )
    .await;

    let tennis: Vec<_> = events
        .iter()
        .filter(|event| event.sides.is_none())
        .collect();
    let [day] = &tennis[..] else {
        panic!("one session, not {tennis:?}")
    };
    assert_eq!(day.title, "Australian Open");
    assert_eq!(day.competition, Some("Tennis"));
    assert_eq!(
        day.description.as_deref(),
        Some("Tredje dagen i Melbourne.")
    );
    assert_eq!(day.starts_at.to_rfc3339(), "2027-01-20T09:00:00+00:00");
    assert_eq!(day.ends_at.to_rfc3339(), "2027-01-20T12:59:00+00:00");
    assert_eq!(labels(day), ["Racket SE", "Kanal 1 NO", "DE: Alpen 1"]);
    // Less than the ten of a World Cup race.
    assert_eq!(day.appeal, 6);
}

/// What starts on the day after the playlist's own, with its local start.
fn next_day(events: &[SportsEvent]) -> Vec<(String, &str)> {
    let start = |event: &SportsEvent| event.starts_at.with_timezone(&Stockholm);
    let next = events
        .iter()
        .filter(|event| start(event).to_rfc3339().starts_with("2026-12-20"));
    next.map(|event| {
        (
            start(event).format("%H:%M").to_string(),
            event.title.as_str(),
        )
    })
    .collect()
}

#[tokio::test]
async fn matches_after_the_playlist_ends_come_from_the_guide_without_the_replays() {
    let channels = ["Arena SE", "Kampen NO", "Sporten DK"];
    let mut listed = vec![(
        "Arena Play SE",
        "20:55 Arsenal ‧ Chelsea Arena Play SE 19/12",
    )];
    listed.extend(channels.map(|channel| ("Sport", channel)));
    // Two services show it with one guide.
    listed.push(("Sport", "Arena 2 SE"));
    let programmes = [
        (
            "Kampen NO",
            "202612201600-18",
            "Liverpool - Everton",
            "Fra Anfield.",
        ),
        (
            "Arena SE",
            "202612201625-18",
            "Premier League",
            "Liverpool tar emot Everton.",
        ),
        // The list has it, so this is over.
        ("Arena SE", "202612201000-11", "Arsenal - Chelsea", ""),
        ("Kampen NO", "202612201000-11", "Arsenal - Chelsea", ""),
        // More of them showed it live.
        ("Arena SE", "202612191300-14", "Fulham - Leeds", ""),
        ("Kampen NO", "202612191300-14", "Fulham - Leeds", ""),
        ("Sporten DK", "202612191300-14", "Fulham - Leeds", ""),
        ("Arena SE", "202612200600-07", "Fulham - Leeds", ""),
        ("Kampen NO", "202612200600-07", "Fulham - Leeds", ""),
        // One broadcaster, and two that do not start together.
        ("Sporten DK", "202612201200-13", "Brentford - Newcastle", ""),
        ("Arena SE", "202612201200-13", "Sunderland - Brighton", ""),
        ("Kampen NO", "202612201300-14", "Sunderland - Brighton", ""),
        (
            "Arena SE",
            "202612202000-21",
            "Basket: Barcelona - Real Madrid",
            "",
        ),
        (
            "Kampen NO",
            "202612202000-21",
            "Basket: Barcelona - Real Madrid",
            "",
        ),
        // Highlights.
        ("Arena SE", "202612202200-22", "Man City - Hull", ""),
        ("Kampen NO", "202612202200-22", "Man City - Hull", ""),
    ];
    let events = events(SATURDAY, &listed, &programmes).await;

    assert_eq!(
        next_day(&events),
        [("16:30".to_owned(), "Liverpool ‧ Everton")]
    );
    let event = events
        .iter()
        .find(|event| event.title == "Liverpool ‧ Everton");
    let event = event.unwrap();
    assert_eq!(event.competition, Some("Premier League"));
    assert_eq!(labels(event), ["Arena SE", "Kampen NO"]);
    assert!(event.ways.iter().all(|way| !way.dedicated));
}

#[tokio::test]
async fn the_guide_writes_two_teams_in_ways_that_can_mean_others() {
    let channels = ["Arena SE", "Kampen NO", "Sporten DK"].map(|channel| ("Sport", channel));
    let mut programmes = vec![
        // The one that starts first has the away team first.
        ("Arena SE", "202612201150-13", "Milan - Inter", ""),
        ("Kampen NO", "202612201200-13", "Serie A: Inter - Milan", ""),
        ("Sporten DK", "202612201200-13", "Inter — Milan", ""),
    ];
    for (_, channel) in channels {
        // Both clubs play football too.
        programmes.push((channel, "202612201000-11", "Kalmar HC - AIK", ""));
        programmes.push((channel, "202612201500-16", "Deportivo-Alavés", ""));
        programmes.push((channel, "202612201800-19", "Paris Saint-Germain - Lens", ""));
        // They play hockey too.
        programmes.push((channel, "202612202100-22", "NBA: Boston - Chicago", ""));
        programmes.push((
            channel,
            "202612202200-23",
            "Basketball: Dallas - Detroit",
            "",
        ));
    }
    let events = events(SATURDAY, &channels, &programmes).await;

    let expected = [
        ("10:00", "Kalmar HC ‧ AIK Hockey"),
        ("12:00", "Internazionale ‧ AC Milan"),
        ("15:00", "Deportivo ‧ Alavés"),
        ("18:00", "Paris Saint-Germain ‧ Lens"),
        ("21:00", "Boston Celtics ‧ Chicago Bulls"),
        ("22:00", "Dallas Mavericks ‧ Detroit Pistons"),
    ];
    assert_eq!(
        next_day(&events),
        expected.map(|(start, title)| (start.to_owned(), title))
    );
}

#[tokio::test]
async fn a_race_can_have_a_dash_in_its_title() {
    let channels = ["Arena SE", "Kampen NO", "Sporten DK"].map(|channel| ("Sport", channel));
    let programmes =
        channels.map(|(_, channel)| (channel, "202612201200-13", "Biathlon - Sprint", ""));
    let events = events(SATURDAY, &channels, &programmes).await;

    assert_eq!(
        next_day(&events),
        [("12:00".to_owned(), "Biathlon - Sprint")]
    );
}

#[tokio::test]
async fn a_cup_between_leagues_needs_a_third_broadcaster_and_its_name() {
    let channels = ["Arena SE", "Kampen NO", "Sporten DK"].map(|channel| ("Sport", channel));
    let mut programmes = Vec::new();
    for (_, channel) in channels {
        programmes.push((
            channel,
            "202612202200-23",
            "Champions League: Chelsea - Shakhtar",
            "",
        ));
        programmes.push((
            channel,
            "202612202100-22",
            "Champions League: Barcelona - Man City",
            "",
        ));
        programmes.push((channel, "202612201800-19", "Bayern - Arsenal", ""));
    }
    for channel in ["Arena SE", "Kampen NO"] {
        programmes.push((
            channel,
            "202612201500-16",
            "Champions League: Inter - Chelsea",
            "",
        ));
        // Our table has no league for these two.
        programmes.push((
            channel,
            "202612201200-13",
            "Champions League: Shakhtar - Slavia Prague",
            "",
        ));
    }
    let events = events(SATURDAY, &channels, &programmes).await;

    assert_eq!(
        next_day(&events),
        [
            ("21:00".to_owned(), "Barcelona ‧ Manchester City"),
            ("22:00".to_owned(), "Chelsea ‧ Shakhtar Donetsk")
        ]
    );
    for event in &events {
        assert_eq!(event.competition, Some("Champions League"));
        assert_eq!(event.sport, Some(sparrow_core::Sport::Football));
    }
}

#[tokio::test]
async fn world_darts_comes_from_the_guide_when_the_playlist_ends() {
    let own = ["Arena SE", "Kampen NO", "Sporten DK", "Viva FI", "Prima CZ"];
    let mut channels = vec![(
        "Arena Play SE",
        "20:00 World Darts Championship Arena Play SE 19/12",
    )];
    // Later than the darts, and basketball between two football clubs.
    channels.push((
        "Arena Play SE",
        "21:00 EuroLeague: Real Madrid - Olympiacos Arena Play SE 19/12",
    ));
    channels.extend(own.map(|channel| ("Sport", channel)));
    channels.push(("Sport", "Delta NL@Arena SE"));
    let mut programmes = vec![
        // This one starts too early to be counted with the others.
        ("Arena SE", "202612201300-17", "Dart", "Från London."),
        (
            "Kampen NO",
            "202612201330-17",
            "PDC World Darts Championship",
            "",
        ),
        ("Sporten DK", "202612201340-17", "Dart: VM", ""),
        ("Viva FI", "202612201345-17", "Dartsin MM-kisat", ""),
        ("Prima CZ", "202612201345-17", "Darts", ""),
    ];
    for channel in &own[..4] {
        // The playlist has this one too.
        programmes.push((channel, "202612192015-22", "Darts", ""));
    }
    for channel in &own[..3] {
        // It is shown again, and one of them has two Channels.
        programmes.push((channel, "202612200700-10", "World Darts Championship", ""));
    }
    let events = events(SATURDAY, &channels, &programmes).await;

    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(
        next_day(&events),
        [("13:45".to_owned(), "World Darts Championship")]
    );
    let [evening, basketball, darts] = &events[..] else {
        unreachable!()
    };
    assert_eq!(evening.ways.len(), 6);
    assert_eq!(evening.ends_at.to_rfc3339(), "2026-12-19T21:59:00+00:00");
    assert_ne!(basketball.sport, Some(sparrow_core::Sport::Football));
    assert_eq!(darts.ways.len(), 4);
    assert_eq!(darts.sport, Some(sparrow_core::Sport::Darts));
    assert_eq!(darts.ends_at.to_rfc3339(), "2026-12-20T16:59:00+00:00");
}
