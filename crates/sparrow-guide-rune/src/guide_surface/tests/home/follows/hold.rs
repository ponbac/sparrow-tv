//! OK of a television's remote, going down, repeating and coming up.

use super::*;

const OK: fn() -> KeyEvent = || KeyEvent::from(Key::Enter);

impl Home {
    fn ok_down(&mut self) {
        self.rt.key(OK());
        draw(&mut self.rt);
    }

    fn ok_repeats(&mut self) {
        self.rt.repeat_key(OK());
        draw(&mut self.rt);
    }

    fn ok_up(&mut self) {
        self.rt.key_up(OK());
        draw(&mut self.rt);
    }
}

#[test]
fn a_tap_tunes_an_event_card_once_as_it_comes_up() {
    let mut home = home(FormFactor::Television, TV, &matches());
    home.ok_down();
    home.sent_nothing();
    home.ok_up();
    assert_eq!(home.tuned(), home.channel(0));
    home.ok_up();
    home.sent_nothing();
    assert_eq!(home.sheet_focus(), None);
    // The first press lost its release.
    home.set_focus(SECOND);
    home.ok_down();
    home.ok_down();
    home.sent_nothing();
    home.ok_up();
    assert_eq!(home.tuned(), home.channel(1));
}

#[test]
fn a_hold_opens_the_follow_rows_once_and_nothing_else() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.ok_down();
    home.ok_repeats();
    assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
    for _ in 0..3 {
        home.ok_repeats();
    }
    home.ok_up();
    assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
    assert!(edits.take().is_none(), "no row was pressed");
    home.sent_nothing();

    home.ok_down();
    assert_eq!(edits.take().unwrap().target, team("Alpha FC"));
}

type Between = (&'static str, fn(&mut Home));

/// What comes between OK going down and its repeat or its release ends the
/// press, also when the same card has the focus again by then.
#[test]
fn a_press_does_nothing_once_something_came_between() {
    let mut home = home(FormFactor::Television, TV, &matches());
    let between: [Between; 8] = [
        ("another key", |home| home.keys([Key::Right, Key::Left])),
        ("Back", |home| assert!(!back(&mut home.rt))),
        ("another focus", |home| {
            home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Search));
        }),
        ("the window left", |home| {
            home.rt.window_focus(false);
            home.rt.window_focus(true);
        }),
        ("another window over the app", |home| {
            let left = Message::Host(host::Event::KeysLeft);
            home.rt.state.sender.send(left);
        }),
        ("another screen", |home| {
            let clock = home.rt.clock();
            home.rt.state.show(Shown::Guide, clock);
            home.rt.state.show(Shown::Home, clock);
        }),
        ("a sheet", |home| home.rt.state.open_sources()),
        ("a new catalog", |home| {
            let generation = home.rt.state.home.generation();
            load(&home.rt.state.catalog, &matches(), "");
            home.until(|s| s.home.generation() != generation && s.home.state() == HomeState::Ready);
        }),
    ];
    for (what, happens) in between {
        for end in [Home::ok_repeats, Home::ok_up] {
            home.set_focus(FIRST);
            home.ok_down();
            happens(&mut home);
            end(&mut home);
            home.sent_nothing();
            assert_eq!(home.sheet_focus(), None, "{what}");
            let searching = home.rt.state.search.flow.state().view();
            assert_eq!(searching, SearchView::Closed, "{what}");
            if home.rt.state.source.sheet.is_some() {
                assert!(back(&mut home.rt));
            }
            home.ok_up();
            home.sent_nothing();
        }
    }
    home.set_focus(FIRST);
    home.keys([Key::Enter]);
    assert_eq!(home.tuned(), home.channel(0), "the next press tunes");
}

/// OK with a modifier other than Shift is no press, also when the modifier came
/// after OK went down. Shift makes no difference, as for the other keys.
#[test]
fn ok_does_nothing_on_an_event_card_while_a_modifier_is_held() {
    let mut home = home(FormFactor::Television, TV, &matches());
    let with = |mods| {
        let mut ok = OK();
        ok.mods = mods;
        ok
    };
    let none = Mods::NONE;
    for mods in [
        Mods { ctrl: true, ..none },
        Mods { alt: true, ..none },
        Mods { logo: true, ..none },
        Mods { cmd: true, ..none },
    ] {
        let ends: [fn(&mut Runtime<Guide>, KeyEvent); 2] =
            [|rt, ok| _ = rt.key_up(ok), |rt, ok| rt.repeat_key(ok)];
        for end in ends {
            home.set_focus(FIRST);
            home.ok_down();
            end(&mut home.rt, with(mods));
            draw(&mut home.rt);
            // The modifier comes up first, and then OK.
            home.ok_up();
            home.sent_nothing();
            assert_eq!(home.sheet_focus(), None, "{mods:?}");
        }
        home.rt.key(with(mods));
        home.ok_up();
        home.sent_nothing();
    }
    let shifted = with(Mods {
        shift: true,
        ..none
    });
    home.rt.key(shifted.clone());
    home.rt.key_up(shifted);
    draw(&mut home.rt);
    assert_eq!(home.tuned(), home.channel(0));
}

/// Closing a sheet with OK leaves the key down on the card behind it.
#[test]
fn a_hold_that_began_elsewhere_does_nothing_on_a_card() {
    let mut home = home(FormFactor::Television, TV, &matches());
    home.choose(0);
    assert!(home.rt.state.home.set_chooser_focus(CarrierFocus::Close));
    home.ok_down();
    assert_eq!((home.sheet_focus(), home.focus()), (None, MORE));
    home.set_focus(FIRST);
    for _ in 0..3 {
        home.ok_repeats();
    }
    home.ok_up();
    assert_eq!(home.sheet_focus(), None);
    home.sent_nothing();
}

#[test]
fn ok_acts_as_it_goes_down_off_an_event_card() {
    let mut listed = matches();
    listed.push((LINEAR.to_owned(), "Orbit One".to_owned()));
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &listed);
    home.watch(LINEAR, "Orbit One");
    let channel = home.watched().family().variants()[0].channel().id().clone();
    // The rest of the press does nothing more.
    let end = |home: &mut Home| {
        home.ok_repeats();
        home.ok_up();
        home.sent_nothing();
    };

    home.set_focus(WATCHED);
    home.ok_down();
    assert_eq!(home.tuned(), channel);
    end(&mut home);
    assert_eq!(home.sheet_focus(), None);

    home.set_focus(MORE);
    home.ok_down();
    let opened = home.sheet_focus();
    assert!(!matches!(opened, None | Some(CarrierFocus::Follow(_))));
    end(&mut home);
    assert_eq!(home.sheet_focus(), opened);
    assert!(back(&mut home.rt));

    home.open_follows(0);
    home.ok_down();
    assert!(edits.take().is_some(), "a Follow row");
    end(&mut home);
    assert!(back(&mut home.rt));

    home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Switch));
    home.ok_down();
    assert_eq!(home.rt.state.shown, Shown::Guide);
    end(&mut home);
    assert_eq!(home.rt.state.shown, Shown::Guide);
}

/// They have their own ways to the Follow rows.
#[test]
fn enter_tunes_as_it_goes_down_where_there_is_no_remote() {
    for (form, size) in [
        (FormFactor::Desktop, DESKTOP),
        (FormFactor::Handheld, PORTRAIT),
    ] {
        let mut home = home(form, size, &matches());
        home.set_focus(FIRST);
        home.ok_down();
        assert_eq!(home.tuned(), home.channel(0), "{form:?}");
        home.ok_repeats();
        assert!(!home.rt.key_up(OK()), "{form:?} leaves it to the host");
        home.sent_nothing();
        assert_eq!(home.sheet_focus(), None, "{form:?}");
    }
}

/// An arrow may come up after OK went down, and neither ends the press nor
/// draws anything.
#[test]
fn an_arrow_rolled_into_ok_leaves_the_press() {
    let mut home = home(FormFactor::Television, TV, &matches());
    home.set_focus(MORE);
    home.rt.key(KeyEvent::from(Key::Right));
    home.rt.frame(0.);
    assert_eq!(home.focus(), SECOND);
    home.ok_down();
    let drawn = home.drawn();
    home.rt.key_up(KeyEvent::from(Key::Right));
    assert_eq!(home.drawn(), drawn);
    home.sent_nothing();
    home.ok_up();
    assert_eq!(home.tuned(), home.channel(1));
}
