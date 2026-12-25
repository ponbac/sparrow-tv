mod support;

use std::{collections::HashSet, fmt::Write, sync::Arc};

use chrono::{DateTime, FixedOffset, TimeDelta, TimeZone, Utc};
use sparrow_core::{CatalogAccess, ChannelQuality, CoreError};
use sparrow_tv_guide::{
    GuidePageRequest, GuideWindow, PageStatus, PageUpdate, VariantPreferences,
    group_chooser::{GroupChooserFocus, GroupChooserIntent, GroupRosterCounts, Step},
    guide_screen::{
        BoardMetrics, GroupVisibilityChange, GuideMode, GuideRead, GuideScreen, LaneFocus,
        ScreenAction, ScreenFocus, ScreenKey, ScreenNotice, ToolbarFocus,
    },
    now_focus::{Direction, NowFocus},
    timeline_focus::TimelineFocus,
};

#[test]
fn time_chip_selection_expires_without_opening_another_window() {
    let now = clock();
    let offset = local_offset();
    let mut screen = GuideScreen::new(now, offset, HashSet::new());
    let ordinary = screen.displayed_window();
    assert!(screen.enable_extended_window(now, offset));
    let extended = screen.displayed_window();
    assert_eq!(extended.starts_at(), ordinary.starts_at());
    assert_eq!(
        extended.ends_at() - extended.starts_at(),
        TimeDelta::hours(8)
    );

    let chosen = extended.starts_at() + TimeDelta::hours(1);
    screen.set_viewing_instant(Some(chosen), now);
    assert_eq!(screen.viewing_instant(), Some(chosen));
    assert_eq!(screen.displayed_window(), extended);
    screen.set_clock(chosen - TimeDelta::seconds(1), offset);
    assert_eq!(screen.viewing_instant(), Some(chosen));
    screen.set_clock(chosen, offset);
    assert_eq!(screen.viewing_instant(), None);
}

#[tokio::test]
async fn focus_reveals_only_the_pixels_needed_to_clear_the_bottom_margin() {
    let fixture = support::open(catalog(30), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));

    for _ in 0..4 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), channel(12));
    // A 558-unit board leaves the fifth row 10 units from its bottom edge.
    // The 24-unit focus margin requires a 14-unit scroll, exposing part of row six.
    assert_eq!(screen.scroll_offset(), 14.);
    assert_eq!(screen.visible_families(0), 0..18);

    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.scroll_offset(), 14.);
}

#[tokio::test]
async fn playback_focus_reveals_the_exact_family() {
    let mut m3u = catalog(29);
    m3u.push_str(
        "#EXTINF:-1 group-title=\"Local\",Film SD\nhttps://fixture.invalid/film-sd.ts\n\
         #EXTINF:-1 group-title=\"Local\",Film HD\nhttps://fixture.invalid/film-hd.ts\n",
    );
    let fixture = support::open(m3u, None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    let family = 29;
    let playing = screen.families()[family].variants()[1]
        .channel()
        .id()
        .clone();
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Search));
    assert!(!screen.visible_families(0).contains(&family));

    screen.restore_playback_focus(Some(&playing), false);
    assert_eq!(screen.focus(), channel(family));
    assert!(screen.visible_families(0).contains(&family));

    // Quality Variants take no presses between neighbouring Channels.
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), channel(family - 1));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), channel(family));

    screen.restore_playback_focus(None, true);
    assert_eq!(screen.focus(), channel(0));
    assert_eq!(screen.scroll_offset(), 0.);
}

#[tokio::test]
async fn near_tail_prefetch_and_held_down_keep_navigation_and_viewport_in_sync() {
    let fixture = support::open(catalog(160), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(962.));
    assert_eq!(screen.families().len(), 40);
    assert_eq!(screen.focus(), channel(0));

    for _ in 0..10 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), channel(30));
    assert!(screen.take_reads().is_empty());
    arrow(&mut screen, Direction::Down);
    let continuation = guide_request(&mut screen);
    assert!(continuation.query().channels().page().cursor().is_some());

    for _ in 0..12 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), channel(39));
    assert_eq!(screen.first_visible_row(), 10);
    assert!(screen.take_reads().is_empty());

    complete_guide(&mut screen, fixture.core(), continuation);
    assert_eq!(screen.focus(), channel(63));
    assert_eq!(screen.first_visible_row(), 18);
    assert_eq!(screen.visible_families(2), 48..75);
    assert!(screen.take_reads().is_empty());
}

fn desktop_metrics(columns: usize, surface_height: f32) -> BoardMetrics {
    BoardMetrics {
        now: sparrow_tv_guide::guide_screen::BoardGeometry {
            top: 442.,
            columns,
            ..BoardMetrics::TV_NOW
        },
        timeline: sparrow_tv_guide::guide_screen::BoardGeometry {
            top: 364.,
            ..BoardMetrics::TV_TIMELINE
        },
        surface_height,
    }
}

#[tokio::test]
async fn wide_desktop_loads_pages_to_fill_the_viewport() {
    let mut m3u = "#EXTM3U\n".to_owned();
    for family in 1..=17 {
        let variants = if family <= 6 {
            &["SD", "HD", "FHD"][..]
        } else {
            &["SD", "HD"][..]
        };
        for quality in variants {
            writeln!(
                m3u,
                "#EXTINF:-1 group-title=\"Local\",Family {family} {quality}\nhttps://fixture.invalid/{family}-{quality}.ts"
            )
            .unwrap();
        }
    }
    m3u.push_str(catalog(160).strip_prefix("#EXTM3U\n").unwrap());
    let fixture = support::open(m3u, None).await;
    let core = fixture.core();
    let wide = desktop_metrics(5, 1260.);

    for initial_columns in [2, 5] {
        let mut screen = GuideScreen::new(clock(), local_offset(), HashSet::new());
        screen.set_board_metrics(desktop_metrics(initial_columns, wide.surface_height));
        screen.catalog_status(&core.status());
        for read in screen.take_reads() {
            match read {
                GuideRead::Groups(request) => {
                    let result = core.list_groups(request.query().clone());
                    screen.groups_completed(request, result);
                }
                GuideRead::Guide(request) => complete_guide(&mut screen, core, request),
                GuideRead::Status => panic!("expected initial catalog pages"),
            }
        }
        assert_eq!(screen.families().len(), 17);
        assert_eq!(screen.focus(), channel(0));
        if initial_columns == 2 {
            assert!(screen.take_reads().is_empty());
            screen.set_board_metrics(wide);
        }
        let continuation = guide_request(&mut screen);
        assert!(continuation.query().channels().page().cursor().is_some());
        complete_guide(&mut screen, core, continuation);
        assert!(screen.visible_families(0).end < screen.families().len());
        assert_eq!(screen.page_status(), Some(PageStatus::Ready));
        assert!(screen.take_reads().is_empty());
    }
}

#[tokio::test]
async fn desktop_grids_step_focus_by_their_column_count() {
    let fixture = support::open(catalog(30), None).await;
    for columns in [2, 4] {
        let mut screen = open_screen(fixture.core(), HashSet::new());
        screen.set_board_metrics(desktop_metrics(columns, 923.));
        assert_eq!(screen.focus(), channel(0));
        arrow(&mut screen, Direction::Down);
        assert_eq!(screen.focus(), channel(columns));
        for _ in 1..columns {
            arrow(&mut screen, Direction::Right);
        }
        assert_eq!(screen.focus(), channel(2 * columns - 1));
        arrow(&mut screen, Direction::Right);
        assert_eq!(screen.focus(), channel(2 * columns - 1));
        arrow(&mut screen, Direction::Up);
        arrow(&mut screen, Direction::Up);
        assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
        arrow(&mut screen, Direction::Down);
        assert_eq!(screen.focus(), channel(0));
        assert_eq!(screen.visible_families(0).end % columns, 0);
    }
}

#[tokio::test]
async fn pointer_scrolling_owns_the_offset_until_an_arrow_reveals_focus() {
    let fixture = support::open(catalog(160), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    assert_eq!(screen.families().len(), 40);

    assert!(!screen.scroll_by(-50.));
    assert!(screen.scroll_by(400.));
    assert_eq!(screen.scroll_offset(), 400.);
    assert_eq!(screen.focus(), channel(0));
    assert!(screen.take_reads().is_empty());

    // Clicking a card focuses it in place; the board keeps the pointer's offset.
    assert!(screen.set_focus(channel(13)));
    assert_eq!(screen.focus(), channel(13));
    assert_eq!(screen.scroll_offset(), 400.);
    assert!(!screen.set_focus(channel(40)));
    assert!(!screen.set_focus(ScreenFocus::TimelineBoard(TimelineFocus::Channel(0))));

    // Near the loaded end, scrolling requests the next page, and its arrival
    // leaves the offset alone.
    screen.scroll_by(10_000.);
    let continuation = guide_request(&mut screen);
    let bottom = screen.scroll_offset();
    complete_guide(&mut screen, core, continuation);
    assert_eq!(screen.scroll_offset(), bottom);

    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), channel(16));
    assert!(screen.visible_families(0).contains(&16));
}

#[tokio::test]
async fn group_focus_guards_prefetch_and_activation_reuses_the_loaded_group() {
    let fixture = support::open(catalog(160), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    for _ in 0..11 {
        arrow(&mut screen, Direction::Down);
    }
    let continuation = guide_request(&mut screen);
    complete_guide(&mut screen, core, continuation);
    assert_eq!(screen.families().len(), 140);
    for _ in 0..12 {
        arrow(&mut screen, Direction::Up);
    }
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Search));
    assert_eq!(activate(&mut screen), ScreenAction::Unavailable);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    arrow(&mut screen, Direction::Right);

    let ungrouped = screen
        .groups()
        .iter()
        .position(|group| group.name().is_empty())
        .unwrap();
    for _ in 0..=ungrouped {
        arrow(&mut screen, Direction::Right);
    }
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::Group(ungrouped))
    );
    assert!(screen.selected_group().is_none());
    let stale_ticket = screen.prefetch_ticket().unwrap();
    arrow(&mut screen, Direction::Left);
    arrow(&mut screen, Direction::Right);
    screen.prefetch(stale_ticket);
    assert!(screen.take_reads().is_empty());

    screen.prefetch(screen.prefetch_ticket().unwrap());
    let prefetched = guide_request(&mut screen);
    assert_eq!(prefetched.query().channels().group(), Some(""));
    complete_guide(&mut screen, core, prefetched);
    assert!(screen.selected_group().is_none());
    assert_eq!(screen.families().len(), 140);

    activate(&mut screen);
    assert_eq!(
        screen.selected_group().map(|group| group.as_str()),
        Some("")
    );
    assert_eq!(screen.families().len(), 40);
    assert!(
        screen
            .families()
            .iter()
            .all(|family| family.group().is_empty())
    );
    assert!(screen.take_reads().is_empty());

    for _ in 0..=ungrouped {
        arrow(&mut screen, Direction::Left);
    }
    activate(&mut screen);
    assert!(screen.selected_group().is_none());
    assert_eq!(screen.families().len(), 140);
    assert!(screen.take_reads().is_empty());
}

#[tokio::test]
async fn arrows_back_into_the_group_lane_return_to_the_control_they_left() {
    let fixture = support::open(catalog(30), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    let browsed = browse_to_the_second_group(&mut screen);

    // Search sits above the pills, and Down goes back to the browsed group.
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Search));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), browsed);

    // Down into the board and straight back up.
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), channel(0));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), browsed);

    // Sources sits above Choose groups.
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Down);
    let choose = ScreenFocus::GroupLane(LaneFocus::ChooseGroups);
    assert_eq!(screen.focus(), choose);
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), choose);
}

#[tokio::test]
async fn a_guide_refresh_keeps_the_lane_control_but_a_board_move_forgets_it() {
    let fixture = support::open(catalog(30), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    let browsed = browse_to_the_second_group(&mut screen);
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), channel(0));

    screen.set_clock(clock() + TimeDelta::minutes(30), local_offset());
    let refresh = guide_request(&mut screen);
    complete_guide(&mut screen, core, refresh);
    assert_eq!(screen.focus(), channel(0));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), browsed);

    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), channel(1));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
}

#[tokio::test]
async fn the_timeline_rail_returns_left_to_the_group_right_left() {
    let fixture = support::open(catalog(30), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    let browsed = ScreenFocus::GroupLane(LaneFocus::Group(1));
    assert_eq!(screen.focus(), browsed);
    assert!(screen.selected_group().is_none());
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(0))
    );
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), browsed);
}

#[tokio::test]
async fn a_timeline_rollover_keeps_the_rail_group_its_programme_was_entered_from() {
    let m3u = concat!(
        "#EXTM3U\n",
        "#EXTINF:-1 tvg-id=\"one\" group-title=\"Guide\",One\nhttps://fixture.invalid/one.ts\n",
        "#EXTINF:-1 group-title=\"Empty\",Two\nhttps://fixture.invalid/two.ts\n",
    );
    let epg = r#"<?xml version="1.0"?>
<tv>
  <channel id="one"><display-name>One</display-name></channel>
  <programme channel="one" start="20260109113000 +0000" stop="20260109120500 +0000"><title>Ending</title></programme>
  <programme channel="one" start="20260109120500 +0000" stop="20260109124000 +0000"><title>Airing</title></programme>
</tv>"#;
    let fixture = support::open(m3u.into(), Some(epg.into())).await;
    let core = fixture.core();
    let before = Utc.with_ymd_and_hms(2026, 1, 9, 12, 29, 0).unwrap();
    let after = before + TimeDelta::minutes(1);
    let mut screen = GuideScreen::new(before, local_offset(), HashSet::new());
    screen.catalog_status(&core.status());
    finish_reads(&mut screen, core);
    let press = |screen: &mut GuideScreen, key, now| {
        screen.press(key, now, local_offset());
        finish_reads(screen, core);
    };
    press(&mut screen, ScreenKey::Arrow(Direction::Up), before);
    press(&mut screen, ScreenKey::Arrow(Direction::Left), before);
    press(&mut screen, ScreenKey::Activate, before);
    assert_eq!(screen.mode(), GuideMode::Timeline);
    press(&mut screen, ScreenKey::Arrow(Direction::Down), before);
    press(&mut screen, ScreenKey::Arrow(Direction::Down), before);
    let browsed = ScreenFocus::GroupLane(LaneFocus::Group(0));
    assert_eq!(screen.focus(), browsed);
    press(&mut screen, ScreenKey::Arrow(Direction::Right), before);
    assert_eq!(screen.focus(), programme(0, 1));

    // The Programme that ended at 12:05 drops out, so Airing becomes cell 0.
    screen.set_clock(after, local_offset());
    finish_reads(&mut screen, core);
    assert_eq!(screen.focus(), programme(0, 0));
    press(&mut screen, ScreenKey::Arrow(Direction::Left), after);
    assert_eq!(screen.focus(), browsed);
}

#[tokio::test]
async fn a_deferred_down_that_lands_forgets_the_rail_group() {
    let mut m3u = String::from("#EXTM3U\n");
    let mut epg = String::from("<?xml version=\"1.0\"?>\n<tv>\n");
    for index in 0..60 {
        let group = ["A", "B"][index % 2];
        writeln!(m3u, "#EXTINF:-1 tvg-id=\"c{index}\" group-title=\"{group}\",Fixture {index}\nhttps://fixture.invalid/{index}.ts").unwrap();
        writeln!(epg, "<channel id=\"c{index}\"><display-name>Fixture {index}</display-name></channel>\n<programme channel=\"c{index}\" start=\"20260109110000 +0000\" stop=\"20260109140000 +0000\"><title>Show {index}</title></programme>").unwrap();
    }
    epg.push_str("</tv>");
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);

    // Leave Timeline on the last loaded row while the next page is still pending.
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    for _ in 0..39 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), programme(39, 0));
    let next = guide_request(&mut screen);
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));

    // Browse to a group, return to that row, and press Down before the page arrives.
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Group(0)));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(39, 0));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), programme(39, 0));
    complete_guide(&mut screen, core, next);
    assert_eq!(screen.focus(), programme(40, 0));

    // That Down was a move, so Left opens the rail on the checked group.
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
}

/// Moves from the board to the second group pill without checking it.
fn browse_to_the_second_group(screen: &mut GuideScreen) -> ScreenFocus {
    arrow(screen, Direction::Up);
    arrow(screen, Direction::Right);
    arrow(screen, Direction::Right);
    let browsed = ScreenFocus::GroupLane(LaneFocus::Group(1));
    assert_eq!(screen.focus(), browsed);
    assert!(screen.selected_group().is_none());
    browsed
}

#[tokio::test]
async fn a_remembered_lane_group_survives_groups_before_it_being_hidden() {
    let fixture = support::open(catalog(30), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    let browsed = screen.groups()[1].name().to_owned();
    let hidden = screen.groups()[0].name().to_owned();
    arrow(&mut screen, Direction::Up);

    assert!(screen.set_group_exclusions(HashSet::from([hidden])));
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    let ScreenFocus::GroupLane(LaneFocus::Group(index)) = screen.focus() else {
        panic!("expected a group pill, got {:?}", screen.focus());
    };
    assert_eq!(screen.groups()[index].name(), browsed);
}

#[tokio::test]
async fn picking_a_group_in_the_chooser_focuses_its_pill() {
    let fixture = support::open(catalog(30), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_chooser_from_now_board(&mut screen);
    let picked = screen.group_roster()[1].name().to_owned();
    assert_eq!(
        screen.group_chooser_intent(GroupChooserIntent::Activate(GroupChooserFocus::Pick(2))),
        ScreenAction::None
    );
    assert!(screen.group_chooser().is_none());
    assert_eq!(screen.selected_group().unwrap().as_str(), picked);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Group(1)));

    open_chooser_from_now_board(&mut screen);
    screen.group_chooser_intent(GroupChooserIntent::Close);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
}

#[tokio::test]
async fn displays_compatible_rows_while_the_selected_group_loads() {
    let fixture = support::open(catalog(160), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    let first_group = screen.groups()[0].name().to_owned();
    activate(&mut screen);
    assert_eq!(screen.selected_group().unwrap().as_str(), first_group);
    let request = guide_request(&mut screen);
    assert_eq!(
        request.query().channels().group(),
        Some(first_group.as_str())
    );
    assert!(!screen.families().is_empty());
    assert!(
        screen
            .families()
            .iter()
            .all(|family| family.group() == first_group)
    );
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), channel(0));
    complete_guide(&mut screen, fixture.core(), request);
    assert_eq!(screen.focus(), channel(0));
}

#[tokio::test]
async fn replacing_retained_rows_keeps_focus_on_the_same_channel() {
    let fixture = support::open(three_groups_with_variants(), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());

    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    activate(&mut screen);
    finish_reads(&mut screen, core);

    let next = Utc.with_ymd_and_hms(2026, 1, 9, 12, 31, 0).unwrap();
    screen.set_clock(next, local_offset());
    finish_reads(&mut screen, core);

    arrow(&mut screen, Direction::Left);
    arrow(&mut screen, Direction::Left);
    activate(&mut screen);
    let all = guide_request(&mut screen);
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), channel(0));
    let focused_number = screen.families()[0].number();

    complete_guide(&mut screen, core, all);
    assert_eq!(screen.families()[0].title(), "Fixture One");
    assert_eq!(screen.focus(), channel(1));
    assert_eq!(screen.preview_family().unwrap().number(), focused_number);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), channel(2));
}

#[tokio::test]
async fn successive_pending_group_selections_use_the_last_completed_rows() {
    let fixture = support::open(three_groups_with_variants(), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    activate(&mut screen);
    assert_eq!(screen.families()[0].title(), "Fixture Two");
    let _pending = guide_request(&mut screen);

    arrow(&mut screen, Direction::Right);
    activate(&mut screen);
    assert_eq!(screen.selected_group().unwrap().as_str(), "C");
    assert_eq!(
        screen.families().first().map(|family| family.title()),
        Some("Fixture Three")
    );
}

fn three_groups_with_variants() -> String {
    concat!(
        "#EXTM3U\n",
        "#EXTINF:-1 group-title=\"A\",Fixture One\nhttps://fixture.invalid/one.ts\n",
        "#EXTINF:-1 group-title=\"B\",Fixture Two SD\nhttps://fixture.invalid/two-sd.ts\n",
        "#EXTINF:-1 group-title=\"B\",Fixture Two HD\nhttps://fixture.invalid/two-hd.ts\n",
        "#EXTINF:-1 group-title=\"C\",Fixture Three\nhttps://fixture.invalid/three.ts\n",
    )
    .to_owned()
}

#[tokio::test]
async fn preview_keeps_the_last_board_channel_until_the_group_excludes_it() {
    let fixture = support::open(catalog(20), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    arrow(&mut screen, Direction::Right);
    let preview = screen.preview_family().unwrap();
    assert_eq!(preview.number(), screen.families()[1].number());
    let preview_number = preview.number();
    let other_group = screen
        .groups()
        .iter()
        .position(|group| group.name() != preview.group())
        .unwrap();

    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.preview_family().unwrap().number(), preview_number);
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.preview_family().unwrap().number(), preview_number);

    arrow(&mut screen, Direction::Left);
    arrow(&mut screen, Direction::Down);
    for _ in 0..=other_group {
        arrow(&mut screen, Direction::Right);
    }
    activate(&mut screen);
    finish_reads(&mut screen, fixture.core());
    assert_eq!(
        screen.preview_family().unwrap().number(),
        screen.families()[0].number()
    );
    assert_ne!(screen.preview_family().unwrap().number(), preview_number);
}

#[tokio::test]
async fn retries_a_failed_read_and_reconciles_a_cursor_rejected_by_core() {
    let fixture = support::open(catalog(160), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    for _ in 0..14 {
        arrow(&mut screen, Direction::Down);
    }
    let request = guide_request(&mut screen);
    assert_eq!(
        screen.guide_completed(request, Err(CoreError::NotConfigured)),
        PageUpdate::Failed
    );
    assert_eq!(screen.focus(), ScreenFocus::Board(NowFocus::Retry));
    assert!(screen.retry_available());
    assert!(screen.visible_families(0).contains(&39));
    assert_eq!(screen.footer_top(), 456.);

    activate(&mut screen);
    let retry = guide_request(&mut screen);
    let replacement = support::open(catalog(10), None).await;
    let result = replacement.core().guide_window(retry.query().clone());
    assert!(matches!(result, Err(CoreError::StaleCursor { .. })));
    assert_eq!(
        screen.guide_completed(retry, result),
        PageUpdate::ReconcileGeneration
    );
    assert!(matches!(&screen.take_reads()[..], [GuideRead::Status]));

    screen.catalog_status(&replacement.core().status());
    assert!(screen.families().is_empty());
    finish_reads(&mut screen, replacement.core());
    assert_eq!(screen.families().len(), 10);
    assert_eq!(screen.focus(), channel(0));
    assert!(!screen.retry_available());
}

#[tokio::test]
async fn clock_rollover_returns_focused_retry_to_the_last_retained_channel() {
    let fixture = support::open(catalog(50), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    for _ in 0..14 {
        arrow(&mut screen, Direction::Down);
    }
    let failed = guide_request(&mut screen);
    assert_eq!(
        screen.guide_completed(failed, Err(CoreError::NotConfigured)),
        PageUpdate::Failed
    );
    assert_eq!(screen.focus(), ScreenFocus::Board(NowFocus::Retry));

    let old_window = screen.displayed_window();
    let next_window = GuideWindow::at(
        old_window.starts_at() + chrono::TimeDelta::minutes(30),
        FixedOffset::east_opt(0).unwrap(),
        false,
    );
    screen.set_clock(next_window.starts_at(), local_offset());
    assert_eq!(screen.focus(), channel(39));
    assert_eq!(screen.displayed_window(), old_window);
    assert!(!screen.retry_available());

    let catch_up = guide_request(&mut screen);
    complete_guide(&mut screen, fixture.core(), catch_up);
    assert_eq!(screen.focus(), channel(39));
    assert_eq!(screen.displayed_window(), next_window);
}

#[tokio::test]
async fn hidden_groups_produce_a_distinct_notice_without_a_phantom_board_target() {
    let fixture = support::open(catalog(160), None).await;
    let exclusions = ["Local", "World", ""]
        .map(str::to_owned)
        .into_iter()
        .collect();
    let mut screen = open_screen(fixture.core(), exclusions);
    assert_eq!(screen.notice(), Some(ScreenNotice::AllGroupsHidden));
    assert!(screen.groups().is_empty());
    assert!(screen.families().is_empty());
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));

    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    activate(&mut screen);
    assert_eq!(screen.mode(), GuideMode::Timeline);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
    for _ in 0..3 {
        arrow(&mut screen, Direction::Up);
    }
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
}

#[tokio::test]
async fn timeline_rail_waits_for_empty_loading_board_and_toolbar_can_reach_retry() {
    let fixture = support::open(three_groups_with_variants(), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    activate(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    activate(&mut screen);
    assert_eq!(screen.selected_group().unwrap().as_str(), "B");
    assert_eq!(screen.notice(), Some(ScreenNotice::Loading));
    let loading = guide_request(&mut screen);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );

    assert_eq!(
        screen.guide_completed(loading, Err(CoreError::NotConfigured)),
        PageUpdate::Failed
    );
    for _ in 0..6 {
        arrow(&mut screen, Direction::Up);
    }
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Retry)
    );
}

#[tokio::test]
async fn timeline_toggle_extends_the_query_once_and_keeps_the_same_focus() {
    let fixture = support::open(catalog(25), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    let first = screen.displayed_window();
    assert_eq!(first.ends_at() - first.starts_at(), TimeDelta::hours(3));
    assert_eq!(screen.mode(), GuideMode::Now);

    open_timeline(&mut screen);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    assert_eq!(screen.timeline().unwrap().starts_at(), first.starts_at());
    let expanded = guide_request(&mut screen);
    assert_eq!(expanded.query().starts_at(), first.starts_at());
    assert_eq!(
        expanded.query().ends_at() - expanded.query().starts_at(),
        TimeDelta::hours(8)
    );
    assert_eq!(screen.displayed_window(), first);
    complete_guide(&mut screen, core, expanded);

    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(0))
    );
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    activate(&mut screen);
    assert_eq!(screen.mode(), GuideMode::Now);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    assert!(screen.take_reads().is_empty());

    let now = clock() + TimeDelta::minutes(30);
    screen.set_clock(now, local_offset());
    let rollover = guide_request(&mut screen);
    assert_eq!(
        rollover.query().ends_at() - rollover.query().starts_at(),
        TimeDelta::hours(8)
    );
    complete_guide(&mut screen, core, rollover);
    screen.press(ScreenKey::Activate, now, local_offset());
    assert_eq!(
        screen.timeline().unwrap().starts_at(),
        screen.displayed_window().starts_at()
    );
    assert!(screen.take_reads().is_empty());
}

#[tokio::test]
async fn timeline_keeps_programme_preview_and_returns_through_the_rail_and_toolbar() {
    let fixture = support::open(timeline_catalog(), Some(timeline_epg())).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 0));
    let family = screen.preview_family().unwrap().number();
    assert_eq!(screen.preview_cell(), Some(0));

    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 1));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 2));
    assert!(screen.timeline().unwrap().starts_at() > screen.displayed_window().starts_at());
    assert!(screen.take_reads().is_empty());
    assert_eq!(screen.preview_cell(), Some(2));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    arrow(&mut screen, Direction::Up);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    assert_eq!(screen.preview_family().unwrap().number(), family);
    assert_eq!(screen.preview_cell(), Some(2));
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), programme(0, 2));
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(1))
    );
    assert_eq!(screen.preview_cell(), None);
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 2));

    let playing = screen.families()[0].variants()[0].channel().id().clone();
    screen.restore_playback_focus(Some(&playing), true);
    assert_eq!(screen.focus(), programme(0, 2));

    arrow(&mut screen, Direction::Up);
    activate(&mut screen);
    assert_eq!(screen.preview_cell(), Some(2));
    activate(&mut screen);
    assert_eq!(screen.preview_cell(), Some(2));
    assert_eq!(
        screen.timeline().unwrap().starts_at(),
        screen.displayed_window().starts_at()
    );
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 0));
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 0));
}

#[tokio::test]
async fn changing_preferred_quality_reconciles_timeline_focus_with_the_new_schedule() {
    let m3u = timeline_catalog().replacen(r#"tvg-id="one""#, r#"tvg-id="one-hd""#, 1);
    let epg = timeline_epg().replace(
        "</tv>",
        r#"<channel id="one-hd"><display-name>One HD</display-name></channel>
  <programme channel="one-hd" start="20260109131000 +0000" stop="20260109134000 +0000"><title>Regional</title></programme>
</tv>"#,
    );
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 1));

    let preferences = VariantPreferences::from_normalized([(
        "Guide".to_owned(),
        "one".to_owned(),
        ChannelQuality::Hd,
    )]);
    screen.set_variant_preferences(Arc::new(preferences));
    assert_eq!(screen.focus(), programme(0, 0));
    assert_eq!(screen.preview_cell(), Some(0));
    let family = screen.preview_family().unwrap();
    assert_eq!(family.preference_title(), "one");
    assert_eq!(
        family.programmes(screen.variant_preferences())[0].title(),
        "Regional"
    );
    assert!(screen.take_reads().is_empty());
}

#[tokio::test]
async fn timeline_restores_the_next_programme_only_after_the_displayed_window_changes() {
    let fixture = support::open(timeline_catalog(), Some(timeline_epg())).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 0));
    let old_window = screen.displayed_window();
    let old_slot = screen.preview_family().unwrap().variants()[0].programmes()[0].starts_at();

    let next = clock() + TimeDelta::minutes(30);
    screen.set_clock(next, local_offset());
    assert_eq!(screen.displayed_window(), old_window);
    assert_eq!(screen.focus(), programme(0, 0));
    let rollover = guide_request(&mut screen);
    complete_guide(&mut screen, core, rollover);
    assert_eq!(screen.focus(), programme(0, 0));
    assert_eq!(screen.preview_cell(), Some(0));
    let restored = screen.preview_family().unwrap().variants()[0].programmes()[0].starts_at();
    assert_eq!(restored - old_slot, TimeDelta::minutes(30));
    assert_eq!(
        screen.timeline().unwrap().starts_at(),
        screen.displayed_window().starts_at()
    );
}

#[tokio::test]
async fn timeline_and_now_preserve_scroll_and_use_the_target_board_rows() {
    let fixture = support::open(catalog(35), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Right);
    for _ in 0..12 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(12))
    );
    assert_eq!(screen.scroll_offset(), 515.);
    assert_eq!(screen.first_visible_row(), 6);
    assert_eq!(screen.visible_families(0), 6..14);
    assert_eq!(screen.visible_families(2), 4..16);
    arrow(&mut screen, Direction::Left);
    arrow(&mut screen, Direction::Up);
    activate(&mut screen);
    assert_eq!(screen.mode(), GuideMode::Now);
    assert_eq!(screen.scroll_offset(), 515.);
    assert_eq!(screen.first_visible_row(), 4);
    activate(&mut screen);
    assert_eq!(screen.mode(), GuideMode::Timeline);
    assert_eq!(screen.scroll_offset(), 515.);
    assert_eq!(screen.first_visible_row(), 6);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(5))
    );
    assert_eq!(screen.scroll_offset(), 391.);

    for _ in 5..12 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.scroll_offset(), 515.);
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::All));
    activate(&mut screen);
    assert_eq!(screen.scroll_offset(), 515.);
    arrow(&mut screen, Direction::Down);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Group(0)));
    activate(&mut screen);
    assert!(screen.selected_group().is_some());
    assert!(!screen.families().is_empty());
    assert_eq!(screen.scroll_offset(), 0.);
    assert_eq!(screen.first_visible_row(), 0);
    finish_reads(&mut screen, core);
    assert_eq!(screen.scroll_offset(), 0.);
}

#[tokio::test]
async fn timeline_deferred_down_reaches_retry_then_settles_over_the_next_page() {
    let fixture = support::open(catalog(60), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Right);
    for _ in 0..41 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(39))
    );
    let pending = guide_request(&mut screen);
    assert_eq!(
        screen.guide_completed(pending, Err(CoreError::NotConfigured)),
        PageUpdate::Failed
    );
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Retry)
    );
    assert!(screen.retry_available());
    assert!(screen.visible_families(0).contains(&39));
    activate(&mut screen);
    let retry = guide_request(&mut screen);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    complete_guide(&mut screen, core, retry);
    assert_eq!(
        screen.focus(),
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(41))
    );
    assert!(!screen.retry_available());
}

#[tokio::test]
async fn timeline_deferred_down_tracks_the_same_programme_across_a_split_family() {
    let screen = complete_split_family_down(
        r#"<programme channel="hd" start="20260109120000 +0000" stop="20260109123000 +0000"><title>Earlier</title></programme>
           <programme channel="hd" start="20260109123000 +0000" stop="20260109130000 +0000"><title>Origin</title></programme>"#,
    )
    .await;
    assert_eq!(screen.focus(), programme(40, 1));
}

#[tokio::test]
async fn timeline_deferred_down_cancels_when_a_successor_takes_the_programme_index() {
    let screen = complete_split_family_down(
        r#"<programme channel="hd" start="20260109130000 +0000" stop="20260109133000 +0000"><title>Successor</title></programme>"#,
    )
    .await;
    assert_eq!(screen.focus(), programme(39, 0));
}

async fn complete_split_family_down(hd_programmes: &str) -> GuideScreen {
    let mut m3u = catalog(39);
    m3u.push_str(
        r#"#EXTINF:-1 tvg-id="sd" group-title="Guide",City News SD
https://fixture.invalid/news-sd.ts
#EXTINF:-1 tvg-id="hd" group-title="Guide",City News HD
https://fixture.invalid/news-hd.ts
#EXTINF:-1 tvg-id="next" group-title="Guide",Next Channel
https://fixture.invalid/next.ts
"#,
    );
    let epg = format!(
        r#"<tv>
<channel id="sd"><display-name>City News SD</display-name></channel>
<channel id="hd"><display-name>City News HD</display-name></channel>
<channel id="next"><display-name>Next Channel</display-name></channel>
<programme channel="sd" start="20260109123000 +0000" stop="20260109130000 +0000"><title>Origin</title></programme>
{hd_programmes}
<programme channel="next" start="20260109120000 +0000" stop="20260109123000 +0000"><title>First</title></programme>
<programme channel="next" start="20260109123000 +0000" stop="20260109130000 +0000"><title>Matching time</title></programme>
</tv>"#,
    );
    let fixture = support::open(m3u, Some(epg)).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Right);
    for _ in 0..39 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), programme(39, 0));
    assert_eq!(screen.families()[39].variants().len(), 1);
    let continuation = guide_request(&mut screen);
    arrow(&mut screen, Direction::Down);
    complete_guide(&mut screen, core, continuation);
    assert_eq!(screen.families()[39].variants().len(), 2);
    screen
}

fn open_timeline(screen: &mut GuideScreen) {
    arrow(screen, Direction::Up);
    arrow(screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Phase));
    assert_eq!(activate(screen), ScreenAction::None);
    assert_eq!(screen.mode(), GuideMode::Timeline);
}

fn programme(family: usize, cell: usize) -> ScreenFocus {
    ScreenFocus::TimelineBoard(TimelineFocus::Programme { family, cell })
}

fn timeline_catalog() -> String {
    r#"#EXTM3U
#EXTINF:-1 tvg-id="one" group-title="Guide",One HD
https://fixture.invalid/one-hd.ts
#EXTINF:-1 tvg-id="one" group-title="Guide",One FHD
https://fixture.invalid/one-fhd.ts
#EXTINF:-1 group-title="Empty",Two
https://fixture.invalid/two.ts
"#
    .into()
}

fn timeline_epg() -> String {
    r#"<?xml version="1.0"?>
<tv>
  <channel id="one"><display-name>One</display-name></channel>
  <programme channel="one" start="20260109120000 +0000" stop="20260109123000 +0000"><title>Morning</title></programme>
  <programme channel="one" start="20260109123000 +0000" stop="20260109130000 +0000"><title>Midday</title></programme>
  <programme channel="one" start="20260109135500 +0000" stop="20260109142000 +0000"><title>Later</title></programme>
</tv>"#.into()
}

#[tokio::test]
async fn chooser_filters_across_catalog_pages_and_unhides_ungrouped_when_picked() {
    let mut m3u = String::from("#EXTM3U\n");
    for index in 0..120 {
        writeln!(m3u, "#EXTINF:-1 group-title=\"Group {index:03}\",Fixture {index}\nhttps://fixture.invalid/{index}.ts").unwrap();
    }
    m3u.push_str("#EXTINF:-1,Ungrouped fixture\nhttps://fixture.invalid/ungrouped.ts\n");
    let fixture = support::open(m3u, None).await;
    let core = fixture.core();
    let exclusions = ["", "Former group"]
        .map(str::to_owned)
        .into_iter()
        .collect();
    let mut screen = GuideScreen::new(clock(), local_offset(), exclusions);
    screen.catalog_status(&core.status());
    for read in screen.take_reads() {
        match read {
            GuideRead::Groups(request) => {
                let result = core.list_groups(request.query().clone());
                assert_eq!(
                    screen.groups_completed(request, result),
                    PageUpdate::Applied
                );
            }
            GuideRead::Guide(request) => complete_guide(&mut screen, core, request),
            GuideRead::Status => panic!("unexpected status reconciliation"),
        }
    }
    open_chooser_from_now_board(&mut screen);
    assert_eq!(screen.group_roster().len(), 100);
    assert_ne!(screen.group_roster_status(), Some(PageStatus::Complete));

    assert_eq!(
        screen.group_chooser_intent(GroupChooserIntent::Activate(GroupChooserFocus::Filter)),
        ScreenAction::EditGroupFilter
    );
    screen.group_chooser_intent(GroupChooserIntent::Filter("  gROUP 119  ".into()));
    assert!(screen.group_chooser().unwrap().matches().is_empty());
    finish_reads(&mut screen, core);
    assert_eq!(
        screen.group_roster_counts(),
        GroupRosterCounts {
            shown: 120,
            hidden: 1
        }
    );
    assert_eq!(screen.group_roster_status(), Some(PageStatus::Complete));
    let [match_index] = *screen.group_chooser().unwrap().matches() else {
        panic!("one matching group expected");
    };
    assert_eq!(screen.group_roster()[match_index].name(), "Group 119");

    screen.group_chooser_intent(GroupChooserIntent::Filter("ungrouped".into()));
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Filter
    );
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Pick(0)
    );
    arrow(&mut screen, Direction::Down);
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Pick(1)
    );
    assert_eq!(
        activate(&mut screen),
        ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::Set {
            name: String::new(),
            hidden: false,
        })
    );
    assert!(screen.group_chooser().is_none());
    let ScreenFocus::GroupLane(LaneFocus::Group(picked)) = screen.focus() else {
        panic!("expected the picked group's pill, got {:?}", screen.focus());
    };
    assert_eq!(screen.groups()[picked].name(), "");
    assert_eq!(screen.selected_group().unwrap().as_str(), "");
    assert!(!screen.exclusions().contains(""));
    assert!(screen.exclusions().contains("Former group"));
    assert_eq!(
        screen.group_roster_counts(),
        GroupRosterCounts {
            shown: 121,
            hidden: 0
        }
    );
    let request = guide_request(&mut screen);
    assert_eq!(request.query().channels().group(), Some(""));
    complete_guide(&mut screen, core, request);
    assert_eq!(screen.families()[0].title(), "Ungrouped fixture");
}

#[tokio::test]
async fn chooser_hiding_a_selected_group_rejects_its_pending_read_and_show_all_recovers() {
    let fixture = support::open(catalog(160), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::from(["Former group".into()]));
    open_chooser_from_now_board(&mut screen);
    let shown_group = screen.group_roster()[0].name().to_owned();
    assert_eq!(
        screen.group_chooser_intent(GroupChooserIntent::Activate(GroupChooserFocus::Pick(1))),
        ScreenAction::None
    );
    let stale = guide_request(&mut screen);
    assert_eq!(screen.selected_group().unwrap().as_str(), shown_group);
    assert_eq!(screen.focus(), ScreenFocus::GroupLane(LaneFocus::Group(0)));

    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Down);
    activate(&mut screen);
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Pick(1)
    );
    for _ in 0..3 {
        arrow(&mut screen, Direction::Right);
    }
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Toggle(1)
    );
    assert_eq!(
        activate(&mut screen),
        ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::Set {
            name: shown_group.clone(),
            hidden: true,
        })
    );
    assert!(screen.selected_group().is_none());
    assert!(
        screen
            .families()
            .iter()
            .all(|family| family.group() != shown_group)
    );
    assert_eq!(
        screen.group_roster_counts(),
        GroupRosterCounts {
            shown: 2,
            hidden: 1
        }
    );
    let stale_result = core.guide_window(stale.query().clone());
    assert_eq!(
        screen.guide_completed(stale, stale_result),
        PageUpdate::Superseded
    );
    let stale_all = guide_request(&mut screen);
    assert!(stale_all.query().channels().group().is_none());

    // Focus stays on Hide as each group leaves for the hidden section.
    while let Some(group) = screen.groups().first() {
        let name = group.name().to_owned();
        assert_eq!(
            activate(&mut screen),
            ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::Set { name, hidden: true })
        );
    }
    assert_eq!(
        screen.group_roster_counts(),
        GroupRosterCounts {
            shown: 0,
            hidden: 3
        }
    );
    assert_eq!(screen.notice(), Some(ScreenNotice::AllGroupsHidden));
    assert!(screen.families().is_empty());
    assert!(screen.exclusions().contains("Former group"));
    assert!(screen.take_reads().is_empty());
    let stale_result = core.guide_window(stale_all.query().clone());
    assert_eq!(
        screen.guide_completed(stale_all, stale_result),
        PageUpdate::Superseded
    );

    arrow(&mut screen, Direction::Up);
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::ShowAll
    );
    assert_eq!(
        activate(&mut screen),
        ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::ShowAll)
    );
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Pick(0)
    );
    assert_eq!(
        screen.group_roster_counts(),
        GroupRosterCounts {
            shown: 3,
            hidden: 0
        }
    );
    assert!(screen.exclusions().is_empty());
    screen.group_chooser_intent(GroupChooserIntent::Close);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
    finish_reads(&mut screen, core);
    assert_eq!(screen.families().len(), 40);
    assert_eq!(screen.notice(), None);
}

#[tokio::test]
async fn repeated_presses_move_one_group_past_hidden_groups_without_touching_the_board() {
    let fixture = support::open(grouped(&["A", "B", "C", "D", "E"]), None).await;
    let mut screen = open_screen(fixture.core(), names(["B", "D"]));
    let numbers = |screen: &GuideScreen| -> Vec<_> {
        screen.families().iter().map(|row| row.number()).collect()
    };
    let board = numbers(&screen);
    open_chooser_from_now_board(&mut screen);
    // The sheet lists A, C, E, then the hidden B and D.
    press_chooser(&mut screen, GroupChooserFocus::Pick(3));
    assert_eq!(screen.selected_group().unwrap().as_str(), "E");
    let selected_board = numbers(&screen);
    screen.take_reads();
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Down);
    activate(&mut screen);
    arrow(&mut screen, Direction::Right);
    assert_eq!(focus(&screen), GroupChooserFocus::Move(Step::Up, 3));

    assert_eq!(activate(&mut screen), order(["A", "B", "E", "D", "C"]));
    assert_eq!(shown(&screen), ["A", "E", "C"]);
    assert_eq!(focus(&screen), GroupChooserFocus::Move(Step::Up, 2));
    assert_eq!(activate(&mut screen), order(["E", "B", "A", "D", "C"]));
    assert_eq!(shown(&screen), ["E", "A", "C"]);
    assert_eq!(screen.selected_lane(), LaneFocus::Group(0));
    // One press too many at the front must not send the group anywhere.
    assert_eq!(activate(&mut screen), ScreenAction::None);
    assert_eq!(focus(&screen), GroupChooserFocus::Move(Step::Up, 1));
    assert_eq!(numbers(&screen), selected_board);
    assert!(screen.take_reads().is_empty());

    // Moving it back restores the catalog's order, and nothing is left to reset.
    arrow(&mut screen, Direction::Right);
    assert_eq!(activate(&mut screen), order(["A", "B", "E", "D", "C"]));
    assert!(screen.group_chooser_can_reset_order());
    assert_eq!(activate(&mut screen), order([]));
    assert_eq!(focus(&screen), GroupChooserFocus::Move(Step::Down, 3));
    assert_eq!(activate(&mut screen), ScreenAction::None);
    assert!(!screen.group_chooser_can_reset_order());

    // The board of all groups keeps Channel Number order while the groups move.
    press_chooser(&mut screen, GroupChooserFocus::Pick(0));
    assert_eq!(numbers(&screen), board);
    open_chooser_from_now_board(&mut screen);
    press_chooser(&mut screen, GroupChooserFocus::Move(Step::Down, 1));
    assert_eq!(shown(&screen), ["C", "A", "E"]);
    assert_eq!(numbers(&screen), board);
}

#[tokio::test]
async fn an_order_survives_catalog_changes_and_can_be_reset() {
    let changed = grouped(&["New", "A", "B", "D"]);
    let fixture = support::open(changed, None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    // C has left the catalog, and New was not in it when the viewer chose this order.
    screen.set_group_order(["D", "C", "B", "A"].map(str::to_owned).to_vec());
    assert_eq!(shown(&screen), ["D", "B", "A", "New"]);
    open_chooser_from_now_board(&mut screen);
    assert_eq!(
        press_chooser(&mut screen, GroupChooserFocus::Move(Step::Up, 3)),
        order(["D", "C", "A", "B", "New"])
    );

    let returned = support::open(grouped(&["A", "B", "C", "D"]), None).await;
    let mut later = open_screen(returned.core(), HashSet::new());
    later.set_group_order(["D", "C", "A", "B", "New"].map(str::to_owned).to_vec());
    assert_eq!(shown(&later), ["D", "C", "A", "B"]);

    for direction in [Direction::Up; 3] {
        arrow(&mut screen, direction);
    }
    assert_eq!(focus(&screen), GroupChooserFocus::Filter);
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Left);
    assert_eq!(focus(&screen), GroupChooserFocus::ResetOrder);
    assert_eq!(activate(&mut screen), order([]));
    assert_eq!(shown(&screen), ["New", "A", "B", "D"]);
    assert_eq!(focus(&screen), GroupChooserFocus::Pick(0));
}

#[tokio::test]
async fn arrows_are_only_on_shown_groups_of_an_unfiltered_list() {
    let fixture = support::open(grouped(&["A", "B", "C"]), None).await;
    let mut screen = open_screen(fixture.core(), names(["B"]));
    open_chooser_from_now_board(&mut screen);
    for direction in [Direction::Down, Direction::Right, Direction::Right] {
        arrow(&mut screen, direction);
    }
    arrow(&mut screen, Direction::Down);
    assert_eq!(focus(&screen), GroupChooserFocus::Move(Step::Down, 2));
    arrow(&mut screen, Direction::Down);
    assert_eq!(focus(&screen), GroupChooserFocus::Pick(3));
    arrow(&mut screen, Direction::Right);
    assert_eq!(focus(&screen), GroupChooserFocus::Toggle(3));

    screen.group_chooser_intent(GroupChooserIntent::Filter("a".into()));
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    assert_eq!(focus(&screen), GroupChooserFocus::Toggle(1));
    assert_eq!(
        press_chooser(&mut screen, GroupChooserFocus::Move(Step::Down, 1)),
        ScreenAction::None
    );
}

#[tokio::test]
async fn showing_groups_works_down_the_hidden_section() {
    let fixture = support::open(grouped(&["A", "B", "C", "D"]), None).await;
    let mut screen = open_screen(fixture.core(), names(["A", "C", "D"]));
    open_chooser_from_now_board(&mut screen);
    press_chooser(&mut screen, GroupChooserFocus::Toggle(2));
    assert_eq!(shown(&screen), ["A", "B"]);
    assert_eq!(focus(&screen), GroupChooserFocus::Toggle(3));
    activate(&mut screen);
    assert_eq!(shown(&screen), ["A", "B", "C"]);
    activate(&mut screen);
    assert_eq!(shown(&screen), ["A", "B", "C", "D"]);
    assert_eq!(focus(&screen), GroupChooserFocus::Toggle(4));
}

#[tokio::test]
async fn hide_all_leaves_an_empty_guide_to_show_a_few_groups_in() {
    let fixture = support::open(grouped(&["A", "B", "C", "D"]), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, names(["B", "Former group"]));
    open_chooser_from_now_board(&mut screen);
    press_chooser(&mut screen, GroupChooserFocus::Pick(2));
    assert_eq!(screen.selected_group().unwrap().as_str(), "C");
    assert!(screen.set_focus(ScreenFocus::GroupLane(LaneFocus::ChooseGroups)));
    activate(&mut screen);
    assert_eq!(focus(&screen), GroupChooserFocus::Pick(2));

    for (direction, expected) in [
        (Direction::Up, GroupChooserFocus::Pick(1)),
        (Direction::Up, GroupChooserFocus::Pick(0)),
        (Direction::Right, GroupChooserFocus::HideAll),
        (Direction::Up, GroupChooserFocus::ShowAll),
        (Direction::Down, GroupChooserFocus::HideAll),
        (Direction::Down, GroupChooserFocus::Toggle(1)),
        (Direction::Up, GroupChooserFocus::HideAll),
        (Direction::Left, GroupChooserFocus::Pick(0)),
        (Direction::Right, GroupChooserFocus::HideAll),
    ] {
        arrow(&mut screen, direction);
        assert_eq!(focus(&screen), expected);
    }
    let hidden = ["A", "C", "D"].map(str::to_owned).to_vec();
    assert_eq!(
        activate(&mut screen),
        ScreenAction::GroupVisibilityChanged(GroupVisibilityChange::Hide(hidden))
    );
    assert_eq!(
        *screen.exclusions(),
        names(["A", "B", "C", "D", "Former group"])
    );
    assert!(screen.selected_group().is_none());
    assert_eq!(screen.notice(), Some(ScreenNotice::AllGroupsHidden));
    assert!(screen.take_reads().is_empty());
    assert_eq!(
        press_chooser(&mut screen, GroupChooserFocus::HideAll),
        ScreenAction::None
    );

    assert_eq!(focus(&screen), GroupChooserFocus::Toggle(1));
    activate(&mut screen);
    assert_eq!(shown(&screen), ["A"]);
    finish_reads(&mut screen, core);
    assert!(screen.families().iter().all(|family| family.group() == "A"));
    assert!(!screen.families().is_empty());
}

#[tokio::test]
async fn hide_all_waits_for_the_whole_roster_to_be_loaded_and_listed() {
    let all: Vec<_> = (0..120).map(|index| format!("Group {index:03}")).collect();
    let all: Vec<_> = all.iter().map(String::as_str).collect();
    let fixture = support::open(grouped(&all), None).await;
    let core = fixture.core();
    let mut screen = GuideScreen::new(clock(), local_offset(), HashSet::new());
    screen.catalog_status(&core.status());
    let first = screen.take_reads().into_iter().find_map(|read| match read {
        GuideRead::Groups(request) => Some(request),
        _ => None,
    });
    let first = first.expect("a group read");
    let result = core.list_groups(first.query().clone());
    screen.groups_completed(first, result);
    assert!(screen.set_focus(ScreenFocus::GroupLane(LaneFocus::ChooseGroups)));
    activate(&mut screen);
    assert_eq!(shown(&screen).len(), 100);
    assert!(!screen.group_chooser_can_hide_all());

    finish_reads(&mut screen, core);
    assert!(screen.group_chooser_can_hide_all());
    screen.group_chooser_intent(GroupChooserIntent::Filter("Group 00".into()));
    assert!(!screen.group_chooser_can_hide_all());
    screen.group_chooser_intent(GroupChooserIntent::Filter(" ".into()));
    arrow(&mut screen, Direction::Down);
    arrow(&mut screen, Direction::Right);
    assert_eq!(focus(&screen), GroupChooserFocus::HideAll);
    screen.set_group_exclusions(all.iter().map(|&name| name.to_owned()).collect());
    assert_eq!(focus(&screen), GroupChooserFocus::Pick(0));
}

#[tokio::test]
async fn focus_stays_on_its_group_when_a_later_page_brings_one_that_goes_first() {
    let all: Vec<_> = (0..120).map(|index| format!("Group {index:03}")).collect();
    let all: Vec<_> = all.iter().map(String::as_str).collect();
    let fixture = support::open(grouped(&all), None).await;
    let core = fixture.core();
    let mut screen = GuideScreen::new(clock(), local_offset(), HashSet::new());
    screen.set_group_order(vec!["Group 110".into()]);
    screen.catalog_status(&core.status());
    let mut reads = screen.take_reads();
    let groups = reads
        .iter()
        .position(|read| matches!(read, GuideRead::Groups(_)));
    let Some(GuideRead::Groups(first)) = groups.map(|index| reads.remove(index)) else {
        panic!("expected a group read");
    };
    let result = core.list_groups(first.query().clone());
    screen.groups_completed(first, result);
    let lane = |index| ScreenFocus::GroupLane(LaneFocus::Group(index));
    assert!(screen.set_focus(lane(4)));
    assert_eq!(shown(&screen)[4], "Group 004");

    finish_reads(&mut screen, core);
    assert_eq!(shown(&screen)[0], "Group 110");
    assert_eq!(screen.focus(), lane(5));
    assert_eq!(shown(&screen)[5], "Group 004");
}

#[tokio::test]
async fn chooser_moves_focus_to_filter_when_external_preferences_remove_show_all() {
    let fixture = support::open(catalog(6), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::from(["Local".into()]));
    open_chooser_from_now_board(&mut screen);
    arrow(&mut screen, Direction::Up);
    arrow(&mut screen, Direction::Right);
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::ShowAll
    );

    assert!(screen.set_group_exclusions(HashSet::new()));
    assert!(!screen.group_chooser_can_show_all());
    assert_eq!(
        screen.group_chooser().unwrap().focus(),
        GroupChooserFocus::Filter
    );
    assert_eq!(activate(&mut screen), ScreenAction::EditGroupFilter);
}

#[tokio::test]
async fn excluding_another_group_preserves_the_timeline_pan_and_programme_focus() {
    let fixture = support::open(timeline_catalog(), Some(timeline_epg())).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    open_timeline(&mut screen);
    finish_reads(&mut screen, core);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), programme(0, 2));
    let pan = screen.timeline().unwrap().starts_at();
    assert!(pan > screen.displayed_window().starts_at());

    let hidden = screen.families()[1].group().to_owned();
    assert!(screen.set_group_exclusions(HashSet::from([hidden])));
    assert!(screen.families().len() == 1);
    assert_eq!(screen.focus(), programme(0, 2));
    finish_reads(&mut screen, core);
    assert_eq!(screen.mode(), GuideMode::Timeline);
    assert_eq!(screen.timeline().unwrap().starts_at(), pan);
    assert_eq!(screen.focus(), programme(0, 2));
}

#[tokio::test]
async fn exclusions_keep_a_surviving_focused_channel_during_page_catch_up() {
    let fixture = support::open(catalog(160), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    for _ in 0..11 {
        arrow(&mut screen, Direction::Down);
    }
    let second = guide_request(&mut screen);
    complete_guide(&mut screen, core, second);
    for _ in 0..15 {
        arrow(&mut screen, Direction::Down);
    }
    assert_eq!(screen.focus(), channel(78));
    let current = &screen.families()[78];
    let number = current.number();
    let hidden = screen
        .groups()
        .iter()
        .find(|group| group.name() != current.group())
        .unwrap()
        .name()
        .to_owned();
    assert!(screen.set_group_exclusions(HashSet::from([hidden])));

    let first = guide_request(&mut screen);
    complete_guide(&mut screen, core, first);
    let ScreenFocus::Board(NowFocus::Channel(index)) = screen.focus() else {
        panic!("the surviving Channel should retain board focus");
    };
    assert_eq!(screen.families()[index].number(), number);
    let second = guide_request(&mut screen);
    assert!(second.query().channels().page().cursor().is_some());
    complete_guide(&mut screen, core, second);
    assert_eq!(screen.focus(), channel(index));
    assert_eq!(screen.families()[index].number(), number);
}

#[tokio::test]
async fn hiding_and_showing_earlier_groups_reads_only_as_far_as_the_loaded_rows() {
    let fixture = support::open(blocks(8, 100), None).await;
    let core = fixture.core();
    let mut screen = open_screen(core, HashSet::new());
    while screen.families().len() < 440 {
        arrow(&mut screen, Direction::Down);
        finish_reads(&mut screen, core);
    }
    let number = focused_number(&screen);
    assert_eq!(screen.families().len(), 440);

    // Of the 440 loaded rows 140 survive, though 500 are now visible: pages of 40 and 100.
    assert!(screen.set_group_exclusions(names(["Block 0", "Block 1", "Block 2"])));
    assert_eq!(screen.families().len(), 140);
    assert_eq!(catch_up(&mut screen, core, number), 2);
    assert_eq!(screen.families().len(), 140);

    // Shown again, 300 rows come before the same Channel.
    assert!(screen.set_group_exclusions(HashSet::new()));
    assert_eq!(catch_up(&mut screen, core, number), 5);
    assert_eq!(screen.families().len(), 440);
}

fn focused_number(screen: &GuideScreen) -> u32 {
    let ScreenFocus::Board(NowFocus::Channel(index)) = screen.focus() else {
        panic!("the surviving Channel should retain board focus");
    };
    screen.families()[index].number()
}

/// Completes and counts the Guide reads, with focus on one Channel throughout.
fn catch_up(screen: &mut GuideScreen, core: &CatalogAccess, number: u32) -> usize {
    let mut reads = 0;
    loop {
        assert_eq!(focused_number(screen), number);
        let mut pending = screen.take_reads();
        let Some(read) = pending.pop() else {
            return reads;
        };
        assert!(pending.is_empty());
        let GuideRead::Guide(request) = read else {
            panic!("expected a Guide page read");
        };
        complete_guide(screen, core, request);
        reads += 1;
    }
}

#[tokio::test]
async fn an_all_hidden_guide_keeps_loading_until_every_group_is_known() {
    let fixture = support::open(blocks(120, 1), None).await;
    let core = fixture.core();
    let hidden = (0..120).map(|block| format!("Block {block}")).collect();
    let mut screen = GuideScreen::new(clock(), local_offset(), hidden);
    screen.catalog_status(&core.status());
    let mut reads = screen.take_reads();
    let guide = reads
        .iter()
        .position(|read| matches!(read, GuideRead::Guide(_)))
        .map(|index| reads.remove(index));
    let Some(GuideRead::Guide(request)) = guide else {
        panic!("expected a Guide page read");
    };
    complete_guide(&mut screen, core, request);
    assert_eq!(screen.notice(), Some(ScreenNotice::Loading));

    let Some(GuideRead::Groups(request)) = reads.pop() else {
        panic!("expected a group read");
    };
    let result = core.list_groups(request.query().clone());
    screen.groups_completed(request, result);
    assert_eq!(screen.notice(), Some(ScreenNotice::Loading));
    finish_reads(&mut screen, core);
    assert_eq!(screen.notice(), Some(ScreenNotice::AllGroupsHidden));
}

fn open_chooser_from_now_board(screen: &mut GuideScreen) {
    arrow(screen, Direction::Up);
    arrow(screen, Direction::Up);
    arrow(screen, Direction::Right);
    arrow(screen, Direction::Down);
    assert_eq!(
        screen.focus(),
        ScreenFocus::GroupLane(LaneFocus::ChooseGroups)
    );
    assert_eq!(activate(screen), ScreenAction::None);
    assert!(screen.group_chooser().is_some());
}

fn press_chooser(screen: &mut GuideScreen, target: GroupChooserFocus) -> ScreenAction {
    screen.group_chooser_intent(GroupChooserIntent::Activate(target))
}

fn focus(screen: &GuideScreen) -> GroupChooserFocus {
    screen.group_chooser().unwrap().focus()
}

fn shown(screen: &GuideScreen) -> Vec<&str> {
    screen.groups().iter().map(|group| group.name()).collect()
}

fn names<const N: usize>(names: [&str; N]) -> HashSet<String> {
    names.map(str::to_owned).into()
}

fn order<const N: usize>(names: [&str; N]) -> ScreenAction {
    ScreenAction::GroupOrderChanged(names.map(str::to_owned).to_vec())
}

/// One Channel in each group.
fn grouped(groups: &[&str]) -> String {
    let mut m3u = "#EXTM3U\n".to_owned();
    for (index, group) in groups.iter().enumerate() {
        writeln!(
            m3u,
            "#EXTINF:-1 group-title=\"{group}\",Fixture {index}\nhttps://fixture.invalid/{index}.ts"
        )
        .unwrap();
    }
    m3u
}

/// Whole groups one after the other, each with the same number of Channels.
fn blocks(groups: usize, channels: usize) -> String {
    let mut m3u = "#EXTM3U\n".to_owned();
    for index in 0..groups * channels {
        let block = index / channels;
        writeln!(m3u, "#EXTINF:-1 group-title=\"Block {block}\",Fixture {index}\nhttps://fixture.invalid/{index}.ts").unwrap();
    }
    m3u
}

fn catalog(count: usize) -> String {
    let mut m3u = "#EXTM3U\n".to_owned();
    for channel in 1..=count {
        let group = ["Local", "World", ""][channel % 3];
        writeln!(m3u, "#EXTINF:-1 group-title=\"{group}\",Fixture {channel}\nhttps://fixture.invalid/{channel}.ts").unwrap();
    }
    m3u
}

fn open_screen(core: &CatalogAccess, exclusions: HashSet<String>) -> GuideScreen {
    let mut screen = GuideScreen::new(clock(), local_offset(), exclusions);
    screen.catalog_status(&core.status());
    finish_reads(&mut screen, core);
    screen
}

fn finish_reads(screen: &mut GuideScreen, core: &CatalogAccess) {
    loop {
        let reads = screen.take_reads();
        if reads.is_empty() {
            return;
        }
        for read in reads {
            match read {
                GuideRead::Status => screen.catalog_status(&core.status()),
                GuideRead::Groups(request) => {
                    let result = core.list_groups(request.query().clone());
                    assert_eq!(
                        screen.groups_completed(request, result),
                        PageUpdate::Applied
                    );
                }
                GuideRead::Guide(request) => complete_guide(screen, core, request),
            }
        }
    }
}

fn guide_request(screen: &mut GuideScreen) -> GuidePageRequest {
    let mut reads = screen.take_reads();
    assert_eq!(reads.len(), 1);
    let Some(GuideRead::Guide(request)) = reads.pop() else {
        panic!("expected a Guide page read")
    };
    request
}

fn complete_guide(screen: &mut GuideScreen, core: &CatalogAccess, request: GuidePageRequest) {
    let result = core.guide_window(request.query().clone());
    assert_eq!(screen.guide_completed(request, result), PageUpdate::Applied);
}

fn channel(index: usize) -> ScreenFocus {
    ScreenFocus::Board(NowFocus::Channel(index))
}

fn arrow(screen: &mut GuideScreen, direction: Direction) {
    screen.press(ScreenKey::Arrow(direction), clock(), local_offset());
}

fn activate(screen: &mut GuideScreen) -> ScreenAction {
    screen.press(ScreenKey::Activate, clock(), local_offset())
}

fn clock() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 9, 12, 1, 0).unwrap()
}

fn local_offset() -> FixedOffset {
    FixedOffset::east_opt(0).unwrap()
}

#[tokio::test]
async fn update_toolbar_focus_only_exists_when_visible_and_never_steals_focus() {
    let fixture = support::open(catalog(6), None).await;
    let mut screen = open_screen(fixture.core(), HashSet::new());
    screen.set_board_metrics(BoardMetrics::tv(1080.));

    assert!(screen.set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search)));
    assert!(!screen.set_focus(ScreenFocus::Toolbar(ToolbarFocus::Update)));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Search));

    // Async discovery makes the Update pill visible without stealing focus from Search.
    screen.set_update_toolbar_visible(true);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Search));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Update));
    arrow(&mut screen, Direction::Right);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    arrow(&mut screen, Direction::Left);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Update));

    // Hiding the pill (for example resizing into compact Pocket) falls back cleanly to Sources.
    screen.set_update_toolbar_visible(false);
    assert_eq!(screen.focus(), ScreenFocus::Toolbar(ToolbarFocus::Sources));
    assert!(!screen.set_focus(ScreenFocus::Toolbar(ToolbarFocus::Update)));
}
