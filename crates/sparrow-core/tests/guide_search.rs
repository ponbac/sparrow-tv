mod support;

use std::{cell::Cell, collections::HashSet, fmt::Write as _, sync::Arc};

use chrono::{DateTime, TimeDelta, Utc};
use sparrow_core::{
    CoreError, GuideSearchRequest, GuideSearchResults, GuideSearchRow, GuideSearchScope,
    GuideSearchSection, PageLimit, PageRequest, SearchTerm, SourceConfigurationInput, SparrowCore,
};
use support::{MemorySnapshotStore, ScriptedSource, adapters};

const NOON: &str = "2026-01-10T12:00:00Z";

/// A playlist and guide built from invented channels.
#[derive(Default)]
struct Fixture {
    m3u: String,
    epg: String,
}

impl Fixture {
    fn channel(&mut self, group: &str, name: &str, programmes: &[(&str, &str, &str)]) {
        self.shared(group, name, name, programmes);
    }

    /// `programmes` are `(start, stop, title)` in hours and minutes. A title may
    /// carry a description after a `|`.
    fn shared(&mut self, group: &str, name: &str, id: &str, programmes: &[(&str, &str, &str)]) {
        writeln!(
            self.m3u,
            "#EXTINF:-1 tvg-id=\"{id}\" group-title=\"{group}\",{name}\nhttps://media.fixture.invalid/{}",
            self.m3u.len()
        )
        .unwrap();
        writeln!(
            self.epg,
            "<channel id=\"{id}\"><display-name>{id}</display-name></channel>"
        )
        .unwrap();
        for (start, stop, title) in programmes {
            let (title, description) = title.split_once('|').unwrap_or((title, ""));
            writeln!(
                self.epg,
                "<programme start=\"20260110{start}00 +0000\" stop=\"20260110{stop}00 +0000\" channel=\"{id}\"><title>{title}</title><desc>{description}</desc></programme>"
            )
            .unwrap();
        }
    }

    async fn core(&self) -> SparrowCore {
        let source = ScriptedSource::from_bytes(format!("#EXTM3U\n{}", self.m3u))
            .with_epg_bytes(format!("<?xml version=\"1.0\"?><tv>{}</tv>", self.epg));
        let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
            "https://source.fixture.invalid/list",
            Some("https://guide.fixture.invalid/guide"),
        ))
        .unwrap();
        SparrowCore::bootstrap(
            Some(configuration),
            adapters(source, MemorySnapshotStore::default()),
        )
        .await
        .unwrap()
    }
}

struct Query<'a> {
    core: &'a SparrowCore,
    term: &'a str,
    hidden: &'a [&'a str],
    scope: GuideSearchScope,
    now: DateTime<Utc>,
    limit: usize,
}

impl<'a> Query<'a> {
    fn new(core: &'a SparrowCore, term: &'a str, hidden: &'a [&'a str]) -> Self {
        Self {
            core,
            term,
            hidden,
            scope: GuideSearchScope::Overview,
            now: NOON.parse().unwrap(),
            limit: 100,
        }
    }

    fn request(&self) -> GuideSearchRequest {
        GuideSearchRequest {
            generation: self.core.status().generation().unwrap(),
            term: SearchTerm::parse(self.term).unwrap(),
            excluded: Arc::new(
                self.hidden
                    .iter()
                    .map(ToString::to_string)
                    .collect::<HashSet<_>>(),
            ),
            scope: self.scope,
            now: self.now,
            limit: self.limit,
        }
    }

    fn run(&self) -> GuideSearchResults {
        self.core.guide_search(&self.request(), || false).unwrap()
    }
}

/// `Channel: programme`, with the Quality Variants of a folded row joined.
fn labels(rows: &[GuideSearchRow]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let names: Vec<_> = row.copies.iter().map(|copy| copy.channel.name()).collect();
            let programme = row.copies[0].programme.as_ref().map_or("-", |p| p.title());
            format!("{}: {programme}", names.join("+"))
        })
        .collect()
}

fn hidden(results: &GuideSearchResults) -> Vec<(&str, usize)> {
    results
        .hidden
        .iter()
        .map(|group| (group.name(), group.count))
        .collect()
}

#[tokio::test]
async fn hidden_matches_are_counted_in_full_and_never_crowd_out_the_viewers_own() {
    let mut fixture = Fixture::default();
    for n in 0..45 {
        fixture.channel("Gyms", &format!("Gym {n:02}"), &[]);
    }
    fixture.channel("Arena", "Arena One", &[("1100", "1300", "Gym Final")]);
    fixture.channel("Mine", "City", &[("1100", "1300", "Open Gym")]);
    let core = fixture.core().await;

    let results = Query::new(&core, "gym", &["Gyms", "Arena"]).run();
    assert_eq!(results.own, 1);
    assert_eq!(hidden(&results), [("Gyms", 45), ("Arena", 1)]);
    assert_eq!(results.hidden_count(), 46);
    assert_eq!(
        results.total,
        1 + 4 + 1,
        "the overview previews each hidden group"
    );
    assert_eq!(
        labels(&results.rows),
        [
            "City: Open Gym",
            "Gym 00: -",
            "Gym 01: -",
            "Gym 02: -",
            "Gym 03: -",
            "Arena One: Gym Final"
        ]
    );
    assert_eq!(
        results
            .rows
            .iter()
            .map(|row| row.hidden)
            .collect::<Vec<_>>(),
        [false, true, true, true, true, true]
    );

    let mut query = Query::new(&core, "gym", &["Gyms", "Arena"]);
    query.scope = GuideSearchScope::Group(results.hidden[0].id);
    query.limit = 10;
    let first = query.run();
    query.limit = 60;
    let grown = query.run();
    assert_eq!((first.rows.len(), first.total), (10, 45));
    assert_eq!(grown.rows.len(), 45);
    assert_eq!(first.rows[..], grown.rows[..10]);
    assert_eq!((grown.own, grown.hidden_count()), (1, 46));

    query.scope = GuideSearchScope::Hidden;
    assert_eq!((query.run().rows.len(), query.run().total), (46, 46));
}

#[tokio::test]
async fn only_programmes_that_have_not_ended_match_and_later_ones_follow_in_start_order() {
    let mut fixture = Fixture::default();
    fixture.channel(
        "Mine",
        "One",
        &[
            ("0800", "1400", "Harbor Marathon"),
            ("0900", "1000", "Harbor Early"),
            ("1100", "1200", "Harbor Morning"),
            ("1800", "1900", "Harbor Evening"),
        ],
    );
    fixture.channel(
        "Mine",
        "Two",
        &[
            ("1300", "1400", "Quiz|Live from the harbor"),
            ("1500", "1600", "Harbor Afternoon"),
        ],
    );
    let core = fixture.core().await;

    let mut query = Query::new(&core, "harbor", &[]);
    let results = query.run();
    assert_eq!(
        labels(&results.rows),
        [
            "One: Harbor Marathon",
            "Two: Harbor Afternoon",
            "One: Harbor Evening",
            "Two: Quiz"
        ],
        "a description match comes after every title match"
    );
    assert_eq!(
        results
            .rows
            .iter()
            .map(|row| row.section)
            .collect::<Vec<_>>(),
        [
            GuideSearchSection::OnNow,
            GuideSearchSection::Later,
            GuideSearchSection::Later,
            GuideSearchSection::Later
        ]
    );
    let marathon = results.rows[0].id;
    let afternoon = results.rows[1].id;
    assert_eq!(results.changes_at, Some(query.now + TimeDelta::hours(1)));

    query.now += TimeDelta::hours(3);
    let results = query.run();
    assert_eq!(
        labels(&results.rows),
        ["Two: Harbor Afternoon", "One: Harbor Evening"]
    );
    assert_eq!(results.rows[0].section, GuideSearchSection::OnNow);
    assert_eq!(
        results.rows[0].id, afternoon,
        "a match keeps its identity when it starts"
    );
    assert_ne!(results.rows[1].id, marathon);
}

#[tokio::test]
async fn quality_variants_share_a_row_only_for_the_programmes_they_share() {
    let game = ("1100", "1300", "Harbor Kings");
    let mut fixture = Fixture::default();
    fixture.shared("Mine", "Relay HD", "relay", &[game]);
    fixture.shared("Mine", "Relay FHD", "relay", &[game]);
    fixture.shared(
        "Mine",
        "Court HD",
        "court.hd",
        &[game, ("1500", "1600", "Kings Recap")],
    );
    fixture.shared(
        "Mine",
        "Court FHD",
        "court.fhd",
        &[("1100", "1300", "News")],
    );
    let core = fixture.core().await;

    let results = Query::new(&core, "kings", &[]).run();
    assert_eq!(
        labels(&results.rows),
        [
            "Relay HD+Relay FHD: Harbor Kings",
            "Court HD: Harbor Kings",
            "Court HD: Kings Recap"
        ]
    );
}

#[tokio::test]
async fn a_channel_row_absorbs_the_match_it_already_shows() {
    let game = ("1100", "1300", "Court Final");
    let mut fixture = Fixture::default();
    fixture.shared(
        "Mine",
        "Court HD",
        "court",
        &[game, ("1400", "1500", "Court Talk")],
    );
    fixture.shared("Mine", "Court FHD", "court", &[game]);
    // The better variant shows something else, so the match keeps its own row.
    fixture.shared("Mine", "Court Two HD", "two.hd", &[game]);
    fixture.shared(
        "Mine",
        "Court Two FHD",
        "two.fhd",
        &[("1100", "1300", "News")],
    );
    fixture.channel("Mine", "Court Three", &[("1400", "1500", "Up Next")]);
    let core = fixture.core().await;

    let results = Query::new(&core, "court", &[]).run();
    assert_eq!(
        labels(&results.rows),
        [
            "Court HD+Court FHD: Court Final",
            "Court Two HD+Court Two FHD: Court Final",
            "Court Three: Up Next",
            "Court Two HD: Court Final",
            "Court HD+Court FHD: Court Talk",
        ]
    );
    let variants = &results.rows[1].copies;
    assert_eq!(variants[1].programme.as_ref().unwrap().title(), "News");
}

/// Quality Variants with different guide data. The viewer may prefer either.
#[tokio::test]
async fn a_match_stays_listed_and_current_for_every_quality_variant() {
    let mut fixture = Fixture::default();
    fixture.shared("Mine", "Court HD", "hd", &[("1100", "1300", "Court Final")]);
    fixture.shared("Mine", "Court FHD", "fhd", &[("1400", "1500", "News")]);
    let core = fixture.core().await;
    assert_eq!(
        labels(&Query::new(&core, "court", &[]).run().rows),
        ["Court HD+Court FHD: Court Final", "Court HD: Court Final"],
        "the FHD row shows News, so the match keeps its own"
    );

    let mut fixture = Fixture::default();
    fixture.shared("Mine", "Relay HD", "hd", &[("1100", "1300", "Kings")]);
    fixture.shared("Mine", "Relay FHD", "fhd", &[("1100", "1215", "Kings")]);
    let core = fixture.core().await;
    let mut query = Query::new(&core, "kings", &[]);
    let results = query.run();
    assert_eq!(labels(&results.rows), ["Relay HD+Relay FHD: Kings"]);
    assert_eq!(results.changes_at, Some(query.now + TimeDelta::minutes(15)));
    query.now += TimeDelta::minutes(15);
    assert_eq!(labels(&query.run().rows), ["Relay HD: Kings"]);
}

#[tokio::test]
async fn a_programme_listed_twice_shows_the_one_that_is_still_on() {
    let mut fixture = Fixture::default();
    fixture.channel(
        "Mine",
        "One",
        &[
            ("0800", "1400", "Marathon"),
            ("1100", "1130", "Kings"),
            ("1100", "1300", "Kings"),
        ],
    );
    let core = fixture.core().await;
    let query = Query::new(&core, "kings", &[]);
    let results = query.run();
    assert_eq!(labels(&results.rows), ["One: Kings"]);
    let programme = results.rows[0].copies[0].programme.as_ref().unwrap();
    assert_eq!(programme.ends_at(), query.now + TimeDelta::hours(1));
}

#[tokio::test]
async fn a_match_keeps_its_own_end_beside_a_namesake_that_starts_with_it() {
    let mut fixture = Fixture::default();
    fixture.channel(
        "Mine",
        "One",
        &[
            ("1100", "1215", "Final"),
            ("1100", "1300", "Final|Live basketball"),
        ],
    );
    let core = fixture.core().await;
    let query = Query::new(&core, "basketball", &[]);
    let results = query.run();
    assert_eq!(labels(&results.rows), ["One: Final"]);
    let programme = results.rows[0].copies[0].programme.as_ref().unwrap();
    assert_eq!(programme.ends_at(), query.now + TimeDelta::hours(1));
}

#[tokio::test]
async fn the_total_counts_the_rows_each_scope_lists() {
    let mut fixture = Fixture::default();
    for n in 0..7 {
        fixture.channel("Mine", &format!("Gym {n}"), &[]);
        fixture.channel("Hall", &format!("Gym Hall {n}"), &[]);
    }
    fixture.channel("Arena", "Gym Arena", &[]);
    let core = fixture.core().await;
    let mut query = Query::new(&core, "gym", &["Hall", "Arena"]);
    let hall = query.run().hidden[0].id;
    for scope in [
        GuideSearchScope::Overview,
        GuideSearchScope::Hidden,
        GuideSearchScope::Group(hall),
    ] {
        query.scope = scope;
        query.limit = 100;
        let listed = query.run().rows.len();
        for limit in [0, 1, 5, 100] {
            query.limit = limit;
            let results = query.run();
            assert_eq!(results.total, listed, "{scope:?} with limit {limit}");
            assert_eq!(results.rows.len(), listed.min(limit));
        }
    }
}

#[tokio::test]
async fn a_matching_group_name_lists_its_channels_after_better_matches() {
    let mut fixture = Fixture::default();
    fixture.channel(
        "Basketball Events",
        "Event 1",
        &[("1100", "1300", "Kings v Wolves")],
    );
    fixture.channel(
        "Basketball Events",
        "Event 2",
        &[("1100", "1300", "Basketball Live")],
    );
    fixture.channel("Basketball Events", "Event 3", &[]);
    fixture.channel(
        "Talk",
        "Talk 1",
        &[("1100", "1300", "Phone-in|All about basketball")],
    );
    fixture.channel(
        "Talk",
        "Talk 2",
        &[("1100", "1300", "Panel|All about basketball")],
    );
    fixture.channel(
        "Talk",
        "Talk 3",
        &[("1100", "1300", "Hour|All about basketball")],
    );
    fixture.channel(
        "Talk",
        "Talk 4",
        &[("1100", "1300", "Desk|All about basketball")],
    );
    let core = fixture.core().await;

    let results = Query::new(&core, "basketball", &["Basketball Events", "Talk"]).run();
    assert_eq!(
        hidden(&results),
        [("Basketball Events", 3), ("Talk", 4)],
        "a group with only description matches comes last"
    );
    assert_eq!(
        labels(&results.rows[..3]),
        [
            "Event 2: Basketball Live",
            "Event 1: Kings v Wolves",
            "Event 3: -"
        ]
    );
}

#[tokio::test]
async fn a_better_description_match_lifts_a_programme_only_in_the_all_time_search() {
    let mut fixture = Fixture::default();
    fixture.channel(
        "Mine",
        "One",
        &[
            ("1100", "1300", "Cup Final"),
            ("1115", "1300", "Cupholders|Cup"),
            ("1130", "1300", "World Cup"),
        ],
    );
    let core = fixture.core().await;
    assert_eq!(
        labels(&Query::new(&core, "cup", &[]).run().rows),
        ["One: Cup Final", "One: Cupholders", "One: World Cup"]
    );
    let page = PageRequest::first(PageLimit::new(10).unwrap());
    let found = core
        .search_programmes(SearchTerm::parse("cup").unwrap(), page)
        .unwrap();
    let titles: Vec<_> = found.items().iter().map(|found| found.title()).collect();
    assert_eq!(titles, ["Cupholders", "Cup Final", "World Cup"]);
}

#[tokio::test]
async fn a_search_stops_when_it_is_cancelled() {
    let mut fixture = Fixture::default();
    for n in 0..200 {
        fixture.channel("Mine", &format!("Channel {n}"), &[]);
    }
    let core = fixture.core().await;
    let request = Query::new(&core, "channel", &[]).request();
    let polls = Cell::new(0);
    let result = core.guide_search(&request, || {
        polls.set(polls.get() + 1);
        polls.get() > 20
    });
    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert_eq!(polls.get(), 21);
}
