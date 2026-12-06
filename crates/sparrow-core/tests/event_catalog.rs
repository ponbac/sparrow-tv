mod support;

use std::{
    collections::{BTreeMap, HashMap},
    io::BufRead,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use sparrow_core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, CatalogCacheMapping, ChannelQuality,
    CoreAdapters, CoreError, EventQuery, EventSummary, InputField, InputReason, PageCursor,
    PageLimit, PageRequest, RefreshTrigger, SnapshotCandidate, SnapshotRevalidation, SnapshotScan,
    SnapshotSource, SnapshotStage, SnapshotStageRequest, SnapshotStore, SourceConfigurationInput,
    SourceKind, SourceState, SparrowCore, StoreError, ValidatedStage,
};
use support::{FixedClock, MemorySnapshotStore, ScriptedSource, adapters_at};

const EVENT_M3U: &[u8] = include_bytes!("fixtures/event_channels.m3u");
const VALIDATED_AT: &str = "2026-12-05T08:00:00Z";
const SOURCE_LOCATION: &str = "https://source-user:source-secret@private-provider.fixture.invalid/events.m3u?token=source-canary";

#[tokio::test]
async fn each_name_shape_becomes_an_event_with_its_title_sides_start_and_carriers() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    let paris = only(&events, "Bayside FC \u{2027} Le Moulin");
    assert_eq!(sides(paris), Some(("Bayside FC", "Le Moulin")));
    assert_eq!(paris.starts_at(), utc("2026-12-05T19:40:00Z"));
    assert_eq!(
        carriers(paris),
        [
            (
                "Nordstream XYZ SE",
                "20:40 Bayside FC \u{2027} Le Moulin Nordstream SE 5/12 XYZSE",
                Some("Nordstream SE"),
                utc("2026-12-05T19:40:00Z"),
            ),
            (
                "Nordstream XYZ NO",
                "20:40 Bayside FC \u{2027} Le Moulin Nordstream NO 5/12 XYZNO",
                Some("Nordstream NO"),
                utc("2026-12-05T19:40:00Z"),
            ),
        ]
    );
    let channel = paris.carriers()[0].channel();
    let details = core.channel(channel.id()).expect("a carrier is a Channel");
    assert_eq!(details.name(), channel.name());

    let prairie = only(
        &events,
        "Prairie St. at Hilltop Hall Grand East Men's Basketball",
    );
    assert_eq!(
        sides(prairie),
        Some(("Prairie St.", "Hilltop Hall Grand East Men's Basketball"))
    );
    assert_eq!(prairie.starts_at(), utc("2026-12-05T00:00:00Z"));
    assert_eq!(prairie.carriers()[0].service(), Some("MEGA"));

    let cup = only(&events, "V\u{e4}rldscupen sn\u{f6}skoter");
    assert_eq!(cup.sides(), None);
    assert_eq!(cup.starts_at(), utc("2026-12-05T16:30:00Z"));

    let finnish = only(&events, "Koskela \u{2027} Tammisto");
    assert_eq!(finnish.starts_at(), utc("2026-12-05T19:00:00Z"));

    let status_first = only(&events, "NORDLIGA IF VS S\u{d6}DRA HC");
    assert_eq!(sides(status_first), Some(("NORDLIGA IF", "S\u{d6}DRA HC")));
    assert_eq!(status_first.starts_at(), utc("2026-12-05T11:25:00Z"));
    assert_eq!(status_first.carriers()[0].service(), None);
    assert_eq!(
        status_first.carriers()[0].channel().group(),
        "Hockey Live XYZ SE"
    );

    let slot = only(&events, "NM styrkel\u{f8}ft 2026 - Lag");
    assert_eq!(slot.sides(), None);
    assert_eq!(slot.starts_at(), utc("2026-12-05T07:55:00Z"));
    assert_eq!(slot.carriers()[0].service(), None);
    assert_eq!(
        only(&events, "Fjellby Volleyball - IL Nordlys").starts_at(),
        utc("2026-12-05T12:50:00Z")
    );

    let stale = only(&events, "Stale Home \u{2027} Stale Away");
    assert_eq!(stale.starts_at(), utc("2026-11-23T19:30:00Z"));

    assert!(
        events
            .iter()
            .all(|event| event.key().as_str().starts_with("ev1_")),
        "keys are opaque and versioned"
    );
    assert!(!format!("{:?}", paris.key()).contains(paris.key().as_str()));
}

#[tokio::test]
async fn headers_idle_slots_linear_channels_and_urls_never_become_events() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    let carried: Vec<&str> = events
        .iter()
        .flat_map(|event| event.carriers())
        .map(|carrier| carrier.channel().name())
        .collect();
    for name in [
        "\u{2027} Update your playlist frequently \u{2027}",
        "\u{2193} 5/12 Nordstream SE XYZ",
        "Prime Arena XYZ SE [Top League]",
        "XYZ HOCKEY LIVE",
        "LIVE | UNKNOWN VS X | Sat 05 Dec 08:25 CET (SE) | 8K EXCLUSIVE | SE: HOCKEY LIVE PPV 4",
        "XYZ SPORTDIREKTE",
        "Sportdirekte NO 46",
        "SE: FLOORBALL LIVE PPV 8",
        "LIVE EVENT 01",
        "LEAGUE | 10",
        "Fjord+ 4 SE (Live Events Only)",
        "Nordsport 1 FHD SE",
        "Kanal Ett FHD (B)",
        "20:00 Mesa \u{2027} Ridge MEGA 5/12 XYZUS",
        "21:00 Plains \u{2027} Coast MEGA 5/12 XYZUS",
    ] {
        assert!(!carried.contains(&name), "{name} is not an Event Channel");
    }

    // A listing that carries a URL-like value is not an Event; the same shape
    // without one in that Channel Group is.
    assert!(
        carried
            .iter()
            .all(|name| !name.contains("://") && !name.contains("fixture.invalid"))
    );
    assert_eq!(
        only(&events, "Linked \u{2027} Other Nordstream SE").starts_at(),
        utc("2026-12-05T20:00:00Z")
    );
    for event in &events {
        let mut texts = vec![event.title()];
        texts.extend(
            event
                .sides()
                .map(|sides| [sides.home(), sides.away()])
                .into_iter()
                .flatten(),
        );
        texts.extend(
            event
                .carriers()
                .iter()
                .filter_map(|carrier| carrier.service()),
        );
        assert!(texts.iter().all(|text| !text.contains("://")));
        assert!(!format!("{event:?}").contains("private-playback"));
    }
    assert_eq!(events.len(), 27);
}

#[tokio::test]
async fn one_fixture_on_several_channels_is_one_event() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    // Services publish their own start; the earliest is the Event's.
    let rayo = only(&events, "Riverside Rovers \u{2027} Hillcrest");
    assert_eq!(rayo.starts_at(), utc("2026-12-05T15:05:00Z"));
    assert_eq!(
        carriers(rayo),
        [
            (
                "Nordstream XYZ SE",
                "16:05 Riverside Rovers \u{2027} Hillcrest Nordstream SE 5/12 XYZSE",
                Some("Nordstream SE"),
                utc("2026-12-05T15:05:00Z"),
            ),
            (
                "Kanal 9 Play XYZ NO",
                "16:10 Riverside Rovers \u{2027} Hillcrest Kanal 9 Play 5/12 XYZNO",
                Some("Kanal 9 Play"),
                utc("2026-12-05T15:10:00Z"),
            ),
        ]
    );

    // A commentary note after the away side tells Channels apart, not fixtures.
    let boston = only(&events, "Northport \u{2027} Southport");
    assert_eq!(boston.carriers().len(), 2);

    // Competition words spelled differently by each service stay attached.
    let snooker = only(
        &events,
        "Alex Moss \u{2027} Ben Carter Open Championship Semifinal",
    );
    assert_eq!(
        group_names(snooker),
        ["Streaming XYZ SE", "Streaming XYZ DK"]
    );

    // A `4K:` copy is the same Event as the plain listing and stays its own
    // Channel with its Quality Variant.
    let brookford = only(&events, "Brookford \u{2027} Mill City");
    assert_eq!(sides(brookford), Some(("Brookford", "Mill City")));
    let qualities: Vec<Option<ChannelQuality>> = brookford
        .carriers()
        .iter()
        .map(|carrier| carrier.channel().variant().map(|variant| variant.quality()))
        .collect();
    assert_eq!(qualities, [Some(ChannelQuality::Uhd), None]);
    assert!(
        brookford
            .carriers()
            .iter()
            .all(|carrier| carrier.service() == Some("Picks"))
    );

    // Listings in different zones are compared as instants.
    let cross_zone = only(&events, "Oakfield \u{2027} Elmwood");
    assert_eq!(cross_zone.starts_at(), utc("2026-12-05T23:30:00Z"));
    assert_eq!(
        group_names(cross_zone),
        ["Nordstream XYZ SE", "Skyline XYZ UK"]
    );

    // A programme label before the home side and a status-first listing of
    // the same sides join the same Event.
    let hockey = events
        .iter()
        .find(|event| {
            sides(event)
                .is_some_and(|(home, _)| home == "NORR\u{c5}SEN AIK" || home == "Norr\u{e5}sen AIK")
        })
        .expect("the hockey fixture is an Event");
    assert_eq!(group_names(hockey), ["Picks XYZ SE", "Hockey Live XYZ SE"]);
    assert_eq!(hockey.starts_at(), utc("2026-12-05T13:30:00Z"));
    assert_eq!(hockey.carriers()[0].service(), Some("Picks Play"));
}

#[tokio::test]
async fn different_fixtures_stay_apart() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    // One home side against two opponents at once: two Events.
    let nordliga: Vec<&EventSummary> = events
        .iter()
        .filter(|event| sides(event).is_some_and(|(home, _)| home == "NORDLIGA IF"))
        .collect();
    assert_eq!(nordliga.len(), 2);
    assert_ne!(nordliga[0].key(), nordliga[1].key());

    // The same sides twice on one day: two Events with different keys.
    let norrby: Vec<&EventSummary> = events
        .iter()
        .filter(|event| event.title() == "Norrby \u{2027} S\u{f6}derby")
        .collect();
    assert_eq!(
        norrby
            .iter()
            .map(|event| event.starts_at())
            .collect::<Vec<_>>(),
        [utc("2026-12-05T12:00:00Z"), utc("2026-12-05T18:00:00Z")]
    );
    assert_ne!(norrby[0].key(), norrby[1].key());

    // A title alone merges only when the starts nearly agree.
    let tokyo: Vec<(DateTime<Utc>, usize)> = events
        .iter()
        .filter(|event| event.title() == "Tokyo")
        .map(|event| (event.starts_at(), event.carriers().len()))
        .collect();
    assert_eq!(
        tokyo,
        [
            (utc("2026-12-05T08:00:00Z"), 2),
            (utc("2026-12-05T08:30:00Z"), 1)
        ]
    );

    let mut keys: Vec<&str> = events.iter().map(|event| event.key().as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), events.len(), "every Event has its own key");
}

#[tokio::test]
async fn a_merged_event_never_spans_more_than_its_bound() {
    // 12:08 is within the bound of both 12:00 and 12:16, which are not within
    // the bound of each other: the Event stops at 12:08 instead of chaining.
    let title = |start: &str| format!("{start} Chain Cup Stream SE 5/12 XYZSE");
    let sided = |start: &str| format!("{start} Alpha \u{2027} Beta Stream SE 5/12 XYZSE");
    let core = events_core(
        &playlist(&[
            ("Stream XYZ SE", &title("12:00")),
            ("Stream XYZ SE", &title("12:08")),
            ("Stream XYZ SE", &title("12:16")),
            ("Stream XYZ SE", &sided("18:00")),
            ("Stream XYZ SE", &sided("18:40")),
            ("Stream XYZ SE", &sided("19:20")),
        ]),
        VALIDATED_AT,
    )
    .await;
    assert_eq!(
        carrier_names(&core, |name| name[..5].to_owned()),
        [
            vec!["12:00", "12:08"],
            vec!["12:16"],
            vec!["18:00", "18:40"],
            vec!["19:20"],
        ]
    );
}

#[tokio::test]
async fn a_short_form_of_both_sides_names_the_same_fixture() {
    let row = |listing: &str| format!("{listing} Stream SE 5/12 XYZSE");
    let core = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                &row("15:00 Bayside FC \u{2027} Le Moulin AC"),
            ),
            ("Stream XYZ SE", &row("15:30 Bayside \u{2027} Le Moulin")),
            // Another club of the same town: only the town agrees.
            (
                "Stream XYZ SE",
                &row("15:00 Bayside United \u{2027} Le Moulin AC"),
            ),
            // The short form again, but beyond the bound of the first.
            ("Stream XYZ SE", &row("16:00 Bayside \u{2027} Le Moulin")),
            // One shared leading word is not the same team.
            ("Stream XYZ SE", &row("17:00 IF Alpha \u{2027} Beta")),
            ("Stream XYZ SE", &row("17:00 IF Gamma \u{2027} Beta")),
        ]),
        VALIDATED_AT,
    )
    .await;
    let mut events = carrier_names(&core, |name| {
        name.trim_end_matches(" Stream SE 5/12 XYZSE").to_owned()
    });
    events.sort();
    assert_eq!(
        events,
        [
            vec![
                "15:00 Bayside FC \u{2027} Le Moulin AC",
                "15:30 Bayside \u{2027} Le Moulin"
            ],
            vec!["15:00 Bayside United \u{2027} Le Moulin AC"],
            vec!["16:00 Bayside \u{2027} Le Moulin"],
            vec!["17:00 IF Alpha \u{2027} Beta"],
            vec!["17:00 IF Gamma \u{2027} Beta"],
        ]
    );
}

#[tokio::test]
async fn years_follow_the_listed_day_across_new_year() {
    let new_years_eve = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "20:00 Old Year \u{2027} Rivals Stream SE 31/12 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "21:00 Late \u{2027} Show Stream SE 31/12 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "12:00 New Year \u{2027} Rivals Stream SE 1/1 XYZSE",
            ),
        ]),
        "2026-12-31T20:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&new_years_eve),
        [
            (
                "Old Year \u{2027} Rivals".to_owned(),
                utc("2026-12-31T19:00:00Z")
            ),
            ("Late \u{2027} Show".to_owned(), utc("2026-12-31T20:00:00Z")),
            (
                "New Year \u{2027} Rivals".to_owned(),
                utc("2027-01-01T11:00:00Z")
            ),
        ]
    );

    let new_years_day = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "20:00 Old Year \u{2027} Rivals Stream SE 31/12 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "12:00 New Year \u{2027} Rivals Stream SE 1/1 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "15:00 Fresh \u{2027} Start Stream SE 1/1 XYZSE",
            ),
        ]),
        "2027-01-01T08:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&new_years_day),
        [
            (
                "Old Year \u{2027} Rivals".to_owned(),
                utc("2026-12-31T19:00:00Z")
            ),
            (
                "New Year \u{2027} Rivals".to_owned(),
                utc("2027-01-01T11:00:00Z")
            ),
            (
                "Fresh \u{2027} Start".to_owned(),
                utc("2027-01-01T14:00:00Z")
            ),
        ]
    );
}

#[tokio::test]
async fn daylight_saving_resolves_repeated_and_skipped_wall_clock_times() {
    // 02:30 happens twice on 25 October 2026: the earlier, summer-time instant.
    let autumn = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "02:30 Twice \u{2027} Over Stream SE 25/10 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "03:30 After \u{2027} Change Stream SE 25/10 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "01:30 Before \u{2027} Change Stream SE 25/10 XYZSE",
            ),
        ]),
        "2026-10-24T12:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&autumn),
        [
            (
                "Twice \u{2027} Over".to_owned(),
                utc("2026-10-25T00:30:00Z")
            ),
            (
                "Before \u{2027} Change".to_owned(),
                utc("2026-10-24T23:30:00Z")
            ),
            (
                "After \u{2027} Change".to_owned(),
                utc("2026-10-25T02:30:00Z")
            ),
        ]
        .into_iter()
        .sorted_by_start()
    );

    // 02:30 does not exist on 29 March 2026: it is read forward, as 03:30.
    let spring = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "02:30 Never \u{2027} Was Stream SE 29/3 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "03:30 Summer \u{2027} Time Stream SE 29/3 XYZSE",
            ),
            (
                "Stream XYZ FI",
                "12:00 Helsinki \u{2027} Espoo Stream FI 29/3 XYZFI",
            ),
            (
                "Stream XYZ FI",
                "13:00 Tampere \u{2027} Rauha Stream FI 29/3 XYZFI",
            ),
        ]),
        "2026-03-28T12:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&spring),
        [
            ("Never \u{2027} Was".to_owned(), utc("2026-03-29T01:30:00Z")),
            (
                "Summer \u{2027} Time".to_owned(),
                utc("2026-03-29T01:30:00Z")
            ),
            (
                "Helsinki \u{2027} Espoo".to_owned(),
                utc("2026-03-29T09:00:00Z")
            ),
            (
                "Tampere \u{2027} Rauha".to_owned(),
                utc("2026-03-29T10:00:00Z")
            ),
        ]
    );

    // A status-first listing that says `CET` in summer means Swedish time.
    let summer = events_core(
        &playlist(&[(
            "Hockey XYZ SE",
            "NEXT | NORRA IK VS SÖDRA IK | Sat 04 Jul 12:00 CET (SE) | 8K | SE: XYZ PPV 1",
        )]),
        "2026-07-04T08:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&summer),
        [(
            "NORRA IK VS SÖDRA IK".to_owned(),
            utc("2026-07-04T10:00:00Z")
        )]
    );
}

#[tokio::test]
async fn event_keys_survive_a_refresh_with_the_same_listings() {
    let source = ScriptedSource::from_bytes(EVENT_M3U.to_vec());
    let core = SparrowCore::bootstrap(
        Some(configuration()),
        adapters_at(source.clone(), MemorySnapshotStore::default(), VALIDATED_AT),
    )
    .await
    .expect("bootstrap remains usable");
    let before = keys_by_listing(&all_events(&core));

    let mut entries = fixture_entries();
    entries.reverse();
    entries.push("#EXTINF:-1 group-title=\"Nordstream XYZ SE\",21:15 Newly \u{2027} Listed Nordstream SE 5/12 XYZSE\nhttps://media.fixture.invalid/events/new\n".to_owned());
    source.replace_bytes(SourceKind::M3u, join_entries(&entries));
    core.refresh(RefreshTrigger::Manual).await;

    let after = keys_by_listing(&all_events(&core));
    assert_eq!(after.len(), before.len() + 1);
    for (listing, key) in &before {
        assert_eq!(after.get(listing), Some(key), "{listing:?}");
    }
}

#[tokio::test]
async fn listing_order_never_changes_events() {
    let entries = fixture_entries();
    let published = event_contents(&events_core(EVENT_M3U, VALIDATED_AT).await);
    let reversed: Vec<String> = entries.iter().rev().cloned().collect();
    let rotated: Vec<String> = entries[17..]
        .iter()
        .chain(&entries[..17])
        .cloned()
        .collect();
    let interleaved: Vec<String> = entries
        .iter()
        .skip(1)
        .step_by(2)
        .chain(entries.iter().step_by(2))
        .cloned()
        .collect();
    for permuted in [reversed, rotated, interleaved] {
        let core = events_core(&join_entries(&permuted), VALIDATED_AT).await;
        assert_eq!(event_contents(&core), published);
    }

    // `X` fits beside both `X Y` and `X Z`, which do not fit together, and all
    // three start together. However the playlist orders them, `X` and `X Y`
    // are one Event and `X Z` another.
    let overlapping = [
        "12:00 Home \u{2027} X Z Stream SE 5/12 XYZSE",
        "12:00 Home \u{2027} X Stream SE 5/12 XYZSE",
        "12:00 Home \u{2027} X Y Stream SE 5/12 XYZSE",
    ];
    let mut outcomes = Vec::new();
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let rows: Vec<(&str, &str)> = order
            .iter()
            .map(|index| ("Stream XYZ SE", overlapping[*index]))
            .collect();
        outcomes.push(event_contents(
            &events_core(&playlist(&rows), VALIDATED_AT).await,
        ));
    }
    let grouped: Vec<Vec<String>> = outcomes[0]
        .values()
        .map(|(_, _, _, carriers)| {
            carriers
                .iter()
                .map(|(name, _, _)| {
                    name.trim_start_matches("12:00 Home \u{2027} ")
                        .trim_end_matches(" Stream SE 5/12 XYZSE")
                        .to_owned()
                })
                .collect()
        })
        .collect();
    let mut grouped = grouped;
    grouped.sort();
    assert_eq!(grouped, [vec!["X", "X Y"], vec!["X Z"]]);
    assert!(outcomes.iter().all(|outcome| *outcome == outcomes[0]));
}

#[tokio::test]
async fn events_ignore_the_epg_source() {
    const EPG: &[u8] = br#"<tv>
<channel id="unrelated.id"><display-name>Nordsport 1 FHD SE</display-name></channel>
<programme start="20261205120000 +0000" stop="20261205130000 +0000" channel="unrelated.id"><title>Something Else</title></programme>
</tv>"#;
    let without = events_core(EVENT_M3U, VALIDATED_AT).await;
    let with_epg = {
        let source = ScriptedSource::from_bytes(EVENT_M3U.to_vec()).with_epg_bytes(EPG);
        let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
            SOURCE_LOCATION,
            Some("https://guide-user:guide-secret@private-guide.fixture.invalid/guide.xml"),
        ))
        .expect("the fixture Source Configuration is valid");
        SparrowCore::bootstrap(
            Some(configuration),
            adapters_at(source, MemorySnapshotStore::default(), VALIDATED_AT),
        )
        .await
        .expect("bootstrap remains usable")
    };
    assert!(with_epg.status().epg().is_some());
    assert_eq!(
        keys_by_listing(&all_events(&without)),
        keys_by_listing(&all_events(&with_epg))
    );
}

#[tokio::test]
async fn a_window_selects_events_by_start_and_pages_them() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;

    // An Event that started at 23:30 yesterday is found by reaching back.
    let reaching_back = window(&core, "2026-12-04T22:00:00Z", "2026-12-05T06:00:00Z");
    assert_eq!(
        titles(&reaching_back),
        [
            "Night Owls \u{2027} Early Birds",
            "Prairie St. at Hilltop Hall Grand East Men's Basketball"
        ]
    );
    let from_midnight = window(&core, "2026-12-05T00:00:00Z", "2026-12-05T06:00:00Z");
    assert_eq!(
        titles(&from_midnight),
        ["Prairie St. at Hilltop Hall Grand East Men's Basketball"]
    );
    // The end is exclusive.
    assert!(window(&core, "2026-12-04T22:00:00Z", "2026-12-04T22:30:00Z").is_empty());

    let query = |cursor: Option<PageCursor>| {
        EventQuery::parse(
            "2026-12-05T00:00:00Z".to_owned(),
            "2026-12-06T00:00:00Z".to_owned(),
            PageRequest::new(cursor, limit(4)),
        )
        .expect("the window is valid")
    };
    let first = core.list_events(query(None)).expect("the first page reads");
    assert_eq!(first.items().len(), 4);
    let cursor =
        PageCursor::parse(first.next().expect("more Events remain").as_str()).expect("round trip");
    let second = core
        .list_events(query(Some(cursor.clone())))
        .expect("the second page reads");
    assert!(second.items()[0].starts_at() >= first.items()[3].starts_at());

    let other_window = EventQuery::parse(
        "2026-12-05T01:00:00Z".to_owned(),
        "2026-12-06T00:00:00Z".to_owned(),
        PageRequest::after(cursor, limit(4)),
    )
    .expect("the window is valid");
    assert_eq!(
        core.list_events(other_window)
            .map(|page| page.items().len()),
        Err(CoreError::InvalidInput {
            field: InputField::PageCursor,
            reason: InputReason::CursorQueryMismatch,
        })
    );

    for (starts_at, ends_at, field, reason) in [
        (
            "2026-12-05T00:00:00Z",
            "2026-12-05T00:00:00Z",
            InputField::EventWindowEndsAt,
            InputReason::OutOfRange,
        ),
        (
            "2026-12-01T00:00:00Z",
            "2026-12-15T00:00:01Z",
            InputField::EventWindowEndsAt,
            InputReason::OutOfRange,
        ),
        (
            "yesterday",
            "2026-12-05T00:00:00Z",
            InputField::EventWindowStartsAt,
            InputReason::InvalidFormat,
        ),
    ] {
        assert_eq!(
            EventQuery::parse(
                starts_at.to_owned(),
                ends_at.to_owned(),
                PageRequest::first(limit(4))
            ),
            Err(CoreError::InvalidInput { field, reason })
        );
    }
}

#[tokio::test]
async fn identical_snapshot_bytes_give_identical_events_after_revalidation_and_restart() {
    // Listings name no year. They take it from when the bytes were first
    // acquired, which a later revalidation of the same bytes does not move.
    // Seven months on, a validation-time anchor would read 5/12 as next year.
    let m3u = playlist(&[
        (
            "Stream XYZ SE",
            "12:00 Home \u{2027} Away Stream SE 5/12 XYZSE",
        ),
        (
            "Stream XYZ SE",
            "14:00 North \u{2027} South Stream SE 5/12 XYZSE",
        ),
        (
            "Stream XYZ SE",
            "18:00 Summer \u{2027} Leftover Stream SE 6/6 XYZSE",
        ),
    ]);
    let snapshots = MemorySnapshotStore::default();
    let store = Arc::new(CachedStore::new(snapshots.clone()));
    let installed = |source: ScriptedSource, now: &str| {
        CoreAdapters::new(
            Arc::new(source),
            store.clone(),
            Arc::new(FixedClock::at(now)),
        )
    };

    let online = SparrowCore::bootstrap_installed(
        Some(configuration()),
        installed(
            ScriptedSource::from_bytes(m3u.clone()),
            "2026-12-05T12:00:00Z",
        ),
    )
    .await
    .expect("bootstrap remains usable");
    assert!(matches!(
        online
            .refresh_background(BackgroundRefreshCancel::new())
            .await,
        BackgroundRefreshResult::Completed { .. }
    ));
    let published = starts_by_title(&online);
    assert_eq!(
        published,
        [
            (
                "Summer \u{2027} Leftover".to_owned(),
                utc("2026-06-06T16:00:00Z")
            ),
            ("Home \u{2027} Away".to_owned(), utc("2026-12-05T11:00:00Z")),
            (
                "North \u{2027} South".to_owned(),
                utc("2026-12-05T13:00:00Z")
            ),
        ]
    );
    let published_keys = keys_by_listing(&all_events(&online));
    drop(online);
    assert!(store.has_cache(), "the processed catalog was written");

    // The same bytes again, seven months later: the snapshot is revalidated.
    let revalidating = SparrowCore::bootstrap_installed(
        Some(configuration()),
        installed(ScriptedSource::from_bytes(m3u), "2027-07-01T12:00:00Z"),
    )
    .await
    .expect("warm start remains usable");
    assert_eq!(revalidating.bootstrap_diagnostics().cache_hit, Some(true));
    revalidating.refresh(RefreshTrigger::Manual).await;
    assert_eq!(
        revalidating.status().m3u(),
        &SourceState::Fresh {
            validated_at: utc("2027-07-01T12:00:00Z")
        }
    );
    assert_eq!(starts_by_title(&revalidating), published);
    drop(revalidating);

    let warm = SparrowCore::bootstrap_installed(
        Some(configuration()),
        installed(ScriptedSource::unavailable(), "2027-07-02T12:00:00Z"),
    )
    .await
    .expect("warm restart remains usable");
    assert_eq!(
        warm.bootstrap_diagnostics().cache_hit,
        Some(true),
        "revalidation keeps the processed catalog"
    );

    let raw = SparrowCore::bootstrap(
        Some(configuration()),
        CoreAdapters::new(
            Arc::new(ScriptedSource::unavailable()),
            Arc::new(snapshots),
            Arc::new(FixedClock::at("2027-07-02T12:00:00Z")),
        ),
    )
    .await
    .expect("raw recovery remains usable");

    for restarted in [&warm, &raw] {
        assert_eq!(starts_by_title(restarted), published);
        assert_eq!(keys_by_listing(&all_events(restarted)), published_keys);
    }
}

/// A snapshot store that also keeps the processed catalog copy in memory.
struct CachedStore {
    inner: MemorySnapshotStore,
    cache: Mutex<HashMap<[u8; 32], Vec<u8>>>,
}

impl CachedStore {
    fn new(inner: MemorySnapshotStore) -> Self {
        Self {
            inner,
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn has_cache(&self) -> bool {
        !self.cache.lock().expect("cache lock").is_empty()
    }
}

#[async_trait]
impl SnapshotStore for CachedStore {
    fn catalog_cache_enabled(&self) -> bool {
        true
    }

    fn open_mapped_catalog_cache(
        &self,
        key: &[u8; 32],
        _candidates: &[&SnapshotCandidate],
        validate: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Option<CatalogCacheMapping> {
        let bytes = self.cache.lock().expect("cache lock").get(key).cloned()?;
        validate(&bytes).then(|| CatalogCacheMapping::new(bytes))
    }

    fn write_mapped_catalog_cache(
        &self,
        key: &[u8; 32],
        _candidates: &[&SnapshotCandidate],
        bytes: &[u8],
        _is_cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> Option<CatalogCacheMapping> {
        self.cache
            .lock()
            .expect("cache lock")
            .insert(*key, bytes.to_vec());
        Some(CatalogCacheMapping::new(bytes.to_vec()))
    }

    async fn scan_candidates(&self, source: SnapshotSource) -> Result<SnapshotScan, StoreError> {
        self.inner.scan_candidates(source).await
    }

    async fn open_candidate(
        &self,
        candidate: &SnapshotCandidate,
    ) -> Result<Box<dyn BufRead + Send>, StoreError> {
        self.inner.open_candidate(candidate).await
    }

    async fn adopt_candidate(
        &self,
        candidate: &SnapshotCandidate,
    ) -> Result<SnapshotCandidate, StoreError> {
        self.inner.adopt_candidate(candidate).await
    }

    fn supports_revalidation(&self) -> bool {
        self.inner.supports_revalidation()
    }

    async fn revalidate_candidate(
        &self,
        candidate: &SnapshotCandidate,
        revalidation: &SnapshotRevalidation,
    ) -> Result<SnapshotCandidate, StoreError> {
        self.inner
            .revalidate_candidate(candidate, revalidation)
            .await
    }

    fn begin_stage(&self, request: SnapshotStageRequest) -> Result<SnapshotStage, StoreError> {
        self.inner.begin_stage(request)
    }

    async fn append(&self, stage: &SnapshotStage, chunk: Bytes) -> Result<(), StoreError> {
        self.inner.append(stage, chunk).await
    }

    async fn open_staged(
        &self,
        stage: &SnapshotStage,
    ) -> Result<Box<dyn BufRead + Send>, StoreError> {
        self.inner.open_staged(stage).await
    }

    async fn prepare_activation(&self, validated: &ValidatedStage) -> Result<(), StoreError> {
        self.inner.prepare_activation(validated).await
    }

    fn activate(&self, validated: &ValidatedStage) -> Result<SnapshotCandidate, StoreError> {
        self.inner.activate(validated)
    }

    fn discard(&self, stage: SnapshotStage) -> Result<(), StoreError> {
        self.inner.discard(stage)
    }
}

trait SortedByStart {
    fn sorted_by_start(self) -> Vec<(String, DateTime<Utc>)>;
}

impl<I: Iterator<Item = (String, DateTime<Utc>)>> SortedByStart for I {
    fn sorted_by_start(self) -> Vec<(String, DateTime<Utc>)> {
        let mut items: Vec<_> = self.collect();
        items.sort_by_key(|(_, starts_at)| *starts_at);
        items
    }
}

async fn events_core(m3u: &[u8], validated_at: &str) -> SparrowCore {
    let source = ScriptedSource::from_bytes(m3u.to_vec());
    SparrowCore::bootstrap(
        Some(configuration()),
        adapters_at(source, MemorySnapshotStore::default(), validated_at),
    )
    .await
    .expect("bootstrap remains usable")
}

fn configuration() -> sparrow_core::SourceConfiguration {
    SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        SOURCE_LOCATION,
        None::<String>,
    ))
    .expect("the fixture Source Configuration is valid")
}

fn playlist(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut m3u = String::from("#EXTM3U\n");
    for (index, (group, name)) in entries.iter().enumerate() {
        m3u.push_str(&format!(
            "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://media.fixture.invalid/events/inline-{index}\n"
        ));
    }
    m3u.into_bytes()
}

/// Every Event whose start falls in a wide window around the fixtures.
fn all_events(core: &SparrowCore) -> Vec<EventSummary> {
    let mut events = Vec::new();
    for (starts_at, ends_at) in [
        ("2026-01-01T00:00:00Z", "2026-01-15T00:00:00Z"),
        ("2026-03-20T00:00:00Z", "2026-04-03T00:00:00Z"),
        ("2026-06-01T00:00:00Z", "2026-06-15T00:00:00Z"),
        ("2026-07-01T00:00:00Z", "2026-07-15T00:00:00Z"),
        ("2026-10-20T00:00:00Z", "2026-11-03T00:00:00Z"),
        ("2026-11-20T00:00:00Z", "2026-12-04T00:00:00Z"),
        ("2026-12-04T00:00:00Z", "2026-12-18T00:00:00Z"),
        ("2026-12-18T00:00:00Z", "2027-01-01T00:00:00Z"),
        ("2027-01-01T00:00:00Z", "2027-01-15T00:00:00Z"),
    ] {
        events.extend(window(core, starts_at, ends_at));
    }
    events
}

fn window(core: &SparrowCore, starts_at: &str, ends_at: &str) -> Vec<EventSummary> {
    let mut request = PageRequest::first(limit(3));
    let mut events = Vec::new();
    loop {
        let page = core
            .list_events(
                EventQuery::parse(starts_at.to_owned(), ends_at.to_owned(), request)
                    .expect("the window is valid"),
            )
            .expect("Events are readable");
        events.extend(page.items().iter().cloned());
        let Some(next) = page.next() else {
            break;
        };
        request = PageRequest::after(next.clone(), limit(3));
    }
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].starts_at() <= pair[1].starts_at()),
        "Events are ordered by start"
    );
    events
}

fn only<'a>(events: &'a [EventSummary], title: &str) -> &'a EventSummary {
    let mut matching = events.iter().filter(|event| event.title() == title);
    let event = matching
        .next()
        .unwrap_or_else(|| panic!("an Event is titled {title:?}"));
    assert!(matching.next().is_none(), "one Event is titled {title:?}");
    event
}

fn sides(event: &EventSummary) -> Option<(&str, &str)> {
    event.sides().map(|sides| (sides.home(), sides.away()))
}

fn carriers(event: &EventSummary) -> Vec<(&str, &str, Option<&str>, DateTime<Utc>)> {
    event
        .carriers()
        .iter()
        .map(|carrier| {
            (
                carrier.channel().group(),
                carrier.channel().name(),
                carrier.service(),
                carrier.starts_at(),
            )
        })
        .collect()
}

/// The names of each Event's carriers, shortened by `short`, by Event.
fn carrier_names(core: &SparrowCore, short: impl Fn(&str) -> String) -> Vec<Vec<String>> {
    all_events(core)
        .iter()
        .map(|event| {
            event
                .carriers()
                .iter()
                .map(|carrier| short(carrier.channel().name()))
                .collect()
        })
        .collect()
}

fn group_names(event: &EventSummary) -> Vec<&str> {
    event
        .carriers()
        .iter()
        .map(|carrier| carrier.channel().group())
        .collect()
}

fn titles(events: &[EventSummary]) -> Vec<&str> {
    events.iter().map(EventSummary::title).collect()
}

fn starts_by_title(core: &SparrowCore) -> Vec<(String, DateTime<Utc>)> {
    all_events(core)
        .iter()
        .map(|event| (event.title().to_owned(), event.starts_at()))
        .collect()
}

type EventContent = (
    String,
    Option<(String, String)>,
    DateTime<Utc>,
    Vec<(String, Option<String>, DateTime<Utc>)>,
);

/// Everything an Event exposes, by key, with carriers in name order.
fn event_contents(core: &SparrowCore) -> BTreeMap<String, EventContent> {
    all_events(core)
        .iter()
        .map(|event| {
            let mut carriers: Vec<_> = event
                .carriers()
                .iter()
                .map(|carrier| {
                    (
                        carrier.channel().name().to_owned(),
                        carrier.service().map(str::to_owned),
                        carrier.starts_at(),
                    )
                })
                .collect();
            carriers.sort();
            (
                event.key().as_str().to_owned(),
                (
                    event.title().to_owned(),
                    sides(event).map(|(home, away)| (home.to_owned(), away.to_owned())),
                    event.starts_at(),
                    carriers,
                ),
            )
        })
        .collect()
}

/// The fixture's entries, each an `#EXTINF` line and its location line.
fn fixture_entries() -> Vec<String> {
    let text = std::str::from_utf8(EVENT_M3U).expect("the fixture is UTF-8");
    let lines: Vec<&str> = text.lines().skip(1).collect();
    lines
        .chunks(2)
        .map(|entry| {
            assert!(entry[0].starts_with("#EXTINF") && !entry[1].starts_with('#'));
            format!("{}\n{}\n", entry[0], entry[1])
        })
        .collect()
}

fn join_entries(entries: &[String]) -> Vec<u8> {
    let mut m3u = String::from("#EXTM3U\n");
    m3u.extend(entries.iter().map(String::as_str));
    m3u.into_bytes()
}

/// Each Event's key by the names of the Channels that carry it.
fn keys_by_listing(events: &[EventSummary]) -> BTreeMap<Vec<String>, String> {
    events
        .iter()
        .map(|event| {
            let mut names: Vec<String> = event
                .carriers()
                .iter()
                .map(|carrier| carrier.channel().name().to_owned())
                .collect();
            names.sort();
            (names, event.key().as_str().to_owned())
        })
        .collect()
}

fn utc(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .expect("fixture instant")
        .with_timezone(&Utc)
}

fn limit(value: u16) -> PageLimit {
    PageLimit::new(value).expect("fixture page limit is valid")
}
