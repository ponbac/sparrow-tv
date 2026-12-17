use super::*;
use chrono::{TimeDelta, Timelike};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use sparrow_tv_guide::{PageStatus, guide_screen::ScreenFocus};
use std::fmt::Write;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

pub(super) fn seeded(
    host: Option<Arc<dyn sparrow_guide_session::PlaybackHost>>,
) -> (Guide, tempfile::TempDir) {
    let channels: Vec<_> = (1usize..=160)
        .map(|i| {
            (
                format!("Local {:02}", i.div_ceil(5)),
                format!("Channel {i}"),
            )
        })
        .collect();
    let now = Local::now()
        .to_utc()
        .with_second(0)
        .unwrap()
        .with_nanosecond(0)
        .unwrap();
    let stamp = |t: DateTime<chrono::Utc>| t.format("%Y%m%d%H%M%S +0000").to_string();
    let mut programmes = format!(
        r#"<programme start="{}" stop="{}" channel="c1"><title>On air</title><desc>Åland today</desc></programme>"#,
        stamp(now - TimeDelta::minutes(10)),
        stamp(now + TimeDelta::minutes(10))
    );
    for i in 0..6 {
        write!(programmes, r#"<programme start="{}" stop="{}" channel="c1"><title>Åska över Öresund {i}</title></programme>"#,
            stamp(now + TimeDelta::minutes(10+30*i)),
            stamp(now + TimeDelta::minutes(40+30*i))).unwrap();
    }
    let (catalog, directory) = started(host, &channels, &programmes);
    (Guide::new(catalog, Pixels::new(), SIZE), directory)
}

/// An active catalog that holds `channels`, as Channel Group and name.
fn started(
    host: Option<Arc<dyn sparrow_guide_session::PlaybackHost>>,
    channels: &[(String, String)],
    programmes: &str,
) -> (Arc<Catalog>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let catalog = Arc::new(Catalog::new(host));
    catalog.start(directory.path().to_owned());
    load(&catalog, channels, programmes);
    catalog.set_active(HOST, true);
    (catalog, directory)
}

/// Replaces what the catalog holds with `channels`, the first of which has
/// `programmes`. A refresh later gets the same again, as a new generation.
fn load(catalog: &Catalog, channels: &[(String, String)], programmes: &str) {
    let worker = catalog.runtime().unwrap();
    let listener = worker.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut m3u = String::from("#EXTM3U\n");
    for (i, (group, name)) in (1..).zip(channels) {
        writeln!(
            m3u,
            "#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"{group}\",{name}\n{origin}/{i}.ts"
        )
        .unwrap();
    }
    let epg = format!(
        r#"<tv><channel id="c1"><display-name>Channel 1</display-name></channel>{programmes}</tv>"#
    );
    worker.spawn(async move {
        let mut served = 0;
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut request)
                .await
                .unwrap();
            let body = if request.contains("/guide.xml") {
                format!("{epg}<!-- {served} -->")
            } else {
                m3u.clone()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
            served += 1;
        }
    });
    let ready = catalog
        .seed_fixture(
            format!("{origin}/catalog.m3u"),
            format!("{origin}/guide.xml"),
        )
        .unwrap();
    assert!(ready.blocking_recv().unwrap());
}

/// The app on the Guide, its focused Programme's description read.
fn open() -> (Runtime<Guide>, tempfile::TempDir) {
    let (mut guide, directory) = seeded(None);
    guide.show(Shown::Guide, 0.);
    (runtime(guide, SIZE), directory)
}

/// The app as it opens: on Home.
fn open_home() -> (Runtime<Guide>, tempfile::TempDir) {
    let (guide, directory) = seeded(None);
    (runtime(guide, SIZE), directory)
}

fn runtime(mut guide: Guide, size: (f32, f32)) -> Runtime<Guide> {
    let now = guide
        .now
        .with_second(0)
        .unwrap()
        .with_nanosecond(0)
        .unwrap();
    guide.prepare_snapshot().unwrap();
    let mut rt = headless(guide, size);
    rt.set_wall_time(now.into());
    rt.frame(0.);
    rt.settle_all();
    rt
}

std::thread_local! {
    /// Whether the last key came to the Guide, after everything on screen, and
    /// the Guide left it too.
    static LEFT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn headless(guide: Guide, size: (f32, f32)) -> Runtime<Guide> {
    let app = guide.app_with(|s, event, tx| {
        let used = s.key(event, tx);
        LEFT.set(!used);
        used
    });
    app.strict_keys(true).headless_runtime(size, Env::default())
}

/// A key goes down and comes up.
fn key(rt: &mut Runtime<Guide>, key: Key) {
    rt.key(KeyEvent::from(key.clone()));
    rt.frame(1. / 60.);
    rt.key_up(KeyEvent::from(key));
    rt.frame(1. / 60.);
}

/// Deliver what the catalog sends until `done`.
fn until(rt: &mut Runtime<Guide>, done: impl Fn(&Guide) -> bool) {
    while !done(&rt.state) {
        // Only bounds a hang: the first request of a run waits 5 s by itself.
        let msg = rt
            .state
            .inbox
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
}

/// Whether the sections of the Sources sheet hold what the device keeps, after
/// which its controls stay as they are.
fn sections_are_read(s: &Guide) -> bool {
    s.clear_history_control().enabled()
        && !matches!(s.follows, FollowsState::Loading)
        && s.hub.status() != sparrow_hub_client::HubStatus::Loading
}

mod follow_sync;
mod home;
mod hub;
mod received;
mod share;
mod sport;
mod watch_history;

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
        TvPauseCause, TvPlaybackFailure, TvPlaybackPhase as Phase, TvPlaybackSnapshot, TvTuneTarget,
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
        assert_ne!(
            rt.state.search.flow.state().view(),
            sparrow_tv_guide::search::SearchView::Closed
        );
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
        assert_eq!(rt.state.catalog.guide_diagnostics().0.focus, Some("Dock"));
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
        use sparrow_installed_playback::tv::TvRecoveryFrame;
        let (mut rt, _dir) = television();
        let mut state = snapshot(&rt, false);
        publish(&mut rt, &state);
        rt.state.picture_sample(Arc::new(TvRecoveryFrame {
            width: 4,
            height: 3,
            bgra: vec![180; 48],
        }));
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
        let [x, y, w, _] = rect(&rt, "search-overlay");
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
        assert_eq!(
            rt.state.search.flow.state().view(),
            sparrow_tv_guide::search::SearchView::Closed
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
    while rt.state.search.flow.state().status() == SearchStatus::Loading {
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
    assert_eq!(rt.state.search.flow.state().programmes().len(), 1);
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
    rt.settle_all();
    let (x, y) = rt.find("search-Channel(1)").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -220.).at(x, y));
    rt.frame(0.);
    rt.settle_all();
    assert!(rt.scroll_offset_f64("search-desk-list").unwrap().1 > 100.);
    assert_eq!(rt.state.screen.scroll_offset(), 0.);
    key(&mut rt, Key::Down);
    assert!(rt.find("search-Channel(2)").is_some());
    assert!(rt.scroll_offset_f64("search-desk-list").unwrap().1 < 100.);
    let count = rt.state.search.flow.state().channels().len();
    assert!(rt.state.search.flow.state().has_more());
    for _ in 0..count {
        key(&mut rt, Key::Down);
    }
    assert!(rt.scroll_offset_f64("search-desk-list").unwrap().1 > 100.);
    while rt.state.search.flow.state().loading_more() {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        rt.state.sender.send(msg);
        rt.frame(0.);
    }
    assert!(rt.state.search.flow.state().channels().len() > count);
    assert!(rt.state.search.visible.end > count);
    rt.pointer_down(5., 5.);
    rt.pointer_up(5., 5.);
    rt.frame(0.);
    assert_eq!(rt.state.search.flow.state().view(), SearchView::Closed);
}

#[test]
fn clearing_search_cancels_the_pending_query_and_reopens_empty() {
    use sparrow_tv_guide::search::{SEARCH_DEBOUNCE, SearchStatus, SearchView};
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

fn fresh() -> (Runtime<Guide>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(directory.path().to_owned());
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
    until(&mut rt, sections_are_read);
    for k in [Key::Up, Key::Up, Key::Right, Key::Enter] {
        key(&mut rt, k);
    }
    assert!(rt.find("sources").is_some());
    let down = |rt: &mut Runtime<Guide>, expected| {
        key(rt, Key::Down);
        assert_eq!(rt.state.source.sheet.as_ref().unwrap().focus, expected);
    };
    for focus in [
        Backdrop,
        Ambient,
        ClearHistory,
        SeeFollows,
        HubSetUp,
        Refresh,
        Diagnostics,
    ] {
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
    assert_eq!(
        rt.state.source.sheet.as_ref().unwrap().copy.label("Copied"),
        "Copied"
    );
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
    until(&mut rt, sections_are_read);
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
    for _ in 0..6 {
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
        SourceFocus::Ambient
    );
}

#[test]
fn failed_first_page_retries_from_the_loading_screen() {
    let (mut guide, _dir) = seeded(None);
    guide.show(Shown::Guide, 0.);
    let request = loop {
        let msg = guide.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        if let Message::Guide(request, _) = msg {
            break request;
        }
        guide.apply(msg, 0.);
    };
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
fn failed_desk_read_retries_the_same_search() {
    use sparrow_tv_guide::search::SearchStatus;
    let (mut rt, _dir) = open();
    key(&mut rt, Key::Text("/".into()));
    rt.paste("Channel");
    rt.frame(0.);
    wait_for_search(&mut rt);
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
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
    assert!(rt.find("search-Channel(1)").is_some());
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
    assert!(matches!(commands.try_recv(), Ok(UpdateCommand::Start)));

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
            message: "Download failed",
        }),
        Some(UpdateCommand::Start)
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
        guide.show(Shown::Guide, 0.);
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
    let (first, dir) = seeded(None);
    let catalog = Arc::clone(&first.catalog);
    drop(first);
    let mut guide = Guide::for_host(catalog, None, SIZE, HOST, FormFactor::Television);
    guide.prepare_snapshot().unwrap();
    guide.show(Shown::Guide, 0.);
    let mut rt = guide.app().headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    rt.settle_all();
    (rt, dir)
}

#[test]
fn television_held_center_does_not_submit_and_back_blurs_before_closing_search() {
    use sparrow_tv_guide::search::SearchView;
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
    assert_ne!(catalog.guide_diagnostics().1.search, SearchView::Closed);
    key(&mut rt, Key::Escape);
    rt.frame(0.);
    assert_eq!(catalog.guide_diagnostics().1.search, SearchView::Closed);
    assert_eq!(catalog.guide_diagnostics().0.focus, Some("Search"));
    key(&mut rt, Key::Escape);
    assert_eq!(catalog.guide_diagnostics().0.focus, Some("Channel"));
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
