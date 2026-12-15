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
    for i in 1..=160 {
        writeln!(
            channels,
            "#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"Local {}\",Channel {i}\n{origin}/{i}.ts",
            (i - 1) / 8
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
    let mut epg = format!(
        r#"<tv><channel id="c1"><display-name>Channel 1</display-name></channel><programme start="{}" stop="{}" channel="c1"><title>On air</title></programme>"#,
        stamp(now - TimeDelta::minutes(10)),
        stamp(now + TimeDelta::minutes(10))
    );
    for i in 0..6 {
        write!(epg, r#"<programme start="{}" stop="{}" channel="c1"><title>Åska över Öresund {i}</title></programme>"#,
            stamp(now + TimeDelta::minutes(10+30*i)),
            stamp(now + TimeDelta::minutes(40+30*i))).unwrap();
    }
    epg.push_str("</tv>");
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

#[test]
fn desktop_paging_and_region_shortcuts_follow_board_focus() {
    let (mut rt, _dir) = open();
    key(&mut rt, Key::PageDown);
    assert!(matches!(rt.state.screen.focus(), ScreenFocus::Board(NowFocus::Channel(i)) if i > 3));
    key(&mut rt, Key::PageUp);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(0))
    );
    key(&mut rt, Key::End);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(39))
    );
    key(&mut rt, Key::Home);
    assert_eq!(rt.state.screen.first_visible_row(), 0);
    key(&mut rt, Key::Tab);
    assert!(matches!(rt.state.screen.focus(), ScreenFocus::Toolbar(_)));
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods {
            shift: true,
            ..Mods::NONE
        },
    });
    rt.frame(0.);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(0))
    );
}

#[test]
fn search_shortcuts_leave_plain_letters_and_modified_arrows_alone() {
    use sparrow_tv_guide::guide_screen::ToolbarFocus;
    let (mut rt, _dir) = open();
    let board = rt.state.screen.focus();
    key(&mut rt, Key::Text("k".into()));
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods {
            ctrl: true,
            cmd: true,
            ..Mods::NONE
        },
    });
    rt.frame(0.);
    assert_eq!(rt.state.screen.focus(), board);
    for shortcut in [Key::Text("/".into()), Key::Command('f'), Key::Command('k')] {
        let control = matches!(shortcut, Key::Command(_));
        rt.key(KeyEvent {
            key: shortcut,
            mods: Mods {
                ctrl: control,
                cmd: control,
                ..Mods::NONE
            },
        });
        rt.frame(0.);
        assert_eq!(
            rt.state.screen.focus(),
            ScreenFocus::Toolbar(ToolbarFocus::Search)
        );
        key(&mut rt, Key::Escape);
        assert_eq!(rt.state.screen.focus(), board);
    }
}

mod timeline {
    use super::*;
    use rune::WheelEvent;
    use sparrow_tv_guide::{guide_screen::LaneFocus, timeline_focus::TimelineFocus};

    fn timeline() -> (Runtime<Guide>, tempfile::TempDir) {
        let (mut rt, dir) = open();
        rt.update(|s, tx| s.click_screen(ScreenFocus::GroupLane(LaneFocus::Phase), tx));
        rt.frame(0.);
        while rt.state.screen.page_status() == Some(PageStatus::Loading) {
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
        rt.settle_all();
        rt.frame(0.);
        (rt, dir)
    }

    fn start(rt: &Runtime<Guide>) -> DateTime<chrono::Utc> {
        rt.state.screen.timeline().unwrap().starts_at()
    }

    fn click(rt: &mut Runtime<Guide>, id: &str) {
        let (x, y) = rt.find(id).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
    }

    #[test]
    fn drag_from_a_programme_pans_without_tuning_and_a_click_tunes() {
        let (mut rt, _dir) = timeline();
        let before = start(&rt);
        let (x, y) = rt.find("programme-0-1").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(x - 40., y);
        rt.pointer_move(x - 80., y);
        rt.pointer_up(x - 80., y);
        rt.frame(0.);
        assert!(start(&rt) > before);
        assert_eq!(rt.state.tune_revision, 0);
        rt.settle_all();
        click(&mut rt, "programme-0-1");
        assert_eq!(
            rt.state.screen.focus(),
            ScreenFocus::TimelineBoard(TimelineFocus::Programme { family: 0, cell: 1 })
        );
        assert_eq!(rt.state.tune_revision, 1);
        click(&mut rt, "timeline-channel-1");
        assert_eq!(
            rt.state.screen.focus(),
            ScreenFocus::TimelineBoard(TimelineFocus::Channel(1))
        );
        assert_eq!(rt.state.tune_revision, 2);
    }

    #[test]
    fn wheel_axes_pan_and_scroll_independently() {
        let (mut rt, _dir) = timeline();
        let (x, y) = rt.find("programme-0-1").unwrap();
        let before = start(&rt);
        let mut shift = WheelEvent::new(0., -80.).at(x, y);
        shift.mods.shift = true;
        rt.wheel_event(shift);
        rt.frame(0.);
        assert!(start(&rt) > before);
        assert_eq!(rt.state.screen.scroll_offset(), 0.);
        rt.wheel_event(WheelEvent::new(80., 0.).at(x, y));
        rt.frame(0.);
        assert_eq!(start(&rt), before);
        rt.wheel_event(WheelEvent::new(0., -160.).at(x, y));
        rt.frame(0.);
        assert!(rt.state.screen.scroll_offset() > 0.);
        assert_eq!(start(&rt), before);
    }

    #[test]
    fn wheel_notches_accumulate_in_half_hour_steps() {
        let (mut rt, _dir) = timeline();
        let (x, y) = rt.find("programme-0-1").unwrap();
        let before = start(&rt);
        for _ in 0..3 {
            rt.wheel_event(WheelEvent::new(-80., 0.).at(x, y).notch(true));
            rt.frame(0.);
        }
        assert_eq!(start(&rt), before + TimeDelta::minutes(30));
    }

    #[test]
    fn minute_moves_the_playhead_and_now_label_together() {
        let (mut rt, _dir) = timeline();
        let x = |rt: &Runtime<Guide>, key: &str| rt.presented(key).unwrap().0[0];
        let before = x(&rt, "playhead");
        rt.frame(61.);
        rt.settle_all();
        let after = x(&rt, "playhead");
        assert_ne!(before, after);
        assert!((after - x(&rt, "timeline-now")).abs() < 1.);
    }

    #[test]
    fn keyboard_pan_animates_between_commits_and_enter_tunes() {
        let (mut rt, _dir) = timeline();
        let before = start(&rt);
        for _ in 0..7 {
            key(&mut rt, Key::Right);
            if start(&rt) > before {
                break;
            }
        }
        assert!(start(&rt) > before);
        let commits = rt.present_view_commits();
        let x = rt.presented("programme-0-3").unwrap().0[0];
        rt.frame(0.05);
        assert!(rt.presented("programme-0-3").unwrap().0[0] < x);
        assert_eq!(rt.present_view_commits(), commits);
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.tune_revision, 1);
    }

    #[test]
    fn rail_wheel_stops_at_last_group_and_keyboard_reveals_focus() {
        let (mut rt, _dir) = timeline();
        let (x, y) = rt.find("timeline-group-1").unwrap();
        rt.wheel_event(WheelEvent::new(0., -3000.).at(x, y));
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.find("timeline-group-20").is_some());
        assert!(rt.find("timeline-group-0").is_none());
        assert_eq!(rt.state.screen.scroll_offset(), 0.);
        key(&mut rt, Key::Down);
        assert!(rt.find("timeline-group-0").is_some());
        click(&mut rt, "timeline-choose-groups");
        assert!(rt.state.screen.group_chooser().is_some());
    }
}

fn wait_for_search(rt: &mut Runtime<Guide>) {
    use sparrow_tv_guide::search::{SEARCH_DEBOUNCE, SearchStatus};
    rt.frame(SEARCH_DEBOUNCE.as_secs_f64() + 0.01);
    while rt.state.search.flow.state().status() == SearchStatus::Loading {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
}

#[test]
fn search_shortcuts_replace_composed_text_and_escape_restores_the_toolbar() {
    use sparrow_tv_guide::{guide_screen::ToolbarFocus, search::SearchView};
    let (mut rt, _dir) = open();
    key(&mut rt, Key::Text("/".into()));
    rt.ime(rune::Ime::Preedit("Å".into(), None, vec![]));
    rt.frame(0.);
    assert!(rt.state.search.flow.term().is_empty());
    rt.ime(rune::Ime::Commit("Åska".into()));
    rt.frame(0.);
    assert_eq!(rt.state.search.flow.term(), "Åska");
    for (shortcut, term) in [('a', "Ö"), ('k', "Ä"), ('f', "On air")] {
        rt.key(KeyEvent {
            key: Key::Command(shortcut),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        });
        rt.frame(0.);
        rt.paste(term);
        rt.frame(0.);
        assert_eq!(rt.state.search.flow.term(), term);
    }
    wait_for_search(&mut rt);
    assert_eq!(rt.state.search.flow.state().programmes().len(), 1);
    key(&mut rt, Key::Up);
    assert_eq!(
        rt.state.search.flow.focus(),
        sparrow_guide_session::search_flow::SearchFocus::Programme(0)
    );
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.search.flow.state().view(), SearchView::Closed);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Toolbar(ToolbarFocus::Search)
    );
    key(&mut rt, Key::Escape);
    assert!(matches!(rt.state.screen.focus(), ScreenFocus::Board(_)));
}

#[test]
fn search_desk_scroll_and_scrim_leave_the_board_in_place() {
    use sparrow_guide_session::search_flow::SearchFocus;
    use sparrow_tv_guide::search::SearchView;
    let (mut rt, _dir) = open();
    let (x, y) = rt.find("search-open").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    rt.paste("Channel");
    rt.frame(0.);
    wait_for_search(&mut rt);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.search.flow.focus(), SearchFocus::Desk);
    key(&mut rt, Key::Enter);
    wait_for_search(&mut rt);
    assert_eq!(rt.state.search.flow.state().view(), SearchView::Desk);
    let (x, y) = rt.find("search-Channel(1)").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -220.).at(x, y));
    rt.frame(0.);
    assert!(rt.find("search-Channel(1)").is_none());
    assert_eq!(rt.state.screen.scroll_offset(), 0.);
    key(&mut rt, Key::Down);
    assert!(rt.find("search-Channel(2)").is_some());
    rt.pointer_down(5., 5.);
    rt.pointer_up(5., 5.);
    rt.frame(0.);
    assert_eq!(rt.state.search.flow.state().view(), SearchView::Closed);
}

#[test]
fn clearing_search_cancels_the_pending_query_and_reopens_empty() {
    use sparrow_tv_guide::search::{SEARCH_DEBOUNCE, SearchStatus, SearchView};
    let (mut rt, _dir) = open();
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::NONE
        },
    });
    rt.frame(0.);
    rt.paste("Channel");
    rt.frame(0.);
    assert_eq!(rt.state.search.flow.state().status(), SearchStatus::Loading);
    let (x, y) = rt.find("search-Clear").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(SEARCH_DEBOUNCE.as_secs_f64());
    assert_eq!(rt.state.search.flow.state().view(), SearchView::Closed);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.search.flow.state().status(), SearchStatus::Idle);
    assert!(rt.state.search.editor.text.is_empty());
    rt.paste("nothing like this");
    rt.frame(0.);
    wait_for_search(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Nothing matches that search."))
    );
}
