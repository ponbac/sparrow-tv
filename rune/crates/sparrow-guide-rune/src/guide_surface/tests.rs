use super::*;
use chrono::{TimeDelta, Timelike};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use sparrow_tv_guide::{PageStatus, guide_screen::ScreenFocus};
use std::fmt::Write;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn open() -> (Runtime<Guide>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(directory.path().to_owned());
    let worker = catalog.runtime().unwrap();
    let listener = worker.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut channels = String::from("#EXTM3U\n");
    for i in 1_usize..=160 {
        writeln!(
            channels,
            "#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"Local {:02}\",Channel {i}\n{origin}/{i}.ts",
            i.div_ceil(5)
        )
        .unwrap();
    }
    let now = Local::now()
        .to_utc()
        .with_second(0)
        .unwrap()
        .with_nanosecond(0)
        .unwrap();
    let stamp = |t: DateTime<chrono::Utc>| t.format("%Y%m%d%H%M%S +0000").to_string();
    let epg = format!(
        r#"<tv><channel id="c1"><display-name>Channel 1</display-name></channel><programme start="{}" stop="{}" channel="c1"><title>On air</title><desc>Åland today</desc></programme></tv>"#,
        stamp(now - TimeDelta::minutes(10)),
        stamp(now + TimeDelta::minutes(10))
    );
    worker.spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut request)
                .await
                .unwrap();
            let body = if request.contains("/guide.xml") {
                &epg
            } else {
                &channels
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
        }
    });
    let ready = catalog
        .seed_fixture(
            format!("{origin}/catalog.m3u"),
            format!("{origin}/guide.xml"),
        )
        .unwrap();
    assert!(ready.blocking_recv().unwrap());
    catalog.set_active(HOST, true);
    let mut guide = Guide::new(catalog, Pixels::new(), SIZE);
    guide.prepare_snapshot().unwrap();
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.set_wall_time(now.into());
    rt.frame(0.);
    rt.settle_all();
    (rt, directory)
}

fn key(rt: &mut Runtime<Guide>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::NONE,
    });
    rt.frame(1. / 60.);
}

#[test]
fn keyboard_reveals_channels_across_pages() {
    let (mut rt, _dir) = open();
    assert_eq!(rt.state.screen.families().len(), 40);
    for _ in 0..30 {
        key(&mut rt, Key::Down);
        while rt.state.screen.page_status() == Some(PageStatus::Loading) {
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
    }
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(90))
    );
    assert!(rt.state.screen.first_visible_row() > 20);
    assert!(rt.find("card-90").is_some());
}

#[test]
fn stale_page_cannot_replace_the_new_window() {
    let (mut rt, _dir) = open();
    let mut stale = None;
    rt.update(|s, tx| {
        let later = s.now + TimeDelta::hours(1);
        s.screen.set_clock(later.to_utc(), *later.offset());
        let Some(GuideRead::Guide(request)) = s.screen.take_reads().pop() else {
            panic!("expected a Guide read")
        };
        stale = Some(
            s.catalog
                .read(move |core| {
                    let result = core.guide_window(request.query().clone());
                    Message::Guide(request, result)
                })
                .unwrap(),
        );
        s.screen.set_clock(s.now.to_utc(), *s.now.offset());
        s.sync(tx.clock());
    });
    let stale = rt
        .state
        .catalog
        .runtime()
        .unwrap()
        .block_on(stale.unwrap())
        .unwrap();
    let window = rt.state.screen.displayed_window();
    assert!(!rt.state.apply(stale, rt.clock()));
    assert_eq!(rt.state.screen.displayed_window(), window);
}

#[test]
fn minute_deadline_advances_the_visible_meter() {
    let (mut rt, _dir) = open();
    let width = |rt: &Runtime<Guide>| rt.presented("progress-0").unwrap().0[2];
    let before = width(&rt);
    rt.frame(61.);
    rt.settle_all();
    assert!(width(&rt) > before);
}

#[test]
fn idle_board_has_no_animation_or_view_commits_before_the_minute() {
    let (mut rt, _dir) = open();
    rt.frame(0.);
    let commits = rt.present_view_commits();
    assert!(!rt.animating());
    assert!(rt.next_wake().unwrap() > Duration::from_secs(55));
    rt.frame(10.);
    assert_eq!(rt.present_view_commits(), commits);
    assert!(!rt.animating());
}

#[test]
fn pointer_hover_hides_keyboard_focus_and_click_selects_the_card() {
    let (mut rt, _dir) = open();
    key(&mut rt, Key::Right);
    assert!(rt.state.layout.focus_visible);
    let (x, y) = rt.find("card-3").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.);
    assert_eq!(rt.state.hover, Some(NowFocus::Channel(3)));
    assert!(!rt.state.layout.focus_visible);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(3))
    );
}

#[test]
fn wheel_scrolls_the_board_without_moving_keyboard_focus() {
    let (mut rt, _dir) = open();
    let (x, y) = rt.find("card-0").unwrap();
    let focus = rt.state.screen.focus();
    rt.wheel_event(rune::WheelEvent::new(0., -150.).at(x, y));
    rt.frame(1. / 60.);
    assert!(rt.state.screen.scroll_offset() > 0.);
    assert_eq!(rt.state.screen.focus(), focus);
}

#[test]
fn held_enter_does_not_repeat_a_tune_but_held_arrows_move() {
    let (mut rt, _dir) = open();
    rt.repeat_key(KeyEvent {
        key: Key::Right,
        mods: Mods::NONE,
    });
    rt.frame(0.);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(1))
    );
    key(&mut rt, Key::Enter);
    let first = rt.state.tune_revision;
    assert!(first > 0);
    rt.repeat_key(KeyEvent {
        key: Key::Enter,
        mods: Mods::NONE,
    });
    rt.frame(0.);
    assert_eq!(rt.state.tune_revision, first);
}

#[test]
fn replacing_a_docked_frame_does_not_rebuild_the_guide() {
    let (mut rt, _dir) = open();
    rt.update(|s, _| {
        s.marker = Some(PlayingMarker {
            channel: s.screen.families()[0].variants()[0].channel().id().clone(),
            base: 0,
            elapsed: 0,
            edge: 0,
        });
        s.picture.replace(1, 1, vec![255, 0, 0, 255]);
    });
    rt.frame(0.);
    rt.settle_all();
    assert!(rt.find("picture").is_some());
    rt.frame(1. / 60.);
    let commits = rt.present_view_commits();
    rt.state.picture.replace(1, 1, vec![0, 0, 255, 255]);
    rt.frame(1. / 60.);
    assert_eq!(rt.present_view_commits(), commits);
}

fn click(rt: &mut Runtime<Guide>, name: &str) {
    let (x, y) = rt.find(name).unwrap_or_else(|| panic!("missing {name}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    rt.settle_all();
}

#[test]
fn dragging_the_lane_scrolls_without_picking_and_clicking_selects() {
    let (mut rt, _dir) = open();
    let (x, y) = rt.find("lane-5").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x - 20., y);
    rt.frame(1. / 60.);
    rt.pointer_move(x - 80., y);
    rt.frame(1. / 60.);
    assert!(rt.scroll_offset_f64("lane").unwrap().0 > 30.);
    rt.pointer_up(x - 80., y);
    rt.frame(0.);
    assert!(rt.state.screen.selected_group().is_none());
    click(&mut rt, "lane-5");
    assert_eq!(
        rt.state.screen.selected_group().unwrap().as_str(),
        "Local 05"
    );
}

#[test]
fn chooser_filters_hides_and_restores_groups() {
    let (mut rt, _dir) = open();
    click(&mut rt, "choose-groups");
    assert!(rt.scroll_max_f64("group-list").unwrap().1 > 0.);
    click(&mut rt, "group-filter");
    rt.paste("local 05");
    rt.frame(0.);
    assert_eq!(rt.state.screen.group_chooser().unwrap().matches().len(), 1);
    key(&mut rt, Key::Escape);
    click(&mut rt, "chooser-Toggle(1)");
    assert!(rt.state.screen.exclusions().contains("Local 05"));
    click(&mut rt, "chooser-ShowAll");
    assert!(rt.state.screen.exclusions().is_empty());
    key(&mut rt, Key::Escape);
    assert!(rt.state.screen.group_chooser().is_none());
    click(&mut rt, "choose-groups");
    assert!(rt.state.screen.group_chooser().unwrap().filter().is_empty());
}

#[test]
fn moving_focus_drops_the_old_description_and_returning_waits_for_dwell() {
    let (mut rt, _dir) = open();
    assert_eq!(rt.state.band.description.as_deref(), Some("Åland today"));
    key(&mut rt, Key::Right);
    assert!(rt.state.band.description.is_none());
    key(&mut rt, Key::Left);
    rt.frame(0.2);
    assert!(rt.state.band.description.is_none());
    rt.frame(0.12);
    while rt.state.band.description.is_none() {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
    assert_eq!(rt.state.band.description.as_deref(), Some("Åland today"));
}

#[test]
fn keyboard_reveals_offscreen_groups_and_picking_from_the_sheet_moves_the_lane() {
    let (mut rt, _dir) = open();
    click(&mut rt, "choose-groups");
    for _ in 0..21 {
        key(&mut rt, Key::Down);
    }
    rt.settle_all();
    assert!(rt.scroll_offset_f64("group-list").unwrap().1 > 0.);
    key(&mut rt, Key::Enter);
    rt.settle_all();
    assert_eq!(
        rt.state.screen.selected_group().unwrap().as_str(),
        "Local 21"
    );
    assert!(rt.scroll_offset_f64("lane").unwrap().0 > 0.);
    let (x, _) = rt.find("lane-21").unwrap();
    assert!(x < rt.find("choose-groups").unwrap().0);
}

#[test]
fn view_switch_toggles_the_screen_in_both_directions() {
    let (mut rt, _dir) = open();
    click(&mut rt, "view-switch");
    assert!(rt.state.screen.timeline().is_some());
    key(&mut rt, Key::Enter);
    assert!(rt.state.screen.timeline().is_none());
}

#[test]
fn wheel_over_group_controls_does_not_scroll_the_board() {
    let (mut rt, _dir) = open();
    let (x, y) = rt.find("lane-3").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -180.).at(x, y));
    rt.frame(0.1);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("lane").unwrap().0 > 0.);
    click(&mut rt, "choose-groups");
    let (x, y) = rt.find("group-row-4").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -180.).at(x, y));
    rt.frame(0.1);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("group-list").unwrap().1 > 0.);
    assert_eq!(rt.state.screen.scroll_offset(), 0.);
}
