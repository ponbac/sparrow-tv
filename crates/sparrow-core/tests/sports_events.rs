mod support;

use chrono::DateTime;
use chrono_tz::Europe::Stockholm;
use sparrow_core::{SourceConfigurationInput, SparrowCore, SportsEvent};
use support::{MemorySnapshotStore, ScriptedSource, adapters};

/// `channels` are pairs of a Channel Group and a Channel name. The guide has one
/// entry per Channel that its Programme names.
async fn events(
    now: &str,
    channels: &[(&str, &str)],
    programmes: &[(&str, &str, &str, &str)],
) -> Vec<SportsEvent> {
    let mut m3u = "#EXTM3U\n".to_owned();
    for (index, (group, name)) in channels.iter().enumerate() {
        m3u += &format!(
            "#EXTINF:-1 tvg-id=\"{name}\" group-title=\"{group}\",{name}\nhttps://stream.fixture.invalid/{index}.ts\n"
        );
    }
    let mut epg = "<tv>".to_owned();
    for (channel, start, title, description) in programmes {
        epg += &format!(
            "<channel id=\"{channel}\"><display-name>{channel}</display-name></channel>\
             <programme start=\"{start}00 +0100\" stop=\"{}5900 +0100\" channel=\"{channel}\">\
             <title>{title}</title><desc>{description}</desc></programme>",
            start[..8].to_owned() + "23"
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
