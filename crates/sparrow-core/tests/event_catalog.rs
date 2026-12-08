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
    assert_eq!(prairie.carriers()[0].service(), Some("ZENTRO SE"));

    // A group naming two services: the second, written alone, is a label.
    let copperbrook = only(&events, "Copperbrook ‧ Slatebridge");
    assert_eq!(copperbrook.carriers()[0].service(), Some("Harbour Plus"));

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
        "20:00 Mesa ‧ Ridge ZENTRO US 5/12 XYZUS",
        "21:00 Plains ‧ Coast ZENTRO US 5/12 XYZUS",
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
    assert_eq!(events.len(), 29);

    // Names that come close to a shape but are not listings.
    let near_misses = events_core(
        &playlist(&[
            ("XYZ Stream SE", "↓ 5/12 00:00 Streaming North XYZ"),
            ("XYZ Stream SE", "24/7 Classics"),
            ("XYZ Stream SE", "08:45 Morning Club -"),
            ("XYZ Stream SE", "25:00 Late Show Stream SE 5/12 XYZSE"),
            ("XYZ Stream SE", "20:00 Match 31/2 XYZSE"),
            ("XYZ Stream SE", "20:00 5/12 XYZSE"),
            ("XYZ Stream SE", "20:00 Match Stream 5/12 XYZUS"),
            // Placeholder sides and titles, in every shape.
            ("XYZ Stream SE", "20:00 TBD ‧ TBA Stream SE 5/12 XYZSE"),
            ("XYZ Stream SE", "20:30 Home ‧ Unknown Stream SE 5/12 XYZSE"),
            ("XYZ Stream SE", "21:00 TBA VS TBD 05/12 - SLSE 1"),
            ("XYZ Stream SE", "21:30 TBD Stream SE 5/12 XYZSE"),
            ("XYZ Stream SE", "12:00 TBD 05/12 - SLSE 1"),
            ("XYZ Stream SE", "12:00 TBD - TBA 05/12 - SLSE 2"),
            ("XYZ Stream SE", "12:00 TBD at TBA 05/12 - SLSE 3"),
            (
                "XYZ Stream SE",
                "22:00 TBD VS TBA VS TBC Stream SE 5/12 XYZSE",
            ),
            (
                "XYZ Stream SE",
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
                "XYZ Stream SE",
                "20:40  Spaced  ‧ Out  Stream SE  5/12  XYZSE ",
            ),
            ("XYZ Stream SE", "21:40 Other ‧ Row Stream SE 5/12 XYZSE"),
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

    // Services publish their own start; the latest is the Event's.
    let quarry = only(&events, "Quarry Rovers ‧ Fernhill");
    assert_eq!(quarry.starts_at(), utc("2026-12-05T15:10:00Z"));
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
                "XYZ Orbit 7 Play NO",
                "16:10 Quarry Rovers ‧ Fernhill Orbit 7 Play 5/12 XYZNO",
                Some("Orbit 7 Play"),
                utc("2026-12-05T15:10:00Z"),
            ),
        ]
    );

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
            .all(|carrier| carrier.service() == Some("Picks SE"))
    );

    // Listings in different zones are compared as instants.
    let cross_zone = only(&events, "Oakhollow ‧ Elmspire");
    assert_eq!(cross_zone.starts_at(), utc("2026-12-05T23:30:00Z"));
    assert_eq!(
        group_names(cross_zone),
        [
            "Tidecast XYZ SE",
            "Harbourline Sports | Harbour Plus XYZ UK"
        ]
    );

    // A time-first and a status-first listing of the same sides join the
    // same Event.
    let hockey = only(&events, "Tallåsen AIK ‧ Frostvik HC");
    assert_eq!(
        group_names(hockey),
        ["XYZ Picks Play SE", "Hockey Live XYZ SE"]
    );
    assert_eq!(hockey.starts_at(), utc("2026-12-05T13:35:00Z"));
    assert_eq!(hockey.carriers()[0].service(), Some("Picks Play SE"));
}

#[tokio::test]
async fn a_channel_profile_answers_from_one_publication_with_this_carriers_label() {
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);

    // Two Carriers of one Event, each with its own label and listed start:
    // both profiles name the Event's start and their own label.
    let quarry = only(&events, "Quarry Rovers ‧ Fernhill");
    let profiles: Vec<_> = quarry
        .carriers()
        .iter()
        .map(|carrier| {
            let profile = core
                .channel_profile(carrier.channel().id())
                .expect("a Carrier has a profile");
            assert_eq!(profile.base_name(), carrier.channel().name());
            assert_eq!(profile.group(), carrier.channel().group());
            assert_eq!(profile.family(), [carrier.channel().id().clone()]);
            profile
        })
        .collect();
    let carried: Vec<_> = profiles
        .iter()
        .map(|profile| {
            let event = profile.event().expect("a Carrier carries its Event");
            (
                event.title(),
                event.sides().map(|sides| (sides.home(), sides.away())),
                event.starts_at(),
                event.service(),
            )
        })
        .collect();
    assert_eq!(
        carried,
        [
            (
                "Quarry Rovers ‧ Fernhill",
                Some(("Quarry Rovers", "Fernhill")),
                utc("2026-12-05T15:10:00Z"),
                Some("Tidecast SE"),
            ),
            (
                "Quarry Rovers ‧ Fernhill",
                Some(("Quarry Rovers", "Fernhill")),
                utc("2026-12-05T15:10:00Z"),
                Some("Orbit 7 Play"),
            ),
        ]
    );
    assert!(!format!("{:?}", profiles[0]).contains("Quarry"));

    // The Quality Variants of one guide row share one family, and each is
    // shown by its base name.
    let variants = events_core(
        &playlist(&[
            ("Fjordline", "Fjord Sport HD"),
            ("Fjordline", "Fjord Sport FHD"),
            ("Fjordline", "Fjord News HD"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let row = variants
        .channel_family(variants.status().generation().unwrap(), 1)
        .unwrap()
        .expect("the first guide row exists");
    let ids: Vec<_> = row
        .variants()
        .iter()
        .map(|channel| channel.id().clone())
        .collect();
    assert_eq!(ids.len(), 2);
    for channel in row.variants() {
        let profile = variants.channel_profile(channel.id()).unwrap();
        assert_eq!(profile.family(), ids);
        assert_eq!(profile.base_name(), "Fjord Sport");
        assert_eq!(profile.group(), "Fjordline");
        assert_eq!(profile.event(), None);
    }

    // A linear Channel carries no Event.
    let linear = core
        .search_channels(
            sparrow_core::SearchTerm::parse("Linear One").unwrap(),
            PageRequest::first(limit(1)),
        )
        .unwrap()
        .items()[0]
        .clone();
    let profile = core.channel_profile(linear.id()).unwrap();
    assert_eq!(profile.event(), None);
    assert_eq!(profile.group(), "Sweden");
    assert!(profile.family().contains(linear.id()));

    // An unknown Channel Identifier is not found.
    let unknown = sparrow_core::ChannelId::parse(format!("ch1_{}", "0".repeat(64))).unwrap();
    assert!(matches!(
        core.channel_profile(&unknown),
        Err(CoreError::ChannelNotFound { id }) if id == unknown
    ));
}

#[tokio::test]
async fn one_contest_in_three_shapes_is_one_event() {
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
            (
                "XYZ Stream SE",
                "18:10 Alder IK ‧ Birch HC Stream SE 5/12 XYZSE",
            ),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].starts_at(), utc("2026-12-05T17:10:00Z"));
    assert_eq!(sides(&events[0]), Some(("Alder IK", "Birch HC")));
    assert_eq!(
        group_names(&events[0]),
        ["Hockey XYZ SE", "Slotline XYZ SE", "XYZ Stream SE"]
    );
}

#[tokio::test]
async fn the_same_contest_written_differently_stays_apart() {
    // Matching is exact. A commentary note, more competition words, a
    // programme label or a squad qualifier is part of what a listing names,
    // so each of these is its own Event even when it is the same Contest.
    let core = events_core(EVENT_M3U, VALIDATED_AT).await;
    let events = all_events(&core);
    only(&events, "Upriver ‧ Downriver (ENG)");
    only(&events, "Upriver ‧ Downriver");
    only(
        &events,
        "Aldo Quill ‧ Bram Tessel Open Championship Semifinal",
    );
    only(&events, "Aldo Quill ‧ Bram Tessel Open Championship");

    let row = |listing: &str| ("XYZ Stream SE", format!("{listing} Stream SE 5/12 XYZSE"));
    let rows = [
        row("18:00 North Harbor (U17) VS South Ridge (U17)"),
        row("18:00 North Harbor (U19) VS South Ridge (U19)"),
        row("18:00 U17: North Harbor VS South Ridge"),
        row("18:00 U19: North Harbor VS South Ridge"),
        row("18:00 North Harbor VS South Ridge"),
        row("18:00 North Harbor U17 VS South Ridge U17"),
        row("18:10 Gullhaven ‧ Le Brumeux"),
        row("18:00 Gullhaven FC ‧ Le Brumeux AC"),
    ];
    let rows: Vec<(&str, &str)> = rows
        .iter()
        .map(|(group, name)| (*group, name.as_str()))
        .collect();
    let core = events_core(&playlist(&rows), VALIDATED_AT).await;
    assert!(
        all_events(&core)
            .iter()
            .all(|event| event.carriers().len() == 1)
    );
    assert_eq!(all_events(&core).len(), rows.len());
}

#[tokio::test]
async fn case_and_separator_never_tell_events_apart() {
    let shouted = ("XYZ Stream SE", "20:00 NORTH VS SOUTH Stream SE 5/12 XYZSE");
    let quiet = ("XYZ Arena SE", "20:00 North ‧ South Arena SE 5/12 XYZSE");
    let both = all_events(&events_core(&playlist(&[shouted, quiet]), VALIDATED_AT).await);
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].carriers().len(), 2);
    // Either listing alone gives the Event the same key.
    for alone in [shouted, quiet] {
        let events = all_events(&events_core(&playlist(&[alone]), VALIDATED_AT).await);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].key(), both[0].key());
    }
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
async fn a_match_listed_from_its_pre_show_to_kickoff_is_one_event_starting_at_kickoff() {
    // One service opens an hour early with a pre-show and lists that start;
    // the others list a few minutes before kickoff. The next day's fixture
    // of the same sides is another Event.
    let listings = |day: &str| {
        [
            ("XYZ Arena NO", "20:00", "Arena NO", "XYZNO"),
            ("XYZ Stream SE", "20:50", "Stream SE", "XYZSE"),
            ("XYZ Orbit Play SE", "20:55", "Orbit Play", "XYZSE"),
        ]
        .map(|(group, start, service, tag)| {
            (
                group,
                format!("{start} Alpha FC ‧ Beta United {service} {day}/12 {tag}"),
            )
        })
    };
    let rows: Vec<(&str, String)> = listings("5").into_iter().chain(listings("6")).collect();
    let pre_show_alone =
        all_events(&events_core(&playlist(&[(rows[0].0, &rows[0].1)]), VALIDATED_AT).await);
    let mut published = None;
    for order in [[0, 1, 2, 3, 4, 5], [5, 2, 4, 1, 3, 0], [1, 3, 5, 0, 2, 4]] {
        let ordered: Vec<(&str, &str)> = order
            .iter()
            .map(|index| (rows[*index].0, rows[*index].1.as_str()))
            .collect();
        let core = events_core(&playlist(&ordered), VALIDATED_AT).await;
        let events = all_events(&core);
        let shape: Vec<(DateTime<Utc>, Vec<DateTime<Utc>>)> = events
            .iter()
            .map(|event| {
                let mut starts: Vec<_> = event.carriers().iter().map(|c| c.starts_at()).collect();
                starts.sort();
                (event.starts_at(), starts)
            })
            .collect();
        assert_eq!(
            shape,
            [
                (
                    utc("2026-12-05T19:55:00Z"),
                    vec![
                        utc("2026-12-05T19:00:00Z"),
                        utc("2026-12-05T19:50:00Z"),
                        utc("2026-12-05T19:55:00Z"),
                    ],
                ),
                (
                    utc("2026-12-06T19:55:00Z"),
                    vec![
                        utc("2026-12-06T19:00:00Z"),
                        utc("2026-12-06T19:50:00Z"),
                        utc("2026-12-06T19:55:00Z"),
                    ],
                ),
            ],
            "{order:?}"
        );
        // The key is the pre-show's alone: it keeps the earliest start.
        assert_eq!(events[0].key(), pre_show_alone[0].key());
        let contents = event_contents(&core);
        assert_eq!(published.get_or_insert_with(|| contents.clone()), &contents);
    }
}

#[tokio::test]
async fn two_listings_with_two_sides_join_75_minutes_apart_and_not_76() {
    let listed = |start: &str| {
        (
            "XYZ Stream SE",
            format!("{start} Alpha ‧ Beta Stream SE 5/12 XYZSE"),
        )
    };
    for (later, events) in [("19:15", 1), ("19:16", 2)] {
        let rows = [listed("18:00"), listed(later)];
        let rows: Vec<(&str, &str)> = rows
            .iter()
            .map(|(group, name)| (*group, name.as_str()))
            .collect();
        let core = events_core(&playlist(&rows), VALIDATED_AT).await;
        assert_eq!(all_events(&core).len(), events, "18:00 and {later}");
    }
}

#[tokio::test]
async fn a_merged_event_never_spans_more_than_its_bound() {
    // The bound is measured from an Event's earliest listing. 12:08 is
    // within ten minutes of both 12:00 and 12:16, which are not within ten
    // minutes of each other: it joins 12:00, the earliest, and 12:16 opens a
    // new Event, whatever order the playlist lists them in. 19:15 is within
    // 75 minutes of 18:00; 19:16 is not.
    let title = |start: &str| format!("{start} Chain Cup Stream SE 5/12 XYZSE");
    let sided = |start: &str| format!("{start} Alpha ‧ Beta Stream SE 5/12 XYZSE");
    let rows = [
        title("12:16"),
        title("12:00"),
        title("12:08"),
        sided("19:16"),
        sided("19:15"),
        sided("18:00"),
    ];
    for order in [
        [0, 1, 2, 3, 4, 5],
        [1, 2, 0, 5, 3, 4],
        [2, 0, 1, 4, 5, 3],
        [0, 2, 1, 3, 5, 4],
        [1, 0, 2, 4, 3, 5],
        [2, 1, 0, 5, 4, 3],
    ] {
        let ordered: Vec<(&str, &str)> = order
            .iter()
            .map(|index| ("XYZ Stream SE", rows[*index].as_str()))
            .collect();
        let core = events_core(&playlist(&ordered), VALIDATED_AT).await;
        let mut events = carrier_names(&core, |name| name[..5].to_owned());
        for carriers in &mut events {
            carriers.sort();
        }
        assert_eq!(
            events,
            [
                vec!["12:00", "12:08"],
                vec!["12:16"],
                vec!["18:00", "19:15"],
                vec!["19:16"],
            ],
            "{order:?}"
        );
    }
}

#[tokio::test]
async fn a_service_label_is_an_edge_of_the_channel_group_name_in_order() {
    let core = events_core(
        &playlist(&[
            // The label's words are the group name's, adjacent or with a
            // brand token between them.
            ("XYZ Stream SE", "10:00 Relay One Stream SE 5/12 XYZSE"),
            ("Stream XYZ SE", "10:00 Relay Two Stream SE 5/12 XYZSE"),
            // Out of order: `Stream` comes after `Arena` in the group name,
            // so it stays.
            (
                "Arena Stream XYZ SE",
                "10:00 Relay Three Stream Arena SE 5/12 XYZSE",
            ),
            // The tail may leave out a trailing country code with a known
            // zone, but nothing else.
            ("XYZ Arena SE", "10:00 Relay Six Arena 5/12 XYZSE"),
            ("XYZ Arena Live", "10:00 Relay Seven Arena 5/12 XYZSE"),
            ("XYZ Arena US", "10:00 Relay Eight Arena 5/12 XYZSE"),
            // A run that neither starts at a head nor reaches the tail is not
            // a label.
            (
                "XYZ Stream SE Live",
                "10:00 Relay Five Stream SE 5/12 XYZSE",
            ),
            // A service name alone is the head of the name or of a `|`
            // segment, with the brand token after it; with its country code,
            // it skips the brand.
            ("Stream XYZ SE", "10:00 Relay Nine Stream 5/12 XYZSE"),
            (
                "Stream Max | Arena Plus XYZ SE",
                "10:00 Relay Ten Arena Plus 5/12 XYZSE",
            ),
            (
                "Arena Plus XYZ SE",
                "10:00 Relay Eleven Arena Plus SE 5/12 XYZSE",
            ),
            // A word from inside a service name alone is not a label, nor is
            // the second word of a service name.
            (
                "Arena Plus Max XYZ SE",
                "10:00 Relay Twelve Plus 5/12 XYZSE",
            ),
            ("Arena Plus XYZ SE", "10:00 Relay Thirteen Plus 5/12 XYZSE"),
            // A label-like word the group name lacks stays in the text.
            ("XYZ Stream SE", "10:00 Relay Four Stream HD SE 5/12 XYZSE"),
            // The label never takes the whole title.
            ("XYZ Relay SE", "10:00 Relay SE 5/12 XYZSE"),
            // `Women` is in the group name, but not in order before
            // `Stream SE`, so it stays and the relays stay apart.
            (
                "Stream XYZ Women SE",
                "11:00 Alpine Relay Women Stream SE 5/12 XYZSE",
            ),
            (
                "Arena XYZ Men NO",
                "11:00 Alpine Relay Men Arena NO 5/12 XYZNO",
            ),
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
            ("Relay", Some("SE")),
            ("Relay Eight Arena", None),
            ("Relay Eleven", Some("Arena Plus SE")),
            ("Relay Five Stream SE", None),
            ("Relay Four Stream HD", Some("SE")),
            ("Relay Nine", Some("Stream")),
            ("Relay One", Some("Stream SE")),
            ("Relay Seven Arena", None),
            ("Relay Six", Some("Arena")),
            ("Relay Ten", Some("Arena Plus")),
            ("Relay Thirteen Plus", None),
            ("Relay Three Stream", Some("Arena SE")),
            ("Relay Twelve Plus", None),
            ("Relay Two", Some("Stream SE")),
        ]
    );
}

#[tokio::test]
async fn words_from_the_middle_of_a_group_name_are_never_a_label() {
    // Two listings of one group at one start differ only in a last word
    // that the group name holds mid-name. They are two Events, and neither
    // joins the same title on a service whose label is its group's.
    let core = events_core(
        &playlist(&[
            (
                "Grand XYZ Cup Gala Night Arena SE",
                "17:30 Season Finale Cup 5/12 XYZSE",
            ),
            (
                "Grand XYZ Cup Gala Night Arena SE",
                "17:30 Season Finale Night 5/12 XYZSE",
            ),
            ("XYZ Stream SE", "17:30 Season Finale Stream SE 5/12 XYZSE"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let mut titles: Vec<String> = all_events(&core)
        .iter()
        .map(|event| {
            assert_eq!(event.carriers().len(), 1);
            event.title().to_owned()
        })
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        ["Season Finale", "Season Finale Cup", "Season Finale Night"]
    );
}

#[tokio::test]
async fn a_multi_service_group_lists_one_contest_once_per_service() {
    // Each Listing ends in a different one of its group's service names,
    // which are heads of the group name's `|` segments.
    let core = events_core(
        &playlist(&[
            (
                "Alba | Brava | Corsa XYZ SE",
                "17:30 Ridgeback ‧ Vale Brava 5/12 XYZSE",
            ),
            (
                "Alba | Brava | Corsa XYZ SE",
                "17:30 Ridgeback ‧ Vale Corsa 5/12 XYZSE",
            ),
            (
                "XYZ Stream SE",
                "17:30 Ridgeback ‧ Vale Stream SE 5/12 XYZSE",
            ),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    assert_eq!(events.len(), 1);
    assert_eq!(sides(&events[0]), Some(("Ridgeback", "Vale")));
    let mut services: Vec<Option<&str>> = events[0]
        .carriers()
        .iter()
        .map(|carrier| carrier.service())
        .collect();
    services.sort_unstable();
    assert_eq!(services, [Some("Brava"), Some("Corsa"), Some("Stream SE")]);
}

#[tokio::test]
async fn no_text_can_imitate_the_boundary_between_sides() {
    // The M3U reader keeps an embedded NUL. Moving it across the separator
    // names other sides, and a title is never a pair.
    let core = events_core(
        &playlist(&[
            (
                "Slotline XYZ SE",
                "12:00 Alpha\u{0}Beta VS Gamma 05/12 - SLSE 1",
            ),
            (
                "Slotline XYZ SE",
                "12:00 Alpha VS Beta\u{0}Gamma 05/12 - SLSE 2",
            ),
            ("Slotline XYZ SE", "12:00 Delta\u{0}Echo 05/12 - SLSE 3"),
            ("Slotline XYZ SE", "12:00 Delta VS Echo 05/12 - SLSE 4"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|event| event.carriers().len() == 1));
    let mut keys: Vec<&str> = events.iter().map(|event| event.key().as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 4);
}

#[tokio::test]
async fn a_group_name_reads_a_bar_as_a_separator_with_or_without_spaces() {
    let core = events_core(
        &playlist(&[
            // `Play` is the word before the country code, written against `|`.
            ("Brand Orbit Play|SE", "10:00 Alpine Relay Play 5/12 XYZSE"),
            ("XYZ Stream SE", "10:00 Alpine Relay Stream SE 5/12 XYZSE"),
            // A slot-suffixed listing finds its zone after `|`.
            ("Orbit|SE", "12:00 Harbour Cup 05/12 - SLSE 1"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    let relay = only(&events, "Alpine Relay");
    assert_eq!(relay.carriers().len(), 2);
    assert_eq!(
        only(&events, "Harbour Cup").starts_at(),
        utc("2026-12-05T11:00:00Z")
    );
}

#[tokio::test]
async fn separators_count_as_words_and_connectors_only_join_placeholders() {
    let core = events_core(
        &playlist(&[
            // Two adjacent separators are two: no sides.
            ("Slotline XYZ SE", "12:00 Alpha VS VS Beta 05/12 - SLSE 1"),
            (
                "XYZ Stream SE",
                "20:00 Alpha VS VS Beta Stream SE 5/12 XYZSE",
            ),
            (
                "XYZ Stream SE",
                "20:00 Alpha ‧ VS Beta Stream SE 5/12 XYZSE",
            ),
            // `At` before a placeholder is part of a title, not a connector.
            ("Slotline SE", "12:00 At X 05/12 - Slot"),
        ]),
        VALIDATED_AT,
    )
    .await;
    let events = all_events(&core);
    let slot = events
        .iter()
        .find(|event| {
            event.title() == "Alpha VS VS Beta" && event.starts_at() == utc("2026-12-05T11:00:00Z")
        })
        .expect("the slot listing is an Event");
    assert_eq!(slot.sides(), None);
    let doubled = events
        .iter()
        .find(|event| {
            event.title() == "Alpha VS VS Beta" && event.starts_at() == utc("2026-12-05T19:00:00Z")
        })
        .expect("the time-first listing is an Event");
    assert_eq!(doubled.sides(), None);
    assert_eq!(doubled.carriers().len(), 1);
    assert_eq!(
        sides(only(&events, "Alpha ‧ VS Beta")),
        Some(("Alpha", "VS Beta"))
    );
    assert_eq!(only(&events, "At X").sides(), None);
    assert_eq!(events.len(), 4);
}

#[tokio::test]
async fn a_listing_takes_the_nearest_year_its_day_exists_in() {
    let new_years_eve = events_core(
        &playlist(&[
            (
                "XYZ Stream SE",
                "20:00 Old Year ‧ Rivals Stream SE 31/12 XYZSE",
            ),
            ("XYZ Stream SE", "21:00 Late ‧ Show Stream SE 31/12 XYZSE"),
            (
                "XYZ Stream SE",
                "12:00 New Year ‧ Rivals Stream SE 1/1 XYZSE",
            ),
            ("XYZ Stream SE", "12:00 Leap ‧ Day Stream SE 29/2 XYZSE"),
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
                "XYZ Stream SE",
                "20:00 Old Year ‧ Rivals Stream SE 31/12 XYZSE",
            ),
            (
                "XYZ Stream SE",
                "12:00 New Year ‧ Rivals Stream SE 1/1 XYZSE",
            ),
            ("XYZ Stream SE", "15:00 Fresh ‧ Start Stream SE 1/1 XYZSE"),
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
            ("XYZ Stream SE", "02:30 Twice ‧ Over Stream SE 25/10 XYZSE"),
            (
                "XYZ Stream SE",
                "03:30 After ‧ Change Stream SE 25/10 XYZSE",
            ),
            (
                "XYZ Stream SE",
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
            ("XYZ Stream SE", "02:30 Never ‧ Was Stream SE 29/3 XYZSE"),
            ("XYZ Stream SE", "03:30 Summer ‧ Time Stream SE 29/3 XYZSE"),
            (
                "XYZ Stream FI",
                "12:00 Kuusikko ‧ Lumikko Stream FI 29/3 XYZFI",
            ),
            (
                "XYZ Stream FI",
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
async fn a_listing_with_another_match_text_never_changes_an_event() {
    // Each row names something else, though many share words, squads, starts
    // or a short form. Leaving any one out changes no other Event, neither
    // its Carriers nor its key.
    let rows = [
        "12:00 Home VS Ash",
        "12:00 Home VS Ash U17",
        "12:15 Home VS Ash U19",
        "12:00 Home VS Ash Cove",
        "12:10 Home VS Ash Bay",
        "12:00 North Fox ‧ South Red",
        "12:20 North Oaks ‧ South Lake",
        "12:00 Alpine Relay Women",
        "12:05 Alpine Relay",
        "12:00 Gullhaven FC ‧ Le Brumeux AC",
        "12:30 Gullhaven ‧ Le Brumeux",
        "12:00 U17: North Harbor VS South Ridge",
        "12:00 North Harbor VS South Ridge",
    ];
    let rows: Vec<String> = rows
        .iter()
        .map(|row| format!("{row} Stream SE 5/12 XYZSE"))
        .collect();
    let core_of = |rows: &[&String]| {
        let rows: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| ("XYZ Stream SE", row.as_str()))
            .collect();
        playlist(&rows)
    };
    let all: Vec<&String> = rows.iter().collect();
    let everything = event_contents(&events_core(&core_of(&all), VALIDATED_AT).await);
    assert_eq!(everything.len(), rows.len());
    for left_out in 0..rows.len() {
        let kept: Vec<&String> = rows
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != left_out)
            .map(|(_, row)| row)
            .collect();
        let contents = event_contents(&events_core(&core_of(&kept), VALIDATED_AT).await);
        assert_eq!(contents.len(), rows.len() - 1);
        for (key, content) in &contents {
            assert_eq!(everything.get(key), Some(content), "{}", rows[left_out]);
        }
    }

    // A later Listing of the same text in its own Event changes neither noon
    // Event.
    let noon = |extra: &[&str]| {
        let mut rows: Vec<String> = [
            "12:00 Home VS Ash",
            "12:00 Home VS Ash U17",
            "12:15 Home VS Ash U19",
            "13:16 Home VS Ash U17",
        ]
        .iter()
        .chain(extra)
        .map(|row| format!("{row} Stream SE 5/12 XYZSE"))
        .collect();
        rows.sort();
        rows
    };
    let before = noon(&[]);
    let after = noon(&["13:16 Home VS Ash"]);
    let before = event_contents(
        &events_core(&core_of(&before.iter().collect::<Vec<_>>()), VALIDATED_AT).await,
    );
    let after = event_contents(
        &events_core(&core_of(&after.iter().collect::<Vec<_>>()), VALIDATED_AT).await,
    );
    assert_eq!(before.len(), 4);
    assert_eq!(after.len(), 5);
    assert!(
        before
            .iter()
            .all(|(key, content)| after.get(key) == Some(content))
    );
}

#[tokio::test]
async fn an_earlier_carrier_moves_the_event_key_and_a_later_one_does_not() {
    let listed = ("XYZ Stream SE", "12:00 Home ‧ Away Stream SE 5/12 XYZSE");
    async fn key(rows: &[(&str, &str)]) -> sparrow_core::EventKey {
        let events = all_events(&events_core(&playlist(rows), VALIDATED_AT).await);
        assert_eq!(events.len(), 1);
        events[0].key().clone()
    }
    let alone = key(&[listed]).await;
    let later = key(&[
        listed,
        ("XYZ Arena NO", "12:20 Home ‧ Away Arena NO 5/12 XYZNO"),
    ])
    .await;
    let earlier = key(&[
        listed,
        ("XYZ Arena NO", "11:40 Home ‧ Away Arena NO 5/12 XYZNO"),
    ])
    .await;
    assert_eq!(later, alone);
    assert_ne!(earlier, alone);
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
    assert_eq!(coverage.events, 29);
    assert_eq!(coverage.events_with_several_carriers, 6);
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
        ("XYZ Stream SE", "12:00 Home ‧ Away Stream SE 5/12 XYZSE"),
        ("XYZ Stream SE", "14:00 North ‧ South Stream SE 5/12 XYZSE"),
        (
            "XYZ Stream SE",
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
