//! Sport on Home: what the app asks the Hub, when, and what it draws. Which
//! Events it asks about and in what order is tested with `HomeScreen`.

use super::{
    hub::{ACCEPTED, Fake, REFUSED, save_settings},
    *,
};
use guide_view::home::card_key;
use rune::TouchPhase::{Ended, Started};
use sparrow_core::Sport;
use sparrow_hub_client::{HubError, HubStatus};
use sparrow_installed_playback::tv::{TvPlaybackPhase, TvPlaybackSnapshot, TvTuneTarget};
use sparrow_tv_guide::{
    home::{HomeCard, HomeFocus, HomeHistory, HomeRow, HomeState, Viewed, ViewedSubject},
    setup::{CatalogProgress, Setup},
};

const ORBIT: &str = "Orbit Play XYZ SE";
const FOOTBALL: &str = r#""state":"ready","sport":"football","confidence":0.9"#;
const PENDING: &str = r#""state":"pending","retryAfterSeconds":30"#;
const SIZES: [(FormFactor, (f32, f32)); 3] = [
    (FormFactor::Television, (1920., 1080.)),
    (FormFactor::Desktop, (1280., 720.)),
    (FormFactor::Handheld, (412., 915.)),
];

/// An Event Channel of `group`, for a match `minutes` from now.
fn event(group: &str, home: &str, away: &str, minutes: i64) -> (String, String) {
    let now = Local::now().to_utc().with_second(0).unwrap();
    let starts = now + TimeDelta::minutes(minutes);
    let when = starts.format("%a %d %b %H:%M");
    (
        group.to_owned(),
        format!("NEXT | {home} VS {away} | {when} UTC"),
    )
}

/// Two Events in Next up, Alpha first.
fn two_events() -> Vec<(String, String)> {
    vec![
        event(ORBIT, "Alpha FC", "Beta United", 5),
        event(ORBIT, "Gamma FC", "Delta United", 10),
    ]
}

/// A viewing of a match, `days` ago.
fn viewed(home: &str, away: &str, days: i64) -> Viewed {
    let at = Local::now().to_utc() - TimeDelta::days(days);
    Viewed {
        ended_at: at,
        watched_seconds: 3_600,
        group: ORBIT.into(),
        name: format!("{home} {away}"),
        subject: Some(ViewedSubject {
            title: format!("{home} - {away}"),
            sides: Some((home.into(), away.into())),
            label: None,
            starts_at: at,
        }),
    }
}

/// A Hub that answers the Events of a question with `states`, in the order
/// they are asked about.
fn answering(states: &[&str]) -> Fake {
    let fake = Fake::start(ACCEPTED);
    answer(&fake, states);
    fake
}

fn answer(fake: &Fake, states: &[&str]) {
    let results: Vec<_> = (states.iter().enumerate())
        .map(|(key, state)| format!(r#"{{"key":"{key}",{state}}}"#))
        .collect();
    let body = format!(r#"{{"results":[{}]}}"#, results.join(","));
    fake.answer_questions(("200 OK\r\nContent-Type: application/json", &body));
}

struct Home {
    rt: Runtime<Guide>,
    _directory: tempfile::TempDir,
}

/// The app on Home with `events`, and the Hub it has saved, if any.
fn home(
    screen: (FormFactor, (f32, f32)),
    fake: Option<&Fake>,
    events: &[(String, String)],
    history: Vec<Viewed>,
) -> Home {
    let mut home = starting(screen, fake, events, history);
    home.first_frame();
    home
}

/// The same app before its first frame was presented.
fn starting(
    (form, size): (FormFactor, (f32, f32)),
    fake: Option<&Fake>,
    events: &[(String, String)],
    history: Vec<Viewed>,
) -> Home {
    let directory = tempfile::tempdir().unwrap();
    if let Some(fake) = fake {
        save_settings(directory.path(), &fake.address);
    }
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(directory.path().to_owned());
    load(&catalog, events, "");
    catalog.set_active(HOST, true);
    let mut rt = runtime(Guide::for_host(catalog, None, size, HOST, form), size);
    // The app's own Watch History, read late, would replace the test's.
    until(&mut rt, |s| {
        s.home.state() == HomeState::Ready
            && s.hub.permit().is_some() == fake.is_some()
            && s.clear_history_control().enabled()
    });
    let clock = rt.clock();
    let history = HomeHistory::Ready(history.into());
    rt.update(|s, _| {
        s.home.set_history(history);
        s.sync(clock);
    });
    rt.frame(0.);
    rt.settle_all();
    Home {
        rt,
        _directory: directory,
    }
}

impl Home {
    /// What Android's view reports. No frame of a headless window is
    /// presented, so the desktop tests take it from here too.
    fn first_frame(&mut self) {
        let shown = Message::Host(host::Event::FirstFrame);
        self.rt.state.sender.send(shown);
        self.rt.frame(0.);
        assert_eq!(self.rt.state.first_frame, FirstFrame::Presented);
    }

    /// Seconds until Home wants to ask, if it ever does.
    fn wait(&mut self) -> Option<f64> {
        let clock = self.rt.clock();
        let now = Duration::from_secs_f64(clock);
        let at = self.rt.state.home.arm_sports_timer(now)?;
        Some(at.as_secs_f64() - clock)
    }

    /// Lets the wait, which must be about `seconds`, run out.
    fn wait_out(&mut self, seconds: f64) {
        let wait = self.wait().expect("Home wants to ask");
        assert!((seconds - 1. ..=seconds).contains(&wait), "{wait}");
        let wake = self.rt.next_wake().expect("the window wakes for it");
        assert!(wake.as_secs_f64() <= wait + 0.01, "{wake:?} for {wait}");
        self.rt.frame(wait + 0.01);
    }

    fn show(&mut self, shown: Shown) {
        self.rt.update(|s, tx| s.show(shown, tx.clock()));
        self.rt.frame(0.);
        self.rt.settle_all();
    }

    /// Takes messages until the answer to the question in flight is in.
    fn answered(&mut self) {
        while self.wait().is_none() {
            let msg = (self.rt.state.inbox)
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            self.rt.state.sender.send(msg);
            self.rt.frame(0.);
        }
    }

    fn until_labelled(&mut self, expected: &[Option<Sport>]) {
        until(&mut self.rt, |s| sports(s) == expected);
        self.rt.settle_all();
        self.rt.frame(0.);
    }

    fn says(&self, text: &str) -> bool {
        (self.rt.elements().iter()).any(|element| element.text.as_deref() == Some(text))
    }
}

/// How many labels Agent Control is told of.
fn reported(s: &Guide) -> u16 {
    s.catalog.guide_diagnostics().0.home.sports
}

/// The Sport of each Event card, in drawing order.
fn sports(s: &Guide) -> Vec<Option<Sport>> {
    (s.home.rows().iter())
        .flat_map(|row| row.cards.iter().filter_map(HomeCard::event))
        .map(|card| card.sport())
        .collect()
}

fn desktop(fake: Option<&Fake>) -> Home {
    home(SIZES[1], fake, &two_events(), Vec::new())
}

#[test]
fn home_asks_about_its_events_after_five_seconds_and_names_their_sport() {
    let fake = answering(&[
        FOOTBALL,
        r#""state":"ready","sport":"equestrian","confidence":0.8"#,
    ]);
    let history = vec![viewed("Ghost FC", "Phantom FC", 1)];
    let mut home = home(SIZES[0], Some(&fake), &two_events(), history);
    let wait = home.wait().unwrap();
    home.rt.frame(wait - 0.01);
    assert!(fake.asked().is_empty());
    home.rt.frame(0.02);
    home.until_labelled(&[Some(Sport::Football), Some(Sport::Equestrian)]);
    let asked = fake.asked();
    assert_eq!(asked.len(), 1);
    for side in ["alpha fc", "beta united", "gamma fc", "delta united"] {
        assert!(asked[0].contains(side), "{}", asked[0]);
    }
    for watched in ["ghost", "phantom"] {
        assert!(
            !asked[0].contains(watched),
            "Watch History never leaves the device"
        );
    }

    // On both cards, and for the focused one in the band.
    let named = |text: &str| {
        (home.rt.elements().iter())
            .filter(|element| element.text.as_deref() == Some(text))
            .count()
    };
    assert_eq!(named("\u{a0}· likely football"), 2);
    assert_eq!(named("\u{a0}· likely equestrian sports"), 1);
    assert_eq!(home.rt.state.home.diagnostics().sports, 2);
    assert_eq!(home.wait(), None, "nothing is left to ask");
}

/// An answer that changes nothing drawn still sets the next wait.
#[test]
fn a_hub_with_no_answer_yet_is_asked_again_when_the_wait_it_names_is_over() {
    let fake = answering(&[PENDING, PENDING]);
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.answered();
    assert_eq!(sports(&home.rt.state), [None, None]);
    answer(&fake, &[FOOTBALL, FOOTBALL]);
    home.wait_out(30.);
    home.until_labelled(&[Some(Sport::Football); 2]);
    assert_eq!(fake.asked().len(), 2);
}

#[test]
fn a_hidden_app_asks_nothing_and_shown_again_waits_only_what_remains() {
    let fake = answering(&[]);
    fake.answer_questions(("429 Too Many Requests\r\nRetry-After: 30", ""));
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.answered();
    home.rt.state.catalog.set_active(HOST, false);
    until(&mut home.rt, |s| s.activation.is_none());
    home.rt.frame(20.);
    home.rt.state.catalog.set_active(HOST, true);
    until(&mut home.rt, |s| s.activation.is_some());
    assert_eq!(fake.asked().len(), 1);
    home.wait_out(10.);
    home.answered();
    assert_eq!(fake.asked().len(), 2);
}

/// A question is about what Home shows, so none goes out from the Guide.
#[test]
fn the_guide_asks_nothing_and_back_on_home_only_what_remains_is_waited() {
    let fake = answering(&[PENDING, PENDING]);
    let mut home = desktop(Some(&fake));
    home.show(Shown::Guide);
    home.rt.frame(60.);
    assert!(fake.asked().is_empty());
    home.show(Shown::Home);
    home.answered();
    assert_eq!(fake.asked().len(), 1, "the first wait was over");

    home.show(Shown::Guide);
    home.rt.frame(20.);
    home.show(Shown::Home);
    home.wait_out(10.);
    // The answer to this one comes while the Guide is shown.
    home.show(Shown::Guide);
    home.answered();
    assert_eq!(fake.asked().len(), 2);
    answer(&fake, &[FOOTBALL, FOOTBALL]);
    home.rt.frame(60.);
    assert_eq!(fake.asked().len(), 2);

    home.show(Shown::Home);
    home.until_labelled(&[Some(Sport::Football); 2]);
    assert_eq!(fake.asked().len(), 3);
}

/// Video, Watch and Setup take Home's place while it is still the screen to come
/// back to. Nobody sees its Events then, so none of them is asked about.
#[test]
fn home_asks_nothing_while_something_is_drawn_in_its_place() {
    let playing = |home: &mut Home, fullscreen| {
        let card = home.rt.state.home.card(HomeRow::NextUp, 0).unwrap();
        let channel = card.event().unwrap().shown_entry().members()[0]
            .channel()
            .id()
            .clone();
        let mut state = TvPlaybackSnapshot {
            selected: Some(TvTuneTarget::new(channel, 1)),
            phase: TvPlaybackPhase::Playing,
            ..Default::default()
        };
        state.controls.fullscreen = fullscreen;
        let activation = home.rt.state.activation.unwrap();
        let played = Message::Playback(activation, Box::new(state));
        home.rt.state.sender.send(played);
        home.rt.frame(0.);
        home.rt.settle_all();
    };
    let cover = |home: &mut Home, place: &str, covered: bool| {
        match place {
            "fullscreen" => playing(home, covered),
            "watch" if covered => {
                playing(home, false);
                home.rt.update(|s, _| s.show_watch());
                assert!(home.rt.state.watching());
            }
            "watch" => home.rt.update(|s, _| s.leave_watch()),
            _ => home.rt.update(|s, _| {
                let setup = || Setup::start(CatalogProgress::NotConfigured).unwrap();
                s.setup = covered.then(setup);
            }),
        }
        home.rt.frame(0.);
    };
    for (screen, place) in [
        (SIZES[0], "fullscreen"),
        (SIZES[1], "fullscreen"),
        (SIZES[2], "fullscreen"),
        (SIZES[2], "watch"),
        (SIZES[1], "setup"),
    ] {
        let case = format!("{:?} {place}", screen.0);
        let fake = answering(&[PENDING, PENDING]);
        let mut home = home(screen, Some(&fake), &two_events(), Vec::new());
        cover(&mut home, place, true);
        assert_eq!(home.rt.state.shown, Shown::Home, "{case}");
        home.rt.frame(60.);
        home.rt.frame(60.);
        let wait = home.wait().expect("a question under way waits for nothing");
        assert!(wait < 0., "{case}: {wait}");
        assert!(fake.asked().is_empty(), "{case}");

        cover(&mut home, place, false);
        home.answered();
        assert_eq!(fake.asked().len(), 1, "{case}: the first wait was over");
        cover(&mut home, place, true);
        home.rt.frame(20.);
        cover(&mut home, place, false);
        home.wait_out(10.);
        home.answered();
        assert_eq!(fake.asked().len(), 2, "{case}: only what remained");
    }
}

#[test]
fn without_a_hub_home_never_wants_to_ask() {
    let mut without = desktop(None);
    assert_eq!(without.wait(), None);
    without.rt.frame(60.);
    assert_eq!(without.wait(), None);

    // One that was removed is asked no more either.
    let fake = answering(&[PENDING, PENDING]);
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.answered();
    hub::remove_elsewhere(&home.rt);
    until(&mut home.rt, |s| s.hub.permit().is_none());
    assert_eq!(home.wait(), None);
    home.rt.frame(60.);
    assert_eq!(home.wait(), None);
    assert_eq!(fake.asked().len(), 1);
}

/// However long the first frame takes, the first wait starts with it.
#[test]
fn nothing_is_asked_before_the_first_frame() {
    for screen in SIZES {
        let fake = answering(&[FOOTBALL, FOOTBALL]);
        let mut home = starting(screen, Some(&fake), &two_events(), Vec::new());
        assert_ne!(home.rt.state.first_frame, FirstFrame::Presented);
        home.rt.frame(60.);
        home.rt.frame(60.);
        assert!(fake.asked().is_empty(), "{:?}", screen.0);

        home.first_frame();
        home.wait_out(5.);
        home.until_labelled(&[Some(Sport::Football); 2]);
        assert_eq!(fake.asked().len(), 1, "{:?}", screen.0);
    }
}

/// The first frame can be reported after the app was hidden again.
#[test]
fn a_first_frame_reported_while_hidden_starts_no_wait() {
    let fake = answering(&[FOOTBALL, FOOTBALL]);
    let mut home = starting(SIZES[0], Some(&fake), &two_events(), Vec::new());
    home.rt.state.catalog.set_active(HOST, false);
    until(&mut home.rt, |s| s.activation.is_none());
    home.first_frame();
    home.rt.frame(60.);
    assert!(fake.asked().is_empty());
    home.rt.state.catalog.set_active(HOST, true);
    until(&mut home.rt, |s| s.activation.is_some());
    home.wait_out(5.);
    home.until_labelled(&[Some(Sport::Football); 2]);
}

#[test]
fn a_wait_that_ends_while_the_app_is_hidden_asks_once_it_is_shown() {
    let fake = answering(&[FOOTBALL, FOOTBALL]);
    let mut home = desktop(Some(&fake));
    assert!(home.wait().is_some());
    home.rt.state.catalog.set_active(HOST, false);
    until(&mut home.rt, |s| s.activation.is_none());
    home.rt.frame(60.);
    home.rt.frame(60.);
    let wait = home.wait().expect("a question under way waits for nothing");
    assert!(wait < 0., "{wait}");
    assert!(fake.asked().is_empty());

    home.rt.state.catalog.set_active(HOST, true);
    home.until_labelled(&[Some(Sport::Football); 2]);
    assert_eq!(fake.asked().len(), 1);
}

#[test]
fn a_refused_token_takes_the_labels_and_only_a_good_check_asks_again() {
    let fake = answering(&[FOOTBALL, PENDING]);
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.until_labelled(&[Some(Sport::Football), None]);
    assert_eq!(reported(&home.rt.state), 1);

    fake.answer_questions(REFUSED);
    home.wait_out(30.);
    until(&mut home.rt, |s| {
        s.hub.status() == HubStatus::Failed(HubError::Refused)
    });
    assert_eq!(sports(&home.rt.state), [None, None]);
    assert!(!home.says("\u{a0}· likely football"));
    assert_eq!(reported(&home.rt.state), 0, "told with the refusal");
    // A check that fails otherwise leaves the token refused.
    fake.answer_checks(("502 Bad Gateway", ""));
    home.rt.state.catalog.hub().unwrap().test();
    until(&mut home.rt, |s| {
        s.hub.status() == HubStatus::Failed(HubError::Unexpected)
    });
    assert_eq!(home.wait(), None);

    answer(&fake, &[FOOTBALL, FOOTBALL]);
    fake.answer_checks(ACCEPTED);
    home.rt.state.catalog.hub().unwrap().test();
    until(&mut home.rt, |s| s.hub.status() == HubStatus::Connected);
    home.wait_out(5.);
    home.until_labelled(&[Some(Sport::Football); 2]);
    assert_eq!(fake.asked().len(), 3);
}

/// Where Home is not drawn, its lost labels are told of and nothing is drawn.
#[test]
fn a_refusal_while_the_guide_is_shown_redraws_nothing() {
    let fake = answering(&[FOOTBALL, FOOTBALL]);
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.until_labelled(&[Some(Sport::Football); 2]);
    home.show(Shown::Guide);
    home.rt.frame(0.);
    assert_eq!(reported(&home.rt.state), 2);
    let commits = home.rt.present_view_commits();
    fake.answer_checks(REFUSED);
    home.rt.state.catalog.hub().unwrap().test();
    until(&mut home.rt, |s| {
        s.hub.status() == HubStatus::Failed(HubError::Refused)
    });
    home.rt.frame(0.);
    assert_eq!(home.rt.present_view_commits(), commits);
    assert_eq!(reported(&home.rt.state), 0);
    home.show(Shown::Home);
    assert!(!home.says("\u{a0}· likely football"));
}

/// A Save that fails, or that saves the settings already saved, leaves what
/// Home learned. Only another Hub makes it start over.
#[test]
fn only_a_save_of_another_hub_makes_home_forget_its_answers() {
    let fake = answering(&[FOOTBALL, r#""state":"rejected""#]);
    let labelled = [Some(Sport::Football), None];
    let mut home = desktop(Some(&fake));
    home.wait_out(5.);
    home.until_labelled(&labelled);

    let unreachable = Fake::start(("502 Bad Gateway", ""));
    let other = Fake::start(ACCEPTED);
    for (address, saved) in [
        (&unreachable.address, false),
        (&fake.address, true),
        (&other.address, true),
    ] {
        home.rt.update(|s, _| s.open_sources());
        home.rt.frame(0.);
        hub::save(&mut home.rt, address);
        let sheet = home.rt.state.source.sheet.as_ref().unwrap();
        assert_eq!(sheet.feedback == Some("Hub saved."), saved);
        home.rt.update(|s, tx| s.close_sources(tx));
        home.rt.frame(0.);
        home.rt.settle_all();
        home.rt.frame(0.);
        if *address == other.address {
            assert_eq!(sports(&home.rt.state), [None, None]);
            assert!(!home.says("\u{a0}· likely football"));
            assert!(home.wait().is_some());
        } else {
            assert_eq!(sports(&home.rt.state), labelled);
            assert!(home.says("\u{a0}· likely football"));
            assert_eq!(home.wait(), None, "nothing is left to ask");
        }
    }
}

/// A press belongs to the card it began on, so an answer that comes under a
/// finger takes nothing from it.
#[test]
fn a_tap_opens_the_card_it_pressed_whatever_answer_came_under_it() {
    let fake = answering(&[FOOTBALL, FOOTBALL]);
    // Alpha, watched before, is three hours off. Gamma, on now, would go
    // before it once football counts.
    let mut home = home(
        SIZES[2],
        Some(&fake),
        &[
            event(ORBIT, "Alpha FC", "Beta United", 180),
            event(ORBIT, "Gamma FC", "Delta United", 10),
        ],
        vec![
            viewed("Alpha FC", "One FC", 1),
            viewed("Two FC", "Alpha FC", 2),
        ],
    );
    let alpha = HomeFocus::Card {
        row: HomeRow::ForYou,
        index: 0,
    };
    let screen = &home.rt.state.home;
    let key = card_key(screen, screen.card(HomeRow::ForYou, 0).unwrap());
    let (x, y) = home.rt.find(&key).unwrap();
    let wait = home.wait().unwrap();
    home.rt.frame(wait - 0.1);
    home.rt.touch(1, Started, x, y, 0.);
    home.rt.frame(0.11);
    until(&mut home.rt, |s| sports(s).iter().all(Option::is_some));
    home.rt.touch(1, Ended, x, y, 0.15);
    home.rt.frame(0.);
    assert_eq!(home.rt.state.home.focus(), alpha);
    let (_, chosen) = home.rt.state.home.chooser().expect("the tap opens a card");
    assert_eq!(chosen.sides().unwrap().0, "Alpha FC");
}

/// The guess follows the service name, and its quality chip if it has one. Where
/// it does not fit whole it goes, and the name keeps the line it had.
#[test]
fn the_sport_is_drawn_whole_after_the_service_or_not_at_all() {
    const CUE: &str = r#""state":"ready","sport":"cue_darts","confidence":0.9"#;
    const LONG: &str = "Northern Lights Championship Sports Extra XYZ SE";
    for screen in SIZES {
        for (group, quality, state, sport, fits) in [
            (ORBIT, "", FOOTBALL, "football", true),
            (ORBIT, "4K: ", FOOTBALL, "football", true),
            (ORBIT, "4K: ", CUE, "cue sports or darts", false),
            (LONG, "", CUE, "cue sports or darts", false),
        ] {
            let side = format!("{quality}Alpha FC");
            let fake = answering(&[state]);
            let listed = [event(group, &side, "Beta United", 5)];
            let mut home = home(screen, Some(&fake), &listed, Vec::new());
            let name = {
                let card = home.rt.state.home.card(HomeRow::NextUp, 0).unwrap();
                card.event().unwrap().shown_entry().name().to_owned()
            };
            // The card's line is the last of these: the band draws first.
            let rect = |home: &Home, text: &str| {
                let elements = home.rt.elements();
                let drawn = elements.iter().rfind(|e| e.text.as_deref() == Some(text));
                drawn.map(|element| element.rect)
            };
            let before = rect(&home, &name).unwrap();
            let chip_before = rect(&home, "UHD");
            assert_eq!(chip_before.is_some(), !quality.is_empty());
            home.wait_out(5.);
            until(&mut home.rt, |s| sports(s)[0].is_some());
            home.rt.settle_all();
            home.rt.frame(0.);

            let case = format!("{:?} {group} {quality}{sport}", screen.0);
            assert_eq!(rect(&home, &name), Some(before), "{case}");
            assert_eq!(rect(&home, "UHD"), chip_before, "{case}");
            let [x, y, w, h] = chip_before.unwrap_or(before);
            let guess = rect(&home, &format!("\u{a0}· likely {sport}")).unwrap();
            if fits {
                let key = card_key(
                    &home.rt.state.home,
                    home.rt.state.home.card(HomeRow::NextUp, 0).unwrap(),
                );
                let ([card, _, width, _], _) = home.rt.presented(&key).unwrap();
                assert!(guess[0] >= x + w && guess[0] < x + w + 16., "{case}");
                assert!((guess[1] - y).abs() < h, "{case}: on the same line");
                assert!(guess[0] + guess[2] <= card + width, "{case}: not cut");
            } else {
                assert!(guess[1] >= before[1] + before[3], "{case}: it goes");
            }
        }
    }
}
