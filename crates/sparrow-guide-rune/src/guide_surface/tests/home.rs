use super::*;
use chrono::NaiveTime;
use guide_view::{
    carrier_sheet::{chip_key, entry_key},
    home::card_key,
};
use rune::TouchPhase::{Ended, Moved, Started};
use sparrow_core::ChannelId;
use sparrow_guide_session::PlaybackHost;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::{
    tv::{
        TvPlaybackCommand as Command, TvPlaybackFailure, TvPlaybackPhase as Phase,
        TvPlaybackRunner, TvPlaybackSnapshot, TvTuneTarget,
    },
    watch_history::ViewingSignals,
};
use sparrow_tv_guide::{
    guide_screen::ToolbarFocus,
    home::{ChannelCard, EventCard, HomeCard, HomeFocus, HomeHistory, HomeRow, HomeState, Viewed},
    search::SearchView,
};
use std::sync::Mutex;

mod follows;

const ORBIT: &str = "Orbit Play XYZ SE";
const TIDE: &str = "Tidecast XYZ SE";
const DESKTOP: (f32, f32) = (1280., 720.);
const TV: (f32, f32) = (1920., 1080.);
const PORTRAIT: (f32, f32) = (412., 915.);
const LANDSCAPE: (f32, f32) = (915., 412.);
const NEXT: HomeRow = HomeRow::NextUp;
const FIRST: HomeFocus = card(0);
const SECOND: HomeFocus = card(1);
const WATCHED: HomeFocus = HomeFocus::Card {
    row: HomeRow::Watched,
    index: 0,
};
const MORE: HomeFocus = HomeFocus::More {
    row: NEXT,
    index: 0,
};

const fn card(index: usize) -> HomeFocus {
    HomeFocus::Card { row: NEXT, index }
}

/// An Event Channel's name, for a match `minutes` from now.
fn event(home: &str, away: &str, minutes: i64) -> String {
    event_from(Local::now(), home, away, minutes)
}

fn event_from(now: DateTime<Local>, home: &str, away: &str, minutes: i64) -> String {
    let now = now.to_utc().with_second(0).unwrap();
    let starts = now + TimeDelta::minutes(minutes);
    format!(
        "NEXT | {home} VS {away} | {} UTC",
        starts.format("%a %d %b %H:%M")
    )
}

fn channels(listed: &[(&str, String)]) -> Vec<(String, String)> {
    (listed.iter())
        .map(|(group, name)| ((*group).to_owned(), name.clone()))
        .collect()
}

/// Two Events in Next up; the first is on two services.
fn events() -> Vec<(String, String)> {
    channels(&[
        (ORBIT, event("Alpha FC", "Beta United", 5)),
        (TIDE, event("Alpha FC", "Beta United", 5)),
        (ORBIT, event("Gamma FC", "Delta United", 10)),
    ])
}

/// Six Events in Next up, more than one window shows, one started and one
/// Later.
fn three_rows() -> Vec<(String, String)> {
    let mut listed: Vec<_> = (0..6)
        .map(|i| (ORBIT, event(&format!("Team{i} FC"), "Rival FC", 5 + i)))
        .collect();
    listed.push((ORBIT, event("Early FC", "Rival FC", -10)));
    listed.push((ORBIT, event("Late FC", "Rival FC", 180)));
    channels(&listed)
}

/// One Event on one service, in each of `qualities`, each with its own start.
fn one_service(qualities: &[&str]) -> Vec<(String, String)> {
    let names = (5..).zip(qualities).map(|(minutes, quality)| {
        event("Alpha FC", "Beta United", minutes).replacen("| ", &format!("| {quality}"), 1)
    });
    channels(&names.map(|name| (ORBIT, name)).collect::<Vec<_>>())
}

const SERVICES: usize = 20;

/// Two Events in Next up, each on more services than the Carrier sheet shows.
fn many_services() -> Vec<(String, String)> {
    [("Alpha FC", 5), ("Gamma FC", 6)]
        .into_iter()
        .flat_map(|(home, minutes)| {
            (0..SERVICES).map(move |service| {
                let group = format!("Service{service} XYZ SE");
                (group, event(home, "Rival FC", minutes))
            })
        })
        .collect()
}

/// A host without a player, which hands the test what the player would get.
struct TakesCommands(Mutex<Option<mpsc::Sender<Command>>>);

impl PlaybackHost for TakesCommands {
    fn start(&self, _: &InstalledCatalog) -> Option<(TvPlaybackRunner, Option<ViewingSignals>)> {
        let sent = self.0.lock().unwrap().take()?;
        let (runner, mut commands) = TvPlaybackRunner::taking_commands();
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                // The catalog waits for the player to take this one.
                if !matches!(command, Command::HostVisibility { .. }) {
                    sent.send(command).ok();
                }
            }
        });
        Some((runner, None))
    }
}

/// Whether a read or a lookup has yet to put its answer in the inbox: each
/// holds the inbox until it has, as the lasting observers always do.
fn awaits_an_answer(s: &Guide) -> bool {
    let lasting = 1 + s.observers.len() + usize::from(s.playback_updates.is_some());
    Arc::strong_count(&s.sender.1) > lasting
}

pub(super) fn wait_for_answers(s: &Guide) {
    wait_until(|| !awaits_an_answer(s));
}

/// Waits for what another thread does, which no frame shows.
#[track_caller]
fn wait_until(done: impl Fn() -> bool) {
    let started = rune::time::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Home {
    rt: Runtime<Guide>,
    commands: mpsc::Receiver<Command>,
    _directory: tempfile::TempDir,
}

fn home(form: FormFactor, size: (f32, f32), channels: &[(String, String)]) -> Home {
    home_with_guide(form, size, channels, "")
}

/// [`home`] with an XMLTV guide's Channels and Programmes.
fn home_with_guide(
    form: FormFactor,
    size: (f32, f32),
    channels: &[(String, String)],
    xmltv: &str,
) -> Home {
    home_at(Local::now(), form, size, channels, xmltv)
}

/// [`home_with_guide`] where the app's clock reads `now`.
fn home_at(
    now: DateTime<Local>,
    form: FormFactor,
    size: (f32, f32),
    channels: &[(String, String)],
    xmltv: &str,
) -> Home {
    let (sent, commands) = mpsc::channel();
    let host = TakesCommands(Mutex::new(Some(sent)));
    let (catalog, directory) = started(Some(Arc::new(host)), channels, xmltv);
    let mut guide = Guide::for_host(catalog, None, size, HOST, form);
    guide.now = now.fixed_offset();
    guide.home.set_clock(now.to_utc(), *guide.now.offset());
    let mut rt = runtime(guide, size);
    until(&mut rt, |s| s.home.state() != HomeState::Loading);
    draw(&mut rt);
    Home {
        rt,
        commands,
        _directory: directory,
    }
}

/// Draws the state a test left and lets its motion finish.
fn draw(rt: &mut Runtime<Guide>) {
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
}

/// Back, which the host delivers as Escape. False means nothing took it and
/// the host leaves the app.
fn back(rt: &mut Runtime<Guide>) -> bool {
    LEFT.set(false);
    rt.key(KeyEvent::from(Key::Escape));
    draw(rt);
    let left = LEFT.get();
    // Rune's own turn comes after the Guide's, and takes Escape from a focus.
    assert!(!left || rt.elements().iter().all(|element| !element.focused));
    !left
}

impl Home {
    fn card(&self, index: usize) -> &EventCard {
        let card = self.rt.state.home.card(NEXT, index);
        card.and_then(HomeCard::event).unwrap()
    }

    /// The first service's Channel of the card at `index`.
    fn channel(&self, index: usize) -> ChannelId {
        let member = &self.card(index).entries()[0].members()[0];
        member.channel().id().clone()
    }

    fn key_of(&self, index: usize) -> String {
        self.key_at(NEXT, index)
    }

    fn key_at(&self, row: HomeRow, index: usize) -> String {
        let home = &self.rt.state.home;
        card_key(home, home.card(row, index).unwrap())
    }

    /// Watch History names the ordinary Channel `name` in `group`, which
    /// Watched before finds through the catalog worker.
    fn watch(&mut self, group: &str, name: &str) {
        self.watch_all(&[(group, name)]);
    }

    fn watch_all(&mut self, watched: &[(&str, &str)]) {
        let viewed = watched.iter().map(|&(group, name)| Viewed {
            ended_at: Local::now().to_utc(),
            watched_seconds: 1_800,
            group: group.to_owned(),
            name: name.to_owned(),
            subject: None,
        });
        let home = &mut self.rt.state.home;
        home.set_history(HomeHistory::Ready(viewed.collect()));
        let clock = self.rt.clock();
        self.rt.state.dispatch_home_reads(clock);
        until(&mut self.rt, |s| s.home.card(HomeRow::Watched, 0).is_some());
        draw(&mut self.rt);
    }

    /// The first Watched before card.
    fn watched(&self) -> &ChannelCard {
        let card = self.rt.state.home.card(HomeRow::Watched, 0);
        card.and_then(HomeCard::channel).unwrap()
    }

    fn says(&self, text: &str) -> bool {
        (self.rt.elements().iter()).any(|e| e.text.as_deref() == Some(text))
    }

    fn focus(&self) -> HomeFocus {
        self.rt.state.home.focus()
    }

    fn set_focus(&mut self, focus: HomeFocus) {
        assert!(self.rt.state.home.set_focus(focus));
        draw(&mut self.rt);
    }

    fn keys(&mut self, keys: impl IntoIterator<Item = Key>) {
        for k in keys {
            key(&mut self.rt, k);
        }
        draw(&mut self.rt);
    }

    fn publish(&mut self, channel: &ChannelId, phase: Phase, fullscreen: bool) {
        let mut state = TvPlaybackSnapshot {
            selected: Some(TvTuneTarget::new(channel.clone(), 1)),
            phase,
            ..Default::default()
        };
        state.controls.fullscreen = fullscreen;
        self.rt.state.sender.send(Message::Playback(
            self.rt.state.activation.unwrap(),
            Box::new(state),
        ));
        draw(&mut self.rt);
    }

    /// Plays the second card in the dock and focuses the dock.
    fn dock(&mut self) {
        let channel = self.channel(1);
        self.publish(&channel, Phase::Playing, false);
        self.enter_dock();
    }

    fn enter_dock(&mut self) {
        let first = self.rt.state.toolbar().first();
        assert!(self.rt.state.set_toolbar_focus(first));
        self.keys([Key::Left]);
        assert!(self.rt.state.playback.dock_focus, "Left of the toolbar");
    }

    /// Opens the Carrier sheet of the card at `index` from its "+N".
    fn choose(&mut self, index: usize) {
        self.set_focus(HomeFocus::More { row: NEXT, index });
        self.keys([Key::Enter]);
        assert!(self.rt.state.choosing_carrier());
    }

    fn chosen(&self) -> Option<(usize, usize)> {
        let (chooser, card) = self.rt.state.home.chooser().unwrap();
        chooser.position(card)
    }

    /// What the player was sent, once it got something.
    fn sent(&mut self) -> Vec<Command> {
        for _ in 0..400 {
            let sent = self.sent_by_now();
            if !sent.is_empty() {
                return sent;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the player got no command");
    }

    /// Nothing reaches the player, also not from a lookup that still ran: this
    /// lets each one answer first.
    fn sent_nothing(&mut self) {
        // The input so far may start a lookup in its frame.
        self.rt.frame(0.);
        wait_for_answers(&self.rt.state);
        // The answers are in the inbox. This frame acts on them.
        self.rt.frame(0.);
        self.reach_the_player();
        assert_eq!(self.commands.try_iter().count(), 0);
    }

    /// Waits until every command sent so far is in `commands`: the stand-in
    /// drops this one, and its answer, when it gets there.
    fn reach_the_player(&self) {
        let (applied, dropped) = tokio::sync::oneshot::channel();
        let catalog = &self.rt.state.catalog;
        let commands = catalog.runner().unwrap().commands();
        let marker = Command::HostVisibility {
            host: HOST,
            started: true,
            applied,
        };
        assert!(commands.try_send(marker).is_ok());
        catalog.runtime().unwrap().block_on(dropped).ok();
    }

    fn sent_by_now(&mut self) -> Vec<Command> {
        self.rt.frame(0.);
        std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
    }

    fn tuned(&mut self) -> ChannelId {
        let sent = self.sent();
        let [Command::Tune { target, .. }] = sent.as_slice() else {
            panic!("expected one tune, not {}", sent.len());
        };
        target.channel.clone()
    }

    fn watching(&self) -> bool {
        self.rt.state.watching()
    }

    /// The element key of an entry of the open Carrier sheet.
    fn entry_key(&self, entry: usize) -> String {
        let (_, card) = self.rt.state.home.chooser().unwrap();
        entry_key(&self.rt.state.home, &card.entries()[entry])
    }

    /// The element key of a chip of its first entry.
    fn chip_key(&self, chip: usize) -> String {
        let (_, card) = self.rt.state.home.chooser().unwrap();
        chip_key(&self.rt.state.home, &card.entries()[0].members()[chip])
    }

    /// Hides a Channel Group, as a failed save that restores one changes them.
    fn hide(&mut self, group: &str) {
        let hidden = [group.to_owned()].into();
        assert!(self.rt.state.screen.set_group_exclusions(hidden));
        let clock = self.rt.clock();
        self.rt.state.sync(clock);
        draw(&mut self.rt);
    }
}

const FAILED: Phase = Phase::Failed {
    failure: TvPlaybackFailure::SourceUnavailable,
    can_restart: true,
};

#[test]
fn the_app_opens_on_home_and_back_returns_there_before_it_leaves() {
    let mut home = home(FormFactor::Television, TV, &events());
    assert_eq!((home.rt.state.shown, home.focus()), (Shown::Home, FIRST));
    home.keys([Key::Up, Key::Left, Key::Enter]);
    assert_eq!(home.rt.state.shown, Shown::Guide);
    assert!(home.rt.find("board").is_some());
    assert!(back(&mut home.rt));
    // Home opens on its content, not on the Switch that left it.
    assert_eq!((home.rt.state.shown, home.focus()), (Shown::Home, FIRST));

    home.keys([Key::Up]);
    assert!(
        back(&mut home.rt),
        "Back on the toolbar returns to the rows"
    );
    assert_eq!(home.focus(), FIRST);
    assert!(!back(&mut home.rt), "Back on the rows leaves the app");
}

/// The diagnostics name what is shown and hold no Event, service, Channel or
/// Watch History text.
#[test]
fn the_diagnostics_report_home_by_name_only() {
    let mut home = home(
        FormFactor::Television,
        TV,
        &channels(&[
            (
                "Marker Play XYZ SE",
                event("Markerhome FC", "Markeraway FC", 5),
            ),
            (
                "Marker Play XYZ SE",
                event("Markerthird FC", "Markerfourth FC", 10),
            ),
            ("Marker Linear XYZ SE", "Markerlinear One".to_owned()),
        ]),
    );
    home.watch("Marker Linear XYZ SE", "Markerlinear One");
    home.set_focus(WATCHED);
    let guide = home.rt.state.catalog.guide_diagnostics().0;
    let number = home.watched().family().number();
    assert_eq!(guide.focus_name(), "home:watched:0");
    assert_eq!(guide.channel, Some(number));
    let fields = guide.home_fields();
    assert!(fields.starts_with(
        "screen=home home_state=ready home_rows=0,1,0,2,0 home_focus=home:watched:0 history="
    ));
    assert!(!fields.to_lowercase().contains("marker"), "{fields}");
}

/// The Guide's open row of hours stays with the Guide.
#[test]
fn back_on_home_passes_over_the_guides_hours() {
    let mut home = home(FormFactor::Handheld, PORTRAIT, &events());
    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    draw(&mut home.rt);
    click(&mut home.rt, "time-chip");
    assert!(home.rt.state.hour_focus.is_some(), "the hours are open");
    home.rt.state.show(Shown::Home, clock);
    assert!(!back(&mut home.rt));
}

#[test]
fn the_search_shortcut_opens_search_from_a_card_and_from_the_dock() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    for shown in [Shown::Home, Shown::Guide] {
        let clock = home.rt.clock();
        home.rt.state.show(shown, clock);
        for dock in [false, true] {
            if dock {
                home.enter_dock();
            }
            home.keys([Key::Text("/".into())]);
            let search = |home: &Home| home.rt.state.search.flow.state().view();
            assert_ne!(search(&home), SearchView::Closed, "{shown:?}, {dock}");
            home.sent_nothing();
            while search(&home) != SearchView::Closed {
                assert!(back(&mut home.rt));
            }
            assert_eq!(home.rt.state.shown, shown);
        }
    }
}

#[test]
fn the_dock_is_left_of_the_switch_and_back_there_is_back_on_the_screen() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    home.keys([Key::Up, Key::Left]);
    assert_eq!(home.focus(), HomeFocus::Toolbar(ToolbarFocus::Switch));
    assert!(!home.rt.state.playback.dock_focus);
    home.keys([Key::Left]);
    assert!(home.rt.state.playback.dock_focus);
    assert!(!back(&mut home.rt), "Back on Home's dock leaves the app");

    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    home.enter_dock();
    assert!(back(&mut home.rt));
    assert_eq!(home.rt.state.shown, Shown::Home);
    assert!(!home.rt.state.playback.dock_focus);
    // Activate tunes the card rather than fill the screen.
    let first = home.channel(0);
    home.keys([Key::Enter]);
    assert_eq!(home.tuned(), first);
}

#[test]
fn page_keys_and_tab_move_home_and_leave_the_dock() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &three_rows());
    let rows: Vec<_> = home.rt.state.home.rows().iter().map(|r| r.kind).collect();
    assert_eq!(rows, [HomeRow::StartedRecently, NEXT, HomeRow::Later]);
    home.set_focus(FIRST);
    let later = HomeFocus::Card {
        row: HomeRow::Later,
        index: 0,
    };
    let started = HomeFocus::Card {
        row: HomeRow::StartedRecently,
        index: 0,
    };
    let search = HomeFocus::Toolbar(ToolbarFocus::Search);
    for (k, focus) in [
        (Key::End, card(5)),
        (Key::Home, FIRST),
        (Key::PageDown, later),
        (Key::Tab, search),
        (Key::Tab, later),
        (Key::PageUp, started),
    ] {
        home.keys([k.clone()]);
        assert_eq!(home.focus(), focus, "{k:?}");
    }
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    for k in [Key::PageUp, Key::PageDown, Key::Home, Key::End, Key::Tab] {
        home.enter_dock();
        home.keys([k.clone()]);
        assert!(!home.rt.state.playback.dock_focus, "{k:?}");
    }
}

#[test]
fn a_click_on_a_card_tunes_it_and_takes_focus_from_the_dock() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    home.dock();
    let first = home.channel(0);
    let name = home.key_of(0);
    click(&mut home.rt, &name);
    assert!(!home.rt.state.playback.dock_focus);
    assert_eq!(home.focus(), FIRST);
    assert_eq!(home.tuned(), first);
}

#[test]
fn a_drag_or_a_finger_that_moves_tunes_nothing() {
    let mut desktop = home(FormFactor::Desktop, DESKTOP, &events());
    let (x, y) = desktop.rt.find(&desktop.key_of(1)).unwrap();
    // Released on the card it began on, a drag is still no click.
    desktop.rt.pointer_down(x, y);
    desktop.rt.pointer_move(x + 20., y);
    desktop.rt.pointer_up(x + 20., y);
    desktop.sent_nothing();

    let mut phone = home(FormFactor::Handheld, LANDSCAPE, &events());
    let (x, y) = phone.rt.find(&phone.key_of(0)).unwrap();
    phone.rt.touch(1, Started, x, y, 0.);
    phone.rt.touch(1, Moved, x + 12., y, 0.02);
    phone.rt.touch(1, Ended, x + 12., y, 0.04);
    phone.sent_nothing();
    let first = phone.channel(0);
    phone.rt.touch(2, Started, x, y, 1.);
    phone.rt.touch(2, Ended, x, y, 1.05);
    assert_eq!(phone.tuned(), first);
}

/// A press belongs to the Event it began on: when another takes the card's
/// place, or a new catalog arrives, before the release, nothing tunes.
#[test]
fn a_press_whose_card_changed_under_it_tunes_nothing() {
    let listed = channels(&[
        (ORBIT, event("Alpha FC", "Beta United", 5)),
        (TIDE, event("Gamma FC", "Delta United", 6)),
        (ORBIT, event("Epsilon FC", "Zeta United", 7)),
    ]);
    let mut home = home(FormFactor::Desktop, DESKTOP, &listed);
    let held = home.channel(1);
    let (x, y) = home.rt.find(&home.key_of(1)).unwrap();
    home.rt.pointer_down(x, y);
    home.hide(TIDE);
    let moved_in = home.channel(1);
    assert_ne!(moved_in, held);
    home.rt.pointer_up(x, y);
    home.sent_nothing();

    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    assert_eq!(home.tuned(), moved_in);

    home.rt.pointer_down(x, y);
    let generation = home.rt.state.home.generation();
    load(&home.rt.state.catalog, &listed, "");
    until(&mut home.rt, |s| {
        s.home.generation() != generation && s.home.state() == HomeState::Ready
    });
    draw(&mut home.rt);
    home.rt.pointer_up(x, y);
    home.sent_nothing();
}

/// The same holds for the Channels watched before, where the cards close up.
#[test]
fn a_press_whose_channel_card_changed_under_it_tunes_nothing() {
    let linear = [(LINEAR, "Orbit One"), ("Tide XYZ SE", "Tide Two")];
    let listed = linear.map(|(group, name)| (group, name.to_owned()));
    let mut home = home(FormFactor::Desktop, DESKTOP, &channels(&listed));
    home.watch_all(&linear);
    let shown = |home: &Home| {
        let channel = home.watched().family().variants()[0].channel();
        (channel.group().to_owned(), channel.id().clone())
    };
    let (group, held) = shown(&home);
    let (x, y) = home.rt.find(&home.key_at(HomeRow::Watched, 0)).unwrap();
    home.rt.pointer_down(x, y);
    home.hide(&group);
    let (_, moved_in) = shown(&home);
    assert_ne!(moved_in, held, "another Channel under the press");
    home.rt.pointer_up(x, y);
    home.sent_nothing();

    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    assert_eq!(home.tuned(), moved_in);
}

/// The same holds in the Carrier sheet, where the services close up.
#[test]
fn a_press_whose_carrier_changed_under_it_tunes_nothing() {
    let services = [ORBIT, TIDE, "Comet Sport XYZ SE"];
    let listed = services.map(|group| (group, event("Alpha FC", "Beta United", 5)));
    let mut home = home(FormFactor::Desktop, DESKTOP, &channels(&listed));
    home.choose(0);
    let entry = |home: &Home, at: usize| {
        let entry = &home.card(0).entries()[at];
        (
            entry.group().to_owned(),
            entry.members()[0].channel().id().clone(),
        )
    };
    let ((group, _), (_, last)) = (entry(&home, 1), entry(&home, 2));
    let (x, y) = home.rt.find(&home.entry_key(1)).unwrap();
    home.rt.pointer_down(x, y);
    home.hide(&group);
    assert_eq!(entry(&home, 1).1, last, "another service under the press");
    home.rt.pointer_up(x, y);
    home.sent_nothing();
    assert!(home.rt.state.choosing_carrier());

    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    assert_eq!(home.tuned(), last);
}

/// Watch is drawn in place of the screen, so a keyboard must not move or tune
/// what it covers. Playback keys and Search still work over it.
#[test]
fn keys_on_watch_leave_the_screen_and_the_dock_under_it_alone() {
    for (shown, card) in [
        (Shown::Home, None),
        (Shown::Home, Some(WATCHED)),
        (Shown::Guide, None),
    ] {
        let mut listed = three_rows();
        listed.push((LINEAR.to_owned(), "Orbit One".to_owned()));
        let mut home = home(FormFactor::Handheld, PORTRAIT, &listed);
        home.watch(LINEAR, "Orbit One");
        let clock = home.rt.clock();
        home.rt.state.show(shown, clock);
        home.dock();
        let (x, y) = home.rt.find("player-dock").unwrap();
        home.rt.pointer_down(x, y);
        home.rt.pointer_up(x, y);
        draw(&mut home.rt);
        assert!(home.watching(), "a tap on the dock");
        assert!(!home.rt.state.playback.dock_focus);
        if let Some(card) = card {
            home.set_focus(card);
        }

        let focus = |home: &Home| (home.focus(), home.rt.state.screen.focus());
        let before = focus(&home);
        for k in [
            Key::End,
            Key::Enter,
            Key::Home,
            Key::PageDown,
            Key::PageUp,
            Key::Tab,
            Key::Down,
            Key::Right,
            Key::Enter,
            Key::Up,
            Key::Up,
            Key::Left,
            Key::Left,
            Key::Left,
            Key::Enter,
        ] {
            home.keys([k.clone()]);
            assert_eq!(focus(&home), before, "{shown:?}, {card:?}, {k:?}");
            assert!(home.watching());
            assert!(!home.rt.state.playback.dock_focus);
        }
        home.sent_nothing();
        home.keys([Key::Text(" ".into())]);
        assert!(matches!(home.sent().as_slice(), [Command::Pause]));

        home.keys([Key::Text("/".into())]);
        assert!(!home.watching(), "Search opens over Watch");
        while !home.watching() {
            assert!(back(&mut home.rt));
        }
        assert!(back(&mut home.rt), "Back leaves Watch");
        assert!(!home.watching());
        assert_eq!(home.rt.state.shown, shown);
    }
}

#[test]
fn a_fling_ends_with_the_screen_it_scrolls() {
    let (mut rt, _dir) = player::phone();
    let (x, y) = rt.find("card-3").unwrap();
    rt.touch(1, Started, x, y, 0.);
    for i in 1..=5 {
        let at = 0.01 + f64::from(i) * 0.016;
        rt.touch(1, Moved, x, y - 20. * i as f32, at);
        rt.frame(0.016);
    }
    rt.touch(1, Ended, x, y - 100., 0.10);
    rt.frame(0.016);
    let flung = rt.state.screen.scroll_offset();
    rt.frame(0.016);
    let coasting = rt.state.screen.scroll_offset();
    assert!(coasting > flung);
    assert!(back(&mut rt));
    assert_eq!(rt.state.shown, Shown::Home);
    for _ in 0..10 {
        rt.frame(0.016);
    }
    assert_eq!(rt.state.screen.scroll_offset(), coasting);
}

/// The Guide's preview waits, reads and answers, its pages load, and its cards
/// take the new minute. Home shows none of it.
#[test]
fn the_hidden_guide_does_not_redraw_home() {
    let (mut rt, _dir) = open();
    // Home does redraw for Watch History, which loads by itself.
    until(&mut rt, |s| {
        !matches!(s.watch_history, WatchHistoryState::Loading)
    });
    // Arms the Guide's preview read.
    key(&mut rt, Key::Right);
    key(&mut rt, Key::Left);
    assert!(back(&mut rt));
    assert_eq!(rt.state.shown, Shown::Home);
    let commits = rt.present_view_commits();
    let idles = |rt: &mut Runtime<Guide>, what: &str| {
        for _ in 0..10 {
            rt.frame(0.1);
            wait_for_answers(&rt.state);
        }
        rt.frame(0.);
        assert_eq!(rt.present_view_commits(), commits, "{what}");
    };
    idles(&mut rt, "the preview");
    let later = rt.state.now + TimeDelta::hours(1);
    rt.state.screen.set_clock(later.to_utc(), *later.offset());
    let clock = rt.clock();
    rt.state.dispatch_reads(clock);
    let window = rt.state.screen.displayed_window();
    idles(&mut rt, "the page");
    let read = rt.state.screen.displayed_window();
    assert_ne!(read, window, "the Guide read a page");

    let minute = rt.state.now;
    let idle = Duration::from_secs(50);
    let turns = rt.next_wake().unwrap();
    assert!(turns > idle);
    rt.frame(turns.as_secs_f64() + 0.01);
    assert!(rt.state.now > minute);
    assert!(rt.next_wake().unwrap() > idle, "only the next minute waits");
}

/// Agent Control reads the focus between inputs, so each change is published.
#[test]
fn the_diagnostics_follow_the_keys_onto_the_dock_and_off_it() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    let focus = |home: &Home| {
        let guide = home.rt.state.catalog.guide_diagnostics().0;
        guide.focus_name()
    };
    home.dock();
    let docked = focus(&home);
    assert!(!docked.starts_with("home:"), "{docked}");
    home.keys([Key::Right]);
    assert_eq!(focus(&home), "home:toolbar:switch");
    home.keys([Key::Left]);
    assert_eq!(focus(&home), docked);
    let stopped = Message::Playback(home.rt.state.activation.unwrap(), Box::default());
    home.rt.state.sender.send(stopped);
    draw(&mut home.rt);
    assert_eq!(focus(&home), "home:toolbar:switch");
}

/// A phone shows Watch when the viewer tunes, from each of the three places.
#[test]
fn home_the_guide_and_search_open_watch_when_they_tune() {
    let mut home = home(FormFactor::Handheld, PORTRAIT, &events());
    let [first, second] = [0, 1].map(|index| home.channel(index));
    home.publish(&second, Phase::Playing, false);
    home.keys([Key::Enter]);
    assert!(home.watching(), "Home");
    assert_eq!(home.tuned(), first);

    assert!(back(&mut home.rt));
    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    home.rt.update(|s, tx| s.click(NowFocus::Channel(0), tx));
    draw(&mut home.rt);
    assert!(home.watching(), "the Guide");
    home.tuned();

    assert!(back(&mut home.rt));
    home.keys([Key::Text("/".into())]);
    home.rt.ime(rune::Ime::Commit("Alpha".into()));
    home.rt.frame(0.);
    wait_for_search(&mut home.rt);
    let number = home.card(0).shown_member().channel().number();
    click(&mut home.rt, &format!("search-Channel({number})"));
    draw(&mut home.rt);
    assert!(home.watching(), "Search");
    assert_eq!(home.tuned(), first);
}

/// The viewer's last choice wins over a lookup that still runs, also when
/// that choice sends nothing. Opening a Carrier sheet chooses nothing yet.
#[test]
fn a_later_activation_drops_an_earlier_cards_lookup() {
    let mut desktop = home(FormFactor::Desktop, DESKTOP, &events());
    let second = desktop.channel(1);
    desktop.rt.update(|s, tx| {
        s.activate_home(FIRST, tx);
        s.activate_home(SECOND, tx);
    });
    assert_eq!(desktop.tuned(), second);
    desktop.sent_nothing();

    desktop.rt.update(|s, tx| {
        s.activate_home(SECOND, tx);
        s.activate_home(MORE, tx);
    });
    assert!(desktop.rt.state.choosing_carrier());
    assert_eq!(desktop.tuned(), second);

    let mut phone = home(FormFactor::Handheld, PORTRAIT, &events());
    let playing = phone.channel(0);
    phone.publish(&playing, Phase::Playing, false);
    phone.rt.update(|s, tx| {
        s.activate_home(SECOND, tx);
        s.activate_home(FIRST, tx);
    });
    draw(&mut phone.rt);
    assert!(phone.watching());
    phone.sent_nothing();
}

/// A service that is stopping or failed is not playing, so the card tunes
/// its own first choice.
#[test]
fn only_a_playing_service_is_what_a_card_tunes_again() {
    let mut phone = home(FormFactor::Handheld, PORTRAIT, &events());
    let entries = phone.card(0).entries();
    let [default, other] = [0, 1].map(|entry| entries[entry].members()[0].channel().id().clone());
    for phase in [Phase::Stopping, FAILED] {
        phone.publish(&other, phase, false);
        phone.keys([Key::Enter]);
        assert_eq!(phone.tuned(), default);
        assert!(back(&mut phone.rt));
    }
    phone.publish(&other, Phase::Playing, false);
    phone.keys([Key::Enter]);
    assert!(phone.watching(), "the playing service's picture");
    phone.sent_nothing();
}

/// The selected Channel's card never tunes it again: the player turns that
/// into fullscreen. A phone shows Watch; elsewhere only a failure is shown.
#[test]
fn the_selected_channels_card_sends_no_tune() {
    for phase in [Phase::Playing, Phase::Stopping, FAILED] {
        let mut phone = home(FormFactor::Handheld, PORTRAIT, &events());
        let channel = phone.channel(0);
        phone.publish(&channel, phase, false);
        phone.keys([Key::Enter]);
        assert!(phone.watching(), "{phase:?}");
        phone.sent_nothing();
    }
    let mut tv = home(FormFactor::Television, TV, &events());
    let channel = tv.channel(0);
    tv.publish(&channel, Phase::Stopping, false);
    tv.keys([Key::Enter]);
    tv.sent_nothing();
    tv.publish(&channel, FAILED, false);
    tv.keys([Key::Enter]);
    assert!(matches!(tv.sent().as_slice(), [Command::Fullscreen]));
}

#[test]
fn drags_and_the_wheel_scroll_home_and_its_rows_only_from_home() {
    let scrolled = |home: &Home| {
        let rows = home.rt.state.home.rows().iter().map(|row| row.first);
        (home.rt.state.home.scroll_offset(), rows.collect::<Vec<_>>())
    };
    let mut home = home(FormFactor::Desktop, DESKTOP, &three_rows());
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    let rest = scrolled(&home);
    for outside in ["player-dock", "search-open"] {
        let (x, y) = home.rt.find(outside).unwrap();
        home.rt
            .wheel_event(rune::WheelEvent::new(0., -90.).at(x, y));
        draw(&mut home.rt);
        assert_eq!(scrolled(&home), rest, "{outside}");
    }
    let (x, y) = home.rt.find(&home.key_of(1)).unwrap();
    let drag = |home: &mut Home, dx: f32, dy: f32| {
        home.rt.pointer_down(x, y);
        for step in 1..=4 {
            home.rt
                .pointer_move(x + dx * step as f32, y + dy * step as f32);
            home.rt.frame(1. / 60.);
        }
        home.rt.pointer_up(x + dx * 4., y + dy * 4.);
        draw(&mut home.rt);
    };
    drag(&mut home, -30., 0.);
    let (offset, rows) = scrolled(&home);
    assert_eq!(offset, rest.0);
    assert!(rows[1] > rest.1[1], "the row under the pointer");
    assert_eq!((rows[0], rows[2]), (rest.1[0], rest.1[2]));
    drag(&mut home, 0., -30.);
    let (dragged, unmoved) = scrolled(&home);
    assert!(dragged > offset);
    assert_eq!(unmoved, rows);
    home.rt.wheel_event(rune::WheelEvent::new(0., 60.).at(x, y));
    draw(&mut home.rt);
    assert!(home.rt.state.home.scroll_offset() < dragged);
    home.sent_nothing();
}

#[test]
fn the_carrier_sheet_takes_the_channel_keys_and_closes_by_back_or_its_button() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    home.keys([Key::Right]);
    assert_eq!(home.focus(), MORE);
    home.keys([Key::Enter]);
    assert!(home.rt.find("carrier-sheet").is_some());
    home.keys([Key::Media(rune::MediaKey::Next)]);
    home.rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods {
            ctrl: true,
            ..Mods::NONE
        },
    });
    draw(&mut home.rt);
    assert_eq!(home.rt.state.playback.turn, None);
    assert!(home.rt.state.choosing_carrier());
    assert!(back(&mut home.rt));
    assert!(!home.rt.state.choosing_carrier());
    assert_eq!(home.focus(), MORE);

    let more = format!("{}-more", home.key_of(0));
    for close in ["carrier-close", "carriers"] {
        click(&mut home.rt, &more);
        assert!(home.rt.state.choosing_carrier());
        if close == "carriers" {
            home.rt.pointer_down(20., 600.);
            home.rt.pointer_up(20., 600.);
            draw(&mut home.rt);
        } else {
            click(&mut home.rt, close);
        }
        assert!(!home.rt.state.choosing_carrier(), "{close}");
    }
    home.sent_nothing();
}

/// The sheet does not outlive the screen it covers.
#[test]
fn fullscreen_closes_the_carrier_sheet() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &events());
    home.choose(0);
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, true);
    assert!(!home.rt.state.choosing_carrier());
}

/// Every chip the keys reach is drawn inside the sheet, where a press lands
/// on it, however many lines they wrap to. Up and Down go by drawn line.
#[test]
fn every_chip_of_the_carrier_sheet_is_drawn_where_the_keys_find_it() {
    for (form, size, qualities) in [
        (
            FormFactor::Television,
            TV,
            &["", "SD: ", "HD: ", "FHD: ", "4K: "][..],
        ),
        (
            FormFactor::Handheld,
            (600., 900.),
            &["", "HD: ", "4K: "][..],
        ),
    ] {
        let mut home = home(form, size, &one_service(qualities));
        home.choose(0);
        let last = qualities.len() - 1;
        assert_eq!(home.chosen(), Some((0, last)), "the highest quality");
        home.keys(vec![Key::Left; last]);
        let chips: Vec<_> = (0..=last)
            .map(|chip| {
                if chip > 0 {
                    home.keys([Key::Right]);
                }
                assert_eq!(home.chosen(), Some((0, chip)), "{size:?}");
                home.rt.presented(&home.chip_key(chip)).expect("drawn").0
            })
            .collect();
        let [x, y, w, h] = home.rt.presented("carrier-sheet").unwrap().0;
        for chip in &chips {
            assert!(chip[0] >= x && chip[0] + chip[2] <= x + w, "{size:?}");
            assert!(chip[1] >= y && chip[1] + chip[3] <= y + h, "{size:?}");
        }
        let below = chips.iter().position(|chip| chip[1] > chips[0][1]);
        let below = below.expect("the chips wrap");
        home.keys(vec![Key::Left; last]);
        home.keys([Key::Down]);
        assert_eq!(home.chosen(), Some((0, below)), "{size:?}");
        home.keys([Key::Up]);
        assert_eq!(home.chosen(), Some((0, 0)));
        home.keys([Key::Up]);
        assert_eq!(home.chosen(), None, "the close button");

        let pressed = home.card(0).entries()[0].members()[below]
            .channel()
            .id()
            .clone();
        let chip = home.chip_key(below);
        click(&mut home.rt, &chip);
        assert_eq!(home.tuned(), pressed);
    }
}

/// The list follows focus, an entry the sheet's bottom cuts takes a press,
/// and the next sheet starts from its own top.
#[test]
fn the_carrier_sheets_list_scrolls_by_focus_and_starts_over() {
    let mut home = home(FormFactor::Desktop, (1920., 1015.), &many_services());
    home.choose(0);
    let sheet = home.rt.presented("carrier-sheet").unwrap().0;
    let bottom = sheet[1] + sheet[3];
    let shows = |home: &Home, entry: usize| {
        let [_, y, _, h] = home.rt.presented(&home.entry_key(entry)).unwrap().0;
        (y, y + h)
    };
    let cut = (0..SERVICES)
        .find(|entry| shows(&home, *entry).1 > bottom)
        .unwrap();
    assert!(
        shows(&home, cut).0 < bottom - 2.,
        "an entry crosses the edge"
    );
    for entry in 1..SERVICES {
        home.keys([Key::Down]);
        assert_eq!(home.chosen(), Some((entry, 0)));
        let (top, end) = shows(&home, entry);
        assert!(
            top > sheet[1] && end <= bottom + 0.5,
            "{entry}: {top}–{end}"
        );
    }
    assert!(back(&mut home.rt));
    home.choose(1);
    assert_eq!(home.chosen(), Some((0, 0)));
    assert!(shows(&home, 0).0 > sheet[1]);

    let channel = home.card(1).entries()[cut].members()[0]
        .channel()
        .id()
        .clone();
    let (x, y) = (sheet[0] + sheet[2] / 2., bottom - 2.);
    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    assert_eq!(home.tuned(), channel);
}

/// A catalog that failed to start never activates the app. The way to the
/// Guide and back still works, and nothing else does.
#[test]
fn open_the_guide_works_after_a_failed_start() {
    let catalog = Arc::new(Catalog::new(None));
    let guide = Guide::new(catalog, Pixels::new(), DESKTOP);
    let mut rt = headless(guide, DESKTOP);
    rt.state.home.catalog_open_failed();
    draw(&mut rt);
    assert_eq!(rt.state.activation, None);
    assert_eq!(rt.state.home.focus(), HomeFocus::OpenGuide);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.shown, Shown::Guide);
    assert!(back(&mut rt));
    assert_eq!(rt.state.shown, Shown::Home);
    click(&mut rt, "open-guide");
    assert_eq!(rt.state.shown, Shown::Guide);
    assert!(back(&mut rt));
    assert!(!back(&mut rt));
}

/// An Events read the catalog worker cannot run fails Home, which offers the
/// Guide, rather than leave it loading for ever.
#[test]
fn a_read_the_worker_cannot_run_fails_home() {
    let home = home(FormFactor::Desktop, DESKTOP, &events());
    let status = home.rt.state.catalog.status().unwrap();
    let catalog = Arc::new(Catalog::new(None));
    let mut guide = Guide::new(catalog, Pixels::new(), DESKTOP);
    guide.home.catalog_status(&status);
    assert_eq!(guide.home.state(), HomeState::Loading);
    guide.dispatch_home_reads(0.);
    assert_eq!(guide.home.state(), HomeState::ReadFailed);
    assert!(guide.home.offers_open_guide());
}

/// The keys step along what each compact toolbar draws: the Guide draws
/// Choose groups where Home draws the Switch.
#[test]
fn the_compact_toolbars_keys_reach_only_what_it_draws() {
    use ToolbarFocus::{Search, Sources, Switch};
    let mut home = home(FormFactor::Handheld, PORTRAIT, &events());
    for (shown, controls) in [
        (Shown::Home, [Search, Switch, Sources].as_slice()),
        (Shown::Guide, [Search, Sources].as_slice()),
    ] {
        let clock = home.rt.clock();
        home.rt.state.show(shown, clock);
        assert!(home.rt.state.set_toolbar_focus(Search));
        draw(&mut home.rt);
        for (at, control) in controls.iter().enumerate() {
            assert_eq!(home.rt.state.toolbar_focus(), Some(*control), "{at}");
            home.keys([Key::Right]);
        }
        assert_eq!(home.rt.state.toolbar_focus(), controls.last().copied());
        let switch = home.rt.find("screen-switch");
        assert_eq!(switch.is_some(), shown == Shown::Home);
    }
}

/// A narrow tablet's docked toolbar has no room for the Switch: Open the
/// guide follows the last row instead.
#[test]
fn a_tablet_without_the_switch_opens_the_guide_from_below_the_rows() {
    let mut home = home(FormFactor::Handheld, (600., 900.), &events());
    assert!(home.rt.find("open-guide").is_none());
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, false);
    assert!(home.rt.find("screen-switch").is_none());
    home.keys([Key::Down]);
    assert_eq!(home.focus(), HomeFocus::OpenGuide);
    home.keys([Key::Enter]);
    assert_eq!(home.rt.state.shown, Shown::Guide);
    assert!(back(&mut home.rt));
    click(&mut home.rt, "open-guide");
    assert_eq!(home.rt.state.shown, Shown::Guide);
}

/// Home has nothing to show, and says so, for a list with no Events.
#[test]
fn home_without_events_offers_the_guide() {
    let (mut rt, _dir) = open_home();
    assert_eq!(rt.state.home.state(), HomeState::Empty);
    assert!(
        rt.accessibility_json()
            .to_string()
            .contains("Nothing on right now.")
    );
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.shown, Shown::Guide);
}

const LINEAR: &str = "XYZ SE";

/// Two Events, and an ordinary Channel in two Quality Variants.
fn with_watched_channel() -> Vec<(String, String)> {
    let mut channels = events();
    for name in ["Orbit One HD", "Orbit One 4K"] {
        channels.push((LINEAR.to_owned(), name.to_owned()));
    }
    channels
}

/// Different Programmes on the ordinary Channel's two Quality Variants: the HD
/// one ten minutes in, the 4K one fifty.
fn variant_guide() -> String {
    let now = Local::now().to_utc();
    let programme = |channel, starts: i64, title| {
        let stamp = |minutes| {
            let at = now + TimeDelta::minutes(minutes);
            at.format("%Y%m%d%H%M%S +0000").to_string()
        };
        format!(
            r#"<channel id="{channel}"><display-name>{channel}</display-name></channel>
               <programme start="{}" stop="{}" channel="{channel}"><title>{title}</title><desc>About {title}</desc></programme>"#,
            stamp(starts),
            stamp(starts + 60),
        )
    };
    programme("c4", -10, "Harbour Desk") + &programme("c5", -50, "Summit Live")
}

fn with_guide(form: FormFactor, size: (f32, f32)) -> Home {
    let mut home = home_with_guide(form, size, &with_watched_channel(), &variant_guide());
    home.watch(LINEAR, "Orbit One");
    home
}

#[test]
fn a_click_on_a_watched_channel_tunes_the_variant_the_guide_would() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &with_watched_channel());
    home.watch(LINEAR, "Orbit One");
    let variants = home.watched().family().variants();
    let uhd = variants
        .iter()
        .find(|row| row.channel().name().ends_with("4K"))
        .unwrap()
        .channel()
        .id()
        .clone();
    let key = home.key_at(HomeRow::Watched, 0);
    click(&mut home.rt, &key);
    assert_eq!(home.tuned(), uhd, "the highest quality");
    assert_eq!(home.focus(), WATCHED);
}

/// The card shows what is on the Quality Variant it would tune, so a choice
/// made on the Guide changes it.
#[test]
fn a_quality_variant_choice_changes_what_the_channel_card_shows() {
    let mut home = with_guide(FormFactor::Desktop, DESKTOP);
    let key = home.key_at(HomeRow::Watched, 0);
    let elapsed = |home: &Home| {
        let share = home.rt.presented(&format!("{key}-progress")).unwrap().0[2];
        share / home.rt.presented(&key).unwrap().0[2]
    };
    assert!(home.says("Summit Live"));
    assert!(elapsed(&home) > 0.8, "{}", elapsed(&home));
    let saved = home.rt.state.catalog.prefer_variant(
        LINEAR.to_owned(),
        sparrow_tv_guide::normalize_preference_title("Orbit One"),
        sparrow_core::ChannelQuality::Hd,
    );
    assert_eq!(saved.unwrap().blocking_recv(), Ok(true));
    until(&mut home.rt, |s| {
        let preferences = s.home.variant_preferences();
        preferences.quality(LINEAR, "Orbit One").is_some()
    });
    draw(&mut home.rt);
    assert!(home.says("Harbour Desk") && !home.says("Summit Live"));
    assert!(elapsed(&home) < 0.2, "{}", elapsed(&home));
}

/// The band previews a focused Channel card as the Guide does, with the
/// description of that Programme and never one read for the other screen's.
#[test]
fn the_band_previews_the_shown_screens_channel() {
    let mut home = with_guide(FormFactor::Television, TV);
    home.set_focus(WATCHED);
    let described = |home: &mut Home, title: &str| {
        home.rt.frame(0.4);
        until(&mut home.rt, |s| s.band.description.is_some());
        draw(&mut home.rt);
        assert!(home.says(&format!("About {title}")), "{title}");
    };
    described(&mut home, "Summit Live");
    home.set_focus(FIRST);
    assert!(
        !home.says("About Summit Live"),
        "an Event has its own preview"
    );
    home.rt.frame(0.4);
    assert!(
        !awaits_an_answer(&home.rt.state),
        "nothing is read for the hidden Guide's row"
    );

    home.set_focus(WATCHED);
    described(&mut home, "Summit Live");
    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    draw(&mut home.rt);
    assert!(
        !home.says("About Summit Live"),
        "the Guide is on the first Channel"
    );
}

/// The fill of a Channel card glides into the new minute, as the Guide's do.
/// Home without one has no fill to wait for.
#[test]
fn home_takes_the_new_minute_in_its_channel_cards() {
    let listed = with_watched_channel();
    let mut home = home_with_guide(FormFactor::Television, TV, &listed, &variant_guide());
    for watched in [false, true] {
        if watched {
            home.watch(LINEAR, "Orbit One");
        }
        let minute = home.rt.state.now;
        while home.rt.state.now == minute {
            let wake = home.rt.next_wake().unwrap();
            home.rt.frame(wake.as_secs_f64() + 0.001);
        }
        assert_eq!(home.rt.state.minute_turn.is_some(), watched);
        assert!(home.rt.state.rollover.is_none());
        draw(&mut home.rt);
    }
}

/// A card kept from the previous catalog generation, until the new one is
/// read, tunes nothing.
#[test]
fn a_channel_card_of_an_older_generation_is_unavailable() {
    let mut home = home(FormFactor::Television, TV, &with_watched_channel());
    home.watch(LINEAR, "Orbit One");
    home.set_focus(WATCHED);
    let (newer, _directory) = started(None, &with_watched_channel(), "");
    // The catalog publishes what it loaded a moment after it says so.
    wait_until(|| newer.status().is_some_and(|s| s.generation().is_some()));
    let status = newer.status().unwrap();
    home.rt.state.home.catalog_status(&status);
    home.rt.state.home.take_reads();
    home.rt.update(|s, tx| s.activate_home(WATCHED, tx));
    draw(&mut home.rt);
    assert!(home.says("This action is unavailable."));
    home.sent_nothing();
}

/// A press that began on such a card belongs to the older catalog: when the
/// new one is read before the release, the card that takes its place is not
/// tuned.
#[test]
fn a_press_across_the_read_of_a_new_catalog_tunes_nothing() {
    let listed = with_watched_channel();
    let mut home = home(FormFactor::Desktop, DESKTOP, &listed);
    home.watch(LINEAR, "Orbit One");
    let older = home.watched().generation();
    // Home hears of the new catalog from here, so its reads wait for the press.
    home.rt.state.observers.clear();
    let catalog = Arc::clone(&home.rt.state.catalog);
    assert!(catalog.refresh_now().is_some());
    let newer = || {
        let status = catalog.status()?;
        (status.generation()? != older).then_some(status)
    };
    wait_until(|| newer().is_some());
    home.rt.state.home.catalog_status(&newer().unwrap());
    draw(&mut home.rt);
    assert_eq!(home.watched().generation(), older, "not read yet");
    let (x, y) = home.rt.find(&home.key_at(HomeRow::Watched, 0)).unwrap();
    home.rt.pointer_down(x, y);
    let clock = home.rt.clock();
    let state = &mut home.rt.state;
    let heard = Message::Catalog {
        activation: state.activation,
        refreshing: false,
        phase: sparrow_guide_session::catalog::Phase::Ready,
        revision: state.status_revision.unwrap() + 1,
        status: newer(),
    };
    state.apply(heard, clock);
    until(&mut home.rt, |s| {
        let card = s.home.card(HomeRow::Watched, 0);
        card.and_then(HomeCard::channel)
            .is_some_and(|card| card.generation() != older)
    });
    draw(&mut home.rt);
    let newer = home.rt.find(&home.key_at(HomeRow::Watched, 0)).unwrap();
    assert_eq!(newer, (x, y), "the card that took its place");
    home.rt.pointer_up(x, y);
    home.sent_nothing();

    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    home.tuned();
}

/// One match, which one service opens with a pre-show. Its card waits for the
/// latest listing and tunes what has started. The sheet names an entry's start
/// where it is not the card's, as started once it has; where an entry's
/// qualities start apart, each chip names its own.
#[test]
fn one_match_with_a_pre_show_is_one_card_and_its_sheet_names_each_start() {
    const SOLO: &str = "Solo XYZ SE";
    // At noon no start is on another day, which the lines would name instead.
    // The day is today's: the catalog reads the year of a date from its own.
    let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
    let noon = Local::now().with_time(noon).unwrap();
    let starting = |minutes| event_from(noon, "Alpha FC", "Beta United", minutes);
    let quality = |minutes, quality: &str| starting(minutes).replacen("| ", quality, 1);
    let listed = channels(&[
        (ORBIT, quality(-30, "| HD: ")),
        (ORBIT, quality(20, "| 4K: ")),
        (TIDE, starting(-10)),
        (SOLO, starting(15)),
    ]);
    let mut home = home_at(noon, FormFactor::Television, TV, &listed, "");
    let rows: Vec<_> = (home.rt.state.home.rows().iter())
        .map(|row| (row.kind, row.cards.len()))
        .collect();
    assert_eq!(rows, [(NEXT, 1)]);
    let pre_show = home.channel(0);

    home.choose(0);
    let drawn = home.rt.elements();
    let sheet = drawn
        .iter()
        .find(|element| element.key.as_deref() == Some("carrier-sheet"));
    let sheet = sheet.unwrap().path.clone();
    let said: Vec<_> = (drawn.into_iter())
        .filter(|element| element.path.starts_with(&sheet))
        .filter_map(|element| element.text)
        .collect();
    let lines = [
        "Alpha FC – Beta United",
        "Starts 12:20 · Choose where to watch",
        "Follow Alpha FC",
        "Follow Beta United",
        ORBIT,
        "",
        "HD · 11:30",
        "UHD · 12:20",
        TIDE,
        "Started 11:50",
        SOLO,
        "Starts 12:15",
    ];
    assert_eq!(said, lines);
    assert!(back(&mut home.rt));

    home.set_focus(FIRST);
    home.keys([Key::Enter]);
    assert_eq!(home.tuned(), pre_show);
}
