#[path = "../../sparrow-tv-guide/tests/support/mod.rs"]
mod support;

use std::{collections::HashSet, sync::Arc};

use chrono::{DateTime, TimeZone, Utc};
use sparrow_core::{
    CatalogAccess,
    GuideSearchScope::{Group, Hidden, Overview},
};
use sparrow_guide_session::search_flow::{SearchEffect, SearchFlow, SearchFocus, SearchLayout};
use sparrow_tv_guide::{
    guide_screen::ScreenKey,
    now_focus::Direction::{self, Down, Left, Right, Up},
};

/// One own match, and two hidden groups with six matches and one.
async fn fixture() -> support::Fixture {
    let mut m3u = String::from("#EXTM3U\n");
    let mut add = |group: &str, name: &str| {
        m3u += &format!(
            "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://fixture.invalid/{}.ts\n",
            m3u.len()
        );
    };
    add("Mine", "Court One");
    for n in 1..=6 {
        add("Events", &format!("Court Event {n}"));
    }
    add("Arena", "Court Arena");
    support::open(m3u, None).await
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 20, 15, 0).unwrap()
}

struct Viewer<'a> {
    flow: SearchFlow,
    core: &'a CatalogAccess,
    layout: SearchLayout,
}

impl<'a> Viewer<'a> {
    fn new(core: &'a CatalogAccess, layout: SearchLayout) -> Self {
        let mut flow = SearchFlow::new(core.status().generation());
        let hidden = HashSet::from(["Events".into(), "Arena".into()]);
        assert!(flow.set_preferences(&hidden, Arc::default()).is_none());
        flow.open(now());
        Self { flow, core, layout }
    }

    fn search(&mut self, term: &str) {
        let timer = self.flow.edit(term.into());
        self.run(timer.map_or(SearchEffect::None, SearchEffect::Debounce));
    }

    /// Carries out the reads an effect asks for and returns any other effect.
    fn run(&mut self, mut effect: SearchEffect) -> SearchEffect {
        loop {
            let read = match effect {
                SearchEffect::Debounce(ticket) => self.flow.finish_debounce(ticket).unwrap(),
                SearchEffect::Read(read) => read,
                other => return other,
            };
            effect = self.flow.complete(read.run(self.core)).1;
        }
    }

    fn activate(&mut self) -> SearchEffect {
        let effect = self.flow.key(ScreenKey::Activate, self.layout);
        self.run(effect)
    }

    fn arrows(&mut self, directions: &[Direction]) -> SearchFocus {
        for direction in directions {
            let effect = self.flow.key(ScreenKey::Arrow(*direction), self.layout);
            self.run(effect);
        }
        self.flow.focus()
    }

    fn row(&self, index: usize) -> SearchFocus {
        SearchFocus::Row(self.flow.state().rows()[index].id())
    }
}

#[tokio::test]
async fn arrows_move_between_the_groups_and_the_results_beside_them() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Columns);
    viewer.search("court");
    let events = viewer.flow.state().hidden_groups()[0].id;

    assert_eq!(viewer.arrows(&[Down]), SearchFocus::Scope(Overview));
    assert_eq!(viewer.arrows(&[Right]), viewer.row(0));
    assert_eq!(viewer.arrows(&[Up]), viewer.row(0));
    assert_eq!(viewer.arrows(&[Down, Down]), viewer.row(2));
    assert_eq!(viewer.arrows(&[Left]), SearchFocus::Scope(Overview));
    assert_eq!(
        viewer.arrows(&[Right]),
        viewer.row(2),
        "Right returns to where the viewer was"
    );
    assert_eq!(
        viewer.arrows(&[Down, Down, Down]),
        SearchFocus::GroupMore(events)
    );

    // The rest of the group opens on its first match.
    viewer.activate();
    assert_eq!(viewer.flow.state().rows().len(), 6);
    assert_eq!(viewer.flow.focus(), viewer.row(0));
    assert_eq!(viewer.arrows(&[Up]), SearchFocus::ShowGroup);
    assert!(matches!(
        viewer.activate(),
        SearchEffect::ShowGroup(name) if name == "Events"
    ));
    let read = viewer
        .flow
        .set_preferences(&HashSet::from(["Arena".into()]), Arc::default());
    viewer.run(read.into());
    assert_eq!(viewer.flow.focus(), SearchFocus::Scope(Overview));
    assert_eq!(viewer.flow.state().own_count(), 7);
}

#[tokio::test]
async fn stacked_arrows_walk_the_groups_sideways() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Stacked);
    viewer.search("court");
    let events = viewer.flow.state().hidden_groups()[0].id;
    assert_eq!(viewer.arrows(&[Down]), SearchFocus::Scope(Overview));
    assert_eq!(viewer.arrows(&[Left]), SearchFocus::Scope(Overview));
    assert_eq!(
        viewer.arrows(&[Right, Right]),
        SearchFocus::Scope(Group(events))
    );
    assert_eq!(viewer.arrows(&[Down]), viewer.row(0));
    assert_eq!(viewer.arrows(&[Left, Right]), viewer.row(0));
    assert_eq!(viewer.arrows(&[Up, Up]), SearchFocus::Field);
}

#[tokio::test]
async fn back_leaves_a_hidden_group_before_it_closes_the_page() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Columns);
    viewer.search("court");
    assert_eq!(viewer.arrows(&[Down, Down]), SearchFocus::Scope(Hidden));
    viewer.activate();
    assert_eq!(viewer.flow.state().rows().len(), 7);
    let effect = viewer.flow.back();
    assert!(matches!(viewer.run(effect), SearchEffect::None));
    assert_eq!(viewer.flow.focus(), SearchFocus::Scope(Overview));
    assert_eq!(viewer.flow.state().rows().len(), 1 + 4 + 1);

    // Back before the group has loaded calls off the move into its matches.
    let events = viewer.flow.state().hidden_groups()[0].id;
    let effect = viewer.flow.activate(SearchFocus::GroupMore(events));
    assert!(matches!(effect, SearchEffect::Read(_)));
    let effect = viewer.flow.back();
    viewer.run(effect);
    assert_eq!(viewer.flow.focus(), SearchFocus::Scope(Overview));
    assert!(matches!(
        viewer.flow.back(),
        SearchEffect::Close { tune: None, .. }
    ));
    assert!(!viewer.flow.is_open());
    assert!(viewer.flow.term().is_empty());
}

#[tokio::test]
async fn leaving_the_field_waits_for_results_without_playing_one() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Columns);
    viewer.flow.leave_editor(ScreenKey::Arrow(Down));
    assert_eq!(viewer.flow.focus(), SearchFocus::Field);
    let ticket = viewer.flow.edit("court".into()).unwrap();
    viewer.flow.leave_editor(ScreenKey::Activate);
    assert_eq!(viewer.flow.focus(), SearchFocus::Field);
    viewer.run(SearchEffect::Debounce(ticket));
    assert_eq!(viewer.flow.focus(), viewer.row(0));
    let ticket = viewer.flow.edit("arena".into()).unwrap();
    viewer.flow.leave_editor(ScreenKey::Arrow(Down));
    viewer.run(SearchEffect::Debounce(ticket));
    assert_eq!(viewer.flow.focus(), viewer.row(0));
    let ticket = viewer.flow.edit("court".into()).unwrap();
    viewer.run(SearchEffect::Debounce(ticket));
    viewer.arrows(&[Right, Down, Right]);

    // Rows from the earlier term do not play.
    let row = viewer.flow.focus();
    let ticket = viewer.flow.edit("court event".into()).unwrap();
    assert!(matches!(viewer.flow.activate(row), SearchEffect::None));
    viewer.run(SearchEffect::Debounce(ticket));
    let row = viewer.row(0);
    assert!(matches!(
        viewer.flow.activate(row),
        SearchEffect::Close { tune: Some(_), .. }
    ));
    assert!(!viewer.flow.is_open());
}

#[tokio::test]
async fn a_group_without_matches_gives_way_to_the_overview() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Columns);
    viewer.search("court");
    let events = viewer.flow.state().hidden_groups()[0].id;

    // The groups of the earlier term are still listed while the new one waits.
    let ticket = viewer.flow.edit("arena".into()).unwrap();
    let effect = viewer.flow.activate(SearchFocus::Scope(Group(events)));
    viewer.run(effect);
    assert!(viewer.flow.finish_debounce(ticket).is_none());
    assert_eq!(viewer.flow.state().scope(), Overview);
    assert_eq!(viewer.flow.state().rows().len(), 1);
    assert_eq!(viewer.flow.focus(), SearchFocus::Scope(Overview));
}

fn remembered(effect: SearchEffect) -> Option<String> {
    match effect {
        SearchEffect::Close { remember, .. } => remember,
        _ => panic!("the page stayed open"),
    }
}

#[tokio::test]
async fn a_search_is_remembered_once_its_results_were_used() {
    let fixture = fixture().await;
    let mut viewer = Viewer::new(fixture.core(), SearchLayout::Columns);
    let mut visit = |term: &str, keys: &[Direction]| {
        viewer.flow.open(now());
        viewer.search(term);
        viewer.arrows(keys);
        remembered(viewer.flow.dismiss())
    };
    assert_eq!(visit("cour", &[]), None, "a passing glance");
    assert_eq!(visit("court", &[Down]), Some("court".into()));
    assert_eq!(visit("nothing here", &[Down, Right]), None);

    viewer.flow.open(now());
    viewer
        .flow
        .set_recent(["arena".into(), "court".into()].into());
    assert_eq!(viewer.arrows(&[Down]), SearchFocus::Recent(0));
    viewer.activate();
    assert_eq!(viewer.flow.term(), "arena");
    assert_eq!(viewer.flow.focus(), viewer.row(0));
    assert!(
        viewer.flow.recent().is_empty(),
        "only an empty field offers them"
    );
    assert_eq!(remembered(viewer.flow.dismiss()), Some("arena".into()));

    // A trailing space means the same search, so nothing is read again.
    viewer.flow.open(now());
    viewer.search("court");
    assert!(viewer.flow.edit("court ".into()).is_none());
    viewer.arrows(&[Down]);
    assert_eq!(
        remembered(viewer.flow.dismiss()).as_deref().map(str::trim),
        Some("court")
    );

    // Leaving a hidden group and the page at once still counts.
    viewer.flow.open(now());
    viewer.search("court");
    viewer.arrows(&[Down, Down]);
    viewer.activate();
    assert!(matches!(viewer.flow.back(), SearchEffect::Read(_)));
    assert_eq!(remembered(viewer.flow.back()), Some("court".into()));

    viewer.flow.open(now());
    assert_eq!(viewer.arrows(&[Down, Down, Down]), SearchFocus::ClearRecent);
    assert!(matches!(viewer.activate(), SearchEffect::ClearRecent));
    viewer.flow.set_recent(Arc::default());
    assert_eq!(viewer.flow.focus(), SearchFocus::Field);
}
