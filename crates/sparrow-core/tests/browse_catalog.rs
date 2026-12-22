mod support;

use std::collections::{BTreeMap, HashSet};

use sparrow_core::{
    CatalogGeneration, ChannelDirection, ChannelGroupFilter, ChannelQuality, ChannelQuery,
    ChannelSummary, CoreError, InputField, InputReason, PageCursor, PageLimit, PageRequest,
    RefreshTrigger, SourceConfigurationInput, SourceKind, SparrowCore,
};
use support::{MemorySnapshotStore, ScriptedSource, adapters};

const BROWSE_M3U: &[u8] = include_bytes!("fixtures/browse_channels.m3u");
const REORDERED_BROWSE_M3U: &[u8] = include_bytes!("fixtures/browse_channels_reordered.m3u");
const QUALITY_VARIANTS_M3U: &[u8] = include_bytes!("fixtures/quality_variants.m3u");
const SOURCE_LOCATION: &str = "https://source-user:source-secret@private-provider.fixture.invalid/browse.m3u?token=source-canary";

#[tokio::test]
async fn source_groups_are_deterministically_ordered_counted_and_bounded() {
    let (core, source) = browse_core(BROWSE_M3U).await;
    let first = core
        .list_groups(PageRequest::first(page_limit(2)))
        .expect("the first group page is available");

    assert_eq!(group_observations(&first), [("Sports", 2), ("News", 3)]);
    assert_ne!(first.generation().get(), 0);
    assert!(first.generation().get() <= CatalogGeneration::MAX_SAFE_INTEGER);
    assert_eq!(core.status().generation(), Some(first.generation()));
    let second_cursor = round_trip(first.next().expect("more groups remain"));
    let second = core
        .list_groups(PageRequest::after(second_cursor, page_limit(2)))
        .expect("the second group page is available");
    assert_eq!(group_observations(&second), [("Culture", 1), ("", 1)]);
    let third_cursor = round_trip(second.next().expect("one group remains"));
    let third = core
        .list_groups(PageRequest::after(third_cursor, page_limit(2)))
        .expect("the final group page is available");
    assert_eq!(group_observations(&third), [("Kids", 1)]);
    assert!(third.next().is_none());
    assert_eq!(source.open_count(), 1);
}

#[tokio::test]
async fn channel_pages_are_stable_filtered_and_cover_exact_boundaries() {
    let (core, _) = browse_core(BROWSE_M3U).await;
    let first = core
        .list_channels(ChannelQuery::all(PageRequest::first(page_limit(4))))
        .expect("the first Channel page is available");
    let second = core
        .list_channels(ChannelQuery::all(PageRequest::after(
            round_trip(first.next().expect("an exact second page remains")),
            page_limit(4),
        )))
        .expect("the exact final Channel page is available");

    assert_eq!(first.items().len(), 4);
    assert_eq!(second.items().len(), 4);
    assert!(second.next().is_none());

    let observed = collect_all_channels(&core, 3);
    assert_eq!(observed.len(), 8);
    assert_eq!(
        observed
            .iter()
            .map(|(_, name, group)| (name.as_str(), group.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Arena", "Sports"),
            ("Arena Two", "Sports"),
            ("Daily", "News"),
            ("Daily", "News"),
            ("Alpha", "News"),
            ("Museum", "Culture"),
            ("Ungrouped", ""),
            ("Junior", "Kids"),
        ]
    );
    let mut ids = observed
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), observed.len());

    let news = core
        .list_channels(ChannelQuery::in_group(
            group_filter("News"),
            PageRequest::first(page_limit(10)),
        ))
        .expect("the News group is queryable");
    assert_eq!(
        news.items()
            .iter()
            .map(|channel| channel.name())
            .collect::<Vec<_>>(),
        ["Daily", "Daily", "Alpha"]
    );
    assert!(news.next().is_none());

    let ungrouped = core
        .list_channels(ChannelQuery::in_group(
            group_filter(""),
            PageRequest::first(page_limit(10)),
        ))
        .expect("the empty filter selects the ungrouped group");
    assert_eq!(
        ungrouped
            .items()
            .iter()
            .map(|channel| channel.name())
            .collect::<Vec<_>>(),
        ["Ungrouped"]
    );

    let missing = core
        .list_channels(ChannelQuery::in_group(
            group_filter("Missing"),
            PageRequest::first(page_limit(10)),
        ))
        .expect("an unknown group has an empty result");
    assert!(missing.items().is_empty());
    assert!(missing.next().is_none());
}

#[tokio::test]
async fn browse_pages_keep_m3u_source_order_instead_of_alphabetical_names() {
    let m3u = b"#EXTM3U\n\
         #EXTINF:-1 group-title=\"Sweden\",SVT 1\n\
         https://media.fixture.invalid/svt1.ts\n\
         #EXTINF:-1 group-title=\"Sweden\",SVT 2\n\
         https://media.fixture.invalid/svt2.ts\n\
         #EXTINF:-1 group-title=\"Norway\",NRK 1\n\
         https://media.fixture.invalid/nrk1.ts\n\
         #EXTINF:-1 group-title=\"Sweden\",Al Jazeera\n\
         https://media.fixture.invalid/aljazeera.ts\n";
    let (core, _) = browse_core(m3u).await;

    let groups = core
        .list_groups(PageRequest::first(page_limit(10)))
        .expect("source groups are available");
    assert_eq!(group_observations(&groups), [("Sweden", 3), ("Norway", 1)]);

    let sweden = core
        .list_channels(ChannelQuery::in_group(
            group_filter("Sweden"),
            PageRequest::first(page_limit(10)),
        ))
        .expect("the Sweden group is queryable");
    assert_eq!(
        sweden
            .items()
            .iter()
            .map(|channel| channel.name())
            .collect::<Vec<_>>(),
        ["SVT 1", "SVT 2", "Al Jazeera"]
    );

    let all = collect_all_channels(&core, 10);
    assert_eq!(
        all.iter()
            .map(|(_, name, group)| (name.as_str(), group.as_str()))
            .collect::<Vec<_>>(),
        [
            ("SVT 1", "Sweden"),
            ("SVT 2", "Sweden"),
            ("Al Jazeera", "Sweden"),
            ("NRK 1", "Norway"),
        ]
    );
}

#[tokio::test]
async fn quality_variants_share_a_channel_number_counted_in_channel_catalog_order() {
    use ChannelQuality::{Fhd, Hd, Sd, Uhd};

    let (core, _) = browse_core(QUALITY_VARIANTS_M3U).await;
    let all = core
        .list_channels(ChannelQuery::all(PageRequest::first(page_limit(20))))
        .expect("the Channel page is available");

    // The Sport entries interleave with Sweden in the M3U Source; numbers
    // follow the group-clustered order "All channels" browses in.
    assert_eq!(
        placements(all.items()),
        [
            (1, "SVT1 SD SE", Some((Sd, "SVT1 SE"))),
            (1, "SVT1 HD SE", Some((Hd, "SVT1 SE"))),
            (1, "svt1 [FHD] se", Some((Fhd, "svt1 se"))),
            (2, "SVT2 HD SE", Some((Hd, "SVT2 SE"))),
            (3, "Kunskapskanalen", None),
            (4, "Arena HD", Some((Hd, "Arena"))),
            (4, "Arena 4K", Some((Uhd, "Arena"))),
            (5, "Arena HD", Some((Hd, "Arena"))),
            (6, "HD", None),
        ]
    );

    let sport = core
        .list_channels(ChannelQuery::in_group(
            group_filter("Sport"),
            PageRequest::first(page_limit(20)),
        ))
        .expect("the Sport group is queryable");
    assert_eq!(placements(sport.items()), placements(&all.items()[5..]));

    let uhd = &all.items()[6];
    let details = core
        .channel(uhd.id())
        .expect("a listed Channel has details");
    assert_eq!(details.name(), "Arena 4K");
    assert_eq!(details.number(), 4);
    assert_eq!(details.variant(), uhd.variant());
}

#[tokio::test]
async fn adjacent_families_follow_catalog_order_skip_exact_hidden_groups_and_stop_at_ends() {
    use ChannelDirection::{Next, Previous};

    let (core, source) = browse_core(BROWSE_M3U).await;
    let generation = core.status().generation().unwrap();
    let hidden = HashSet::from(["News".to_owned(), "Culture".to_owned()]);
    let next = core
        .adjacent_channel_family(generation, 2, Next, &hidden)
        .unwrap()
        .unwrap();
    assert_eq!(next.generation(), generation);
    assert_eq!(next.number(), 7);
    assert_eq!(next.variants()[0].group(), "");

    let previous = core
        .adjacent_channel_family(generation, 7, Previous, &hidden)
        .unwrap()
        .unwrap();
    assert_eq!(previous.number(), 2);
    assert_eq!(previous.variants()[0].name(), "Arena Two");

    // A playing Channel remains an anchor after its group is hidden.
    assert_eq!(
        core.adjacent_channel_family(generation, 4, Next, &hidden)
            .unwrap()
            .unwrap()
            .number(),
        7
    );
    assert_eq!(
        core.adjacent_channel_family(generation, 2, Next, &HashSet::from(["news".into()]))
            .unwrap()
            .unwrap()
            .number(),
        3
    );

    assert!(
        core.adjacent_channel_family(generation, 1, Previous, &hidden)
            .unwrap()
            .is_none()
    );
    assert!(
        core.adjacent_channel_family(generation, 8, Next, &hidden)
            .unwrap()
            .is_none()
    );
    assert!(
        core.adjacent_channel_family(generation, 0, Next, &hidden)
            .unwrap()
            .is_none()
    );
    let hidden_tail = HashSet::from(["News".into(), "Culture".into(), "".into(), "Kids".into()]);
    assert!(
        core.adjacent_channel_family(generation, 2, Next, &hidden_tail)
            .unwrap()
            .is_none()
    );
    // Museum is the sole visible family.
    let only_culture = HashSet::from(["News".into(), "Sports".into(), "".into(), "Kids".into()]);
    for direction in [Previous, Next] {
        assert!(
            core.adjacent_channel_family(generation, 6, direction, &only_culture)
                .unwrap()
                .is_none()
        );
    }

    // From a hidden family the order wraps, so either direction leads back.
    let hidden_ends = HashSet::from(["Kids".into(), "".into()]);
    let family = |number, direction, hidden: &HashSet<String>| {
        core.adjacent_channel_family(generation, number, direction, hidden)
            .unwrap()
            .map(|family| family.number())
    };
    assert_eq!(family(8, Next, &hidden_ends), Some(1));
    assert_eq!(family(8, Previous, &hidden_ends), Some(6));
    let hidden_start = HashSet::from(["Sports".into()]);
    assert_eq!(family(1, Previous, &hidden_start), Some(8));
    let everything = ["Sports", "News", "Culture", "", "Kids"];
    let everything = everything.map(str::to_owned).into();
    assert_eq!(family(4, Next, &everything), None);
    assert_eq!(family(4, Previous, &everything), None);
    assert_eq!(source.open_count(), 1);
}

#[tokio::test]
async fn number_lookup_and_zap_return_complete_families_and_reject_stale_generations() {
    use ChannelDirection::{Next, Previous};

    let (core, _) = browse_core(QUALITY_VARIANTS_M3U).await;
    let generation = core.status().generation().unwrap();
    let first = core.channel_family(generation, 1).unwrap().unwrap();
    assert_eq!(first.generation(), generation);
    assert_eq!(first.number(), 1);
    assert_eq!(
        first
            .variants()
            .iter()
            .map(ChannelSummary::name)
            .collect::<Vec<_>>(),
        ["SVT1 SD SE", "SVT1 HD SE", "svt1 [FHD] se"],
    );
    assert!(
        core.adjacent_channel_family(generation, first.number(), Previous, &HashSet::new())
            .unwrap()
            .is_none()
    );
    let next = core
        .adjacent_channel_family(generation, 1, Next, &HashSet::new())
        .unwrap()
        .unwrap();
    assert_eq!(next.number(), 2);
    let previous = core
        .adjacent_channel_family(generation, 5, Previous, &HashSet::new())
        .unwrap()
        .unwrap();
    assert_eq!(previous.number(), 4);
    assert_eq!(
        previous
            .variants()
            .iter()
            .map(ChannelSummary::name)
            .collect::<Vec<_>>(),
        ["Arena HD", "Arena 4K"],
    );
    assert!(core.channel_family(generation, u32::MAX).unwrap().is_none());

    let (replacement, _) = browse_core(BROWSE_M3U).await;
    let current = replacement.status().generation().unwrap();
    assert_ne!(generation, current);
    assert_eq!(
        replacement.channel_family(generation, 1),
        Err(CoreError::StaleCursor { current })
    );
    assert_eq!(
        replacement.adjacent_channel_family(generation, 1, Next, &HashSet::new()),
        Err(CoreError::StaleCursor { current }),
    );
}

#[tokio::test]
async fn playback_channel_lookup_and_zap_follow_the_channel_after_a_reorder() {
    use ChannelDirection::{Next, Previous};

    let first = "#EXTINF:-1,First\nhttps://media.fixture.invalid/first.ts\n";
    let playing = "#EXTINF:-1,Playing\nhttps://media.fixture.invalid/playing.ts\n";
    let last = "#EXTINF:-1,Last\nhttps://media.fixture.invalid/last.ts\n";
    let (core, source) = browse_core(format!("#EXTM3U\n{first}{playing}{last}").as_bytes()).await;
    let channels = core
        .list_channels(ChannelQuery::all(PageRequest::first(page_limit(10))))
        .unwrap();
    let tuned = &channels.items()[1];
    assert_eq!(tuned.number(), 2);

    source.replace_bytes(SourceKind::M3u, format!("#EXTM3U\n{last}{first}{playing}"));
    core.refresh(RefreshTrigger::Manual).await;

    let current = core.status().generation().unwrap();
    assert_ne!(current, channels.generation());
    let number = core.channel_number(current, tuned.id()).unwrap().unwrap();
    let family = core.channel_family(current, number).unwrap().unwrap();
    assert_eq!(family.number(), 3);
    assert_eq!(family.variants()[0].id(), tuned.id());
    assert_eq!(
        core.adjacent_channel_family(current, number, Previous, &HashSet::new())
            .unwrap()
            .unwrap()
            .variants()[0]
            .id(),
        channels.items()[0].id()
    );
    assert!(
        core.adjacent_channel_family(current, number, Next, &HashSet::new())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        core.channel_number(channels.generation(), tuned.id()),
        Err(CoreError::StaleCursor { current })
    );
}

#[tokio::test]
async fn every_source_derived_group_is_safe_to_round_trip_as_an_exact_filter() {
    let oversized_group = "x".repeat(1025);
    let m3u = format!(
        "#EXTM3U\n\
         #EXTINF:-1 group-title=\"Valid\",Valid Channel\n\
         https://media.fixture.invalid/valid.ts\n\
         #EXTINF:-1 group-title=\"invalid\u{0007}control\",Control Group\n\
         https://media.fixture.invalid/control.ts\n\
         #EXTINF:-1 group-title=\"{oversized_group}\",Oversized Group\n\
         https://media.fixture.invalid/oversized.ts\n"
    );
    let (core, _) = browse_core(m3u.as_bytes()).await;
    let groups = core
        .list_groups(PageRequest::first(page_limit(10)))
        .expect("normalized source groups are available");

    assert_eq!(group_observations(&groups), [("Valid", 1), ("", 2)]);
    for group in groups.items() {
        let filter = ChannelGroupFilter::parse(group.name().to_owned())
            .expect("every emitted group round-trips through the query boundary");
        let channels = core
            .list_channels(ChannelQuery::in_group(
                filter,
                PageRequest::first(page_limit(10)),
            ))
            .expect("every emitted group remains browseable");
        assert_eq!(channels.items().len(), group.channel_count() as usize);
    }
}

#[tokio::test]
async fn recognizable_entries_keep_duplicate_aware_ids_across_reorder_and_location_changes() {
    let (first, _) = browse_core(BROWSE_M3U).await;
    let (reordered, _) = browse_core(REORDERED_BROWSE_M3U).await;
    let first_ids = ids_by_recognizable_seed(&first);
    let reordered_ids = ids_by_recognizable_seed(&reordered);

    assert_eq!(first_ids, reordered_ids);
    assert_eq!(
        first_ids[&(String::from("news"), String::from("daily"))].len(),
        2
    );
    assert_ne!(
        first_ids[&(String::from("news"), String::from("daily"))][0],
        first_ids[&(String::from("news"), String::from("daily"))][1]
    );
    for ids in first_ids.values() {
        for id in ids {
            assert!(id.starts_with("ch1_"));
        }
    }
}

#[tokio::test]
async fn cursors_are_scoped_to_their_query_shape_and_expose_no_source_data() {
    let (core, _) = browse_core(BROWSE_M3U).await;
    let groups = core
        .list_groups(PageRequest::first(page_limit(1)))
        .expect("group page is available");
    let groups_cursor = round_trip(groups.next().expect("more groups remain"));

    assert!(matches!(
        core.list_channels(ChannelQuery::all(PageRequest::after(
            groups_cursor,
            page_limit(1),
        ))),
        Err(CoreError::InvalidInput {
            field: InputField::PageCursor,
            reason: InputReason::CursorQueryMismatch,
        })
    ));

    let news = core
        .list_channels(ChannelQuery::in_group(
            group_filter("News"),
            PageRequest::first(page_limit(1)),
        ))
        .expect("News page is available");
    let news_cursor = round_trip(news.next().expect("more News Channels remain"));
    assert!(matches!(
        core.list_channels(ChannelQuery::in_group(
            group_filter("Sports"),
            PageRequest::after(news_cursor, page_limit(1)),
        )),
        Err(CoreError::InvalidInput {
            field: InputField::PageCursor,
            reason: InputReason::CursorQueryMismatch,
        })
    ));

    let all = core
        .list_channels(ChannelQuery::all(PageRequest::first(page_limit(1))))
        .expect("Channel page is available");
    let diagnostic = format!("{groups:?} {all:?}");
    for private in [
        "source-user",
        "source-secret",
        "private-provider.fixture.invalid",
        "playback-user",
        "playback-secret",
        "private-media.fixture.invalid",
        "browse-canary",
        "source-canary",
    ] {
        assert!(
            !diagnostic.contains(private),
            "private marker leaked: {private}"
        );
        assert!(
            !all.next()
                .expect("more Channels remain")
                .as_str()
                .contains(private),
            "private marker leaked through cursor: {private}"
        );
    }
}

#[tokio::test]
async fn cursor_generations_are_restart_stable_but_invalidate_changed_catalog_inputs() {
    let (first, _) = browse_core(BROWSE_M3U).await;
    let first_page = first
        .list_channels(ChannelQuery::all(PageRequest::first(page_limit(1))))
        .expect("the first catalog is queryable");
    let cursor = round_trip(first_page.next().expect("more Channels remain"));

    let (same_restart, _) = browse_core(BROWSE_M3U).await;
    let continued = same_restart
        .list_channels(ChannelQuery::all(PageRequest::after(
            cursor.clone(),
            page_limit(1),
        )))
        .expect("the same configuration and snapshot retain cursor compatibility");
    assert_eq!(continued.generation(), first_page.generation());

    let (changed_snapshot, _) = browse_core(REORDERED_BROWSE_M3U).await;
    let changed_snapshot_generation = changed_snapshot
        .status()
        .generation()
        .expect("the changed snapshot published a catalog");
    assert_ne!(changed_snapshot_generation, first_page.generation());
    assert_eq!(
        changed_snapshot
            .list_channels(ChannelQuery::all(PageRequest::after(
                cursor.clone(),
                page_limit(1),
            )))
            .expect_err("a cursor cannot cross M3U snapshot content"),
        CoreError::StaleCursor {
            current: changed_snapshot_generation,
        }
    );

    let (changed_configuration, _) = browse_core_at(
        BROWSE_M3U,
        "https://private-provider.fixture.invalid/another-source.m3u?token=other-secret",
    )
    .await;
    let changed_configuration_generation = changed_configuration
        .status()
        .generation()
        .expect("the changed configuration published a catalog");
    assert_ne!(changed_configuration_generation, first_page.generation());
    assert_eq!(
        changed_configuration
            .list_channels(ChannelQuery::all(
                PageRequest::after(cursor, page_limit(1),)
            ))
            .expect_err("a cursor cannot cross Source Configurations"),
        CoreError::StaleCursor {
            current: changed_configuration_generation,
        }
    );
}

async fn browse_core(m3u: &[u8]) -> (SparrowCore, ScriptedSource) {
    browse_core_at(m3u, SOURCE_LOCATION).await
}

async fn browse_core_at(m3u: &[u8], source_location: &str) -> (SparrowCore, ScriptedSource) {
    let source = ScriptedSource::from_bytes(m3u.to_vec());
    let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        source_location,
        None::<String>,
    ))
    .expect("the fixture Source Configuration is valid");
    let core = SparrowCore::bootstrap(
        Some(configuration),
        adapters(source.clone(), MemorySnapshotStore::default()),
    )
    .await
    .expect("bootstrap remains usable");
    (core, source)
}

fn collect_all_channels(core: &SparrowCore, limit: u16) -> Vec<(String, String, String)> {
    let mut request = PageRequest::first(page_limit(limit));
    let mut observed = Vec::new();
    loop {
        let page = core
            .list_channels(ChannelQuery::all(request))
            .expect("Channel page is available");
        assert!(page.items().len() <= usize::from(limit));
        observed.extend(page.items().iter().map(|channel| {
            (
                channel.id().as_str().to_owned(),
                channel.name().to_owned(),
                channel.group().to_owned(),
            )
        }));
        let Some(next) = page.next() else {
            break;
        };
        request = PageRequest::after(round_trip(next), page_limit(limit));
    }
    observed
}

/// A Channel's number, name and Quality Variant facts as a comparable tuple.
type Placement<'a> = (u32, &'a str, Option<(ChannelQuality, &'a str)>);

fn placements(channels: &[ChannelSummary]) -> Vec<Placement<'_>> {
    channels
        .iter()
        .map(|channel| {
            (
                channel.number(),
                channel.name(),
                channel
                    .variant()
                    .map(|variant| (variant.quality(), variant.base_name())),
            )
        })
        .collect()
}

fn ids_by_recognizable_seed(core: &SparrowCore) -> BTreeMap<(String, String), Vec<String>> {
    let mut by_seed = BTreeMap::<(String, String), Vec<String>>::new();
    for (id, name, group) in collect_all_channels(core, 2) {
        by_seed
            .entry((group.to_lowercase(), name.to_lowercase()))
            .or_default()
            .push(id);
    }
    for ids in by_seed.values_mut() {
        ids.sort_unstable();
    }
    by_seed
}

fn group_observations(
    page: &sparrow_core::Page<sparrow_core::ChannelGroupView>,
) -> Vec<(&str, u32)> {
    page.items()
        .iter()
        .map(|group| (group.name(), group.channel_count()))
        .collect()
}

fn round_trip(cursor: &PageCursor) -> PageCursor {
    PageCursor::parse(cursor.as_str()).expect("a generated cursor round-trips at the boundary")
}

fn page_limit(value: u16) -> PageLimit {
    PageLimit::new(value).expect("fixture page limit is valid")
}

fn group_filter(value: &str) -> ChannelGroupFilter {
    ChannelGroupFilter::parse(value).expect("fixture Channel Group filter is valid")
}
