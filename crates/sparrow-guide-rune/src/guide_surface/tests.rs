use super::*;
use crate::guide_view::groups::key as group_key;
use chrono::{TimeDelta, Timelike};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use sparrow_core::{GuideSearchScope, Interest};
use sparrow_guide_session::search_flow::SearchFocus;
use sparrow_language::{Language, text};
use sparrow_tv_guide::{
    PageStatus,
    guide_screen::ScreenFocus,
    home::{HomeFocus, HomeItem, HomeTab},
};
use std::fmt::Write;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

/// Answers every request until the runtime stops. A first refresh can fetch a source twice,
/// once for the save and once for its schedule, so the request count is not fixed. A client that
/// hangs up must not stop it either.
async fn serve(
    listener: TcpListener,
    route: impl Fn(&str) -> (&'static str, Vec<u8>) + Send + 'static,
) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let mut request = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut request)
            .await
            .ok();
        let (content_type, body) = route(request.split(' ').nth(1).unwrap_or_default());
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await.ok();
        stream.write_all(&body).await.ok();
    }
}

pub(super) fn seeded(
    host: Option<Arc<dyn sparrow_guide_session::PlaybackHost>>,
) -> (Guide, tempfile::TempDir) {
    seeded_with(host, &[])
}

/// With `extra` Channels at the end.
fn seeded_with(
    host: Option<Arc<dyn sparrow_guide_session::PlaybackHost>>,
    extra: &[String],
) -> (Guide, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let catalog = Arc::new(Catalog::new(host));
    catalog.start(directory.path().to_owned(), FormFactor::Television);
    let worker = catalog.runtime().unwrap();
    let listener = worker.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut channels = String::from("#EXTM3U\n");
    for i in 1usize..=160 {
        // The last Channel has two Quality Variants.
        let qualities: &[&str] = if i == 160 { &[" SD", " HD"] } else { &[""] };
        for quality in qualities {
            writeln!(
                channels,
                "#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"Local {:02}\",Channel {i}{quality}\n{origin}/{i}.ts",
                i.div_ceil(5)
            )
            .unwrap();
        }
    }
    for (i, name) in extra.iter().enumerate() {
        writeln!(
            channels,
            "#EXTINF:-1 group-title=\"Arena SE\",{name}\n{origin}/extra{i}.ts"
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
        r#"<tv><channel id="c1"><display-name>Channel 1</display-name></channel><programme start="{}" stop="{}" channel="c1"><title>On air</title><desc>Åland today</desc></programme>"#,
        stamp(now - TimeDelta::minutes(10)),
        stamp(now + TimeDelta::minutes(10))
    );
    for i in 0..6 {
        write!(epg, r#"<programme start="{}" stop="{}" channel="c1"><title>Åska över Öresund {i}</title></programme>"#,
            stamp(now + TimeDelta::minutes(10+30*i)),
            stamp(now + TimeDelta::minutes(40+30*i))).unwrap();
    }
    // Forty live descriptions name the harbour, and one title does later.
    for i in 101..=141 {
        let (start, title, description) = match i {
            141 => (10, "Harbour final", ""),
            _ => (-10, "Studio talk", "From the harbour"),
        };
        write!(epg, r#"<channel id="c{i}"><display-name>Channel {i}</display-name></channel><programme start="{}" stop="{}" channel="c{i}"><title>{title}</title><desc>{description}</desc></programme>"#,
            stamp(now + TimeDelta::minutes(start)),
            stamp(now + TimeDelta::minutes(90))).unwrap();
    }
    epg.push_str("</tv>");
    worker.spawn(serve(listener, move |path| match path {
        "/guide.xml" => ("application/xml", epg.clone().into()),
        _ => ("text/plain", channels.clone().into()),
    }));
    let ready = catalog
        .seed_fixture(
            format!("{origin}/catalog.m3u"),
            format!("{origin}/guide.xml"),
        )
        .unwrap();
    assert!(ready.blocking_recv().unwrap());
    catalog.set_active(HOST, true);
    (Guide::new(catalog, Pixels::new(), SIZE), directory)
}

fn open() -> (Runtime<Guide>, tempfile::TempDir) {
    open_with(None)
}

fn open_with(
    host: Option<Arc<dyn sparrow_guide_session::PlaybackHost>>,
) -> (Runtime<Guide>, tempfile::TempDir) {
    let (mut guide, directory) = seeded(host);
    let now = guide
        .now
        .with_second(0)
        .unwrap()
        .with_nanosecond(0)
        .unwrap();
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

/// Rune animates every change a key causes unless the view opts out.
#[test]
fn moving_around_the_guide_lands_at_once() {
    let (mut rt, _dir) = open();
    rt.frame(1.);
    rt.frame(1.);
    let keys = [
        Key::Down,
        Key::Right,
        Key::PageDown,
        Key::Text("/".into()),
        Key::Escape,
        Key::Up,
    ];
    for pressed in keys {
        let name = format!("{pressed:?}");
        key(&mut rt, pressed);
        assert!(!rt.animating(), "{name} animates");
    }
}

#[test]
fn choosing_a_group_flies_the_ink_to_its_pill() {
    let (mut rt, _dir) = open();
    rt.frame(1.);
    rt.frame(1.);
    let left = |rt: &Runtime<Guide>, i| rt.presented(&format!("lane-{i}")).unwrap().0[0];
    let (all, third) = (left(&rt, 0), left(&rt, 3));
    click_target(&mut rt, "lane-3");
    rt.frame(0.1);
    let ink = rt.presented("ink-3").unwrap().0[0];
    assert!(all < ink && ink < third, "{all} < {ink} < {third}");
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
    let first = rt.state.playback.tune_revision;
    assert!(first > 0);
    rt.repeat_key(KeyEvent {
        key: Key::Enter,
        mods: Mods::NONE,
    });
    rt.frame(0.);
    assert_eq!(rt.state.playback.tune_revision, first);
}

mod player {
    use super::*;
    use sparrow_installed_playback::tv::{
        CastDevice, CastLink, CastState, CastVolume, Casting, TvPauseCause, TvPlaybackFailure,
        TvPlaybackPhase as Phase, TvPlaybackSnapshot, TvRecoveryFrame, TvTuneTarget,
    };

    fn snapshot(rt: &Runtime<Guide>, full: bool) -> TvPlaybackSnapshot {
        let channel = rt.state.screen.families()[0].variants()[0]
            .channel()
            .id()
            .clone();
        let mut state = TvPlaybackSnapshot {
            selected: Some(TvTuneTarget::new(channel, 1)),
            phase: Phase::Playing,
            ..Default::default()
        };
        state.controls.fullscreen = full;
        state
    }
    fn publish(rt: &mut Runtime<Guide>, state: &TvPlaybackSnapshot) {
        rt.state.sender.send(Message::Playback(
            rt.state.activation.unwrap(),
            Box::new(state.clone()),
        ));
        rt.frame(0.);
    }
    fn click(rt: &mut Runtime<Guide>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        press(rt, [x, y]);
    }
    fn press(rt: &mut Runtime<Guide>, [x, y]: [f32; 2]) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
    }
    pub(super) fn phone() -> (Runtime<Guide>, tempfile::TempDir) {
        let (mut rt, dir) = open();
        rt.state.form = FormFactor::Handheld;
        rt.set_safe_area([32., 0., 20., 0.]);
        resize(&mut rt, (412., 915.));
        (rt, dir)
    }

    #[test]
    fn only_a_playing_watch_rotation_owns_fullscreen() {
        use sparrow_installed_playback::tv::TvPlaybackCommand as Command;
        let (mut rt, _dir) = phone();
        let portrait = rt.state.layout.profile;
        let side = Profile::select(FormFactor::Handheld, (915., 412.), None);
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        assert!(rt.state.turn_command(side, 412.).is_none());
        rt.state.show_watch();
        assert!(matches!(
            rt.state.turn_command(side, 412.),
            Some(Command::Fullscreen)
        ));
        assert!(rt.state.turn_command(side, 135.).is_none());
        state.phase = Phase::Paused(TvPauseCause::User);
        publish(&mut rt, &state);
        assert!(rt.state.turn_command(side, 412.).is_none());
        state.phase = Phase::Playing;
        state.controls.fullscreen = true;
        publish(&mut rt, &state);
        assert!(rt.state.turn_command(side, 412.).is_none());
        resize(&mut rt, (915., 412.));
        assert!(rt.state.turn_command(portrait, 915.).is_none());
        rt.state.pocket.turned = true;
        assert!(matches!(
            rt.state.turn_command(portrait, 915.),
            Some(Command::ExitFullscreen)
        ));
        resize(&mut rt, (1280., 800.));
        assert!(rt.find("watch").is_none());
        assert_eq!(rt.state.playback.state.selected, state.selected);
    }

    #[test]
    fn phone_watch_and_back_move_the_picture_and_keep_the_channel() {
        let (mut rt, _dir) = phone();
        let entered = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = std::rc::Rc::clone(&entered);
        rt.state.on_picture_in_picture(move || flag.set(true));
        let state = snapshot(&rt, false);
        click(&mut rt, "card-1");
        publish(&mut rt, &state);
        rt.settle_all();
        assert!(rt.find("watch").is_some());
        assert!(rt.find("board").is_none());
        let layout = rt.state.layout;
        assert_eq!(layout.insets.top, 32.);
        assert_eq!(layout.m.dock, layout.pocket().unwrap().watch.unwrap().stage);
        click(&mut rt, "player-Picture in picture");
        assert!(entered.get());
        key(&mut rt, Key::Escape);
        rt.settle_all();
        assert!(rt.find("board").is_some());
        assert_ne!(rt.state.layout.m.dock, layout.m.dock);
        click(&mut rt, "player-dock");
        rt.settle_all();
        assert!(rt.find("watch").is_some());
        key(&mut rt, Key::Escape);
        rt.settle_all();
        click(&mut rt, "player-info");
        rt.settle_all();
        assert!(rt.find("watch").is_some());
        click(&mut rt, "watch-guide");
        rt.settle_all();
        assert!(rt.find("board").is_some());
        assert_eq!(rt.state.playback.state.selected, state.selected);
    }

    #[derive(Default)]
    struct Room {
        state: tokio::sync::watch::Sender<CastState>,
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl Room {
        fn ask(&self, what: impl Into<String>) {
            self.asked.lock().unwrap().push(what.into());
        }

        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }
    }

    impl Casting for Room {
        fn state(&self) -> tokio::sync::watch::Receiver<CastState> {
            self.state.subscribe()
        }
        fn search(&self, active: bool) {
            self.ask(format!("search {active}"));
        }
        fn connect(&self, device: &str) {
            self.ask(format!("connect {device}"));
        }
        fn disconnect(&self) {
            self.ask("disconnect");
        }
        fn set_volume(&self, level: f64) {
            self.ask(format!("volume {level:.2}"));
        }
    }

    struct Host(Arc<Room>);

    impl sparrow_guide_session::PlaybackHost for Host {
        fn start(
            &self,
            _: &sparrow_installed_catalog::InstalledCatalog,
        ) -> Option<sparrow_installed_playback::tv::TvPlaybackRunner> {
            None
        }
        fn casting(&self) -> Option<Arc<dyn Casting>> {
            Some(Arc::<Room>::clone(&self.0))
        }
    }

    #[test]
    fn a_phone_picks_a_tv_and_shows_that_it_plays_there() {
        let room = Arc::new(Room::default());
        let (mut rt, _dir) = open_with(Some(Arc::new(Host(Arc::clone(&room)))));
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (412., 915.));
        rt.state.observe_cast(0.);
        let state = snapshot(&rt, false);
        rt.state.show_watch();
        publish(&mut rt, &state);
        let publish_cast = |rt: &mut Runtime<Guide>, state: CastState| {
            room.state.send_replace(state.clone());
            for _ in 0..5000 {
                if rt.state.playback.cast.state == state {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
                rt.frame(0.);
            }
            assert!(rt.state.playback.cast.state == state, "no cast update");
            rt.frame(0.);
        };

        click(&mut rt, "watch-cast");
        rt.frame(0.);
        assert_eq!(room.asked(), ["search true"]);
        // A TV that turns up under a finger wasn't what it pressed.
        let (x, y) = rt.find("cast-none").unwrap();
        rt.pointer_down(x, y);
        let device = |name: &str| CastDevice {
            id: name.into(),
            name: name.into(),
        };
        let mut cast = CastState {
            searching: true,
            devices: vec![device("Living room")],
            ..CastState::default()
        };
        publish_cast(&mut rt, cast.clone());
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert!(room.asked().is_empty());
        let (x, y) = rt.find("cast-to-Living room").unwrap();
        rt.pointer_down(x, y);
        cast.devices.insert(0, device("Bedroom"));
        publish_cast(&mut rt, cast.clone());
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert_eq!(room.asked(), ["connect Living room", "search false"]);

        cast.link = CastLink::Connecting(device("Living room"));
        publish_cast(&mut rt, cast.clone());
        assert!(rt.find("cast-card").is_none(), "the phone still plays");
        cast.link = CastLink::Connected(device("Living room"));
        cast.volume = Some(CastVolume {
            level: 0.4,
            fixed: false,
        });
        publish_cast(&mut rt, cast);
        assert!(rt.find("cast-card").is_some());
        assert!(rt.state.set_volume_step(0.05));
        assert_eq!(room.asked(), ["volume 0.45"]);

        click(&mut rt, "watch-cast");
        click(&mut rt, "cast-stop");
        assert!(room.asked().contains(&"disconnect".to_owned()));
    }

    #[test]
    fn a_search_that_finds_nothing_says_so_and_can_be_repeated_or_closed() {
        let room = Arc::new(Room::default());
        let (mut rt, _dir) = open_with(Some(Arc::new(Host(Arc::clone(&room)))));
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (412., 915.));
        rt.state.observe_cast(0.);
        let state = snapshot(&rt, false);
        rt.state.show_watch();
        publish(&mut rt, &state);

        click(&mut rt, "watch-cast");
        rt.frame(3.);
        assert!(rt.find("cast-none").is_some());
        assert!(rt.find("cast-search-again").is_none(), "it is too soon");
        rt.frame(4.);
        rt.frame(0.);
        click(&mut rt, "cast-search-again");
        rt.frame(0.);
        rt.frame(0.);
        assert_eq!(room.asked(), ["search true", "search false", "search true"]);
        assert!(rt.find("cast-search-again").is_none(), "it looks again");

        click(&mut rt, "cast-close");
        rt.frame(0.);
        assert!(rt.find("cast-sheet").is_none());
        assert_eq!(room.asked(), ["search false"]);
    }

    #[test]
    fn a_television_does_not_offer_to_cast() {
        let room = Arc::new(Room::default());
        let (mut rt, _dir) = open_with(Some(Arc::new(Host(room))));
        rt.state.form = FormFactor::Television;
        rt.state.observe_cast(0.);
        assert!(!rt.state.playback.cast.available());
    }

    #[test]
    fn the_guide_button_of_a_phone_leaves_home_too() {
        let (mut rt, _dir) = television_with(&[match_on_now()]);
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (412., 915.));
        let state = snapshot(&rt, false);
        rt.state.show_watch();
        publish(&mut rt, &state);
        rt.settle_all();
        assert!(rt.state.home_open());
        click(&mut rt, "watch-guide");
        rt.settle_all();
        assert!(!rt.state.home_open());
        assert!(rt.find("board").is_some());
    }

    #[test]
    fn phone_search_and_keyboard_follow_the_safe_area_without_a_resize() {
        let (mut rt, _dir) = phone();
        let state = snapshot(&rt, false);
        rt.state.show_watch();
        publish(&mut rt, &state);
        rt.settle_all();
        click(&mut rt, "watch-search");
        rt.set_keyboard_inset(340.);
        rt.frame(0.);
        rt.settle_all();
        let l = rt.state.layout;
        assert!((l.px(l.m.safe[3]) - (915. - 340. - 32.)).abs() < 0.1);
        assert!(rt.find("watch").is_none());
        assert!(rt.state.search.flow.is_open());
        rt.paste("Channel");
        rt.frame(0.);
        wait_for_search(&mut rt);
        rt.settle_all();
        let elements = rt.elements();
        let list = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("search-results"))
            .unwrap();
        let [_, y, _, h] = list.rect;
        assert!(y > 32. && h > 100. && y + h <= 915. - 340. + 0.1);
        rt.set_keyboard_inset(0.);
        rt.frame(0.);
        rt.settle_all();
        assert_eq!(rt.state.layout.insets.ime, 0.);
    }

    #[test]
    fn handheld_drag_has_slop_then_coasts_without_tuning() {
        use rune::TouchPhase::{Ended, Moved, Started};
        let (mut rt, _dir) = phone();
        let (x, y) = rt.find("card-3").unwrap();
        rt.touch(1, Started, x, y, 0.);
        rt.touch(1, Moved, x, y - 3., 0.01);
        rt.frame(0.01);
        assert_eq!(rt.state.screen.scroll_offset(), 0.);
        for i in 1..=5 {
            rt.touch(1, Moved, x, y - 20. * i as f32, 0.01 + i as f64 * 0.016);
            rt.frame(0.016);
        }
        rt.touch(1, Ended, x, y - 100., 0.10);
        let offset = rt.state.screen.scroll_offset();
        assert!(offset > 0.);
        rt.frame(0.04);
        rt.frame(0.016);
        assert!(rt.state.screen.scroll_offset() > offset);
        assert_eq!(rt.state.playback.tune_revision, 0);
    }

    #[test]
    fn phone_fullscreen_taps_toggle_controls_and_notify_the_window() {
        let (mut rt, _dir) = phone();
        let immersive = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = std::rc::Rc::clone(&immersive);
        rt.state.on_immersive(move |full| flag.set(full));
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        assert!(immersive.get());
        let visible = rt.state.playback.visible;
        click(&mut rt, "player-fullscreen");
        assert_ne!(rt.state.playback.visible, visible);
        rt.frame(0.7);
        click(&mut rt, "player-fullscreen");
        assert_eq!(rt.state.playback.visible, visible);
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        assert!(!immersive.get());
    }

    #[test]
    fn guide_playback_keeps_the_picture_and_five_full_rows_below_the_tabs() {
        let (mut rt, _dir) = television_at(&[], (1920., 1080.));
        let state = snapshot(&rt, false);
        publish(&mut rt, &state);
        let [_, top, _, tabs] = bounds(&mut rt, "guide-tabs");
        let [x, y, w, h] = bounds(&mut rt, "picture");
        let [left, caption, _, height] = bounds(&mut rt, "player-caption");
        let [_, last, _, row] = bounds(&mut rt, "card-14");
        assert_eq!([w, h], [640., 360.]);
        assert!(top + tabs <= y - 5.);
        assert!(x + w <= left && caption + height <= y + h);
        assert!(last + row <= 1080.);
    }

    #[test]
    fn desktop_double_click_leaves_fullscreen_only_on_the_picture() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        let (x, y) = rt.find("player-dock").unwrap();
        let press = |rt: &mut Runtime<Guide>, (x, y): (f32, f32)| {
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        };
        // The dock's first click opens fullscreen; the second must not close it.
        press(&mut rt, (x, y));
        state.controls.fullscreen = true;
        publish(&mut rt, &state);
        // Leaving fullscreen clears the rotation owner, also without a player to command.
        rt.state.pocket.turned = true;
        press(&mut rt, (x, y));
        assert!(rt.state.pocket.turned);
        rt.frame(1.);
        for (target, leaves) in [("player-island", false), ("player-fullscreen", true)] {
            let at = rt.find(target).unwrap();
            press(&mut rt, at);
            press(&mut rt, at);
            assert_eq!(!rt.state.pocket.turned, leaves, "{target}");
            rt.frame(1.);
        }
    }

    #[test]
    fn television_channel_keys_respect_panels_and_hold_repeats() {
        let (mut rt, _dir) = television();
        let state = snapshot(&rt, false);
        publish(&mut rt, &state);
        for k in [Key::Up, Key::Up, Key::Left, Key::Left] {
            key(&mut rt, k);
        }
        rt.frame(0.);
        assert_eq!(rt.state.catalog.guide_diagnostics().0.focus, "Dock");
        for k in [Key::Right, Key::Right, Key::Right, Key::Enter] {
            key(&mut rt, k);
        }
        rt.frame(0.);
        assert!(rt.state.catalog.guide_diagnostics().1.sources_open);
        let channel = Key::Media(rune::MediaKey::Next);
        key(&mut rt, channel.clone());
        assert_eq!(rt.state.playback.turn, None);
        key(&mut rt, Key::Escape);
        key(&mut rt, channel.clone());
        assert_eq!(
            rt.state.playback.turn,
            Some(sparrow_core::ChannelDirection::Next)
        );
        rt.repeat_key(KeyEvent::from(channel));
        rt.frame(0.);
        assert_eq!(rt.state.playback.turn, None);
    }

    #[test]
    fn television_lands_the_picture_and_hides_focused_controls_but_not_an_open_menu() {
        let (mut rt, _dir) = television();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        rt.state.picture_sample(still());
        state.controls.fullscreen = true;
        publish(&mut rt, &state);
        assert!(rt.state.playback.flight.is_some());
        rt.frame(0.5);
        assert!(rt.state.playback.flight.is_some());
        rt.state.picture_placed(true);
        rt.frame(0.);
        assert!(rt.state.playback.flight.is_none());
        key(&mut rt, Key::Enter);
        assert!(rt.state.playback.control.is_some());
        rt.frame(4.1);
        assert!(!rt.state.playback.visible);
        assert!(rt.state.playback.control.is_none());
        for k in [Key::Enter, Key::Right, Key::Enter] {
            key(&mut rt, k);
        }
        rt.frame(5.);
        assert!(rt.state.playback.menu.is_some());
        key(&mut rt, Key::Escape);
        assert!(rt.state.playback.menu.is_none());
        assert!(rt.state.fullscreen());
    }

    #[test]
    fn media_controls_show_what_play_and_pause_would_do() {
        use rune::MediaPlaybackState as State;
        let (mut rt, _dir) = phone();
        assert_eq!(rt.state.media_state(true), State::Stopped);
        let mut state = snapshot(&rt, false);
        let failure = TvPlaybackFailure::StreamInterrupted;
        let failed = |can_restart| Phase::Failed {
            failure,
            can_restart,
        };
        // Resuming is Starting. The bar still says that it is paused then.
        for (phase, shown) in [
            (Phase::Starting, State::Buffering),
            (failed(true), State::Paused),
            (failed(false), State::Stopped),
            (Phase::Playing, State::Playing),
        ] {
            state.phase = phase;
            publish(&mut rt, &state);
            assert_eq!(rt.state.media_state(true), shown, "{phase:?}");
        }

        // Android hides the window before the Catalog hears about it.
        assert_eq!(rt.state.media_state(false), State::Stopped);
        rt.state.form = FormFactor::Desktop;
        assert_eq!(rt.state.media_state(false), State::Playing);

        rt.state.playback.cast.state.link = CastLink::Connecting(CastDevice {
            id: "tv".into(),
            name: "Living room".into(),
        });
        assert_eq!(rt.state.media_state(true), State::Stopped);
    }

    #[test]
    fn media_controls_name_the_channel_and_what_is_on() {
        let names = |rt: &Runtime<Guide>| {
            let playing = rt.state.now_playing()?;
            Some((playing.title?, playing.artist))
        };
        let (mut rt, _dir) = television();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        wait_until(&mut rt, |s| s.playback.shown_subject().is_some());
        let on_air = ("On air".into(), Some("Channel 1".into()));
        assert_eq!(names(&rt), Some(on_air));

        let quiet = rt.state.screen.families()[1].variants()[0].channel().id();
        state.selected = Some(TvTuneTarget::new(quiet.clone(), 2));
        rt.state.playback_update(state, 0.);
        assert_eq!(
            names(&rt),
            None,
            "the old name stays until the new one loads"
        );
        wait_until(&mut rt, |s| s.playback.shown_subject().is_some());
        assert_eq!(names(&rt), Some(("Channel 2".into(), None)));

        let (mut rt, _dir, [first, _]) = matches();
        let mut state = snapshot(&rt, false);
        state.selected = Some(first);
        publish(&mut rt, &state);
        let (title, channel) = names(&rt).unwrap();
        assert_eq!(title, "Harbour Town – Barcelona");
        assert!(channel.is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_key_works_while_searching() {
        use sparrow_desktop_host::{DesktopPlayback, DesktopScreenWake};
        let host = DesktopPlayback::new(Arc::new(DesktopScreenWake::default()));
        let (mut rt, _dir) = open_with(Some(Arc::new(host)));
        key(&mut rt, Key::Text("/".into()));
        assert!(rt.state.search.flow.is_open());
        let revision = rt.state.playback.tune_revision;
        key(&mut rt, Key::Media(rune::MediaKey::Stop));
        assert_ne!(rt.state.playback.tune_revision, revision);
    }

    /// Two matches are on, and the first one plays.
    fn matches() -> (Runtime<Guide>, tempfile::TempDir, [TvTuneTarget; 2]) {
        let other = match_on_now().replace("Harbour Town ‧ Barcelona", "Coast ‧ Sevilla");
        let (rt, dir) = television_with(&[match_on_now(), other]);
        let events = rt.state.home.state.events();
        let targets = [0, 1].map(|index| {
            let channel = &events[index].ways[0].channel;
            TvTuneTarget::new(channel.id().clone(), channel.number())
        });
        (rt, dir, targets)
    }

    #[test]
    fn a_match_has_its_channels_and_teams_in_the_bar_of_the_player() {
        use super::super::playback_ui::Control;
        let (mut rt, _dir, [first, _]) = matches();
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        publish(&mut rt, &state);
        assert_eq!(rt.state.playback.control, Some(Control::Choice(0)));
        assert!(rt.state.playback.visible && rt.find("home-choice-0").is_some());

        key(&mut rt, Key::Right);
        key(&mut rt, Key::Enter);
        wait_until(&mut rt, |s| !s.home.state.taste().teams.is_empty());
        assert_eq!(rt.state.playback.control, Some(Control::Choice(1)));

        // The Channel that plays already has nothing more to do.
        key(&mut rt, Key::Left);
        key(&mut rt, Key::Enter);
        assert!(!rt.state.playback.visible);

        let failed = Phase::Failed {
            failure: TvPlaybackFailure::PlayerUnavailable,
            can_restart: true,
        };
        state.phase = failed;
        publish(&mut rt, &state);
        assert!(rt.state.playback.visible);
        assert_eq!(rt.state.playback.control, Some(Control::Restart));
        key(&mut rt, Key::Left);
        assert_eq!(rt.state.playback.control, Some(Control::Choice(1)));

        // It can be tried again as soon as it fills the screen.
        for full in [false, true] {
            state.controls.fullscreen = full;
            publish(&mut rt, &state);
        }
        assert_eq!(rt.state.playback.control, Some(Control::Restart));
    }

    /// The Channel that OK asks for. The guide doesn't get to see the message itself.
    fn tuned_with_ok(rt: &mut Runtime<Guide>) -> Tune {
        let inbox = std::mem::replace(&mut rt.state.inbox, mpsc::channel().1);
        key(rt, Key::Enter);
        let messages = std::iter::from_fn(|| inbox.recv_timeout(Duration::from_secs(3)).ok());
        let mut tunes = messages.filter_map(|message| match message {
            Message::Tune(tune) => Some(tune),
            _ => None,
        });
        let tune = tunes.next().expect("OK asks for a Channel");
        rt.state.inbox = inbox;
        tune
    }

    fn bounds(rt: &mut Runtime<Guide>, key: &str) -> [f32; 4] {
        rt.settle_all();
        rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0
    }

    fn still() -> Arc<TvRecoveryFrame> {
        Arc::new(TvRecoveryFrame {
            width: 4,
            height: 3,
            bgra: vec![180; 48],
        })
    }

    const FIRST: HomeFocus = HomeFocus::Card(HomeItem::Event(0));

    #[test]
    fn a_match_plays_in_the_large_card_and_a_second_press_fills_the_screen() {
        let (mut rt, _dir, [first, second]) = matches();
        resize(&mut rt, (1920., 1080.));
        let preview = bounds(&mut rt, "home-Live-0");
        let tune = tuned_with_ok(&mut rt);
        assert!(tune.target.channel == first.channel && !tune.fullscreen);

        let mut state = snapshot(&rt, false);
        state.selected = Some(first);
        state.phase = Phase::Starting;
        publish(&mut rt, &state);
        // The card says it until there is a picture.
        assert!(says(&rt, "Tuning") && rt.find("picture").is_none());
        // Also on the way to another Channel from one that was reconnecting.
        state.recovery_frame = Some(still());
        publish(&mut rt, &state);
        assert!(rt.find("picture").is_some());
        state.pending_zap = Some(second);
        publish(&mut rt, &state);
        assert!(says(&rt, "Tuning") && rt.find("picture").is_none());
        state.pending_zap = None;
        state.recovery_frame = None;
        state.phase = Phase::Playing;
        publish(&mut rt, &state);
        // Let the featured card expand around the picture.
        rt.frame(1.);
        let card = bounds(&mut rt, "home-Live-0");
        assert!(card[3] > preview[3]);
        let [x, y, w, h] = bounds(&mut rt, "picture");
        assert_eq!([w, h], [938., 528.]);
        assert_eq!([x + w, y, h], [card[0] + card[2], card[1], card[3]]);
        assert!((w / h - 16. / 9.).abs() < 0.01, "{w} x {h}");
        assert!(says(&rt, "OK for fullscreen"));

        let tunes = rt.state.playback.tune_revision;
        for pointer in [false, true] {
            // Going to fullscreen clears this, also without a player to command.
            rt.state.pocket.turned = true;
            if pointer {
                press(&mut rt, [x + w / 2., y + h / 2.]);
            } else {
                key(&mut rt, Key::Enter);
            }
            assert!(!rt.state.pocket.turned);
        }
        assert_eq!(rt.state.playback.tune_revision, tunes);

        for full in [true, false] {
            state.controls.fullscreen = full;
            publish(&mut rt, &state);
            assert!(rt.find("home-choice-0").is_some());
        }
        assert_eq!(rt.state.home.state.focus(), FIRST);
        assert_eq!(bounds(&mut rt, "picture"), [x, y, w, h]);
        assert!(!says(&rt, "OK for fullscreen"));
    }

    #[test]
    fn the_channels_beside_the_picture_take_presses_and_back_leaves_them_for_it() {
        let (mut rt, _dir, [first, _]) = matches();
        let mut state = snapshot(&rt, false);
        state.selected = Some(first);
        publish(&mut rt, &state);
        key(&mut rt, Key::Left);
        assert_eq!(rt.state.home.state.focus(), HomeFocus::Choice(0));
        key(&mut rt, Key::Escape);
        assert_eq!(rt.state.home.state.focus(), FIRST);

        // They don't open as a sheet in a window without room for them.
        rt.state.form = FormFactor::Desktop;
        key(&mut rt, Key::Left);
        resize(&mut rt, (500., 900.));
        assert_eq!(rt.state.home.state.focus(), FIRST);
        resize(&mut rt, SIZE);

        // The second one is a team.
        let [x, y, w, h] = bounds(&mut rt, "home-choice-1");
        assert!(x + w <= bounds(&mut rt, "picture")[0]);
        press(&mut rt, [x + w / 2., y + h / 2.]);
        wait_until(&mut rt, |s| !s.home.state.taste().teams.is_empty());
        assert_eq!(rt.state.playback.shown(), state.selected.as_ref());
    }

    #[test]
    fn what_plays_stays_in_place_while_the_lists_below_it_scroll() {
        // Mix live and upcoming events so the ranked lists exceed the viewport.
        let names = (0..24).map(|i| {
            let since = TimeDelta::minutes(if i < 15 { 20 } else { -60 });
            match_since(since).replace("Harbour Town", &format!("Harbour {i}"))
        });
        let (mut rt, _dir) = television_with(&names.collect::<Vec<_>>());
        let mut state = snapshot(&rt, false);
        let channel = &rt.state.home.state.events()[0].ways[0].channel;
        state.selected = Some(TvTuneTarget::new(channel.id().clone(), channel.number()));
        publish(&mut rt, &state);
        let picture = bounds(&mut rt, "picture");
        for _ in 0..6 {
            key(&mut rt, Key::Down);
        }
        let HomeFocus::Card(item) = rt.state.home.state.focus() else {
            panic!("the focus is in the lists");
        };
        let line = guide_view::home::card_key(&rt.state.home.state, item);
        let [_, y, _, h] = bounds(&mut rt, &line);
        assert!(picture[1] + picture[3] < y && y + h <= SIZE.1, "{y} {h}");
        assert_eq!(bounds(&mut rt, "picture"), picture);
        assert!(rt.scroll_offset_f64("home-page").unwrap().1 > 0.);
        // Nor do the lists move for a press on the picture or its Channel, or after
        // fullscreen.
        for part in ["picture", "home-choice-0"] {
            let [x, y, w, h] = bounds(&mut rt, part);
            press(&mut rt, [x + w / 2., y + h / 2.]);
            for full in [true, false] {
                state.controls.fullscreen = full;
                publish(&mut rt, &state);
                // Back is a key.
                rt.state.layout.focus_visible = true;
            }
            assert_eq!(rt.state.home.state.focus(), FIRST);
            assert!(rt.scroll_offset_f64("home-page").unwrap().1 > 0.);
        }
        // Back from the lists goes to the top.
        key(&mut rt, Key::Down);
        key(&mut rt, Key::Escape);
        assert_eq!(rt.state.home.state.focus(), FIRST);
        rt.settle_all();
        assert_eq!(rt.scroll_offset_f64("home-page").unwrap().1, 0.);
    }

    #[test]
    fn what_plays_is_in_view_when_the_window_loses_the_room_for_it() {
        let names = (0..24).map(|i| match_on_now().replace("Harbour Town", &format!("H {i}")));
        let (mut rt, _dir) = television_with(&names.collect::<Vec<_>>());
        rt.state.form = FormFactor::Desktop;
        let mut state = snapshot(&rt, false);
        let channel = &rt.state.home.state.events()[19].ways[0].channel;
        state.selected = Some(TvTuneTarget::new(channel.id().clone(), channel.number()));
        publish(&mut rt, &state);
        let playing = rt.state.home.state.playing_event().unwrap();
        let playing = HomeItem::Event(playing);
        let card = guide_view::home::card_key(&rt.state.home.state, playing);
        // From the picture, and from the Channels beside it.
        for part in [HomeFocus::Card(playing), HomeFocus::Choice(0)] {
            resize(&mut rt, SIZE);
            rt.state.home.state.set_focus(part);
            resize(&mut rt, (900., 506.25));
            assert!(rt.state.home_over_picture());
            assert_eq!(rt.state.home.state.focus(), HomeFocus::Card(playing));
            let [x, _, w, _] = bounds(&mut rt, &card);
            assert!(x >= 0. && x + w <= 900., "{part:?} {x} {w}");
        }
    }

    #[test]
    fn home_lies_over_the_picture_in_a_window_without_room_beside_it() {
        let (mut rt, _dir, [first, _]) = matches();
        rt.state.form = FormFactor::Desktop;
        resize(&mut rt, (900., 506.25));
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        publish(&mut rt, &state);
        rt.state.picture_sample(still());
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        assert!(rt.state.home_over_picture());
        assert!(rt.state.playback.flight.is_none());
        // The words below a card belong to it.
        rt.settle_all();
        let [x, y, w, h] = rt.presented("home-Live-1").unwrap().0;
        press(&mut rt, [x + w / 2., y + h - 4.]);
        let second = HomeFocus::Card(rt.state.home.state.cells()[1].item);
        assert_eq!(rt.state.home.state.focus(), second);
    }

    const LONG: &str = "A Channel with a name that needs a lot of room";

    /// A new catalog has one more Channel for the first match, and names both of them.
    fn more_channels(rt: &mut Runtime<Guide>, name: &str) {
        let home = &rt.state.home.state;
        let mut events = home.events().to_vec();
        let mut more = events.last().unwrap().ways.clone();
        more.extend(events[0].ways.clone());
        for way in &mut more {
            way.label = name.into();
            // One that a service made for the match has nothing on long before it.
            way.dedicated = false;
        }
        more.dedup_by(|a, b| a.channel.id() == b.channel.id());
        events[0].ways = more;
        new_catalog(rt, events);
    }

    fn new_catalog(rt: &mut Runtime<Guide>, events: Vec<sparrow_core::SportsEvent>) {
        let read = home_ui::HomeRead {
            generation: rt.state.home.state.generation().unwrap(),
            events: Some(events),
            channels: Vec::new(),
        };
        rt.state.sender.send(Message::Home(read));
        rt.frame(0.);
    }

    #[test]
    fn a_choice_in_the_bar_keeps_the_focus_in_a_new_catalog() {
        use super::super::playback_ui::Control;
        let (mut rt, _dir, [first, _]) = matches();
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        publish(&mut rt, &state);
        key(&mut rt, Key::Right);
        assert_eq!(rt.state.playback.control, Some(Control::Choice(1)));

        more_channels(&mut rt, LONG);
        assert_eq!(rt.state.playback.control, Some(Control::Choice(2)));
    }

    /// The choice that has the focus must be inside the row that it scrolls in.
    fn assert_in_view(rt: &mut Runtime<Guide>, strip: &str, index: usize) {
        for _ in 0..3 {
            rt.frame(0.1);
        }
        rt.settle_all();
        let [left, _, room, _] = rt.presented(strip).unwrap().0;
        let [x, _, w, _] = rt.presented(&format!("home-choice-{index}")).unwrap().0;
        assert!(
            left <= x + 0.5 && x + w <= left + room + 0.5,
            "{index} from {x} to {} in {left} to {}",
            x + w,
            left + room
        );
    }

    #[test]
    fn the_choice_with_the_focus_stays_in_view_when_there_is_less_room() {
        use super::super::playback_ui::Control;
        let (mut rt, _dir, [first, _]) = matches();
        rt.state.form = FormFactor::Desktop;
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        publish(&mut rt, &state);
        more_channels(&mut rt, "Short");
        for _ in 0..2 {
            key(&mut rt, Key::Right);
        }
        let last = Some(Control::Choice(2));
        assert_eq!(rt.state.playback.control, last);
        resize(&mut rt, (500., 800.));
        assert_in_view(&mut rt, "player-choices", 2);
        more_channels(&mut rt, LONG);
        assert_in_view(&mut rt, "player-choices", 2);
        for (k, index) in [
            (Key::Left, 1),
            (Key::Left, 0),
            (Key::Right, 1),
            (Key::Right, 2),
        ] {
            key(&mut rt, k);
            assert_in_view(&mut rt, "player-choices", index);
        }
        // Two Channels change places, so everything is as wide as it was.
        key(&mut rt, Key::Left);
        key(&mut rt, Key::Left);
        assert_in_view(&mut rt, "player-choices", 0);
        let mut events = rt.state.home.state.events().to_vec();
        events[0].ways.reverse();
        new_catalog(&mut rt, events);
        assert_eq!(rt.state.playback.control, Some(Control::Choice(1)));
        assert_in_view(&mut rt, "player-choices", 1);
        key(&mut rt, Key::Right);
        // The button to pause takes some of the room.
        for phase in [Phase::Starting, Phase::Playing] {
            state.phase = phase;
            publish(&mut rt, &state);
            assert_eq!(rt.state.playback.control, last);
            assert_in_view(&mut rt, "player-choices", 2);
        }
    }

    #[test]
    fn the_backdrop_and_back_button_dismiss_the_match_sheet() {
        let (mut rt, _dir) = television_with(&[match_since(TimeDelta::minutes(-4))]);
        key(&mut rt, Key::Enter);
        let [x, y, w, _] = bounds(&mut rt, "home-choices");
        press(&mut rt, [x + w / 2., y - 40.]);
        assert!(rt.state.home.state.opened().is_some());
        press(&mut rt, [x + w / 2., 10.]);
        assert!(rt.state.home.state.opened().is_none());

        key(&mut rt, Key::Enter);
        click(&mut rt, "home-close-choices");
        assert!(rt.state.home.state.opened().is_none());
    }

    #[test]
    fn the_watch_label_leaves_room_for_the_channel_number() {
        let (mut rt, _dir) = television_with(&[match_since(TimeDelta::minutes(-4))]);
        let widths = ["V Sport Premium 1", "V Sport Premium 12"].map(|name| {
            more_channels(&mut rt, name);
            key(&mut rt, Key::Enter);
            let width = bounds(&mut rt, "home-choice-0")[2];
            key(&mut rt, Key::Escape);
            width
        });
        assert!(
            widths[1] > widths[0],
            "both numbers truncated at {widths:?}"
        );
    }

    #[test]
    fn hiding_everything_still_explains_the_empty_list_below_playback() {
        use sparrow_tv_guide::home::Topic;
        let (mut rt, _dir) = at_interests();
        let state = snapshot(&rt, false);
        publish(&mut rt, &state);
        rt.update(|s, tx| s.open_interests(tx));
        let mut taste = rt.state.home.state.taste().clone();
        for sport in [sparrow_core::Sport::Football, sparrow_core::Sport::Golf] {
            taste.interests.insert(Topic::Sport(sport), Interest::Hide);
        }
        rt.state.home.state.prefer(taste);
        key(&mut rt, Key::Escape);
        assert!(rt.state.home.state.staged().is_some());
        assert!(rt.find("home-open-interests").is_none());
        assert!(rt.elements().iter().any(|e| e.text.as_deref()
            == Some("Today’s events are hidden. Open Interests to show them.")));
    }

    #[test]
    fn short_feature_crests_fit_between_the_status_and_follow_badges() {
        let teams = ["Barcelona", "Sevilla", "Real Madrid"];
        let listings = teams.map(|name| match_on_now().replace("Barcelona", name));
        let (mut rt, _dir) = television_with(&listings);
        rt.state.form = FormFactor::Desktop;
        let evening = rt.state.now.with_hour(21).unwrap();
        rt.set_wall_time(evening.into());
        rt.state.now = evening;
        let mut events = rt.state.home.state.events().to_vec();
        for event in &mut events {
            event.starts_at = evening.to_utc() + TimeDelta::hours(16);
            event.ends_at = event.starts_at + TimeDelta::hours(2);
            event.ways[0].uhd = true;
        }
        new_catalog(&mut rt, events);
        let mut taste = rt.state.home.state.taste().clone();
        taste.teams.extend(teams.map(String::from));
        rt.state.home.state.set_taste(taste);
        resize(&mut rt, (930., 650.));
        let [x, y, w, h] = bounds(&mut rt, "home-Later-1");
        let elements = rt.elements();
        let part = |key| {
            elements
                .iter()
                .find(|e| {
                    let [left, top, ..] = e.rect;
                    e.key.as_deref() == Some(key)
                        && (x..x + w).contains(&left)
                        && (y..y + h).contains(&top)
                })
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        assert!(says(&rt, "4K"));
        let home = &rt.state.home.state;
        assert!(home.events().iter().all(|event| home.follows(event)));
        let [status, a, b, marks] = ["status", "crest-0", "crest-1", "marks"].map(part);
        assert!(
            status[0] + status[2] <= a[0] && a[0] + a[2] <= b[0] && b[0] + b[2] <= marks[0],
            "{status:?} {a:?} {b:?} {marks:?}"
        );
    }

    #[test]
    fn home_keeps_the_listing_label_when_there_is_no_league() {
        let listings = ["OKTAGON 100: Berg vs Dahl", "OKTAGON 101: Lund vs Ek"].map(|name| {
            match_since(TimeDelta::minutes(-30)).replace("Harbour Town ‧ Barcelona", name)
        });
        let (mut rt, _dir) = television_with(&listings);
        assert!(says(&rt, "OKTAGON 100"));
        assert!(says(&rt, "OKTAGON 101"));

        key(&mut rt, Key::Enter);
        let index = rt.state.home.state.opened().unwrap();
        let label = rt.state.home.state.events()[index].occasion().unwrap();
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.path.contains("home-front") && el.text.as_deref() == Some(label))
        );
    }

    #[test]
    fn match_details_keep_the_kickoff_and_switch_to_live() {
        let (mut rt, _dir) = television_with(&[match_since(TimeDelta::minutes(-4))]);
        let mut events = rt.state.home.state.events().to_vec();
        let event = &mut events[0];
        event.competition = Some("Premier League");
        let starts = rt.state.now.to_utc() + TimeDelta::minutes(833);
        event.starts_at = starts;
        event.ends_at = starts + TimeDelta::hours(2);
        new_catalog(&mut rt, events);
        key(&mut rt, Key::Enter);
        assert!(rt.state.home.state.opened().is_some());
        assert!(says(&rt, "Premier League"));
        let time = starts.with_timezone(&Local).format("%H:%M").to_string();
        assert!(
            rt.elements()
                .iter()
                .filter_map(|el| el.text.as_ref())
                .any(|t| t.contains(&format!("{time} · in 13h 53m")))
        );
        rt.update(|s, _| {
            s.now = starts.with_timezone(&Local).fixed_offset();
            s.home.state.set_clock(starts);
        });
        rt.frame(0.);
        assert!(says(&rt, "Live · Just started"));
    }

    #[test]
    fn the_channel_opening_time_stays_in_view_as_choices_scroll() {
        let later = match_since(TimeDelta::minutes(-60));
        let other = later.replace("Harbour Town ‧ Barcelona", "Coast ‧ Sevilla");
        let (mut rt, _dir) = television_with(&[later, other]);
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (360., 780.));
        more_channels(&mut rt, LONG);
        let mut events = rt.state.home.state.events().to_vec();
        events[0].ways[1].dedicated = true;
        new_catalog(&mut rt, events);
        key(&mut rt, Key::Enter);
        for index in 0..=1 {
            assert_in_view(&mut rt, "home-choices", index);
            let [x, _, w, _] = bounds(&mut rt, "home-opens");
            assert!(
                0. <= x && x + w <= 360.,
                "opening time at {x} with width {w}"
            );
            key(&mut rt, Key::Right);
        }
    }

    #[test]
    fn a_choice_for_a_later_match_stays_in_view_in_a_narrow_window() {
        let later = match_since(TimeDelta::minutes(-4));
        let other = later.replace("Harbour Town ‧ Barcelona", "Coast ‧ Sevilla");
        let (mut rt, _dir) = television_with(&[later, other]);
        rt.state.form = FormFactor::Desktop;
        more_channels(&mut rt, LONG);
        key(&mut rt, Key::Enter);
        for _ in 0..2 {
            key(&mut rt, Key::Right);
        }
        assert_eq!(rt.state.home.state.focus(), HomeFocus::Choice(2));
        assert_in_view(&mut rt, "home-choices", 2);
        resize(&mut rt, (500., 800.));
        assert_in_view(&mut rt, "home-choices", 2);

        // A pointer can look at the others.
        let x = |rt: &Runtime<Guide>| rt.presented("home-choice-2").unwrap().0;
        let [before, y, ..] = x(&rt);
        rt.pointer_move(250., y + 10.);
        rt.wheel_event(rune::WheelEvent::new(200., 0.).at(250., y + 10.));
        for _ in 0..30 {
            rt.frame(1. / 60.);
        }
        assert!(x(&rt)[0] > before + 100., "{before} to {}", x(&rt)[0]);
    }

    #[test]
    fn home_lies_over_the_picture_in_a_low_window_too() {
        let (mut rt, _dir, [first, _]) = matches();
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (800., 360.));
        let mut state = snapshot(&rt, false);
        state.selected = Some(first);
        publish(&mut rt, &state);
        assert!(rt.state.home_over_picture());
        assert_eq!(rt.presented("picture").unwrap().0[3], 360.);
        assert!(rt.find("player-Pause").is_none());
        // An upright phone has the picture above the page.
        resize(&mut rt, (412., 915.));
        assert!(!rt.state.home_over_picture());
        assert!(rt.find("home-page").is_some());
    }

    #[test]
    fn a_large_item_below_the_first_scrolls_into_view() {
        let (mut rt, _dir, _) = matches();
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (800., 360.));
        key(&mut rt, Key::Down);
        rt.settle_all();
        let [_, y, _, h] = rt.presented("home-Live-1").unwrap().0;
        assert!(0. <= y && y + h <= 360., "from {y} to {}", y + h);
        key(&mut rt, Key::Up);
        rt.settle_all();
        assert!(rt.presented("home-tabs").unwrap().0[1] >= 0.);
    }

    #[test]
    fn the_bar_of_a_match_goes_away_under_a_pointer_on_the_picture() {
        let (mut rt, _dir, [first, _]) = matches();
        rt.state.form = FormFactor::Desktop;
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        state.controls.volume = 0.8;
        publish(&mut rt, &state);
        let mut rest_at = |y: f32| {
            rt.pointer_move(SIZE.0 / 2., y);
            rt.frame(0.);
            assert!(rt.state.playback.visible);
            let mut texts = rt.elements().into_iter().filter_map(|el| el.text);
            assert!(texts.any(|text| text == "80%"));
            rt.frame(5.);
            rt.frame(5.);
            rt.state.playback.visible
        };
        assert!(!rest_at(SIZE.1 * 0.4));
        assert!(rest_at(SIZE.1 - 60.));
    }

    #[test]
    fn home_goes_to_the_match_that_a_channel_step_is_about_to_play() {
        let (mut rt, _dir, [first, second]) = matches();
        let mut state = snapshot(&rt, true);
        state.selected = Some(first);
        publish(&mut rt, &state);
        state.pending_zap = Some(second);
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        let focus = HomeFocus::Card(HomeItem::Event(1));
        assert_eq!(rt.state.home.state.focus(), focus);
        // Fullscreen alone would cancel the step.
        let next = state.pending_zap.unwrap().channel;
        let tune = tuned_with_ok(&mut rt);
        assert!(tune.target.channel == next && tune.fullscreen);
    }

    #[test]
    fn install_confirmation_waits_for_the_guide_and_rechecks_after_resume() {
        let (mut rt, _dir) = open();
        let (send, eligibility) = mpsc::channel();
        rt.state
            .on_install_prompt(move |value| send.send(value).unwrap());
        let publish_host = rt.state.attach_host(Default::default(), |_| {});
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        assert_eq!(eligibility.try_recv(), Ok(false));
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        assert_eq!(eligibility.try_recv(), Ok(true));
        rt.frame(0.);
        assert!(eligibility.try_recv().is_err());
        publish_host(crate::HostEvent::RefreshInstallPrompt);
        rt.frame(0.);
        assert_eq!(eligibility.try_recv(), Ok(true));

        let (mut setup, _dir) = fresh();
        let (send, eligibility) = mpsc::channel();
        setup
            .state
            .on_install_prompt(move |value| send.send(value).unwrap());
        setup.frame(0.);
        assert_eq!(eligibility.try_recv(), Ok(false));
    }

    #[test]
    fn player_menu_survives_resizing_within_a_profile() {
        use playback_ui::{Control, PlayerMenu};
        let (mut rt, _dir) = open();
        let state = snapshot(&rt, false);
        publish(&mut rt, &state);
        let menu = PlayerMenu::More(Control::Fullscreen);
        rt.state.playback.menu = Some(menu);
        resize(&mut rt, (1290., 730.));
        assert_eq!(rt.state.playback.menu, Some(menu));
        resize(&mut rt, (480., 800.));
        assert!(rt.state.playback.menu.is_none());
    }

    #[test]
    fn pocket_resize_preserves_channel_focus_and_playback_and_retires_hidden_menus() {
        let (mut rt, _dir) = open();
        key(&mut rt, Key::Down);
        let focus = rt.state.screen.focus();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        resize(&mut rt, (840., 420.));
        click(&mut rt, "player-More");
        state.controls.volume = 0.5;
        publish(&mut rt, &state);
        assert!(rt.find("player-menu").is_some());
        resize(&mut rt, (480., 800.));
        assert!(rt.state.playback.menu.is_none());
        assert!(rt.find("player-dock").is_some());
        resize(&mut rt, SIZE);
        assert_eq!(rt.state.screen.focus(), focus);
        assert_eq!(rt.state.playback.shown(), state.selected.as_ref());
    }

    #[test]
    fn replacing_a_docked_frame_does_not_rebuild_the_guide() {
        let (mut rt, _dir) = open();
        let state = snapshot(&rt, false);
        rt.state
            .picture
            .as_ref()
            .unwrap()
            .replace(1, 1, vec![255, 0, 0, 255]);
        publish(&mut rt, &state);
        while rt.state.playback.shown_subject().is_none() {
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
        rt.settle_all();
        assert!(rt.find("picture").is_some());
        rt.frame(1. / 60.);
        let commits = rt.present_view_commits();
        rt.state
            .picture
            .as_ref()
            .unwrap()
            .replace(1, 1, vec![0, 0, 255, 255]);
        rt.frame(1. / 60.);
        assert_eq!(rt.present_view_commits(), commits);
    }

    #[test]
    fn the_picture_flies_to_fullscreen_and_back_without_remounting_the_guide() {
        let (mut rt, _dir) = open();
        rt.frame(1.);
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        rt.settle_all();
        rt.frame(1.);
        let width = |rt: &Runtime<Guide>| rt.presented("picture").unwrap().0[2];
        let docked = width(&rt);
        // The player's answer arrives on its own, not inside a key press.
        for full in [true, false] {
            state.controls.fullscreen = full;
            publish(&mut rt, &state);
            rt.frame(0.1);
            let between = width(&rt);
            assert!(
                docked * 1.05 < between && between < SIZE.0 * 0.98,
                "{between}"
            );
            for _ in 0..30 {
                rt.frame(1. / 60.);
            }
            assert_eq!(width(&rt), if full { SIZE.0 } else { docked });
        }
        assert_eq!(rt.presented("card-0").unwrap().1, 1.);
    }

    #[test]
    fn the_signal_lands_for_a_new_picture_but_not_on_resume_or_return() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, false);
        state.phase = Phase::Starting;
        publish(&mut rt, &state);
        state.phase = Phase::Playing;
        state.first_picture = Some(rune::time::now());
        publish(&mut rt, &state);
        assert!(rt.state.playback.landing.is_some());
        rt.frame(1.);
        for full in [true, false] {
            state.controls.fullscreen = full;
            publish(&mut rt, &state);
            assert!(rt.state.playback.landing.is_none());
            rt.frame(1.);
        }
        state.phase = Phase::Paused(TvPauseCause::User);
        publish(&mut rt, &state);
        state.phase = Phase::Starting;
        publish(&mut rt, &state);
        assert_eq!(rt.state.playback.stage(), playback_ui::Stage::Paused);
        rt.frame(0.6);
        assert_eq!(rt.state.playback.stage(), playback_ui::Stage::Tuning);
        state.phase = Phase::Playing;
        publish(&mut rt, &state);
        assert!(rt.state.playback.landing.is_none());
    }

    #[test]
    fn the_number_rolls_only_while_a_channel_step_changes_it() {
        use sparrow_core::ChannelDirection::Next;
        let (mut rt, _dir) = television();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        key(&mut rt, Key::Media(rune::MediaKey::Next));
        assert!(rt.state.playback.roll.is_none());
        let other = rt.state.screen.families()[1].variants()[0]
            .channel()
            .id()
            .clone();
        state.pending_zap = Some(TvTuneTarget::new(other, 2));
        publish(&mut rt, &state);
        assert_eq!(rt.state.playback.roll.map(|(d, _)| d), Some(Next));
        state.selected = state.pending_zap.take();
        publish(&mut rt, &state);
        rt.frame(0.6);
        assert!(rt.state.playback.roll.is_none());
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        assert!(rt.state.playback.roll.is_none());
    }

    #[test]
    fn stopping_keeps_the_last_station_until_idle() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        state.last_played = state.selected.take();
        state.phase = Phase::Stopping;
        publish(&mut rt, &state);
        assert!(rt.find("picture").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Stopping"))
        );
        publish(&mut rt, &TvPlaybackSnapshot::default());
        rt.settle_all();
        assert!(rt.find("picture").is_none());
    }
    #[test]
    fn the_pointer_shows_a_hand_over_what_takes_a_click_and_an_arrow_over_backdrops() {
        use rune::Cursor::{Default as Arrow, Pointer as Hand, Text};
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        rt.settle_all();
        let cursor = |rt: &mut Runtime<Guide>, (x, y): (f32, f32)| {
            rt.pointer_move(x, y);
            rt.frame(0.);
            rt.cursor()
        };
        let rect = |rt: &Runtime<Guide>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        for target in ["card-1", "lane-3", "player-dock"] {
            let at = rt.find(target).unwrap();
            assert_eq!(cursor(&mut rt, at), Hand, "{target}");
        }
        key(&mut rt, Key::Text("/".into()));
        rt.settle_all();
        // The field's padding, left of the editor, reads as text too.
        let [x, y, _, h] = rect(&rt, "search-input");
        assert_eq!(cursor(&mut rt, (x - 6., y + h / 2.)), Text);
        let [x, y, w, _] = rect(&rt, "search-notice");
        assert_eq!(cursor(&mut rt, (x + w / 2., y + 300.)), Arrow);
        key(&mut rt, Key::Escape);
        state.controls.fullscreen = true;
        publish(&mut rt, &state);
        rt.settle_all();
        let at = rt.find("player-fullscreen").unwrap();
        assert_eq!(cursor(&mut rt, at), Arrow);
        let [x, y, w, _] = rect(&rt, "player-island");
        assert_eq!(cursor(&mut rt, (x + w / 2., y + 6.)), Arrow);
        let at = rt.find("player-Pause").unwrap();
        assert_eq!(cursor(&mut rt, at), Hand);
    }
    #[test]
    fn reentry_and_small_motion_restart_cursor_timeout_without_revealing_the_island() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        rt.frame(3.9);
        assert!(!rt.state.player_cursor_idle());
        state.controls.fullscreen = false;
        publish(&mut rt, &state);
        state.controls.fullscreen = true;
        publish(&mut rt, &state);
        rt.frame(0.2);
        assert!(!rt.state.player_cursor_idle());
        rt.frame(4.);
        assert!(rt.state.player_cursor_idle());
        rt.pointer_move(500., 500.);
        rt.frame(0.);
        assert!(rt.state.playback.visible);
        rt.frame(4.1);
        assert!(!rt.state.playback.visible);
        rt.pointer_move(501., 500.);
        rt.frame(0.);
        assert!(!rt.state.playback.visible);
        assert!(!rt.state.player_cursor_idle());
        rt.frame(4.1);
        assert!(rt.state.player_cursor_idle());
    }
    #[test]
    fn fullscreen_hides_the_default_volume_but_shows_adjustments() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        rt.pointer_move(400., 200.);
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.find("player-Pause").is_some());
        let shows = |rt: &Runtime<Guide>, text: &str| {
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(text))
        };
        assert!(!shows(&rt, "75%"));

        state.controls.volume = 0.8;
        publish(&mut rt, &state);
        assert!(shows(&rt, "80%"));

        state.controls.volume = 1.;
        publish(&mut rt, &state);
        assert_eq!(shows(&rt, "100%"), !cfg!(target_os = "android"));

        state.controls.muted = true;
        publish(&mut rt, &state);
        assert!(!shows(&rt, "100%"));
    }

    #[test]
    fn hover_pause_and_keyboard_focus_hold_controls_until_released() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        rt.pointer_move(400., 200.);
        rt.frame(0.);
        rt.settle_all();
        let (x, y) = rt.find("player-Pause").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.);
        rt.frame(5.);
        assert!(rt.state.playback.visible);
        rt.pointer_leave();
        rt.frame(0.);
        rt.frame(4.1);
        assert!(!rt.state.playback.visible);
        state.phase = Phase::Paused(TvPauseCause::User);
        publish(&mut rt, &state);
        rt.settle_all();
        rt.frame(5.);
        assert!(rt.find("player-Resume").is_some());
        assert!(!rt.animating());
        assert!(!rt.state.player_cursor_idle());
        let commits = rt.present_view_commits();
        rt.frame(1.);
        assert_eq!(rt.present_view_commits(), commits);
        state.phase = Phase::Playing;
        publish(&mut rt, &state);
        rt.frame(4.1);
        assert!(!rt.state.playback.visible);
        key(&mut rt, Key::Right);
        rt.frame(5.);
        assert!(rt.state.playback.visible);
        key(&mut rt, Key::Up);
        assert!(!rt.state.playback.visible);
    }
    #[test]
    fn slider_press_keeps_more_open_and_failure_promotes_retry() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        key(&mut rt, Key::Right);
        key(&mut rt, Key::Right);
        key(&mut rt, Key::Enter);
        rt.settle_all();
        click(&mut rt, "player-volume");
        rt.frame(5.);
        assert!(rt.state.playback.menu.is_some());
        assert!(!rt.state.player_cursor_idle());
        key(&mut rt, Key::Escape);
        assert!(rt.state.playback.menu.is_none());
        state.phase = Phase::Failed {
            failure: TvPlaybackFailure::SourceRejected,
            can_restart: true,
        };
        publish(&mut rt, &state);
        assert!(rt.find("player-Retry").is_some());
        assert_eq!(
            rt.state.playback.control,
            Some(playback_ui::Control::Restart)
        );
        assert!(rt.state.marker.is_none());
    }
    #[test]
    fn a_failed_player_says_why_and_stays_still() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, false);
        state.phase = Phase::Starting;
        publish(&mut rt, &state);
        rt.frame(5.);
        assert!(rt.animating());
        state.phase = Phase::Failed {
            failure: TvPlaybackFailure::SourceRejected,
            can_restart: true,
        };
        publish(&mut rt, &state);
        rt.settle_all();
        rt.frame(5.);
        let reason = Some("The Playback Source rejected the connection.");
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == reason));
        assert!(!rt.animating());
    }
    #[test]
    fn a_failing_stream_still_offers_its_other_qualities() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        let generation = rt.state.screen.generation().unwrap();
        let family = rt
            .state
            .catalog
            .playback_query(move |core| core.channel_family(generation, 160).ok()?)
            .unwrap();
        let family = rt
            .state
            .catalog
            .runtime()
            .unwrap()
            .block_on(family)
            .unwrap()
            .unwrap()
            .unwrap();
        let [_, hd] = family.variants() else {
            panic!("the last Channel has two Quality Variants");
        };
        state.selected = Some(TvTuneTarget::new(hd.id().clone(), 160));
        publish(&mut rt, &state);
        while rt.state.playback.shown_subject().is_none() {
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
        let failure = TvPlaybackFailure::StreamInterrupted;
        let offers_quality = |rt: &mut Runtime<Guide>, state: &TvPlaybackSnapshot| {
            publish(rt, state);
            assert!(rt.state.playback.shown_subject().is_some());
            let actions = rt.state.playback.more_actions();
            actions.contains(&playback_ui::Control::Quality)
        };
        for phase in [
            Phase::Starting,
            Phase::Playing,
            Phase::Recovering {
                failure,
                attempt: 1,
            },
            Phase::Failed {
                failure,
                can_restart: true,
            },
        ] {
            state.phase = phase;
            assert!(offers_quality(&mut rt, &state), "{phase:?}");
        }
        state.phase = Phase::Failed {
            failure: TvPlaybackFailure::CleanupUnconfirmed,
            can_restart: false,
        };
        assert!(!offers_quality(&mut rt, &state));
        state.phase = Phase::Stopping;
        state.last_played = state.selected.take();
        assert!(!offers_quality(&mut rt, &state));
    }
    #[test]
    fn accepted_zap_shows_the_dial_until_idle_or_explicit_focus() {
        let (mut rt, _dir) = open();
        let mut state = snapshot(&rt, true);
        publish(&mut rt, &state);
        let channel = rt.state.screen.families()[1].variants()[0]
            .channel()
            .id()
            .clone();
        state.pending_zap = Some(TvTuneTarget::new(channel, 2));
        publish(&mut rt, &state);
        assert!(rt.state.playback.dial);
        assert_eq!(
            rt.state.marker.as_ref().unwrap().channel,
            state.pending_zap.as_ref().unwrap().channel
        );
        state.selected = state.pending_zap.take();
        publish(&mut rt, &state);
        rt.frame(1.9);
        assert!(rt.state.playback.dial);
        rt.frame(0.2);
        assert!(!rt.state.playback.visible);
        key(&mut rt, Key::Right);
        assert!(rt.find("player-Pause").is_some());
    }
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
        assert!(!rt.state.search.flow.is_open());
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
        rt.update(|s, tx| s.activate_control(ScreenFocus::GroupLane(LaneFocus::Phase), tx));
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
    fn tablet_touch_pans_or_scrolls_without_tuning_and_split_view_restores_now() {
        use rune::TouchPhase::{Ended, Moved, Started};
        let (mut rt, _dir) = timeline();
        rt.state.form = FormFactor::Handheld;
        resize(&mut rt, (1280., 800.));
        let before = start(&rt);
        let (x, y) = rt.find("programme-0-1").unwrap();
        rt.touch(1, Started, x, y, 0.);
        rt.touch(1, Moved, x - 40., y, 0.02);
        rt.touch(1, Moved, x - 80., y, 0.04);
        rt.touch(1, Ended, x - 80., y, 0.06);
        rt.frame(0.);
        assert!(start(&rt) > before);
        assert_eq!(rt.state.screen.scroll_offset(), 0.);
        rt.settle_all();
        let (x, y) = rt.find("timeline-channel-3").unwrap();
        rt.touch(2, Started, x, y, 1.);
        rt.touch(2, Moved, x, y - 40., 1.02);
        rt.touch(2, Moved, x, y - 80., 1.04);
        rt.touch(2, Ended, x, y - 80., 1.25);
        rt.frame(0.);
        assert!(rt.state.screen.scroll_offset() > 0.);
        assert_eq!(rt.state.playback.tune_revision, 0);
        resize(&mut rt, (480., 800.));
        assert!(rt.state.screen.timeline().is_none());
        assert!(rt.find("time-chip").is_some());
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
        assert_eq!(rt.state.playback.tune_revision, 0);
        rt.settle_all();
        click(&mut rt, "programme-0-1");
        assert_eq!(
            rt.state.screen.focus(),
            ScreenFocus::TimelineBoard(TimelineFocus::Programme { family: 0, cell: 1 })
        );
        assert_eq!(rt.state.playback.tune_revision, 1);
        click(&mut rt, "timeline-channel-1");
        assert_eq!(
            rt.state.screen.focus(),
            ScreenFocus::TimelineBoard(TimelineFocus::Channel(1))
        );
        assert_eq!(rt.state.playback.tune_revision, 2);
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
    fn keyboard_pan_lands_at_once_and_enter_tunes() {
        let (mut rt, _dir) = timeline();
        let before = start(&rt);
        for _ in 0..7 {
            key(&mut rt, Key::Right);
            if start(&rt) > before {
                break;
            }
        }
        assert!(start(&rt) > before);
        assert!(!rt.animating());
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.playback.tune_revision, 1);
    }

    #[test]
    fn rail_wheel_stops_at_last_group_and_keyboard_reveals_focus() {
        let (mut rt, _dir) = timeline();
        let (x, y) = rt.find("timeline-group-1").unwrap();
        rt.wheel_event(WheelEvent::new(0., -3000.).at(x, y));
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.find("timeline-group-32").is_some());
        assert!(rt.scroll_offset_f64("timeline-groups").unwrap().1 > 0.);
        assert_eq!(rt.state.screen.scroll_offset(), 0.);
        key(&mut rt, Key::Down);
        assert!(rt.find("timeline-group-0").is_some());
        assert_eq!(rt.scroll_offset_f64("timeline-groups").unwrap().1, 0.);
        click(&mut rt, "timeline-choose-groups");
        assert!(rt.state.screen.group_chooser().is_some());
    }
}

fn wait_for_search(rt: &mut Runtime<Guide>) {
    use sparrow_tv_guide::search::{SEARCH_DEBOUNCE, SearchStatus};
    rt.frame(SEARCH_DEBOUNCE.as_secs_f64() + 0.01);
    // Rows from before a change stay listed until their replacement arrives.
    wait_until(rt, |s| match s.search.flow.state().status() {
        SearchStatus::Ready => s.search.flow.state().is_current(),
        status => status != SearchStatus::Loading,
    });
}

/// Takes in what the workers deliver until `done`.
fn wait_until(rt: &mut Runtime<Guide>, done: impl Fn(&Guide) -> bool) {
    while !done(&rt.state) {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
}

#[test]
fn television_search_follows_the_word_the_keyboard_is_composing() {
    let (mut rt, _dir) = television();
    for k in [Key::Up, Key::Up, Key::Enter] {
        key(&mut rt, k);
    }
    rt.frame(0.);
    for word in ["o", "", "on", "on a"] {
        rt.ime(rune::Ime::Preedit(word.into(), None, vec![]));
        rt.frame(0.);
        assert_eq!(rt.state.search.flow.term(), word);
    }
    rt.ime(rune::Ime::Commit("on air".into()));
    rt.frame(0.);
    assert_eq!(rt.state.search.flow.term(), "on air");
    wait_for_search(&mut rt);
    let rows = rt.state.search.flow.state().rows();
    assert!(rows.len() == 1 && rows[0].matches_programme());
}

/// `ShieldActivity` sends the keyboard's search key this way: it commits the word, then Rune
/// sends Enter. The Java half has no test.
#[test]
fn television_enter_after_a_committed_word_leaves_the_field_for_the_results() {
    let (mut rt, _dir) = television();
    for k in [Key::Up, Key::Up, Key::Enter] {
        key(&mut rt, k);
    }
    rt.frame(0.);
    rt.ime(rune::Ime::Preedit("on air".into(), None, vec![]));
    rt.finish_composition();
    key(&mut rt, Key::Enter);
    rt.frame(0.);
    assert!(!rt.state.catalog.guide_diagnostics().1.editor_open);
    assert_eq!(rt.state.search.flow.term(), "on air");
    wait_for_search(&mut rt);
    assert!(matches!(rt.state.search.flow.focus(), SearchFocus::Row(_)));
}

#[test]
fn search_shortcuts_replace_composed_text_and_escape_restores_the_toolbar() {
    use sparrow_tv_guide::guide_screen::ToolbarFocus;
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
    let rows = rt.state.search.flow.state().rows();
    assert!(rows.len() == 1 && rows[0].matches_programme());
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.search.flow.focus(), search_row(&rt, 0));
    key(&mut rt, Key::Escape);
    assert!(!rt.state.search.flow.is_open());
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Toolbar(ToolbarFocus::Search)
    );
    key(&mut rt, Key::Escape);
    assert!(matches!(rt.state.screen.focus(), ScreenFocus::Board(_)));
}

fn search_row(rt: &Runtime<Guide>, index: usize) -> SearchFocus {
    SearchFocus::Row(rt.state.search.flow.state().rows()[index].id())
}

fn search(rt: &mut Runtime<Guide>, term: &str) {
    key(rt, Key::Text("/".into()));
    rt.paste(term);
    rt.frame(0.);
    wait_for_search(rt);
    rt.settle_all();
}

fn hide_groups(rt: &mut Runtime<Guide>, groups: &[&str]) {
    let changes = groups.iter().map(|&group| {
        sparrow_installed_catalog::GuidePreferenceChange::SetGroupVisibility {
            name: group.into(),
            hidden: true,
        }
    });
    let saved = rt.state.catalog.save_group_visibility(changes.collect());
    assert!(saved.unwrap().1.blocking_recv().unwrap());
    rt.state
        .screen
        .set_group_exclusions(groups.iter().map(|&group| group.into()).collect());
    rt.update(|s, tx| {
        s.sync_search(tx.clock());
        s.sync(tx.clock());
    });
    rt.frame(0.);
}

#[test]
fn search_results_scroll_and_load_more_without_moving_the_board() {
    let (mut rt, _dir) = open();
    search(&mut rt, "Channel");
    let offset = |rt: &Runtime<Guide>| rt.scroll_offset_f64("search-results").unwrap().1;
    let (x, y) = rt
        .find(&format!("search-{:?}", search_row(&rt, 0)))
        .unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -220.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    assert!(offset(&rt) > 100.);
    let count = rt.state.search.flow.state().rows().len();
    assert!(rt.state.search.flow.state().has_more());
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.search.flow.focus(), search_row(&rt, 0));
    rt.settle_all();
    assert!(offset(&rt) < 100.);
    for _ in 0..count - 1 {
        key(&mut rt, Key::Down);
    }
    assert!(offset(&rt) > 1000.);
    wait_until(&mut rt, |s| s.search.flow.state().rows().len() > count);
    assert_eq!(
        rt.state.search.flow.focus(),
        search_row(&rt, count - 1),
        "more matches leave the focus alone"
    );
    assert_eq!(rt.state.screen.scroll_offset(), 0.);
    click(&mut rt, "search-close");
    assert!(!rt.state.search.flow.is_open());
}

#[test]
fn a_hidden_match_plays_and_its_group_stays_hidden() {
    let (mut rt, _dir) = open();
    hide_groups(&mut rt, &["Local 10"]);
    search(&mut rt, "Channel 47");
    let state = rt.state.search.flow.state();
    assert_eq!((state.own_count(), state.hidden_count()), (0, 1));
    assert!(state.rows()[0].is_hidden());
    let hidden = rt.state.screen.exclusions().clone();
    let name = format!("search-{:?}", search_row(&rt, 0));
    click(&mut rt, &name);
    assert!(!rt.state.search.flow.is_open());
    assert_eq!(rt.state.playback.tune_revision, 1);
    assert_eq!(*rt.state.screen.exclusions(), hidden);
}

#[test]
fn show_in_guide_brings_back_only_the_listed_group() {
    let (mut rt, _dir) = open();
    hide_groups(&mut rt, &["Local 10", "Local 11"]);
    search(&mut rt, "Channel 5");
    let groups = rt.state.search.flow.state().hidden_groups();
    let group = groups.iter().find(|group| group.name() == "Local 10");
    let name = format!(
        "search-{:?}",
        SearchFocus::Scope(GuideSearchScope::Group(group.unwrap().id))
    );
    click(&mut rt, &name);
    wait_for_search(&mut rt);
    // Back from the field returns to every group and stops the typing.
    click(&mut rt, "search-input");
    key(&mut rt, Key::Escape);
    wait_for_search(&mut rt);
    assert_eq!(
        rt.state.search.flow.focus(),
        SearchFocus::Scope(GuideSearchScope::Overview)
    );
    assert!(!rt.state.catalog.guide_diagnostics().1.editor_open);
    rt.settle_all();
    click(&mut rt, &name);
    wait_for_search(&mut rt);
    click(&mut rt, "search-ShowGroup");
    wait_for_search(&mut rt);
    let left: Vec<_> = rt.state.screen.exclusions().iter().cloned().collect();
    assert_eq!(left, ["Local 11"]);
    let state = rt.state.search.flow.state();
    assert!(rt.state.search.flow.is_open());
    assert!(
        state
            .hidden_groups()
            .iter()
            .all(|group| group.name() == "Local 11")
    );
    assert!(state.own_count() > 0);
}

#[test]
fn leaving_the_hidden_groups_shows_the_viewers_own_matches_first() {
    let (mut rt, _dir) = open();
    let hidden: Vec<_> = (3..=32).map(|n| format!("Local {n:02}")).collect();
    let hidden: Vec<_> = hidden.iter().map(String::as_str).collect();
    hide_groups(&mut rt, &hidden);
    search(&mut rt, "Channel");
    click(
        &mut rt,
        &format!("search-{:?}", SearchFocus::Scope(GuideSearchScope::Hidden)),
    );
    wait_for_search(&mut rt);
    rt.settle_all();
    key(&mut rt, Key::Escape);
    wait_for_search(&mut rt);
    rt.settle_all();
    assert!(!rt.state.search.flow.state().rows()[0].is_hidden());
    assert_eq!(rt.scroll_offset_f64("search-results").unwrap().1, 0.);
}

/// Selects the last match of a search, which starts later than the others.
fn select_later_match(rt: &mut Runtime<Guide>) -> SearchFocus {
    search(rt, "harbour");
    for _ in 0..41 {
        key(rt, Key::Down);
    }
    rt.settle_all();
    let selected = search_row(rt, 40);
    assert_eq!(rt.state.search.flow.focus(), selected);
    selected
}

/// The programme is on now, so its title match leads the list.
fn start_later_match(rt: &mut Runtime<Guide>, selected: SearchFocus) {
    rt.frame(11. * 60.);
    wait_until(rt, |s| {
        SearchFocus::Row(s.search.flow.state().rows()[0].id()) == selected
    });
    rt.settle_all();
    assert_eq!(rt.state.search.flow.focus(), selected);
}

#[test]
fn a_selected_match_stays_in_view_when_it_starts_and_moves_up() {
    let (mut rt, _dir) = open();
    let selected = select_later_match(&mut rt);
    start_later_match(&mut rt, selected);
    let [_, y, _, h] = rt
        .presented(&format!("search-{selected:?}"))
        .expect("the selected match is on screen")
        .0;
    assert!(y >= 0. && y + h <= SIZE.1, "{y} + {h}");
}

#[test]
fn a_match_that_moves_does_not_undo_the_viewers_scrolling() {
    let (mut rt, _dir) = open();
    let selected = select_later_match(&mut rt);
    let offset = |rt: &Runtime<Guide>| rt.scroll_offset_f64("search-results").unwrap().1;
    let (x, y) = rt.find(&format!("search-{selected:?}")).unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., offset(&rt) as f32 / 2.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    let scrolled = offset(&rt);
    let left_at = rt.presented(&format!("search-{selected:?}")).unwrap().0[1];
    assert!(left_at > SIZE.1, "the selected match is out of view");
    start_later_match(&mut rt, selected);
    assert!(offset(&rt) >= scrolled, "{} < {scrolled}", offset(&rt));
}

#[test]
fn reaching_the_end_during_a_refresh_still_loads_more() {
    let (mut rt, _dir) = open();
    search(&mut rt, "Channel");
    let state = rt.state.search.flow.state();
    let (count, end) = (state.rows().len(), state.lines().len());
    assert!(state.has_more());
    // A programme ends, and the list reaches its end before the new read is in.
    rt.update(|s, _| {
        s.now += TimeDelta::minutes(11);
        s.sync_search_clock();
        s.search_seen(end - 10..end);
    });
    wait_until(&mut rt, |s| s.search.flow.state().rows().len() > count);
}

#[test]
fn a_reopened_search_starts_afresh() {
    let (mut rt, _dir) = open();
    search(&mut rt, "Channel");
    let state = rt.state.search.flow.state();
    let (count, end) = (state.rows().len(), state.lines().len());
    rt.update(|s, tx| {
        s.search_seen(end - 10..end);
        s.dismiss_search(tx);
    });
    rt.frame(0.);
    search(&mut rt, "Channel");
    let flow = &mut rt.state.search.flow;
    assert_eq!(flow.state().rows().len(), count);
    assert!(
        flow.seen(end).is_some(),
        "nothing loads more before the viewer scrolls"
    );

    // An emptied field still remembers the term for undo until the page closes.
    key(&mut rt, Key::Escape);
    let command = |rt: &mut Runtime<Guide>, letter| {
        rt.key(KeyEvent {
            key: Key::Command(letter),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        });
        rt.frame(0.);
    };
    key(&mut rt, Key::Text("/".into()));
    rt.paste("Harbour");
    rt.frame(0.);
    command(&mut rt, 'a');
    key(&mut rt, Key::Backspace);
    assert!(rt.state.search.editor.text.is_empty());
    key(&mut rt, Key::Escape);
    assert!(!rt.state.search.flow.is_open());
    key(&mut rt, Key::Text("/".into()));
    command(&mut rt, 'z');
    assert_eq!(rt.state.search.editor.text, "");
}

#[test]
fn clearing_search_cancels_the_pending_query_and_reopens_empty() {
    use sparrow_tv_guide::search::{SEARCH_DEBOUNCE, SearchStatus};
    let (mut rt, _dir) = open();
    rt.enable_key_warnings();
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
    let warnings = rt.key_warnings().unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    rt.settle_all();
    let (x, y) = rt.find("search-Clear").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(SEARCH_DEBOUNCE.as_secs_f64());
    assert!(rt.state.search.flow.is_open());
    assert_eq!(rt.state.search.flow.state().status(), SearchStatus::Idle);
    assert!(rt.state.search.editor.text.is_empty());
    rt.paste("nothing like this");
    rt.frame(0.);
    wait_for_search(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Nothing matches that search"))
    );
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

/// A mouse or finger sends several events between two frames. Each one moves the lane.
#[test]
fn lane_follows_every_pointer_event_and_turns_at_once_at_its_end() {
    let lane = |rt: &Runtime<Guide>| rt.scroll_offset_f64("lane").unwrap().0;
    let (mut rt, _dir) = open();
    rt.update(|_, tx| tx.scroll_to_instant("lane", 100., 0.));
    rt.frame(1. / 60.);
    assert_eq!(lane(&rt), 100.);
    let (x, y) = rt.find("lane-5").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    for step in 1..=8 {
        rt.pointer_move(x - 10. * step as f32, y);
    }
    rt.frame(1. / 60.);
    assert_eq!(lane(&rt), 180.);
    // Dragging past the start pins the lane there, and turning back moves it straight away.
    rt.pointer_move(x + 300., y);
    rt.frame(1. / 60.);
    assert_eq!(lane(&rt), 0.);
    rt.pointer_move(x + 290., y);
    rt.frame(1. / 60.);
    assert_eq!(lane(&rt), 10.);
}

#[test]
fn a_finger_drags_the_phone_lane_and_a_flick_keeps_it_moving() {
    use rune::TouchPhase::{Ended, Moved, Started};
    let lane = |rt: &Runtime<Guide>| rt.scroll_offset_f64("lane").unwrap().0;
    let (mut rt, _dir) = player::phone();
    assert_eq!(lane(&rt), 0.);
    let (x, y) = rt.find("lane-1").unwrap();
    rt.touch(1, Started, x, y, 1.);
    for step in 1..=6 {
        rt.touch(1, Moved, x - 15. * step as f32, y, 1. + 0.004 * step as f64);
    }
    rt.frame(1. / 60.);
    assert_eq!(lane(&rt), 90.);
    rt.touch(1, Ended, x - 90., y, 1.028);
    rt.frame(1. / 60.);
    rt.frame(1. / 60.);
    assert!(lane(&rt) > 90.);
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
    click(&mut rt, &group_key("toggle", "Local 05"));
    assert!(rt.state.screen.exclusions().contains("Local 05"));
    click(&mut rt, "chooser-ShowAll");
    assert!(rt.state.screen.exclusions().is_empty());
    key(&mut rt, Key::Escape);
    assert!(rt.state.screen.group_chooser().is_none());
    click(&mut rt, "choose-groups");
    assert!(rt.state.screen.group_chooser().unwrap().filter().is_empty());
}

#[test]
fn hiding_every_group_and_showing_one_outlives_the_guide() {
    let (mut rt, _dir) = open();
    let catalog = Arc::clone(&rt.state.catalog);
    click(&mut rt, "choose-groups");
    click(&mut rt, "chooser-HideAll");
    assert!(rt.state.screen.groups().is_empty());
    assert!(rt.find("chooser-HideAll").is_none());
    click(&mut rt, "group-filter");
    rt.paste("local 05");
    rt.frame(0.);
    click(&mut rt, &group_key("toggle", "Local 05"));
    assert!(rt.find("chooser-HideAll").is_none());
    finish_group_writes(&mut rt);
    drop(rt);

    let mut guide = Guide::for_host(catalog, None, SIZE, HOST, FormFactor::Desktop);
    guide.prepare_snapshot().unwrap();
    let shown: Vec<_> = guide.screen.groups().iter().map(|g| g.name()).collect();
    assert_eq!(shown, ["Local 05"]);
}

/// Delivers messages until the last group write has been answered.
fn finish_group_writes(rt: &mut Runtime<Guide>) {
    while rt.state.band.writes_groups() {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
}

fn first_groups(rt: &Runtime<Guide>) -> [&str; 3] {
    [0, 1, 2].map(|i| rt.state.screen.groups()[i].name())
}

#[test]
fn television_remote_moves_a_group_and_the_order_outlives_the_guide() {
    let (mut rt, _dir) = television();
    let catalog = Arc::clone(&rt.state.catalog);
    let focus = || catalog.guide_diagnostics().0;
    for k in [Key::Up, Key::Up, Key::Right, Key::Down, Key::Enter] {
        key(&mut rt, k);
    }
    for k in [Key::Down, Key::Down, Key::Down, Key::Right] {
        key(&mut rt, k);
    }
    assert_eq!(
        (focus().focus, focus().group_index),
        ("GroupMoveUp", Some(3))
    );
    key(&mut rt, Key::Enter);
    // Holding OK must not send the group on past where the viewer let go.
    rt.repeat_key(KeyEvent::from(Key::Enter));
    rt.frame(1. / 60.);
    assert_eq!(
        (focus().focus, focus().group_index),
        ("GroupMoveUp", Some(2))
    );
    assert_eq!(first_groups(&rt), ["Local 01", "Local 03", "Local 02"]);
    key(&mut rt, Key::Enter);
    assert_eq!(first_groups(&rt), ["Local 03", "Local 01", "Local 02"]);
    finish_group_writes(&mut rt);
    drop(rt);

    let mut guide = Guide::for_host(catalog, None, SIZE, HOST, FormFactor::Television);
    guide.prepare_snapshot().unwrap();
    assert_eq!(guide.screen.groups()[0].name(), "Local 03");
}

#[test]
fn clicking_an_arrow_moves_the_group_and_keeps_its_row_in_view() {
    let (mut rt, _dir) = open();
    click(&mut rt, "choose-groups");
    let board = rt.state.screen.scroll_offset();
    click(&mut rt, &group_key("down", "Local 01"));
    click(&mut rt, &group_key("down", "Local 01"));
    assert_eq!(first_groups(&rt), ["Local 02", "Local 03", "Local 01"]);
    assert!(
        rt.state.band.slide.is_settled(),
        "the board has not changed"
    );
    assert_eq!(rt.state.screen.scroll_offset(), board);
    for _ in 0..20 {
        key(&mut rt, Key::Enter);
    }
    assert_eq!(rt.state.screen.groups()[22].name(), "Local 01");
    let (_, y) = rt.find(&group_key("down", "Local 01")).unwrap();
    assert!((0. ..SIZE.1).contains(&y), "row left the sheet at {y}");
    click(&mut rt, "chooser-ResetOrder");
    assert_eq!(first_groups(&rt), ["Local 01", "Local 02", "Local 03"]);
    assert!(rt.find("chooser-ResetOrder").is_none());
}

#[test]
fn a_press_lands_on_the_group_it_began_on_when_the_rows_move_under_it() {
    let (mut rt, _dir) = open();
    click(&mut rt, "choose-groups");
    let (x, y) = rt.find(&group_key("toggle", "Local 02")).unwrap();
    rt.pointer_down(x, y);
    rt.frame(1. / 60.);
    rt.update(|s, _| {
        s.screen.set_group_order(vec!["Local 20".into()]);
    });
    rt.frame(1. / 60.);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    let hidden: Vec<_> = rt.state.screen.exclusions().iter().collect();
    assert_eq!(hidden, ["Local 02"]);
    assert_ne!(
        group_key("up", "Sport 1/2"),
        group_key("up", "Sport 1\u{2044}2")
    );
}

#[test]
fn a_failed_group_write_is_reported_only_when_it_cost_an_edit() {
    use sparrow_tv_guide::group_chooser::{
        GroupChooserFocus::{Move, Toggle},
        GroupChooserIntent::Activate,
        Step,
    };
    let (mut rt, dir) = open();
    click(&mut rt, "choose-groups");
    let pending = dir.path().join("private-v1/.guide-preferences.pending");
    let mut fail_then = |first, second| {
        rt.update(|s, tx| {
            std::fs::create_dir(&pending).unwrap();
            s.choose(Activate(first), tx);
            let failure = loop {
                let msg = s.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
                if matches!(msg, Message::GroupSaved(..)) {
                    break msg;
                }
            };
            std::fs::remove_dir(&pending).unwrap();
            s.choose(Activate(second), tx);
            s.sender.send(failure);
        });
        finish_group_writes(&mut rt);
        let order = first_groups(&rt).map(str::to_owned);
        (rt.state.band.error.is_some(), order)
    };
    let (reported, order) = fail_then(Move(Step::Down, 1), Toggle(9));
    assert!(reported);
    assert_eq!(order, ["Local 01", "Local 02", "Local 03"]);
    // Each order write holds the whole order, so the second one saves both moves.
    let (reported, order) = fail_then(Move(Step::Down, 1), Move(Step::Down, 2));
    assert!(!reported);
    assert_eq!(order, ["Local 02", "Local 03", "Local 01"]);
    assert!(rt.state.screen.exclusions().contains("Local 09"));
}

#[test]
fn the_lane_keeps_its_group_in_view_when_the_order_or_the_view_changes() {
    use rune::WheelEvent;
    use sparrow_tv_guide::guide_screen::{LaneFocus, ScreenAction};
    let (mut rt, _dir) = open();
    let visible = |rt: &Runtime<Guide>, id: &str| {
        let (x, _) = rt.find(id).unwrap();
        (0. ..SIZE.0).contains(&x)
    };
    rt.update(|s, _| {
        s.screen.set_group_order(vec!["Local 30".into()]);
    });
    key(&mut rt, Key::Up);
    key(&mut rt, Key::Right);
    let lane = |i| ScreenFocus::GroupLane(LaneFocus::Group(i));
    assert_eq!(rt.state.screen.focus(), lane(0));
    // This order cannot be saved, so the group returns to its catalog place.
    rt.update(|s, tx| s.group_action(ScreenAction::GroupOrderChanged(vec!["\u{1}".into()]), tx));
    finish_group_writes(&mut rt);
    rt.settle_all();
    assert_eq!(rt.state.screen.focus(), lane(29));
    assert!(visible(&rt, "lane-30"));

    let phase = |rt: &mut Runtime<Guide>| {
        click(rt, "view-switch");
        rt.settle_all();
    };
    phase(&mut rt);
    click(&mut rt, "timeline-group-1");
    phase(&mut rt);
    phase(&mut rt);
    let (x, y) = rt.find("timeline-group-1").unwrap();
    rt.wheel_event(WheelEvent::new(0., -3000.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    click(&mut rt, "timeline-group-32");
    phase(&mut rt);
    assert!(visible(&rt, "lane-32"));

    rt.update(|s, _| {
        s.screen.set_group_order(vec!["Local 01".into()]);
    });
    let (x, y) = rt.find("lane-32").unwrap();
    rt.wheel_event(WheelEvent::new(9000., 0.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    assert!(!visible(&rt, "lane-32"));
    click(&mut rt, "choose-groups");
    click(&mut rt, "chooser-ResetOrder");
    assert!(visible(&rt, "lane-32"));
}

#[test]
fn reset_order_leaves_room_for_the_title_on_a_narrow_sheet() {
    let size = (600., 900.);
    let (first, _dir) = seeded(None);
    let catalog = Arc::clone(&first.catalog);
    drop(first);
    let mut guide = Guide::for_host(catalog, None, size, HOST, FormFactor::Handheld);
    guide.prepare_snapshot().unwrap();
    let mut rt = guide.app().headless_runtime(size, Env::default());
    rt.frame(0.);
    rt.settle_all();
    click(&mut rt, "choose-groups");
    click(&mut rt, &group_key("down", "Local 01"));
    rt.settle_all();
    let title = rt.presented("group-title").unwrap().0;
    let reset = rt.presented("chooser-ResetOrder").unwrap().0;
    assert!(title[0] + title[2] <= reset[0], "{title:?} {reset:?}");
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
fn view_switch_toggles_the_screen_in_both_directions_and_holds_still() {
    let (mut rt, _dir) = open();
    let placed = |rt: &Runtime<Guide>| {
        ["view-switch", "view-switch-now", "view-switch-timeline"]
            .map(|key| rt.presented(key).unwrap().0)
    };
    let before = placed(&rt);
    let [pill, now, timeline] = before;
    let inset = now[1] - pill[1];
    assert!(inset > 0.);
    assert!((now[0] - pill[0] - inset).abs() < 0.01);
    assert!((pill[0] + pill[2] - timeline[0] - timeline[2] - inset).abs() < 0.01);

    click(&mut rt, "view-switch");
    assert!(rt.state.screen.timeline().is_some());
    assert_eq!(placed(&rt), before);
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
    let (x, y) = rt.find(&group_key("row", "Local 04")).unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -180.).at(x, y));
    rt.frame(0.1);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("group-list").unwrap().1 > 0.);
    assert_eq!(rt.state.screen.scroll_offset(), 0.);
}

fn fresh() -> (Runtime<Guide>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(directory.path().to_owned(), FormFactor::Television);
    catalog.set_active(HOST, true);
    let mut guide = Guide::new(catalog, Pixels::new(), SIZE);
    guide.prepare_snapshot().unwrap();
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    (rt, directory)
}

fn click_target(rt: &mut Runtime<Guide>, name: &str) {
    let (x, y) = rt.find(name).expect("visible control");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
}

#[test]
fn setup_keeps_input_out_of_element_and_accessibility_trees_and_cancels_edits() {
    use sparrow_tv_guide::setup::{SetupControl, SetupStep};
    let (mut rt, _dir) = fresh();
    click_target(&mut rt, "setup-Field");
    let private = "http://127.0.0.1:18108/Ångström";
    key(&mut rt, Key::Text(private.into()));
    let (_, edit) = rt.state.source.editor.as_ref().unwrap();
    assert!(edit.is_secure() && edit.text == private);
    let check = |rt: &Runtime<Guide>| {
        for tree in [
            format!("{:?}", rt.elements()),
            rt.accessibility_json().to_string(),
        ] {
            assert!(!tree.contains("127.0.0.1") && !tree.contains("Ångström"));
        }
    };
    check(&rt);
    key(&mut rt, Key::Enter);
    check(&rt);
    assert!(
        rt.accessibility_json()
            .to_string()
            .contains("Address entered")
    );
    assert_eq!(rt.state.setup.as_ref().unwrap().focus(), SetupControl::Next);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.setup.as_ref().unwrap().step(), SetupStep::Guide);
    click_target(&mut rt, "setup-Field");
    key(&mut rt, Key::Text(private.into()));
    key(&mut rt, Key::Escape);
    assert!(!rt.state.source.draft().has_epg);
    key(&mut rt, Key::Escape);
    click_target(&mut rt, "setup-Clear");
    assert!(!rt.state.source.draft().has_m3u);
}

#[test]
fn skip_validates_the_channel_address_and_returns_to_the_field() {
    use sparrow_tv_guide::setup::{SetupControl, SetupMessage};
    let (mut rt, _dir) = fresh();
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Text("invalid".into()));
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
    click_target(&mut rt, "setup-Skip");
    while rt.state.source.saving {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
    let setup = rt.state.setup.as_ref().unwrap();
    assert_eq!(setup.message(), Some(SetupMessage::InvalidM3u));
    assert_eq!(setup.focus(), SetupControl::Field);
    assert!(rt.state.source.draft().has_m3u);
}

#[test]
fn sources_focus_follows_visible_controls_and_escape_cancels_before_closing() {
    use super::source_flow::SourceFocus::*;
    let (mut rt, _dir) = open();
    for k in [Key::Up, Key::Up, Key::Right, Key::Enter] {
        key(&mut rt, k);
    }
    assert!(rt.find("sources").is_some());
    let down = |rt: &mut Runtime<Guide>, expected| {
        key(rt, Key::Down);
        assert_eq!(rt.state.source.sheet.as_ref().unwrap().focus, expected);
    };
    for focus in [Backdrop, Ambient, Language, Refresh, Diagnostics] {
        down(&mut rt, focus);
    }
    key(&mut rt, Key::Enter);
    assert!(
        rt.state
            .source
            .sheet
            .as_ref()
            .unwrap()
            .diagnostics
            .as_ref()
            .unwrap()
            .starts_with("sparrow-safe-diagnostics/v1")
    );
    down(&mut rt, DiagnosticText);
    down(&mut rt, CopyDiagnostics);
    key(&mut rt, Key::Enter);
    let write = rt.take_copy_request().unwrap();
    let sheet = rt.state.source.sheet.as_ref().unwrap();
    assert!(Some(write.content().text()) == sheet.diagnostics.as_deref());
    assert!(rt.complete_copy(write.id().unwrap(), Ok(())));
    rt.frame(0.);
    assert!(rt.state.source.sheet.as_ref().unwrap().copy == DiagnosticCopy::Copied);
    down(&mut rt, M3u);
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Text("invalid".into()));
    assert!(rt.state.source.editor.is_some());
    key(&mut rt, Key::Escape);
    assert!(!rt.state.source.draft().has_m3u);
    assert!(rt.state.source.sheet.is_some());
    key(&mut rt, Key::Escape);
    assert!(rt.state.source.sheet.is_none());
}

fn at_language() -> (Runtime<Guide>, tempfile::TempDir) {
    let (mut rt, dir) = open();
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    for _ in 0..3 {
        key(&mut rt, Key::Down);
    }
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().focus,
        source_flow::SourceFocus::Language
    );
    (rt, dir)
}

fn says(rt: &Runtime<Guide>, words: &str) -> bool {
    let mut texts = rt.elements().into_iter().filter_map(|el| el.text);
    texts.any(|text| text == words)
}

#[test]
fn a_language_changes_every_window_at_once_and_stays() {
    let (mut rt, dir) = at_language();
    assert!(says(&rt, "Search") && says(&rt, "Settings"));
    // A window in the background follows, also when nobody touches it.
    let catalog = Arc::clone(&rt.state.catalog);
    let other = Guide::new(Arc::clone(&catalog), Pixels::new(), SIZE);
    let mut other = other.app().headless_runtime(SIZE, Env::default());
    other.frame(0.);

    key(&mut rt, Key::Right);
    let swedish = |s: &Guide| s.layout.language == Language::Swedish;
    wait_until(&mut rt, swedish);
    assert!(says(&rt, "Inställningar") && !says(&rt, "Settings"));
    // The toolbar behind the panel is drawn only when something in it changes.
    assert!(says(&rt, "Sök"));
    wait_until(&mut other, swedish);

    resize(&mut rt, (480., 800.));
    assert!(says(&rt, "Inställningar"));

    // The next start says its first words in Swedish, before it has a catalog.
    let next = Arc::new(Catalog::new(None));
    next.start(dir.path().to_owned(), FormFactor::Television);
    assert!(swedish(&Guide::new(next, Pixels::new(), SIZE)));
}

#[test]
fn a_language_that_cannot_be_saved_is_not_shown() {
    let (mut rt, dir) = at_language();
    // A directory where the file belongs can't be replaced.
    let file = dir.path().join("private-v1/appearance-v1.json");
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("in-the-way"), "").unwrap();
    key(&mut rt, Key::Right);
    wait_until(&mut rt, |s| {
        let sheet = s.source.sheet.as_ref().unwrap();
        sheet.feedback.is_some() && s.layout.language == Language::English
    });
    assert!(says(&rt, "Couldn’t save the language."));
}

#[test]
fn sources_scroll_and_outside_click_do_not_reach_the_board() {
    let (mut rt, _dir) = open();
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let (x, y) = rt.find("sources-viewport").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -180.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("sources-viewport").unwrap().1 > 0.);
    rt.pointer_down(90., 405.);
    rt.pointer_up(90., 405.);
    rt.frame(0.);
    assert!(rt.state.source.sheet.is_none());
    assert_eq!(rt.state.playback.tune_revision, 0);
}

#[test]
fn update_row_follows_host_revisions_and_retires_focus_when_disabled() {
    use super::source_flow::SourceFocus;
    use sparrow_guide_session::{UpdatePhase, UpdateSnapshot};
    let (mut rt, _dir) = open();
    rt.update(|s, _| {
        s.open_sources();
        assert!(s.set_update_snapshot(UpdateSnapshot {
            revision: 3,
            current_version: Some("1".into()),
            phase: UpdatePhase::Downloading {
                version: "2".into(),
                percent: Some(41)
            }
        }));
        assert!(!s.set_update_snapshot(UpdateSnapshot {
            revision: 2,
            ..Default::default()
        }));
    });
    rt.frame(0.);
    for _ in 0..4 {
        key(&mut rt, Key::Down);
    }
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().focus,
        SourceFocus::Update
    );
    let tree = rt.accessibility_json().to_string();
    assert!(tree.contains("Cancel download") && tree.contains("41%"));
    rt.update(|s, _| {
        s.set_update_snapshot(UpdateSnapshot::default());
    });
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().focus,
        SourceFocus::Language
    );
}

#[test]
fn failed_first_page_retries_from_the_loading_screen() {
    let (mut guide, _dir) = seeded(None);
    // The loading screen also waits for Home.
    let mut request = None;
    while request.is_none() || guide.home.reads() {
        match guide.inbox.recv_timeout(Duration::from_secs(3)).unwrap() {
            Message::Guide(read, _) => request = Some(read),
            msg => {
                guide.apply(msg, 0.);
            }
        }
    }
    let request = request.unwrap();
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    assert!(rt.find("opening").is_some());
    rt.state
        .sender
        .send(Message::Guide(request, Err(CoreError::Cancelled)));
    rt.frame(0.);
    rt.settle_all();
    rt.frame(1.); // Let the staggered board entrance finish before clicking.
    click(&mut rt, "retry");
    while rt.state.screen.page_status() == Some(PageStatus::Loading) {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
    assert!(rt.find("card-0").is_some());
}

#[test]
fn a_failed_search_retries_the_same_term() {
    use sparrow_tv_guide::search::SearchStatus;
    let (mut rt, _dir) = open();
    key(&mut rt, Key::Text("/".into()));
    rt.paste("Channel");
    rt.frame(0.);
    let search = &mut rt.state.search;
    let (ticket, _) = search.dwell.take().unwrap();
    let read = search.flow.finish_debounce(ticket).unwrap();
    rt.state.sender.send(Message::Search(read.unavailable()));
    rt.frame(0.);
    rt.settle_all();
    assert_eq!(rt.state.search.flow.state().status(), SearchStatus::Failed);
    click(&mut rt, "search-Retry");
    wait_for_search(&mut rt);
    assert_eq!(rt.state.search.flow.term(), "Channel");
    let name = format!("search-{:?}", search_row(&rt, 0));
    assert!(rt.find(&name).is_some());
}

#[test]
fn update_pill_opens_the_same_action_as_sources_and_blocks_board_keys() {
    use crate::{HostEvent, UpdateCommand};
    use sparrow_guide_session::{UpdatePhase, UpdateSnapshot};
    let (mut rt, _dir) = open();
    let (send, commands) = mpsc::channel();
    let publish = rt.state.attach_host(UpdateSnapshot::default(), move |cmd| {
        send.send(cmd).unwrap();
    });
    publish(HostEvent::Update(UpdateSnapshot {
        revision: 1,
        current_version: Some("1".into()),
        phase: UpdatePhase::Available {
            version: "2".into(),
        },
    }));
    rt.frame(0.);
    rt.settle_all();
    click(&mut rt, "update-open");
    assert!(rt.accessibility_json().to_string().contains("Zippa 1"));
    let focus = rt.state.screen.focus();
    for keypress in [Key::Tab, Key::PageDown, Key::Text("/".into())] {
        key(&mut rt, keypress);
    }
    assert_eq!(rt.state.screen.focus(), focus);
    key(&mut rt, Key::Enter);
    assert!(matches!(
        commands.try_recv(),
        Ok(UpdateCommand::Start { automatic: false })
    ));

    let mut activate = |phase| {
        publish(HostEvent::Update(UpdateSnapshot {
            revision: rt.state.update.revision + 1,
            current_version: Some("1".into()),
            phase,
        }));
        rt.frame(0.);
        key(&mut rt, Key::Enter);
        commands.try_recv().ok()
    };
    assert!(matches!(
        activate(UpdatePhase::Downloading {
            version: "2".into(),
            percent: Some(50),
        }),
        Some(UpdateCommand::Cancel)
    ));
    assert!(matches!(
        activate(UpdatePhase::Failed {
            version: Some("2".into()),
            message: text("Download failed", "Hämtningen misslyckades"),
        }),
        Some(UpdateCommand::Start { automatic: false })
    ));
    assert!(matches!(
        activate(UpdatePhase::PermissionRequired {
            version: "2".into(),
            can_open_settings: true,
        }),
        Some(UpdateCommand::Finish)
    ));
    assert!(matches!(
        activate(UpdatePhase::ReadyToInstall {
            version: "2".into()
        }),
        Some(UpdateCommand::Finish)
    ));
    assert!(
        activate(UpdatePhase::Installing {
            version: "2".into()
        })
        .is_none()
    );
    assert!(matches!(
        activate(UpdatePhase::UpToDate),
        Some(UpdateCommand::Check { manual: true })
    ));
    key(&mut rt, Key::Text("g".into()));
    assert!(rt.state.source.sheet.is_none());
    key(&mut rt, Key::Escape);
    assert!(matches!(rt.state.screen.focus(), ScreenFocus::Board(_)));
}

#[test]
fn automatic_updates_start_what_a_check_finds_only_when_saved_on() {
    use super::source_flow::SourceFocus;
    use crate::{HostEvent, UpdateCommand};
    use sparrow_guide_session::{UpdatePhase, UpdateSnapshot};
    let (mut rt, _dir) = open();
    let (send, commands) = mpsc::channel();
    let publish = rt.state.attach_host(UpdateSnapshot::default(), move |cmd| {
        if !matches!(cmd, UpdateCommand::Check { .. }) {
            send.send(cmd).unwrap();
        }
    });
    let find = |rt: &mut Runtime<Guide>, version: &str| {
        publish(HostEvent::Update(UpdateSnapshot {
            revision: rt.state.update.revision + 1,
            current_version: Some("1".into()),
            phase: UpdatePhase::Available {
                version: version.into(),
            },
        }));
        rt.frame(0.);
    };
    let toggle = |rt: &mut Runtime<Guide>, enabled| {
        key(rt, Key::Right);
        while rt.state.source.pending_automatic_updates.is_some() {
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
        assert_eq!(rt.state.automatic_updates(), enabled);
    };

    find(&mut rt, "2");
    assert!(commands.try_recv().is_err());

    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    for _ in 0..5 {
        key(&mut rt, Key::Down);
    }
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().focus,
        SourceFocus::AutomaticUpdates
    );
    toggle(&mut rt, true);
    let started = || {
        matches!(
            commands.try_recv(),
            Ok(UpdateCommand::Start { automatic: true })
        )
    };
    assert!(started(), "turning it on starts the waiting release");
    find(&mut rt, "3");
    assert!(started());

    toggle(&mut rt, false);
    find(&mut rt, "4");
    assert!(commands.try_recv().is_err());
}

fn resize(rt: &mut Runtime<Guide>, size: (f32, f32)) {
    rt.set_viewport(size, 1.);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
}

#[test]
fn pocket_hours_replace_timeline_and_return_to_live_on_desktop() {
    let (mut rt, _dir) = open();
    click(&mut rt, "view-switch");
    assert!(rt.state.screen.timeline().is_some());
    resize(&mut rt, (480., 800.));
    assert!(rt.state.screen.timeline().is_none());
    click(&mut rt, "time-chip");
    key(&mut rt, Key::Right);
    key(&mut rt, Key::Enter);
    let hour = rt.state.screen.viewing_instant().unwrap();
    assert!(hour > rt.state.now.to_utc());
    resize(&mut rt, (700., 900.));
    assert_eq!(rt.state.screen.viewing_instant(), Some(hour));
    click(&mut rt, "time-chip");
    key(&mut rt, Key::Escape);
    assert!(rt.find("lane-0").is_some());
    resize(&mut rt, SIZE);
    assert_eq!(rt.state.screen.viewing_instant(), None);
    assert!(rt.find("view-switch").is_some());
}

#[test]
fn pocket_drag_scrolls_without_tuning_and_appearance_survives_resize() {
    let (mut rt, _dir) = open();
    resize(&mut rt, (480., 800.));
    let (x, y) = rt.find("card-3").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 20.);
    rt.pointer_move(x, y - 120.);
    rt.pointer_up(x, y - 120.);
    rt.frame(0.);
    assert!(rt.state.screen.scroll_offset() > 0.);
    assert_eq!(rt.state.playback.tune_revision, 0);
    click(&mut rt, "appearance");
    resize(&mut rt, SIZE);
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().focus,
        source_flow::SourceFocus::Backdrop
    );
    key(&mut rt, Key::Escape);
    assert!(rt.state.source.sheet.is_none());
}

#[test]
fn television_relaunch_uses_the_new_activity_and_keeps_tv_geometry() {
    let (first, _directory) = seeded(None);
    let catalog = Arc::clone(&first.catalog);
    drop(first);
    for id in 2..=4 {
        catalog.host_destroyed(id - 1, true);
        catalog.set_active(id, true);
        let mut guide =
            Guide::for_host(Arc::clone(&catalog), None, SIZE, id, FormFactor::Television);
        guide.prepare_snapshot().unwrap();
        let mut rt = guide.app().headless_runtime((960., 540.), Env::default());
        rt.frame(0.);
        rt.settle_all();
        assert_eq!(rt.state.layout.profile, Profile::Tv);
        assert!(rt.state.layout.focus_visible);
        let focus = rt.state.screen.focus();
        key(&mut rt, Key::Right);
        assert_ne!(rt.state.screen.focus(), focus);
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.playback.tune_revision, 1);
        assert_eq!(catalog.diagnostics().1, 1);
    }
}

#[test]
fn handheld_keyboard_keeps_secure_fields_in_the_visible_window() {
    fn keyboard(rt: &mut Runtime<Guide>, height: f32, ime: f32) {
        assert!(rt.state.source.editor.is_some(), "before IME");
        rt.set_keyboard_inset(ime);
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.state.source.editor.is_some(), "after IME");
        let (_, y) = rt.find("source-editor").unwrap();
        assert!((24. ..height - ime).contains(&y), "editor at {y}");
        assert!(rt.state.source.editor.as_ref().unwrap().1.is_secure());
    }
    let (mut setup, _setup_dir) = fresh();
    setup.state.form = FormFactor::Handheld;
    setup.set_safe_area([24., 0., 20., 0.]);
    resize(&mut setup, (915., 412.));
    click_target(&mut setup, "setup-Field");
    keyboard(&mut setup, 412., 235.);
    let (mut rt, _dir) = player::phone();
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    rt.settle_all();
    rt.update(|s, tx| {
        s.source.sheet.as_mut().unwrap().focus = source_flow::SourceFocus::M3u;
        s.source_edit(sparrow_tv_guide::setup::SetupField::M3u, tx);
    });
    rt.frame(0.);
    keyboard(&mut rt, 915., 350.);
}

fn television() -> (Runtime<Guide>, tempfile::TempDir) {
    television_with(&[])
}

fn television_with(extra: &[String]) -> (Runtime<Guide>, tempfile::TempDir) {
    television_at(extra, SIZE)
}

fn television_at(extra: &[String], size: (f32, f32)) -> (Runtime<Guide>, tempfile::TempDir) {
    let (first, dir) = seeded_with(None, extra);
    let catalog = Arc::clone(&first.catalog);
    drop(first);
    let mut guide = Guide::for_host(catalog, None, size, HOST, FormFactor::Television);
    guide.prepare_snapshot().unwrap();
    let mut rt = guide.app().headless_runtime(size, Env::default());
    rt.frame(0.);
    rt.settle_all();
    (rt, dir)
}

/// A Channel that a service made for a match, which started twenty minutes ago.
fn match_on_now() -> String {
    match_since(TimeDelta::minutes(20))
}

fn match_since(gone: TimeDelta) -> String {
    let started = Local::now() - gone;
    format!(
        "{} Harbour Town ‧ Barcelona Arena SE {}",
        started.format("%H:%M"),
        started.format("%d/%m")
    )
}

#[test]
fn a_television_starts_on_home_and_back_returns_there_from_the_guide() {
    let (mut rt, _dir) = television_with(&[match_on_now()]);
    let catalog = Arc::clone(&rt.state.catalog);
    let on_home = || catalog.guide_diagnostics().1.home_open;
    assert!(on_home());
    assert!(rt.find("home-Live-0").is_some() && rt.find("card-0").is_none());

    let tunes = rt.state.playback.tune_revision;
    key(&mut rt, Key::Enter);
    assert!(rt.state.playback.tune_revision > tunes);

    for k in [Key::Up, Key::Right, Key::Enter] {
        key(&mut rt, k);
    }
    assert!(!on_home());
    assert!(rt.find("card-0").is_some());
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Escape);
    rt.frame(0.);
    assert!(on_home());
}

#[test]
fn the_tabs_stay_in_place_from_home_through_guide_search_and_interests() {
    fn tabs(rt: &mut Runtime<Guide>, page: &str) -> [[f32; 4]; 5] {
        rt.settle_all();
        HomeTab::ALL.map(|tab| rt.presented(&format!("{page}-tab-{tab:?}")).unwrap().0)
    }
    for (form, size) in [
        (FormFactor::Television, (1920., 1080.)),
        (FormFactor::Desktop, (1366., 768.)),
        (FormFactor::Desktop, (2560., 1440.)),
        (FormFactor::Handheld, (390., 844.)),
        (FormFactor::Handheld, (844., 390.)),
    ] {
        let (mut rt, _dir) = television_with(&[match_on_now()]);
        rt.state.form = form;
        resize(&mut rt, size);
        let expected = tabs(&mut rt, "home");
        click(&mut rt, "home-tab-Guide");
        assert!(!rt.state.home_open());
        assert_eq!(tabs(&mut rt, "guide"), expected, "{size:?}");
        let dock = rt.state.layout.m.dock;
        assert!(rt.state.layout.px(dock[1]) >= expected[0][1] + expected[0][3]);
        click(&mut rt, "guide-tab-Search");
        assert!(rt.state.search.flow.is_open());
        assert_eq!(tabs(&mut rt, "search"), expected, "{size:?}");
        click(&mut rt, "search-tab-Interests");
        assert!(rt.state.interests().is_some() && !rt.state.search.flow.is_open());
        assert_eq!(tabs(&mut rt, "home"), expected, "{size:?}");
        click(&mut rt, "home-tab-Home");
        assert!(rt.state.home_open() && rt.state.interests().is_none());
    }
}

#[test]
fn search_remote_navigation_keeps_the_query_until_a_different_tab_opens() {
    let (mut rt, _dir) = television_with(&[match_on_now()]);
    click(&mut rt, "home-tab-Search");
    rt.paste("Channel");
    rt.frame(0.);
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.search.tab, Some(HomeTab::Search));
    key(&mut rt, Key::Down);
    assert!(rt.state.search.tab.is_none());
    assert_eq!(rt.state.search.flow.term(), "Channel");
    for k in [Key::Up, Key::Left, Key::Enter] {
        key(&mut rt, k);
    }
    assert!(!rt.state.search.flow.is_open() && !rt.state.home_open());
    for k in [Key::Up, Key::Up, Key::Right, Key::Enter] {
        key(&mut rt, k);
    }
    assert!(rt.state.interests().is_some());
}

const ENTER: KeyEvent = KeyEvent {
    key: Key::Enter,
    mods: Mods::NONE,
};

/// Home on a television, with a match and golf on, and the focus on the Interests tab.
fn at_interests() -> (Runtime<Guide>, tempfile::TempDir) {
    at_interests_with(&["Real Madrid ‧ Barcelona", "Golf: Harbour Open"])
}

/// The first event leads Home.
fn at_interests_with(events: &[&str]) -> (Runtime<Guide>, tempfile::TempDir) {
    let started = Local::now() - TimeDelta::minutes(20);
    let (time, day) = (started.format("%H:%M"), started.format("%d/%m"));
    let listing = |event: &&str| format!("{time} {event} Arena SE {day}");
    let listings: Vec<_> = events.iter().map(listing).collect();
    let (mut rt, dir) = television_with(&listings);
    for k in [Key::Up, Key::Right, Key::Right, Key::Right] {
        key(&mut rt, k);
    }
    assert_eq!(largest(&rt), events[0]);
    (rt, dir)
}

fn largest(rt: &Runtime<Guide>) -> &str {
    let home = &rt.state.home.state;
    match home.selected() {
        Some(HomeItem::Event(index)) => &home.events()[index].title,
        other => panic!("an event, not {other:?}"),
    }
}

/// The row with the focus on the Interests page, and what the viewer chose for it.
fn chosen(rt: &Runtime<Guide>) -> (&str, Option<Interest>) {
    let row = rt.state.interests().unwrap().row();
    (
        row.name(Language::English),
        row.interest(rt.state.home.state.taste()),
    )
}

#[test]
fn the_interests_prompt_previews_the_next_remote_action() {
    let (mut rt, _dir) = at_interests();
    key(&mut rt, Key::Enter);
    for (prompt, after) in [
        ("OK to follow", Some(Interest::Follow)),
        ("OK to hide", Some(Interest::Hide)),
        ("OK to restore", None),
    ] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(prompt)),
            "{prompt}"
        );
        key(&mut rt, Key::Enter);
        assert_eq!(chosen(&rt), ("Football", after));
    }
}

#[test]
fn a_choice_on_the_interests_page_changes_home_before_it_is_saved() {
    let (mut rt, _dir) = at_interests();
    key(&mut rt, Key::Enter);
    assert_eq!(chosen(&rt), ("Football", None));
    // Nothing below the page takes the keys.
    let tunes = rt.state.playback.tune_revision;
    rt.update(|s, tx| {
        for _ in 0..2 {
            assert!(s.interests_key(&ENTER, tx));
        }
        // What is saved after the first choice knows nothing of the second.
        let save = s.catalog.watched(vec!["channel".into()], 5);
        s.await_taste(save);
        assert_eq!(s.home.unsaved, 3);
    });
    wait_until(&mut rt, |s| s.home.unsaved < 3);
    assert_eq!(chosen(&rt).1, Some(Interest::Hide));
    assert_eq!(rt.state.playback.tune_revision, tunes);

    key(&mut rt, Key::Escape);
    assert!(rt.find("interests-page").is_none());
    assert_eq!(largest(&rt), "Golf: Harbour Open");
    wait_until(&mut rt, |s| s.home.unsaved == 0);
    assert_eq!(largest(&rt), "Golf: Harbour Open");
    let home = &rt.state.home.state;
    assert_eq!(home.focus(), HomeFocus::Tab(HomeTab::Interests));

    key(&mut rt, Key::Enter);
    assert_eq!(chosen(&rt), ("Football", Some(Interest::Hide)));
}

#[test]
fn a_choice_that_could_not_be_saved_is_taken_back() {
    let (mut rt, dir) = at_interests();
    key(&mut rt, Key::Enter);
    let pending = dir.path().join("private-v1/.guide-preferences.pending");
    std::fs::create_dir(&pending).unwrap();
    rt.update(|s, tx| {
        // Football is followed, then hidden.
        for _ in 0..2 {
            s.interests_key(&ENTER, tx);
        }
        // The viewer goes back before it turns out that they could not be saved.
        s.close_interests(tx);
    });
    assert_eq!(largest(&rt), "Golf: Harbour Open");
    wait_until(&mut rt, |s| s.home.unsaved == 0);
    assert_eq!(largest(&rt), "Real Madrid ‧ Barcelona");
    key(&mut rt, Key::Enter);
    assert_eq!(chosen(&rt).1, None);
    std::fs::remove_dir(&pending).unwrap();
    key(&mut rt, Key::Enter);
    wait_until(&mut rt, |s| s.home.unsaved == 0);
    assert_eq!(chosen(&rt).1, Some(Interest::Follow));
}

#[test]
fn a_team_that_could_not_be_let_go_leads_home_again() {
    let (mut rt, dir) = at_interests_with(&["Real Madrid ‧ Barcelona", "Tappara ‧ HIFK"]);
    let saved = rt.state.catalog.follow_team("Tappara", true);
    assert!(saved.unwrap().blocking_recv().unwrap());
    rt.update(|s, tx| s.show_home(false, tx));
    rt.state.home_catalog();
    rt.update(|s, tx| s.show_home(true, tx));
    // Home keeps its large cards once the viewer has moved.
    key(&mut rt, Key::Up);
    assert_eq!(largest(&rt), "Tappara ‧ HIFK");
    let pending = dir.path().join("private-v1/.guide-preferences.pending");
    std::fs::create_dir(&pending).unwrap();
    rt.update(|s, tx| {
        s.open_interests(tx);
        s.interests_key(&ENTER, tx);
        s.close_interests(tx);
    });
    assert_eq!(largest(&rt), "Real Madrid ‧ Barcelona");
    wait_until(&mut rt, |s| s.home.unsaved == 0);
    assert_eq!(largest(&rt), "Tappara ‧ HIFK");
}

#[test]
fn hiding_everything_leaves_home_open_and_says_why() {
    let (mut rt, _dir) = at_interests();
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
    for _ in 0..2 {
        key(&mut rt, Key::Right);
    }
    while chosen(&rt).0 != "Golf" {
        key(&mut rt, Key::Down);
    }
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Escape);
    assert!(rt.state.home_open());
    assert!(rt.find("home-open-interests").is_some());
    assert_eq!(rt.state.home.state.hidden_events(), 2);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("2 events are hidden"))
    );
    let sports: Vec<_> = rt.state.home.state.hidden_sports().collect();
    assert_eq!(sports.len(), 2);
    assert!(sports.contains(&(sparrow_core::Sport::Football, 1)));
    assert!(sports.contains(&(sparrow_core::Sport::Golf, 1)));
    assert_eq!(rt.state.home.state.focus(), HomeFocus::ShowInterests);
    rt.state.form = FormFactor::Desktop;
    resize(&mut rt, (720., 300.));
    rt.settle_all();
    let [_, top, _, height] = rt.presented("home-open-interests").unwrap().0;
    assert!(top >= 0. && top + height <= 301., "button {top}+{height}");
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.home.state.focus(), HomeFocus::Tab(HomeTab::Home));
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Enter);
    assert!(rt.state.interests().is_some());
    key(&mut rt, Key::Escape);
    click(&mut rt, "home-open-interests");
    assert!(rt.state.interests().is_some());
}

#[test]
fn the_tabs_and_search_work_from_the_interests_page() {
    let (mut rt, _dir) = at_interests();
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Up);
    assert!(rt.state.interests().unwrap().on_tabs());
    // As when the app comes back: the best card of Home is not what the keys are on.
    rt.state.home.state.reset();
    let tunes = rt.state.playback.tune_revision;
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.playback.tune_revision, tunes);
    assert!(!rt.state.interests().unwrap().on_tabs());
    key(&mut rt, Key::Up);
    key(&mut rt, Key::Left);
    key(&mut rt, Key::Enter);
    assert!(rt.state.search.flow.is_open());
    while rt.state.search.flow.is_open() {
        key(&mut rt, Key::Escape);
    }
    assert!(rt.find("interests-page").is_some());
    key(&mut rt, Key::Left);
    key(&mut rt, Key::Enter);
    assert!(!rt.state.home_open());
    rt.update(|s, tx| s.show_home(true, tx));
    assert!(rt.state.interests().is_none(), "Home opens on its own page");
}

#[test]
fn a_search_result_that_plays_leaves_the_interests_page() {
    let (mut rt, _dir) = at_interests();
    key(&mut rt, Key::Enter);
    search(&mut rt, "Harbour");
    let tunes = rt.state.playback.tune_revision;
    let result = search_row(&rt, 0);
    rt.update(|s, tx| s.search_action(result, tx));
    assert!(rt.state.playback.tune_revision > tunes);
    assert!(rt.state.home_open() && rt.state.interests().is_none());
}

#[test]
fn scrolling_one_interests_column_keeps_the_others_in_place() {
    let (mut rt, _dir) = at_interests();
    resize(&mut rt, (1920., 480.));
    key(&mut rt, Key::Enter);
    rt.settle_all();
    let hockey = rt.presented("interest-2-0").unwrap().0;
    let [_, start, _, height] = rt.presented("interests-football").unwrap().0;
    let marker = |rt: &Runtime<Guide>| rt.presented("interests-football-position").unwrap().0;
    let [_, top, _, length] = marker(&rt);
    assert!(top > start && length > 0. && length < height);
    for _ in 0..5 {
        key(&mut rt, Key::Down);
    }
    rt.settle_all();
    // The penultimate row must clear the fade. At the end the fade disappears.
    let [_, y, _, h] = rt.presented("interest-1-5").unwrap().0;
    assert!(y + h + 16. <= start + height + 1.);
    key(&mut rt, Key::Down);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("interests-football").unwrap().1 > 0.);
    let [_, bottom, _, length] = marker(&rt);
    assert!(bottom > top && bottom + length < start + height);
    assert_eq!(chosen(&rt).0, "Allsvenskan");
    let [_, y, _, h] = rt.presented("interest-1-6").unwrap().0;
    assert!(start <= y && y + h <= start + height + 1.);
    assert_eq!(rt.presented("interest-2-0").unwrap().0, hockey);
}

#[test]
fn entering_interests_in_a_short_window_reveals_the_first_setting() {
    let (mut rt, _dir) = at_interests();
    rt.state.form = FormFactor::Desktop;
    resize(&mut rt, (720., 350.));
    key(&mut rt, Key::Enter);
    rt.settle_all();
    let [_, start, _, height] = rt.presented("interests-list").unwrap().0;
    let [_, y, _, h] = rt.presented("interest-1-0").unwrap().0;
    assert!(
        start <= y && y + h <= start + height + 1.,
        "row {y}+{h} in {start}+{height}"
    );
}

#[test]
fn the_focused_interest_stays_visible_when_columns_stack() {
    let (mut rt, _dir) = at_interests();
    rt.state.form = FormFactor::Desktop;
    resize(&mut rt, (1366., 768.));
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Right);
    assert_eq!(rt.state.interests().unwrap().place(), (2, 0));
    resize(&mut rt, (900., 520.));
    let [_, start, _, height] = rt.presented("interests-list").unwrap().0;
    let [_, y, _, h] = rt.presented("interest-2-0").unwrap().0;
    assert!(
        start <= y && y + h <= start + height + 1.,
        "row {y} in {start} + {height}"
    );
}

#[test]
fn a_phone_has_the_interests_below_each_other() {
    let (mut rt, _dir) = at_interests();
    rt.state.form = FormFactor::Handheld;
    for (width, choice) in [(360., Interest::Follow), (375., Interest::Hide)] {
        resize(&mut rt, (width, 780.));
        key(&mut rt, Key::Enter);
        rt.settle_all();
        for tab in HomeTab::ALL {
            let [x, _, w, _] = rt.presented(&format!("home-tab-{tab:?}")).unwrap().0;
            assert!(
                0. <= x && x + w <= width,
                "{tab:?}: {x} to {} of {width}",
                x + w
            );
        }
        let last = {
            let page = rt.state.interests().unwrap();
            let rows = page.sections().map(|(_, rows)| rows.len());
            rows.sum::<usize>()
        };
        for _ in 1..last {
            key(&mut rt, Key::Down);
        }
        rt.settle_all();
        let place = rt.state.interests().unwrap().place();
        assert_eq!(place.0, 3);
        let row = format!("interest-{}-{}", place.0, place.1);
        let [_, y, _, h] = rt.presented(&row).unwrap().0;
        assert!(0. <= y && y + h <= 780., "from {y} to {}", y + h);
        click(&mut rt, &row);
        assert_eq!(chosen(&rt).1, Some(choice));
        key(&mut rt, Key::Escape);
    }
}

fn home_log(rt: &Runtime<Guide>, directory: &tempfile::TempDir) -> Vec<serde_json::Value> {
    let catalog = &rt.state.catalog;
    let logs = catalog.finish_logs();
    catalog.runtime().unwrap().block_on(logs);
    let log = directory.path().join("private-v1/home-log-v1.jsonl");
    let log = std::fs::read_to_string(log).unwrap();
    log.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Each visit in the Home log: its seconds, the last letter and the place of each
/// match that was in view, and the match that was chosen.
fn home_visits(rt: &Runtime<Guide>, directory: &tempfile::TempDir) -> Vec<(u64, String, String)> {
    let log = home_log(rt, directory);
    let visits = log.iter().map(|line| {
        let mut shown: Vec<_> = line["shown"].as_array().unwrap().iter().collect();
        shown.sort_by_key(|item| item["event"]["title"].as_str());
        let letter = |item: &serde_json::Value| {
            let title = item["event"]["title"].as_str().unwrap();
            title.chars().last().unwrap()
        };
        let places = shown
            .iter()
            .map(|item| format!("{}{}", letter(item), item["place"]));
        let chosen = shown.iter().filter(|item| item.get("chosen").is_some());
        (
            line["seconds"].as_u64().unwrap(),
            places.collect::<Vec<_>>().join(" "),
            chosen.map(|item| letter(item)).collect(),
        )
    });
    visits.collect()
}

#[test]
fn home_tracks_remote_scrolling_below_the_featured_matches() {
    let matches: Vec<_> = ('A'..='Z')
        .map(|team| match_on_now().replace("Harbour Town", &format!("Harbour {team}")))
        .collect();
    let (mut rt, _dir) = television_at(&matches, (1920., 970.));
    let marker = |rt: &Runtime<Guide>| rt.presented("home-page-position").unwrap().0;
    let [_, start, _, height] = rt.presented("home-page").unwrap().0;
    let [_, top, _, length] = marker(&rt);
    assert!(top > start && length > 0. && length < height);
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("to watch"))
    );
    for _ in 0..8 {
        key(&mut rt, Key::Down);
    }
    rt.settle_all();
    let [_, bottom, _, length] = marker(&rt);
    assert!(bottom > top && bottom + length < start + height);
}

#[test]
fn a_full_hd_home_shows_the_sixth_live_row_before_scrolling() {
    let matches: Vec<_> = ('A'..='T')
        .map(|team| match_on_now().replace("Harbour Town", &format!("Harbour {team}")))
        .collect();
    let (rt, _dir) = television_at(&matches, (1920., 1080.));
    let [_, y, _, h] = rt.presented("home-Live-19").unwrap().0;
    assert!(y > 0. && y + h <= 1080., "last row from {y} to {}", y + h);
    assert_eq!(rt.scroll_offset_f64("home-page").unwrap().1, 0.);
}

#[test]
fn each_visit_to_home_is_logged_with_what_was_in_view_and_what_was_chosen() {
    fn act(rt: &mut Runtime<Guide>, act: impl FnOnce(&mut Guide, &mut Tx)) {
        rt.update(act);
        // Rune says in the next frame what this one brought into view.
        rt.frame(0.);
        rt.frame(0.);
    }
    let started = Local::now() - TimeDelta::minutes(20);
    let (time, day) = (started.format("%H:%M"), started.format("%d/%m"));
    let matches: Vec<_> = ('A'..='Z')
        .map(|team| format!("{time} Harbour {team} ‧ Coast {team} Arena SE {day}"))
        .collect();
    // Keep the sixth row below the fold until the viewer scrolls.
    let (mut rt, directory) = television_at(&matches, (1920., 970.));
    rt.window_focus(true);

    // The first match ends, so one more comes into view at the bottom.
    act(&mut rt, |_, _| {});
    rt.frame(3.);
    act(&mut rt, |s, _| {
        let events = s.home.state.events()[1..].to_vec();
        let generation = s.screen.generation().unwrap();
        s.home.state.set_events(generation, events);
    });
    rt.frame(1.);
    act(&mut rt, |s, tx| s.show_home(false, tx));
    rt.frame(100.);

    act(&mut rt, |s, tx| s.show_home(true, tx));
    rt.frame(1.);
    for _ in 0..6 {
        key(&mut rt, Key::Down);
    }
    key(&mut rt, Key::Enter);
    // Search is over Home before two seconds have gone.
    act(&mut rt, |s, tx| s.open_search(tx));
    rt.frame(100.);
    key(&mut rt, Key::Escape);
    key(&mut rt, Key::Escape);
    assert!(!rt.state.search.flow.is_open());

    act(&mut rt, |s, tx| s.show_home(false, tx));
    act(&mut rt, |s, tx| s.show_home(true, tx));
    rt.frame(3.);
    rt.set_live_visible(false);
    rt.frame(100.);
    rt.set_live_visible(true);
    rt.frame(5.);
    // As in picture-in-picture, where the window stays visible.
    rt.window_focus(false);
    rt.frame(100.);
    rt.window_focus(true);
    rt.frame(6.);
    // As when the app quits.
    rt.update(|s, tx| s.end_home_visit(tx));

    // The page has room for three cards and five rows of three.
    let first = "A0 B1 C2 D3 E4 F5 G6 H7 I8 J9 K10 L11 M12 N13 O14 P15 Q16 R17 S17";
    let later = "B0 C1 D2 E3 F4 G5 H6 I7 J8 K9 L10 M11 N12 O13 P14 Q15 R16 S17";
    let scrolled = format!("{later} T18 U19");
    let visit = |seconds, shown: &str, chosen: &str| (seconds, shown.into(), chosen.into());
    assert_eq!(
        home_visits(&rt, &directory),
        [
            visit(4, first, ""),
            visit(1, &scrolled, "T"),
            visit(3, later, ""),
            visit(5, later, ""),
            visit(6, later, ""),
        ]
    );
}

#[test]
fn a_visit_to_home_goes_on_in_another_layout_and_after_a_choice() {
    let (mut guide, directory) = seeded(None);
    guide.prepare_snapshot().unwrap();
    let other = guide.screen.families()[1].variants()[0]
        .channel()
        .id()
        .clone();
    let watched = guide.screen.families()[0].variants()[0].channel().id();
    let habits = guide.home.state.habits(watched);
    let saved = guide.catalog.watched(habits, 30).unwrap();
    assert!(saved.blocking_recv().unwrap());
    let now = guide.now;
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.set_wall_time(now.into());
    rt.update(|s, _| {
        s.home.state.set_taste(s.catalog.taste());
        s.read_home();
    });
    wait_until(&mut rt, |s| !s.home.state.channels().is_empty());
    rt.update(|s, tx| s.show_home(true, tx));
    rt.frame(0.);
    rt.frame(0.);

    rt.frame(3.);
    resize(&mut rt, (420., 800.));
    let title = |s: &Guide| {
        let programme = s.home.state.channels()[0].programme.as_ref();
        programme.map(|programme| programme.title().to_owned())
    };
    assert_eq!(title(&rt.state).as_deref(), Some("On air"));
    // The next Programme begins, and then the viewer presses Watch.
    rt.frame(11. * 60.);
    wait_until(&mut rt, |s| title(s).as_deref() != Some("On air"));
    rt.update(|s, tx| {
        let card = HomeItem::Channel(0);
        s.press_home(HomeFocus::Card(card), tx);
        // An event can offer more than one Channel to choose.
        s.note_home_choice(card, &other, tx);
        s.note_home_choice(card, &other, tx);
    });
    rt.frame(60.);
    rt.update(|s, tx| s.end_home_visit(tx));

    let visits = home_log(&rt, &directory);
    assert_eq!(visits.len(), 1);
    assert_eq!(visits[0]["seconds"], 3 + 12 * 60);
    let shown = visits[0]["shown"].as_array().unwrap().iter().map(|item| {
        let title = item["programme"]["title"].as_str().unwrap();
        (title, item["chosen"].as_array().map(Vec::len))
    });
    assert!(shown.eq([("On air", None), ("Åska över Öresund 0", Some(2))]));
}

#[test]
fn television_held_center_does_not_submit_and_back_blurs_before_closing_search() {
    let (mut rt, _dir) = television();
    let catalog = Arc::clone(&rt.state.catalog);
    for k in [Key::Up, Key::Up, Key::Enter] {
        key(&mut rt, k);
    }
    rt.frame(0.);
    rt.repeat_key(KeyEvent::from(Key::Enter));
    rt.frame(0.);
    assert!(catalog.guide_diagnostics().1.editor_open);
    rt.ime(rune::Ime::Commit("fixture".into()));
    rt.frame(0.);
    key(&mut rt, Key::Escape);
    rt.frame(0.);
    assert!(!catalog.guide_diagnostics().1.editor_open);
    assert!(catalog.guide_diagnostics().1.search_open);
    key(&mut rt, Key::Escape);
    rt.frame(0.);
    assert!(!catalog.guide_diagnostics().1.search_open);
    assert_eq!(catalog.guide_diagnostics().0.focus, "Search");
    key(&mut rt, Key::Escape);
    assert_eq!(catalog.guide_diagnostics().0.focus, "Channel");
}

#[test]
fn television_setup_keeps_the_secure_field_above_the_keyboard_and_commits_next() {
    let (mut rt, _dir) = fresh();
    rt.state.form = FormFactor::Television;
    resize(&mut rt, (960., 540.));
    key(&mut rt, Key::Enter);
    rt.set_keyboard_inset(390.);
    rt.frame(0.);
    rt.settle_all();
    let (_, y) = rt.find("source-editor").unwrap();
    assert!(y > 0. && y < 150.);
    key(&mut rt, Key::Text("private".into()));
    key(&mut rt, Key::Tab);
    assert!(rt.state.source.editor.is_none());
    assert!(rt.state.source.draft().has_m3u);
    assert!(!rt.accessibility_json().to_string().contains("private"));
}

/// The catalog cache is written in the background. A background refresh waits for it.
fn flush_catalog_cache(catalog: &Catalog, directory: &tempfile::TempDir) {
    use sparrow_core::{BackgroundRefreshCancel, BackgroundRefreshResult, CacheFlushOutcome};
    let settled =
        catalog.run_background_refresh(directory.path().to_owned(), BackgroundRefreshCancel::new());
    assert!(
        matches!(
            settled,
            BackgroundRefreshResult::SkippedFresh {
                cache_flush: CacheFlushOutcome::Verified,
                ..
            }
        ),
        "the warm session must leave a catalog cache behind: {settled:?}"
    );
}

/// Opens the cached catalog again, as when the app starts.
fn cold_launch(directory: &tempfile::TempDir) -> Arc<Catalog> {
    // Startup hydration and the Guide each read the clock, and the hydrated page only fits the
    // half-hour window it was read for. Start clear of the boundary so both see the same one.
    let into_window = Local::now().time().num_seconds_from_midnight() % 1800;
    if into_window >= 1790 {
        std::thread::sleep(Duration::from_secs((1800 - into_window).into()));
    }
    let cold = Arc::new(Catalog::new(None));
    cold.start(directory.path().to_owned(), FormFactor::Television);
    cold.set_active(HOST, true);
    let mut updates = cold.subscribe();
    cold.runtime().unwrap().block_on(async {
        let ready = updates.wait_for(|p| {
            assert!(
                matches!(p.phase(), Phase::Starting | Phase::Ready),
                "the cold launch must open the cached catalog: {:?}",
                p.phase()
            );
            p.phase() == Phase::Ready && p.activation(HOST).is_some()
        });
        tokio::time::timeout(Duration::from_secs(30), ready)
            .await
            .expect("the cold launch must become ready")
            .unwrap();
    });
    assert_eq!(
        cold.bootstrap_diagnostics().cache_hit,
        Some(true),
        "the cold launch must start from the catalog cache"
    );
    cold
}

#[test]
fn a_cached_launch_with_a_match_on_draws_home_in_the_first_frame() {
    let (guide, directory) = seeded_with(None, &[match_on_now()]);
    flush_catalog_cache(&guide.catalog, &directory);
    drop(guide);

    let guide = Guide::for_host(
        cold_launch(&directory),
        None,
        SIZE,
        HOST,
        FormFactor::Television,
    );
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    assert!(rt.find("opening").is_none());
    assert!(rt.find("home-Live-0").is_some());
    assert!(rt.find("card-0").is_none(), "the Guide never flashes by");
}

#[test]
fn a_cached_launch_after_the_last_match_waits_for_the_watched_channels() {
    let (mut guide, directory) = seeded_with(None, &[match_since(TimeDelta::days(1))]);
    guide.prepare_snapshot().unwrap();
    let watched = guide.screen.families()[0].variants()[0].channel().id();
    let habits = guide.home.state.habits(watched);
    let saved = guide.catalog.watched(habits, 30).unwrap();
    assert!(saved.blocking_recv().unwrap());
    flush_catalog_cache(&guide.catalog, &directory);
    drop(guide);

    let guide = Guide::for_host(
        cold_launch(&directory),
        None,
        SIZE,
        HOST,
        FormFactor::Television,
    );
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    assert!(rt.find("card-0").is_none(), "the Guide never flashes by");
    wait_until(&mut rt, Guide::home_open);
    assert!(rt.find("home-Channels-0").is_some());
}

#[test]
fn only_the_television_covers_the_default_backdrop() {
    let mut guide = Guide::new(Arc::new(Catalog::new(None)), Pixels::new(), SIZE);
    for (form, solid) in [
        (FormFactor::Television, true),
        (FormFactor::Desktop, false),
        (FormFactor::Handheld, false),
    ] {
        guide.form = form;
        assert_eq!(guide.solid_board(), solid, "{form:?}");
    }
}

#[test]
fn cold_cached_launch_hydrates_frame_one_atomically_without_splash_or_dwell() {
    use sparrow_installed_catalog::GuideBackdrop;

    let directory = tempfile::tempdir().unwrap();
    // 8x8 vivid magenta PNG so `dominant_hue` yields a concrete ChannelTint hue.
    const LOGO_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 8, 8, 6,
        0, 0, 0, 196, 15, 190, 139, 0, 0, 0, 22, 73, 68, 65, 84, 120, 156, 99, 188, 163, 177, 229,
        63, 3, 30, 192, 132, 79, 114, 248, 40, 0, 0, 206, 218, 2, 199, 150, 34, 112, 46, 0, 0, 0,
        0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let logo_url: String;

    // 1. Seed a catalog + cache channel 1's icon on disk + enable ChannelTint.
    {
        let catalog = Arc::new(Catalog::new(None));
        catalog.start(directory.path().to_owned(), FormFactor::Television);
        let worker = catalog.runtime().unwrap();
        let listener = worker.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        logo_url = format!("{origin}/logo1.png");
        let mut channels = String::from("#EXTM3U\n");
        for i in 1usize..=20 {
            let logo = if i == 1 {
                format!(r#" tvg-logo="{logo_url}""#)
            } else {
                String::new()
            };
            writeln!(
                channels,
                "#EXTINF:-1 tvg-id=\"c{i}\"{logo} group-title=\"Local {:02}\",Channel {i}\n{origin}/{i}.ts",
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
            stamp(now + TimeDelta::minutes(20))
        );
        worker.spawn(serve(listener, move |path| match path {
            "/guide.xml" => ("application/xml", epg.clone().into()),
            "/logo1.png" => ("image/png", LOGO_PNG.into()),
            _ => ("text/plain", channels.clone().into()),
        }));
        let ready = catalog
            .seed_fixture(
                format!("{origin}/catalog.m3u"),
                format!("{origin}/guide.xml"),
            )
            .unwrap();
        assert!(ready.blocking_recv().unwrap());
        flush_catalog_cache(&catalog, &directory);
        assert!(
            catalog
                .save_backdrop(GuideBackdrop::ChannelTint)
                .unwrap()
                .blocking_recv()
                .unwrap()
        );
        catalog.set_active(HOST, true);
        let mut warm_guide = Guide::for_host(
            Arc::clone(&catalog),
            None,
            (960., 540.),
            HOST,
            FormFactor::Television,
        );
        warm_guide.prepare_snapshot().unwrap();
        // Verify icon was written to DiskCache before closing the warm session.
        let disk = catalog.icon_cache().unwrap();
        assert!(disk.load(&logo_url).is_some());
    }

    // 2. Cold launch on the same directory with ZERO network server running.
    let cold = cold_launch(&directory);

    // 3. Open Guide and render Frame 1 at t=0 without prepare_snapshot() or dwell.
    let guide = Guide::for_host(cold, None, (960., 540.), HOST, FormFactor::Television);
    let mut rt = guide.app().headless_runtime((960., 540.), Env::default());
    rt.frame(0.);

    assert!(
        rt.find("opening").is_none(),
        "cached cold launch must never show the splash screen"
    );
    assert!(
        rt.find("card-0").is_some(),
        "Frame 1 must already render channel cards"
    );
    assert!(
        !rt.state.screen.groups().is_empty(),
        "Frame 1 must already populate the group lane with zero layout shift"
    );
    assert_eq!(
        rt.state.band.description.as_deref(),
        Some("Åland today"),
        "Frame 1 must already hydrate the hero description without 300ms dwell"
    );
    let first_icon = guide_view::channel_icon::family_icon(&rt.state.screen.families()[0])
        .expect("channel 1 has an icon");
    assert!(
        rt.state.icons.get(first_icon).is_some(),
        "Frame 1 must already have disk-cached icons loaded"
    );
    assert!(
        rt.state.band.tint.is_some(),
        "Frame 1 must already apply ChannelTint without 380ms dwell"
    );

    // 4. Immediate D-pad Right on Frame 1 moves focus to Channel 2 (instant TTI).
    key(&mut rt, Key::Right);
    assert_eq!(
        rt.state.screen.focus(),
        ScreenFocus::Board(NowFocus::Channel(1))
    );
}
