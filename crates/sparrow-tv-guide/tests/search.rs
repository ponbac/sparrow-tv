mod support;

use std::{collections::HashSet, fmt::Write, sync::Arc};

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use sparrow_core::{CatalogAccess, ChannelQuality, GuideSearchScope, GuideSearchSection};
use sparrow_tv_guide::{
    PageUpdate, VariantPreferences,
    search::{SearchLine, SearchRead, SearchState, SearchStatus},
};

const HIDDEN: &str = "Hidden";
const VISIBLE: &str = "Visible";

#[tokio::test]
async fn a_search_lists_own_matches_first_and_plays_the_preferred_variant() {
    let mut m3u = String::from("#EXTM3U\n");
    let mut epg = String::from("<tv>");
    for id in 1..=45 {
        add(&mut m3u, id, HIDDEN, &format!("Signal Hidden {id}"));
    }
    add(&mut m3u, 46, VISIBLE, "Signal One FHD");
    add(&mut m3u, 47, VISIBLE, "Signal One SD");
    programme(&mut epg, 46, "Evening Report");
    add(&mut m3u, 48, VISIBLE, "Other");
    programme(&mut epg, 48, "Signal");
    epg.push_str("</tv>");
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut choices = VariantPreferences::default();
    choices.choose(VISIBLE, "  ＳＩＧＮＡＬ\u{a0}ＯＮＥ", ChannelQuality::Sd);
    let mut state = open(core);
    assert!(
        state
            .set_preferences(&hidden(), Arc::new(choices))
            .is_none()
    );
    let ticket = state.set_term("  ＳＩＧＮＡＬ ").unwrap();
    assert!(state.set_term("signal").is_none());
    let read = state.finish_debounce(ticket).unwrap();
    finish(&mut state, core, Some(read));

    assert_eq!(state.status(), SearchStatus::Ready);
    assert_eq!((state.own_count(), state.hidden_count()), (2, 45));
    let group = state.hidden_groups()[0].id;
    assert_eq!(
        state.lines(),
        [
            SearchLine::Section(GuideSearchSection::Channels),
            SearchLine::Row(0),
            SearchLine::Section(GuideSearchSection::OnNow),
            SearchLine::Row(1),
            SearchLine::Fold,
            SearchLine::Group(group),
            SearchLine::Row(2),
            SearchLine::Row(3),
            SearchLine::Row(4),
            SearchLine::Row(5),
            SearchLine::GroupMore(group),
        ]
    );
    let row = &state.rows()[0];
    assert_eq!(row.channel_title(), "Signal One");
    assert_eq!(row.channel().name(), "Signal One SD");
    assert_eq!(
        row.programme().unwrap().title(),
        "Evening Report",
        "a variant without guide data borrows it"
    );
    assert_eq!(state.tune(row.id()).unwrap().channel, *row.channel().id());

    // Without a preference the best variant plays.
    state.set_preferences(&hidden(), Arc::default());
    assert_eq!(state.rows()[0].channel().name(), "Signal One FHD");
}

#[tokio::test]
async fn a_group_pages_to_its_end_and_a_failed_page_keeps_what_is_listed() {
    let mut m3u = String::from("#EXTM3U\n");
    for id in 1..=150 {
        add(&mut m3u, id, HIDDEN, &format!("Signal {id:03}"));
    }
    let fixture = support::open(m3u, None).await;
    let core = fixture.core();
    let mut state = open(core);
    state.set_preferences(&hidden(), Arc::default());
    populate(&mut state, core, "signal");
    assert_eq!(state.lines()[0], SearchLine::NothingInOwnGroups);
    assert!(!state.has_more(), "the overview previews the group in full");

    let group = state.hidden_groups()[0].id;
    let read = state.set_scope(GuideSearchScope::Group(group));
    finish(&mut state, core, read);
    assert!(state.has_more());
    let listed = state.rows().len();
    let read = state.request_more().unwrap();
    assert!(state.request_more().is_none());
    assert_eq!(state.complete(read.unavailable()).0, PageUpdate::Failed);
    assert_eq!(state.status(), SearchStatus::Ready);
    assert_eq!(state.rows().len(), listed);

    while let Some(read) = state.request_more() {
        finish(&mut state, core, Some(read));
    }
    assert_eq!(state.rows().len(), 150);
    assert_eq!(state.rows()[149].channel().name(), "Signal 150");
}

#[tokio::test]
async fn earlier_rows_stay_visible_but_cannot_play_until_their_replacement_arrives() {
    let mut m3u = String::from("#EXTM3U\n");
    add(&mut m3u, 1, VISIBLE, "Manchester One");
    add(&mut m3u, 2, VISIBLE, "Manchester Two");
    add(&mut m3u, 3, HIDDEN, "Manchester Three");
    let fixture = support::open(m3u, None).await;
    let core = fixture.core();
    let mut state = open(core);
    populate(&mut state, core, "man");
    let one = state.rows()[0].id();
    assert!(state.tune(one).is_some());

    let ticket = state.set_term("manchester two").unwrap();
    assert_eq!(state.status(), SearchStatus::Ready);
    assert_eq!(state.rows().len(), 3);
    assert!(state.tune(one).is_none());
    let read = state.finish_debounce(ticket);
    assert!(state.tune(one).is_none());
    finish(&mut state, core, read);
    assert_eq!(state.rows().len(), 1);
    assert!(state.tune(state.rows()[0].id()).is_some());

    // Hiding a group searches again, and its rows stop playing at once.
    populate(&mut state, core, "man");
    let read = state.set_preferences(&hidden(), Arc::default());
    assert_eq!(state.rows().len(), 3);
    assert!(state.tune(one).is_none());
    finish(&mut state, core, read);
    assert_eq!((state.own_count(), state.hidden_count()), (2, 1));

    populate(&mut state, core, "manchester zzz");
    assert_eq!(state.status(), SearchStatus::Empty);
    populate(&mut state, core, "man");
    assert!(state.set_term("").is_none());
    assert_eq!(state.status(), SearchStatus::Idle);
    assert!(state.rows().is_empty());
}

#[tokio::test]
async fn an_open_search_follows_programmes_that_start_and_end() {
    let mut m3u = String::from("#EXTM3U\n");
    add(&mut m3u, 1, VISIBLE, "One");
    let mut epg = String::from("<tv>");
    programme(&mut epg, 1, "Signal Live");
    epg.push_str("</tv>");
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut state = open(core);
    populate(&mut state, core, "signal");
    assert_eq!(state.own_count(), 1);
    assert!(state.set_clock(now() + TimeDelta::minutes(44)).is_none());

    // The clock passes the end while a read is out, so another one follows it.
    let ended = now() + TimeDelta::minutes(45);
    let ticket = state.set_term("signal live").unwrap();
    let read = state.finish_debounce(ticket).unwrap();
    assert!(state.set_clock(ended).is_none());
    let (update, next) = state.complete(read.run(core));
    assert_eq!((update, state.own_count()), (PageUpdate::Applied, 1));

    // A refresh that fails waits for the clock instead of trying again at once.
    let (update, retry) = state.complete(next.unwrap().unavailable());
    assert_eq!((update, state.own_count()), (PageUpdate::Failed, 1));
    assert!(retry.is_none());
    let read = state.set_clock(ended + TimeDelta::minutes(1));
    finish(&mut state, core, read);
    assert_eq!(state.status(), SearchStatus::Empty);
}

#[tokio::test]
async fn a_hidden_group_whose_last_match_ended_gives_way_to_the_overview() {
    let mut m3u = String::from("#EXTM3U\n");
    add(&mut m3u, 1, VISIBLE, "Signal One");
    add(&mut m3u, 2, HIDDEN, "Two");
    let mut epg = String::from("<tv>");
    programme(&mut epg, 2, "Signal Live");
    epg.push_str("</tv>");
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut state = open(core);
    state.set_preferences(&hidden(), Arc::default());
    populate(&mut state, core, "signal");
    let group = state.hidden_groups()[0].id;
    let read = state.set_scope(GuideSearchScope::Group(group));
    finish(&mut state, core, read);
    assert!(state.rows()[0].is_hidden());

    let read = state.set_clock(now() + TimeDelta::minutes(45)).unwrap();
    let (_, next) = state.complete(read.run(core));
    assert_eq!(state.scope(), GuideSearchScope::Overview);
    finish(&mut state, core, next);
    assert_eq!(state.rows()[0].channel().name(), "Signal One");
}

#[tokio::test]
async fn superseded_debounce_and_reads_cannot_replace_the_active_generation() {
    let mut m3u = String::from("#EXTM3U\n");
    add(&mut m3u, 1, VISIBLE, "Evening News");
    let first = support::open(m3u.clone(), None).await;
    add(&mut m3u, 2, VISIBLE, "Local Weather");
    let second = support::open(m3u, None).await;
    let newer_generation = second.core().status().generation();
    assert_ne!(first.core().status().generation(), newer_generation);

    let mut state = open(first.core());
    let superseded_timer = state.set_term("signal").unwrap();
    let timer = state.set_term("news").unwrap();
    assert!(state.finish_debounce(superseded_timer).is_none());
    let delayed = state.finish_debounce(timer).unwrap();
    let read = state.set_scope(GuideSearchScope::Hidden).unwrap();
    assert!(delayed.is_cancelled());
    assert_eq!(
        state.complete(delayed.run(first.core())).0,
        PageUpdate::Superseded
    );

    assert_eq!(
        state.complete(read.run(second.core())).0,
        PageUpdate::ReconcileGeneration
    );
    assert_eq!(state.status(), SearchStatus::ReconcileGeneration);
    let restarted = state.set_generation(newer_generation).unwrap();
    let read = state.finish_debounce(restarted);
    finish(&mut state, second.core(), read);
    assert_eq!(state.scope(), GuideSearchScope::Overview);
    assert_eq!(state.rows()[0].channel().name(), "Evening News");

    assert!(state.set_term(&"é".repeat(129)).is_none());
    assert_eq!(state.status(), SearchStatus::Invalid);
    assert!(state.rows().is_empty());
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 20, 15, 0).unwrap()
}

fn hidden() -> HashSet<String> {
    HashSet::from([HIDDEN.into()])
}

fn open(core: &CatalogAccess) -> SearchState {
    let mut state = SearchState::new(core.status().generation());
    state.open(now());
    state
}

fn populate(state: &mut SearchState, core: &CatalogAccess, term: &str) {
    let ticket = state.set_term(term).unwrap();
    let read = state.finish_debounce(ticket);
    finish(state, core, read);
}

fn finish(state: &mut SearchState, core: &CatalogAccess, read: Option<SearchRead>) {
    let read = read.expect("Search starts a read");
    assert_eq!(state.complete(read.run(core)).0, PageUpdate::Applied);
}

fn add(m3u: &mut String, id: u32, group: &str, name: &str) {
    writeln!(
        m3u,
        "#EXTINF:-1 tvg-id=\"channel-{id}\" group-title=\"{group}\",{name}\nhttps://fixture.invalid/{id}.ts",
    )
    .unwrap();
}

fn programme(epg: &mut String, id: u32, title: &str) {
    write!(
        epg,
        "<channel id=\"channel-{id}\"><display-name>Channel {id}</display-name></channel>\
         <programme channel=\"channel-{id}\" start=\"20260901200000 +0000\" stop=\"20260901210000 +0000\">\
         <title>{title}</title></programme>",
    )
    .unwrap();
}
