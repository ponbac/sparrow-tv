mod support;

use chrono::{DateTime, Duration, Utc};
use sparrow_core::{
    ChannelQuery, CoreError, GuideProgramme, InputField, InputReason, PageLimit, PageRequest,
    RefreshTrigger, SourceConfigurationInput, SourceKind, SparrowCore, WatchedChannelKey,
    WatchedFamily, WatchedFamilyQuery,
};
use support::{MemorySnapshotStore, ScriptedSource, adapters_at};

const NOW: &str = "2026-12-05T08:00:00Z";
const GROUP: &str = "Orbit Play XYZ SE";
const EVENT: &str = "20:40 Alpha FC ‧ Beta FC Orbit Play SE 5/12 XYZSE";

/// A family of two Quality Variants with a guide, two families of one name,
/// an Event Channel, a Channel without a group, and a name used in a
/// second group.
fn channels() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (GROUP, "orbit.one", "Orbit One HD"),
        (GROUP, "orbit.one", "Orbit One 4K"),
        (GROUP, "", "Twin Feed"),
        (GROUP, "", "Gamma Arena"),
        (GROUP, "", "Twin Feed"),
        (GROUP, "", EVENT),
        ("", "", "Loose Channel"),
        ("Tidecast XYZ SE", "", "Gamma Arena"),
    ]
}

const GUIDE: &str = r#"<tv>
    <channel id="orbit.one"><display-name>Orbit One</display-name></channel>
    <programme start="20261205060000 +0000" stop="20261205070000 +0000" channel="orbit.one"><title>Before</title></programme>
    <programme start="20261205073000 +0000" stop="20261205083000 +0000" channel="orbit.one"><title>Morning Desk</title></programme>
    <programme start="20261205120000 +0000" stop="20261205130000 +0000" channel="orbit.one"><title>After</title></programme>
</tv>"#;

fn m3u(channels: &[(&str, &str, &str)]) -> String {
    let mut m3u = String::from("#EXTM3U\n");
    for (index, (group, id, name)) in channels.iter().enumerate() {
        let group = if group.is_empty() {
            String::new()
        } else {
            format!(" group-title=\"{group}\"")
        };
        let id = if id.is_empty() {
            String::new()
        } else {
            format!(" tvg-id=\"{id}\"")
        };
        m3u.push_str(&format!(
            "#EXTINF:-1{id}{group},{name}\nhttps://media.fixture.invalid/{index}.ts\n"
        ));
    }
    m3u
}

async fn core(m3u: String) -> (SparrowCore, ScriptedSource) {
    let source = ScriptedSource::from_bytes(m3u).with_epg_bytes(GUIDE.as_bytes().to_vec());
    let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "https://fixture.invalid/channels.m3u",
        Some("https://fixture.invalid/guide.xml"),
    ))
    .unwrap();
    let core = SparrowCore::bootstrap(
        Some(configuration),
        adapters_at(source.clone(), MemorySnapshotStore::default(), NOW),
    )
    .await
    .expect("fixture bootstrap remains usable");
    (core, source)
}

fn utc(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn keys(keys: &[(&str, &str)]) -> Vec<WatchedChannelKey> {
    keys.iter()
        .map(|(group, name)| WatchedChannelKey::new(group, name))
        .collect()
}

fn query(keys: Vec<WatchedChannelKey>, limit: usize) -> WatchedFamilyQuery {
    let starts = utc(NOW) - Duration::minutes(30);
    WatchedFamilyQuery::new(keys, limit, starts, starts + Duration::hours(3)).unwrap()
}

fn find_up_to(
    core: &SparrowCore,
    keys: Vec<WatchedChannelKey>,
    limit: usize,
) -> Vec<WatchedFamily> {
    let generation = core.status().generation().unwrap();
    core.find_watched_families(generation, &query(keys, limit))
        .unwrap()
}

fn find(core: &SparrowCore, wanted: &[(&str, &str)]) -> Vec<WatchedFamily> {
    find_up_to(core, keys(wanted), 12)
}

fn names(family: &WatchedFamily) -> Vec<&str> {
    family
        .channels()
        .iter()
        .map(|row| row.channel().name())
        .collect()
}

/// Each answer's first Channel name and how many keys name it.
fn answers(found: &[WatchedFamily]) -> Vec<(&str, usize)> {
    found
        .iter()
        .map(|family| (family.channels()[0].channel().name(), family.keys().len()))
        .collect()
}

/// Whether the Channel named `name` carries an Event.
fn carries_an_event(core: &SparrowCore, name: &str) -> bool {
    let page = core
        .list_channels(ChannelQuery::all(PageRequest::first(
            PageLimit::new(24).unwrap(),
        )))
        .unwrap();
    let channel = page
        .items()
        .iter()
        .find(|channel| channel.name() == name)
        .unwrap();
    core.channel_profile(channel.id())
        .unwrap()
        .event()
        .is_some()
}

#[tokio::test]
async fn a_key_finds_its_family_with_every_variant_and_the_windows_programmes() {
    let (core, _) = core(m3u(&channels())).await;
    let found = find(&core, &[(GROUP, "Orbit One")]);
    let [family] = found.as_slice() else {
        panic!("the family is found");
    };
    assert_eq!(names(family), ["Orbit One HD", "Orbit One 4K"]);
    assert_eq!(family.number(), family.channels()[0].channel().number());
    for row in family.channels() {
        let titles: Vec<_> = row.programmes().iter().map(GuideProgramme::title).collect();
        assert_eq!(titles, ["Morning Desk"], "only the window's Programmes");
    }
}

#[tokio::test]
async fn case_and_spacing_changes_match_in_a_name_but_not_in_a_group() {
    let (core, _) = core(m3u(&channels())).await;
    let found = find(
        &core,
        &[
            ("orbit play xyz se", "Orbit One"),
            ("Tidecast XYZ SE", "Orbit One"),
            (GROUP, "ORBIT   one"),
        ],
    );
    assert_eq!(answers(&found), [("Orbit One HD", 1)]);
}

/// Every family whose name matches is counted before the Event rule, so
/// an ordinary Channel beside an Event Channel of its name is no answer.
#[tokio::test]
async fn every_matching_family_counts_and_one_with_an_event_channel_answers_nothing() {
    let (sparrow, _) = core(m3u(&channels())).await;
    let found = find(
        &sparrow,
        &[(GROUP, "Twin Feed"), (GROUP, EVENT), (GROUP, "Gamma Arena")],
    );
    // Either twin could be the dead feed, and the same name in another
    // group is no rival.
    assert_eq!(answers(&found), [("Gamma Arena", 1)]);

    // A family whose second Quality Variant carries the Event, then an
    // Event Channel and an ordinary Channel of one base name.
    let fixture = [
        (
            GROUP,
            "20:40 Alpha FC ‧ Beta FC Orbit Play SE 5/12 XYZSE SD",
            false,
        ),
        (
            GROUP,
            "20:40 Alpha FC ‧ Beta FC HD Orbit Play SE 5/12 XYZSE",
            true,
        ),
        (
            "Tidecast XYZ SE",
            "20:40 Delta FC ‧ Omega FC Tidecast SE 5/12 XYZSE",
            true,
        ),
        (
            "Tidecast XYZ SE",
            "20:40 delta fc ‧ omega fc tidecast se 5/12 xyzse",
            false,
        ),
    ];
    let (sparrow, _) = core(m3u(&fixture.map(|(group, name, _)| (group, "", name)))).await;
    for (_, name, event) in fixture {
        assert_eq!(carries_an_event(&sparrow, name), event, "{name}");
    }
    let found = find(
        &sparrow,
        &[
            (GROUP, "20:40 Alpha FC ‧ Beta FC Orbit Play SE 5/12 XYZSE"),
            (
                "Tidecast XYZ SE",
                "20:40 Delta FC ‧ Omega FC Tidecast SE 5/12 XYZSE",
            ),
        ],
    );
    assert_eq!(answers(&found), []);
}

/// Watch History removes control characters and trims whitespace and the
/// byte order mark, so a record of either Channel below reads `Orbit
/// One`: either could be the one watched.
#[tokio::test]
async fn names_that_differ_only_in_what_the_recorder_removes_both_match() {
    let (core, _) = core(m3u(&[
        (GROUP, "", "\u{feff}Orbit One"),
        (GROUP, "", "Gamma Arena"),
        (GROUP, "", "Orbit One"),
    ]))
    .await;
    assert_eq!(answers(&find(&core, &[(GROUP, "Orbit One")])), []);
}

/// The M3U keeps a byte order mark at a group's edge, and Watch History
/// stores the group without it: a record's group names every group that
/// stores as it.
#[tokio::test]
async fn groups_that_differ_only_in_what_the_recorder_removes_both_count() {
    let sports = "\u{feff}Sports";
    let (core, _) = core(m3u(&[
        (sports, "", "Orbit One"),
        (sports, "", "Gamma Arena"),
        ("Sports", "", "Orbit One"),
    ]))
    .await;
    let found = find(&core, &[("Sports", "Orbit One"), ("Sports", "Gamma Arena")]);
    assert_eq!(answers(&found), [("Gamma Arena", 1)]);
    let profile = |found: &[WatchedFamily]| {
        let id = found[0].channels()[0].channel().id();
        core.channel_profile(id).unwrap().group().to_owned()
    };
    assert_eq!(profile(&found), sports, "the group keeps its mark");
}

/// A key names what recording would store as it, so a key that is not
/// itself stored text, as no record is, names nothing.
#[tokio::test]
async fn a_key_that_is_not_stored_text_names_nothing() {
    let (core, _) = core(m3u(&channels())).await;
    let spaced_group = format!(" {GROUP}");
    let found = find(
        &core,
        &[
            (GROUP, " Orbit One"),
            (GROUP, "Orbit One\u{7}"),
            (spaced_group.as_str(), "Orbit One"),
            (GROUP, ""),
        ],
    );
    assert_eq!(answers(&found), []);
    assert_eq!(
        answers(&find(&core, &[(GROUP, "Orbit One")])),
        [("Orbit One HD", 1)]
    );
}

#[tokio::test]
async fn the_empty_group_is_a_group() {
    let (core, _) = core(m3u(&channels())).await;
    let found = find(&core, &[("", "Orbit One"), ("", "Loose Channel")]);
    assert_eq!(answers(&found), [("Loose Channel", 1)]);
}

#[tokio::test]
async fn families_come_by_their_best_key_each_with_every_key_that_names_it() {
    let (core, _) = core(m3u(&channels())).await;
    let found = find(
        &core,
        &[
            (GROUP, "Missing"),
            (GROUP, "Gamma Arena"),
            (GROUP, "Orbit One"),
            ("", "Loose Channel"),
            (GROUP, "ORBIT ONE"),
        ],
    );
    assert_eq!(
        answers(&found),
        [
            ("Gamma Arena", 1),
            ("Orbit One HD", 2),
            ("Loose Channel", 1)
        ]
    );
    let spellings: Vec<_> = found[1]
        .keys()
        .iter()
        .map(WatchedChannelKey::name)
        .collect();
    assert_eq!(spellings, ["Orbit One", "ORBIT ONE"]);
}

#[tokio::test]
async fn a_key_given_twice_names_its_family_once() {
    let (core, _) = core(m3u(&channels())).await;
    let found = find(&core, &[(GROUP, "Orbit One"), (GROUP, "Orbit One")]);
    assert_eq!(answers(&found), [("Orbit One HD", 1)]);
}

#[tokio::test]
async fn the_limit_counts_families_and_a_later_key_still_joins_one_it_holds() {
    let (core, _) = core(m3u(&channels())).await;
    let wanted = keys(&[
        (GROUP, "Orbit One"),
        (GROUP, "Gamma Arena"),
        (GROUP, "orbit one"),
    ]);
    assert_eq!(
        answers(&find_up_to(&core, wanted, 1)),
        [("Orbit One HD", 2)]
    );
}

/// A query takes every key Watch History can name, so a Channel at the
/// bottom of the ranking is found when every key above it left.
#[tokio::test]
async fn the_last_of_the_most_keys_a_query_takes_is_found() {
    let (core, _) = core(m3u(&channels())).await;
    let missing = (1..WatchedFamilyQuery::MAX_KEYS).map(|index| format!("Retired {index}"));
    let mut wanted: Vec<_> = missing
        .map(|name| WatchedChannelKey::new(GROUP, &name))
        .collect();
    wanted.push(WatchedChannelKey::new(GROUP, "Gamma Arena"));
    assert_eq!(
        answers(&find_up_to(&core, wanted, 12)),
        [("Gamma Arena", 1)]
    );
}

/// The lookup splits a name into its base name exactly as the projections
/// do: a key holding a projected base name finds its family.
#[tokio::test]
async fn a_projected_base_name_finds_its_family() {
    let (core, _) = core(m3u(&channels())).await;
    let page = core
        .list_channels(ChannelQuery::all(PageRequest::first(
            PageLimit::new(24).unwrap(),
        )))
        .unwrap();
    let hd = page
        .items()
        .iter()
        .find(|channel| channel.name() == "Orbit One HD")
        .unwrap();
    let profile = core.channel_profile(hd.id()).unwrap();
    assert_ne!(profile.base_name(), hd.name());
    let found = find(&core, &[(profile.group(), profile.base_name())]);
    assert_eq!(answers(&found), [("Orbit One HD", 1)]);
}

#[tokio::test]
async fn another_generation_is_stale() {
    let (core, source) = core(m3u(&channels())).await;
    let generation = core.status().generation().unwrap();
    let mut moved = channels();
    moved.reverse();
    source.replace_bytes(SourceKind::M3u, m3u(&moved));
    core.refresh(RefreshTrigger::Manual).await;
    let current = core.status().generation().unwrap();
    assert_ne!(current, generation);
    assert_eq!(
        core.find_watched_families(generation, &query(keys(&[(GROUP, "Orbit One")]), 12)),
        Err(CoreError::StaleCursor { current })
    );
}

#[test]
fn a_query_holds_up_to_the_most_keys_and_a_guide_windows_span() {
    let starts = utc(NOW);
    let keys = |count| vec![WatchedChannelKey::new(GROUP, "Orbit One"); count];
    let field = |result: Result<WatchedFamilyQuery, CoreError>| match result {
        Err(CoreError::InvalidInput {
            field,
            reason: InputReason::OutOfRange,
        }) => field,
        other => panic!("expected an out-of-range input, got {other:?}"),
    };
    let hours = Duration::hours;
    let most = WatchedFamilyQuery::MAX_KEYS;
    assert!(WatchedFamilyQuery::new(keys(most), 12, starts, starts + hours(24)).is_ok());
    assert!(WatchedFamilyQuery::new(keys(0), 12, starts, starts + hours(3)).is_ok());
    assert_eq!(
        field(WatchedFamilyQuery::new(
            keys(most + 1),
            12,
            starts,
            starts + hours(3)
        )),
        InputField::WatchedChannels
    );
    for ends in [starts + hours(25), starts, starts - hours(1)] {
        assert_eq!(
            field(WatchedFamilyQuery::new(keys(1), 12, starts, ends)),
            InputField::GuideWindowEndsAt
        );
    }
}

#[tokio::test]
async fn debug_prints_no_channel_text() {
    let (core, _) = core(m3u(&channels())).await;
    let wanted = [(GROUP, "Orbit One")];
    let found = find(&core, &wanted);
    assert_eq!(found.len(), 1, "the family is found");
    let shown = format!(
        "{:?} {:?} {found:?}",
        WatchedChannelKey::new(GROUP, "Orbit One"),
        query(keys(&wanted), 12),
    );
    assert!(!shown.contains("Orbit"), "{shown}");
    assert!(!shown.contains("Morning"), "{shown}");
}
