mod support;

use std::{
    collections::{BTreeMap, HashMap},
    io::BufRead,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use sparrow_core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, CatalogCacheMapping, ChannelQuality,
    CoreAdapters, CoreError, EventQuery, EventSummary, InputField, InputReason, PageCursor,
    PageLimit, PageRequest, RefreshTrigger, SnapshotCandidate, SnapshotRevalidation, SnapshotScan,
    SnapshotSource, SnapshotStage, SnapshotStageRequest, SnapshotStore, SourceConfigurationInput,
    SourceKind, SourceState, SparrowCore, StoreError, ValidatedStage, diagnostics,
};
use support::{FixedClock, MemorySnapshotStore, ScriptedSource, adapters_at};

const EVENT_M3U: &[u8] = include_bytes!("fixtures/event_channels.m3u");
const VALIDATED_AT: &str = "2026-12-05T08:00:00Z";
const SOURCE_LOCATION: &str = "https://source-user:source-secret@private-provider.fixture.invalid/events.m3u?token=source-canary";

#[tokio::test]
async fn each_name_shape_becomes_an_event_with_its_title_sides_start_and_carriers() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    let gullhaven = only(&events, "Gullhaven FC ‧ Le Brumeux");
    assert_eq!(sides(gullhaven), Some(("Gullhaven FC", "Le Brumeux")));
    assert_eq!(gullhaven.starts_at(), utc("2026-12-05T19:40:00Z"));
    assert_eq!(
        carriers(gullhaven),
        [
            (
                "Tidecast XYZ SE",
                "20:40 Gullhaven FC ‧ Le Brumeux Tidecast SE 5/12 XYZSE",
                Some("Tidecast SE"),
                utc("2026-12-05T19:40:00Z"),
            ),
            (
                "Tidecast XYZ NO",
                "20:40 Gullhaven FC ‧ Le Brumeux Tidecast NO 5/12 XYZNO",
                Some("Tidecast NO"),
                utc("2026-12-05T19:40:00Z"),
            ),
        ]
    );
    let channel = gullhaven.carriers()[0].channel();
    let details = core.channel(channel.id()).expect("a carrier is a Channel");
    assert_eq!(details.name(), channel.name());

    let prairie = only(
        &events,
        "Prairie Tech at Hilltop Hall Grand Plains Men's Basketball",
    );
    assert_eq!(
        sides(prairie),
        Some(("Prairie Tech", "Hilltop Hall Grand Plains Men's Basketball"))
    );
    assert_eq!(prairie.starts_at(), utc("2026-12-05T00:00:00Z"));
    assert_eq!(prairie.carriers()[0].service(), Some("ZENTRO"));

    let cup = only(&events, "Världscupen snöskoter");
    assert_eq!(cup.sides(), None);
    assert_eq!(cup.starts_at(), utc("2026-12-05T16:30:00Z"));

    let eastern = only(&events, "Kuusikko ‧ Tammirinne");
    assert_eq!(eastern.starts_at(), utc("2026-12-05T19:00:00Z"));

    // The status word is dropped from the Event; the carrier is the Channel
    // as catalogued, so its name keeps it.
    let status_first = only(&events, "NORDLIGA IF VS SÖDRA HC");
    assert_eq!(sides(status_first), Some(("NORDLIGA IF", "SÖDRA HC")));
    assert_eq!(status_first.starts_at(), utc("2026-12-05T11:25:00Z"));
    assert_eq!(status_first.carriers()[0].service(), None);
    assert_eq!(
        status_first.carriers()[0].channel().group(),
        "Hockey Live XYZ SE"
    );
    assert!(
        status_first.carriers()[0]
            .channel()
            .name()
            .starts_with("ENDED | ")
    );

    let slot = only(&events, "NM styrkeløft 2026 - Lag");
    assert_eq!(slot.sides(), None);
    assert_eq!(slot.starts_at(), utc("2026-12-05T07:55:00Z"));
    assert_eq!(slot.carriers()[0].service(), None);
    assert_eq!(
        only(&events, "Fjellby Volleyball - IL Snøfonn").sides(),
        None,
        "a bare ` - ` in a slot title does not split sides"
    );

    let stale = only(&events, "Stale Home ‧ Stale Away");
    assert_eq!(stale.starts_at(), utc("2026-11-23T19:30:00Z"));

    assert!(
        events
            .iter()
            .all(|event| event.key().as_str().starts_with("ev1_")),
        "keys are opaque and versioned"
    );
    assert!(!format!("{:?}", gullhaven.key()).contains(gullhaven.key().as_str()));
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
        "‧ Update your playlist frequently ‧",
        "↓ 5/12 Tidecast SE XYZ",
        "Grand Arena XYZ SE [Top League]",
        "XYZ HOCKEY LIVE",
        "LIVE | UNKNOWN VS X | Sat 05 Dec 08:25 CET (SE) | 8K EXCLUSIVE | SE: HOCKEY LIVE PPV 4",
        "XYZ SLOTLINE",
        "Slotline NO 46",
        "SE: FLOORBALL LIVE PPV 8",
        "LIVE EVENT 01",
        "LEAGUE | 10",
        "Cove+ 4 SE (Live Events Only)",
        "Linear One FHD SE",
        "Linear Two FHD (B)",
        "20:00 Mesa ‧ Ridge ZENTRO 5/12 XYZUS",
        "21:00 Plains ‧ Coast ZENTRO 5/12 XYZUS",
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
        only(&events, "Linked ‧ Other Tidecast SE").starts_at(),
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

    // Names that come close to a shape but are not listings.
    let near_misses = events_core(
        &playlist(&[
            ("Stream XYZ SE", "↓ 5/12 00:00 Streaming North XYZ"),
            ("Stream XYZ SE", "24/7 Classics"),
            ("Stream XYZ SE", "08:45 Morning Club -"),
            ("Stream XYZ SE", "25:00 Late Show Stream SE 5/12 XYZSE"),
            ("Stream XYZ SE", "20:00 Match 31/2 XYZSE"),
            ("Stream XYZ SE", "20:00 5/12 XYZSE"),
            ("Stream XYZ SE", "20:00 Match Stream 5/12 XYZUS"),
            // Placeholder sides, in every shape.
            ("Stream XYZ SE", "20:00 TBD ‧ TBA Stream SE 5/12 XYZSE"),
            ("Stream XYZ SE", "20:30 Home ‧ Unknown Stream SE 5/12 XYZSE"),
            ("Stream XYZ SE", "21:00 TBA VS TBD 05/12 - SLSE 1"),
            (
                "Stream XYZ SE",
                "LIVE | TBC VS X | Sat 05 Dec 12:25 CET (SE) | PPV 1",
            ),
            // A slot label is never zone evidence, even when its letters end
            // with a country code.
            ("Courtside XYZ", "12:00 Cup 05/12 - COURTSIDE 3"),
            ("Courtside XYZ", "12:00 Cup 05/12 - SLDE 3"),
        ]),
        VALIDATED_AT,
    )
    .await;
    assert_eq!(all_events(&near_misses), []);
}

#[tokio::test]
async fn a_status_first_zone_is_its_abbreviation_or_else_its_country() {
    let core = events_core(
        &playlist(&[
            (
                "Hockey XYZ SE",
                "LIVE | ALDER IK VS BIRCH HC | Sat 05 Dec 12:25 UTC (SE) | PPV 1",
            ),
            (
                "Hockey XYZ SE",
                "LIVE | CEDAR IK VS DUNE HC | Sat 05 Dec 12:25 (SE) | PPV 2",
            ),
            // An abbreviation the core does not know is not overridden by the
            // country after it.
            (
                "Hockey XYZ SE",
                "LIVE | ELM IK VS FERN HC | Sat 05 Dec 12:25 EST (SE) | PPV 3",
            ),
        ]),
        VALIDATED_AT,
    )
    .await;
    assert_eq!(
        starts_by_title(&core),
        [
            (
                "CEDAR IK VS DUNE HC".to_owned(),
                utc("2026-12-05T11:25:00Z")
            ),
            (
                "ALDER IK VS BIRCH HC".to_owned(),
                utc("2026-12-05T12:25:00Z")
            ),
        ]
    );
}

#[tokio::test]
async fn runs_of_whitespace_do_not_hide_a_listing() {
    // The M3U parser collapses them before Events are derived.
    let core = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "20:40  Spaced  ‧ Out  Stream SE  5/12  XYZSE ",
            ),
            ("Stream XYZ SE", "21:40 Other ‧ Row Stream SE 5/12 XYZSE"),
            ("Slotline XYZ NO", "12:00  Spaced Cup  05/12 - SLNO 1"),
        ]),
        VALIDATED_AT,
    )
    .await;
    assert_eq!(
        starts_by_title(&core),
        [
            ("Spaced Cup".to_owned(), utc("2026-12-05T11:00:00Z")),
            ("Spaced ‧ Out".to_owned(), utc("2026-12-05T19:40:00Z")),
            ("Other ‧ Row".to_owned(), utc("2026-12-05T20:40:00Z")),
        ]
    );
}

#[tokio::test]
async fn one_contest_on_several_channels_is_one_event() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    // Services publish their own start; the earliest is the Event's.
    let quarry = only(&events, "Quarry Rovers ‧ Fernhill");
    assert_eq!(quarry.starts_at(), utc("2026-12-05T15:05:00Z"));
    assert_eq!(
        carriers(quarry),
        [
            (
                "Tidecast XYZ SE",
                "16:05 Quarry Rovers ‧ Fernhill Tidecast SE 5/12 XYZSE",
                Some("Tidecast SE"),
                utc("2026-12-05T15:05:00Z"),
            ),
            (
                "Orbit 7 Play XYZ NO",
                "16:10 Quarry Rovers ‧ Fernhill Orbit 7 Play 5/12 XYZNO",
                Some("Orbit 7 Play"),
                utc("2026-12-05T15:10:00Z"),
            ),
        ]
    );

    // A commentary note after the away side tells Channels apart, not contests.
    let upriver = only(&events, "Upriver ‧ Downriver");
    assert_eq!(upriver.carriers().len(), 2);

    // One service writes more competition words after the away side than
    // another; the shorter listing names the Event.
    let quill = only(&events, "Aldo Quill ‧ Bram Tessel Open Championship");
    assert_eq!(group_names(quill), ["Zentro XYZ SE", "Zentro XYZ DK"]);

    // A `4K:` copy is the same Event as the plain listing and stays its own
    // Channel with its Quality Variant.
    let brookmere = only(&events, "Brookmere ‧ Millhaven");
    assert_eq!(sides(brookmere), Some(("Brookmere", "Millhaven")));
    let qualities: Vec<Option<ChannelQuality>> = brookmere
        .carriers()
        .iter()
        .map(|carrier| carrier.channel().variant().map(|variant| variant.quality()))
        .collect();
    assert_eq!(qualities, [Some(ChannelQuality::Uhd), None]);
    assert!(
        brookmere
            .carriers()
            .iter()
            .all(|carrier| carrier.service() == Some("Picks"))
    );

    // Listings in different zones are compared as instants.
    let cross_zone = only(&events, "Oakhollow ‧ Elmspire");
    assert_eq!(cross_zone.starts_at(), utc("2026-12-05T23:30:00Z"));
    assert_eq!(
        group_names(cross_zone),
        ["Tidecast XYZ SE", "Harbourline Sports XYZ UK"]
    );

    // A programme label before the home side and a status-first listing of
    // the same sides join the same Event.
    let hockey = only(&events, "TALLÅSEN AIK VS FROSTVIK HC");
    assert_eq!(
        group_names(hockey),
        ["Picks Play XYZ SE", "Hockey Live XYZ SE"]
    );
    assert_eq!(hockey.starts_at(), utc("2026-12-05T13:30:00Z"));
    assert_eq!(hockey.carriers()[0].service(), Some("Picks Play"));
}

#[tokio::test]
async fn one_contest_in_two_shapes_is_one_event() {
    let core = events_core(
        &playlist(&[
            (
                "Hockey XYZ SE",
                "NEXT | ALDER IK VS BIRCH HC | Sat 05 Dec 18:00 CET (SE) | PPV 1",
            ),
            (
                "Slotline XYZ SE",
                "18:00 Alder IK VS Birch HC 05/12 - SLSE 2",
            ),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    assert_eq!(events.len(), 1);
    assert_eq!(sides(&events[0]), Some(("ALDER IK", "BIRCH HC")));
    assert_eq!(
        group_names(&events[0]),
        ["Hockey XYZ SE", "Slotline XYZ SE"]
    );
}

#[tokio::test]
async fn different_contests_stay_apart() {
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
    let alderby: Vec<&EventSummary> = events
        .iter()
        .filter(|event| event.title() == "Alderby ‧ Birchby")
        .collect();
    assert_eq!(
        alderby
            .iter()
            .map(|event| event.starts_at())
            .collect::<Vec<_>>(),
        [utc("2026-12-05T12:00:00Z"), utc("2026-12-05T18:00:00Z")]
    );
    assert_ne!(alderby[0].key(), alderby[1].key());

    // A title alone merges only when the starts nearly agree.
    let rally: Vec<(DateTime<Utc>, usize)> = events
        .iter()
        .filter(|event| event.title() == "Aurora Rally")
        .map(|event| (event.starts_at(), event.carriers().len()))
        .collect();
    assert_eq!(
        rally,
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
    // the bound of each other. No Event chains them, and 12:08, which could
    // belong to either, stands apart. 18:40 is within the bound of 18:00 only.
    let title = |start: &str| format!("{start} Chain Cup Stream SE 5/12 XYZSE");
    let sided = |start: &str| format!("{start} Alpha ‧ Beta Stream SE 5/12 XYZSE");
    let core = events_core(
        &playlist(&[
            ("Stream XYZ SE", &title("12:00")),
            ("Stream XYZ SE", &title("12:08")),
            ("Stream XYZ SE", &title("12:16")),
            ("Stream XYZ SE", &sided("18:00")),
            ("Stream XYZ SE", &sided("18:40")),
            ("Stream XYZ SE", &sided("19:30")),
        ]),
        VALIDATED_AT,
    )
    .await;
    assert_eq!(
        carrier_names(&core, |name| name[..5].to_owned()),
        [
            vec!["12:00"],
            vec!["12:08"],
            vec!["12:16"],
            vec!["18:00", "18:40"],
            vec!["19:30"],
        ]
    );
}

#[tokio::test]
async fn a_side_is_one_team_only_when_one_spelling_starts_the_other() {
    let row = |listing: &str| format!("{listing} Stream SE 5/12 XYZSE");
    let core = events_core(
        &playlist(&[
            // One service writes both sides in short form.
            ("Stream XYZ SE", &row("12:00 Gullhaven FC ‧ Le Brumeux AC")),
            ("Stream XYZ SE", &row("12:30 Gullhaven ‧ Le Brumeux")),
            // The short form again, beyond the bound of the first.
            ("Stream XYZ SE", &row("13:30 Gullhaven ‧ Le Brumeux")),
            // Two clubs of one town: the short form could be either, so it
            // stands apart from both.
            ("Stream XYZ SE", &row("15:00 Gullhaven FC ‧ Le Brumeux AC")),
            (
                "Stream XYZ SE",
                &row("15:00 Gullhaven United ‧ Le Brumeux AC"),
            ),
            ("Stream XYZ SE", &row("15:15 Gullhaven ‧ Le Brumeux")),
            // Words that differ name another squad.
            (
                "Stream XYZ SE",
                &row("18:00 North Harbor U17 ‧ South Ridge U17"),
            ),
            (
                "Stream XYZ SE",
                &row("18:00 North Harbor U19 ‧ South Ridge U19"),
            ),
            ("Stream XYZ SE", &row("18:00 North Harbor ‧ South Ridge")),
            // One shared leading word is not the same team.
            ("Stream XYZ SE", &row("20:00 IF Alpha ‧ Beta")),
            ("Stream XYZ SE", &row("20:00 IF Gamma ‧ Beta")),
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
                "12:00 Gullhaven FC ‧ Le Brumeux AC",
                "12:30 Gullhaven ‧ Le Brumeux"
            ],
            vec!["13:30 Gullhaven ‧ Le Brumeux"],
            vec!["15:00 Gullhaven FC ‧ Le Brumeux AC"],
            vec!["15:00 Gullhaven United ‧ Le Brumeux AC"],
            vec!["15:15 Gullhaven ‧ Le Brumeux"],
            vec!["18:00 North Harbor U17 ‧ South Ridge U17"],
            vec!["18:00 North Harbor U19 ‧ South Ridge U19"],
            vec!["18:00 North Harbor ‧ South Ridge"],
            vec!["20:00 IF Alpha ‧ Beta"],
            vec!["20:00 IF Gamma ‧ Beta"],
        ]
    );
}

#[tokio::test]
async fn a_service_label_only_takes_words_its_channel_group_names() {
    // Every listing of each group ends with the same word before the
    // service, so recurrence alone would make it part of the label and both
    // relays would read `Alpine Relay`.
    let core = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "10:00 Alpine Relay Women Stream SE 5/12 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "12:00 Giant Slalom Women Stream SE 5/12 XYZSE",
            ),
            ("Arena XYZ NO", "10:00 Alpine Relay Men Arena NO 5/12 XYZNO"),
            ("Arena XYZ NO", "12:00 Giant Slalom Men Arena NO 5/12 XYZNO"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    let mut titled: Vec<(&str, Option<&str>)> = events
        .iter()
        .flat_map(|event| {
            event
                .carriers()
                .iter()
                .map(move |carrier| (event.title(), carrier.service()))
        })
        .collect();
    titled.sort_unstable();
    assert_eq!(
        titled,
        [
            ("Alpine Relay Men", Some("Arena NO")),
            ("Alpine Relay Women", Some("Stream SE")),
            ("Giant Slalom Men", Some("Arena NO")),
            ("Giant Slalom Women", Some("Stream SE")),
        ]
    );
}

#[tokio::test]
async fn a_listing_takes_the_nearest_year_its_day_exists_in() {
    let new_years_eve = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "20:00 Old Year ‧ Rivals Stream SE 31/12 XYZSE",
            ),
            ("Stream XYZ SE", "21:00 Late ‧ Show Stream SE 31/12 XYZSE"),
            (
                "Stream XYZ SE",
                "12:00 New Year ‧ Rivals Stream SE 1/1 XYZSE",
            ),
            ("Stream XYZ SE", "12:00 Leap ‧ Day Stream SE 29/2 XYZSE"),
        ]),
        "2026-12-31T20:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&new_years_eve),
        [
            ("Old Year ‧ Rivals".to_owned(), utc("2026-12-31T19:00:00Z")),
            ("Late ‧ Show".to_owned(), utc("2026-12-31T20:00:00Z")),
            ("New Year ‧ Rivals".to_owned(), utc("2027-01-01T11:00:00Z")),
            ("Leap ‧ Day".to_owned(), utc("2028-02-29T11:00:00Z")),
        ]
    );

    let new_years_day = events_core(
        &playlist(&[
            (
                "Stream XYZ SE",
                "20:00 Old Year ‧ Rivals Stream SE 31/12 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "12:00 New Year ‧ Rivals Stream SE 1/1 XYZSE",
            ),
            ("Stream XYZ SE", "15:00 Fresh ‧ Start Stream SE 1/1 XYZSE"),
        ]),
        "2027-01-01T08:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&new_years_day),
        [
            ("Old Year ‧ Rivals".to_owned(), utc("2026-12-31T19:00:00Z")),
            ("New Year ‧ Rivals".to_owned(), utc("2027-01-01T11:00:00Z")),
            ("Fresh ‧ Start".to_owned(), utc("2027-01-01T14:00:00Z")),
        ]
    );
}

#[tokio::test]
async fn daylight_saving_resolves_repeated_and_skipped_wall_clock_times() {
    // 02:30 happens twice on 25 October 2026: the earlier, summer-time instant.
    let autumn = events_core(
        &playlist(&[
            ("Stream XYZ SE", "02:30 Twice ‧ Over Stream SE 25/10 XYZSE"),
            (
                "Stream XYZ SE",
                "03:30 After ‧ Change Stream SE 25/10 XYZSE",
            ),
            (
                "Stream XYZ SE",
                "01:30 Before ‧ Change Stream SE 25/10 XYZSE",
            ),
        ]),
        "2026-10-24T12:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&autumn),
        [
            ("Before ‧ Change".to_owned(), utc("2026-10-24T23:30:00Z")),
            ("Twice ‧ Over".to_owned(), utc("2026-10-25T00:30:00Z")),
            ("After ‧ Change".to_owned(), utc("2026-10-25T02:30:00Z")),
        ]
    );

    // 02:30 does not exist on 29 March 2026: it is read forward, as 03:30.
    let spring = events_core(
        &playlist(&[
            ("Stream XYZ SE", "02:30 Never ‧ Was Stream SE 29/3 XYZSE"),
            ("Stream XYZ SE", "03:30 Summer ‧ Time Stream SE 29/3 XYZSE"),
            (
                "Stream XYZ FI",
                "12:00 Kuusikko ‧ Lumikko Stream FI 29/3 XYZFI",
            ),
            (
                "Stream XYZ FI",
                "13:00 Tammirinne ‧ Routala Stream FI 29/3 XYZFI",
            ),
        ]),
        "2026-03-28T12:00:00Z",
    )
    .await;
    assert_eq!(
        starts_by_title(&spring),
        [
            ("Never ‧ Was".to_owned(), utc("2026-03-29T01:30:00Z")),
            ("Summer ‧ Time".to_owned(), utc("2026-03-29T01:30:00Z")),
            ("Kuusikko ‧ Lumikko".to_owned(), utc("2026-03-29T09:00:00Z")),
            (
                "Tammirinne ‧ Routala".to_owned(),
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
    entries.push(entry(
        "Tidecast XYZ SE",
        "21:15 Newly ‧ Listed Tidecast SE 5/12 XYZSE",
    ));
    source.replace_bytes(SourceKind::M3u, join_entries(&entries));
    core.refresh(RefreshTrigger::Manual).await;

    let after = keys_by_listing(&all_events(&core));
    assert_eq!(after.len(), before.len() + 1);
    for (listing, key) in &before {
        assert_eq!(after.get(listing), Some(key), "{listing:?}");
    }
}

#[tokio::test]
async fn an_event_key_never_passes_to_another_contest() {
    let listed = vec![
        entry(
            "Stream XYZ SE",
            "19:00 North Oaks ‧ South Lake Stream SE 5/12 XYZSE",
        ),
        entry("Stream XYZ SE", "10:00 Cedar ‧ Dune Stream SE 5/12 XYZSE"),
    ];
    let source = ScriptedSource::from_bytes(join_entries(&listed));
    let core = SparrowCore::bootstrap(
        Some(configuration()),
        adapters_at(source.clone(), MemorySnapshotStore::default(), VALIDATED_AT),
    )
    .await
    .expect("bootstrap remains usable");
    let before = all_events(&core);
    let oaks_before = only(&before, "North Oaks ‧ South Lake").key().clone();

    // An earlier contest whose sides start with the same words arrives.
    source.replace_bytes(
        SourceKind::M3u,
        join_entries(
            &[
                listed,
                vec![entry(
                    "Stream XYZ SE",
                    "13:00 North Fox ‧ South Red Stream SE 5/12 XYZSE",
                )],
            ]
            .concat(),
        ),
    );
    core.refresh(RefreshTrigger::Manual).await;
    let after = all_events(&core);
    assert_eq!(after.len(), 3);
    assert_eq!(only(&after, "North Oaks ‧ South Lake").key(), &oaks_before);
    assert_ne!(only(&after, "North Fox ‧ South Red").key(), &oaks_before);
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

    // `Ash` fits beside both `Ash Bay` and `Ash Cove`, which do not fit
    // together, and all three start together. However the playlist orders
    // them, each is its own Event: `Ash` could be either.
    let overlapping = [
        "12:00 Home ‧ Ash Cove Stream SE 5/12 XYZSE",
        "12:00 Home ‧ Ash Stream SE 5/12 XYZSE",
        "12:00 Home ‧ Ash Bay Stream SE 5/12 XYZSE",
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
    let mut titles: Vec<&str> = outcomes[0]
        .values()
        .map(|(title, _, _, _)| title.as_str())
        .collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Home ‧ Ash", "Home ‧ Ash Bay", "Home ‧ Ash Cove"]);
    assert!(outcomes.iter().all(|outcome| *outcome == outcomes[0]));
}

#[tokio::test]
async fn events_ignore_the_epg_source() {
    const EPG: &[u8] = br#"<tv>
<channel id="unrelated.id"><display-name>Linear One FHD SE</display-name></channel>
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
            "Night Owls ‧ Early Birds",
            "Prairie Tech at Hilltop Hall Grand Plains Men's Basketball"
        ]
    );
    let from_midnight = window(&core, "2026-12-05T00:00:00Z", "2026-12-05T06:00:00Z");
    assert_eq!(
        titles(&from_midnight),
        ["Prairie Tech at Hilltop Hall Grand Plains Men's Basketball"]
    );
    // The end is exclusive.
    assert!(window(&core, "2026-12-04T22:00:00Z", "2026-12-04T22:30:00Z").is_empty());

    let query = |starts_at: &str, request: PageRequest| {
        EventQuery::new(utc(starts_at), utc("2026-12-06T00:00:00Z"), request)
            .expect("the window is valid")
    };
    let first = core
        .list_events(query("2026-12-05T00:00:00Z", PageRequest::first(limit(4))))
        .expect("the first page reads");
    assert_eq!(first.items().len(), 4);
    let cursor =
        PageCursor::parse(first.next().expect("more Events remain").as_str()).expect("round trip");
    let second = core
        .list_events(query(
            "2026-12-05T00:00:00Z",
            PageRequest::after(cursor.clone(), limit(4)),
        ))
        .expect("the second page reads");
    assert!(second.items()[0].starts_at() >= first.items()[3].starts_at());

    assert_eq!(
        core.list_events(query(
            "2026-12-05T01:00:00Z",
            PageRequest::after(cursor, limit(4))
        ))
        .map(|page| page.items().len()),
        Err(CoreError::InvalidInput {
            field: InputField::PageCursor,
            reason: InputReason::CursorQueryMismatch,
        })
    );

    // A window is non-empty and at most 14 days long.
    for (starts_at, ends_at, valid) in [
        ("2026-12-05T00:00:00Z", "2026-12-05T00:00:00Z", false),
        ("2026-12-05T00:00:00Z", "2026-12-04T00:00:00Z", false),
        ("2026-12-01T00:00:00Z", "2026-12-15T00:00:00Z", true),
        ("2026-12-01T00:00:00Z", "2026-12-15T00:00:01Z", false),
    ] {
        assert_eq!(
            EventQuery::new(utc(starts_at), utc(ends_at), PageRequest::first(limit(4))).is_some(),
            valid,
            "{starts_at}..{ends_at}"
        );
    }
}

#[test]
fn the_coverage_diagnostic_counts_without_showing_urls() {
    let coverage =
        diagnostics::event_coverage(&mut &EVENT_M3U[..], utc(VALIDATED_AT)).expect("it parses");
    assert_eq!(coverage.live_channels, 53);
    assert_eq!(
        (
            coverage.time_first_channels,
            coverage.status_first_channels,
            coverage.slot_suffixed_channels,
        ),
        (30, 3, 2)
    );
    assert_eq!(coverage.two_sided_listings, 28);
    assert_eq!(coverage.events, 27);
    assert_eq!(coverage.events_with_several_carriers, 8);
    assert_eq!(coverage.unparsed_in_event_groups.len(), 12);
    assert_eq!(coverage.unparsed_with_url_in_event_groups, 1);
    assert!(
        coverage
            .unparsed_in_event_groups
            .iter()
            .all(|name| !name.contains("://"))
    );
    let debug = format!("{coverage:?}");
    assert!(
        coverage
            .unparsed_in_event_groups
            .iter()
            .all(|name| !debug.contains(name.as_str())),
        "Debug holds counts only"
    );
}

#[tokio::test]
async fn identical_snapshot_bytes_give_identical_events_after_revalidation_and_restart() {
    // Listings name no year. They take it from when the bytes were first
    // acquired, which a later revalidation of the same bytes does not move.
    // Seven months on, a validation-time anchor would read 5/12 as next year.
    let m3u = playlist(&[
        ("Stream XYZ SE", "12:00 Home ‧ Away Stream SE 5/12 XYZSE"),
        ("Stream XYZ SE", "14:00 North ‧ South Stream SE 5/12 XYZSE"),
        (
            "Stream XYZ SE",
            "18:00 Summer ‧ Leftover Stream SE 6/6 XYZSE",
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
            ("Summer ‧ Leftover".to_owned(), utc("2026-06-06T16:00:00Z")),
            ("Home ‧ Away".to_owned(), utc("2026-12-05T11:00:00Z")),
            ("North ‧ South".to_owned(), utc("2026-12-05T13:00:00Z")),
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

/// One playlist entry: an `#EXTINF` line and a location line of its own.
fn entry(group: &str, name: &str) -> String {
    let location = blake3::hash(format!("{group}\0{name}").as_bytes()).to_hex();
    format!(
        "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://media.fixture.invalid/events/{location}\n"
    )
}

fn playlist(entries: &[(&str, &str)]) -> Vec<u8> {
    let entries: Vec<String> = entries
        .iter()
        .map(|(group, name)| entry(group, name))
        .collect();
    join_entries(&entries)
}

/// Every Event whose start falls in a wide window around the fixtures.
fn all_events(core: &SparrowCore) -> Vec<EventSummary> {
    let mut events = Vec::new();
    let mut starts_at = utc("2026-01-01T00:00:00Z");
    while starts_at < utc("2028-12-31T00:00:00Z") {
        let ends_at = starts_at + Duration::days(EventQuery::MAX_DAYS);
        events.extend(window_between(core, starts_at, ends_at));
        starts_at = ends_at;
    }
    events
}

fn window(core: &SparrowCore, starts_at: &str, ends_at: &str) -> Vec<EventSummary> {
    window_between(core, utc(starts_at), utc(ends_at))
}

fn window_between(
    core: &SparrowCore,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
) -> Vec<EventSummary> {
    let mut request = PageRequest::first(limit(3));
    let mut events = Vec::new();
    loop {
        let page = core
            .list_events(EventQuery::new(starts_at, ends_at, request).expect("the window is valid"))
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
