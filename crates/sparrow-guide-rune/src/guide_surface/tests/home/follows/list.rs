//! The list of Follows over the Sources sheet. What it lists, and how its keys
//! step, is tested with `FollowsList`.

use super::*;
use guide_view::follows_sheet::row_key;
use sparrow_tv_guide::follows_list::FollowsListFocus::{self, Close, Row};

fn phrase(title: &str) -> FollowTarget {
    FollowTarget::Phrase(text(title))
}

/// Team0 FC and on.
fn many(rows: usize) -> FollowsState {
    kept((0..rows).map(|row| team(&format!("Team{row} FC"))))
}

/// Home with `follows` published, under the Sources sheet.
fn sources(form: FormFactor, size: (f32, f32), follows: FollowsState) -> (Home, FollowEdits) {
    let (mut home, edits) = answering(form, size, &matches());
    home.until(|s| s.clear_history_control().enabled());
    edits.publish(follows);
    home.next_message();
    home.rt.state.open_sources();
    draw(&mut home.rt);
    (home, edits)
}

/// [`sources`] with the list open.
fn list(form: FormFactor, size: (f32, f32), follows: FollowsState) -> (Home, FollowEdits) {
    let (mut home, edits) = sources(form, size, follows);
    home.see_follows();
    (home, edits)
}

impl Home {
    fn source_focus(&self) -> Option<SourceFocus> {
        Some(self.rt.state.source.sheet.as_ref()?.focus)
    }

    fn go_to_source(&mut self, control: SourceFocus) {
        for _ in 0..20 {
            if self.source_focus() == Some(control) {
                return;
            }
            self.keys([Key::Down]);
        }
        panic!("Down never reaches {control:?}");
    }

    fn see_follows(&mut self) {
        self.go_to_source(SourceFocus::SeeFollows);
        self.keys([Key::Enter]);
        assert!(self.list_focus().is_some());
    }

    fn list_focus(&self) -> Option<FollowsListFocus> {
        Some(self.rt.state.open_list()?.list.focus())
    }

    /// The element key of a row as it reads now.
    fn row_key(&self, row: usize) -> String {
        let FollowsState::Ready(follows) = &self.rt.state.follows else {
            panic!("no Follows");
        };
        row_key(self.rt.state.open_list().unwrap(), row, follows)
    }

    fn row(&self, row: usize) -> ElementInfo {
        self.element(&self.row_key(row))
    }

    /// The element rows scroll in.
    fn list_area(&self) -> [f32; 4] {
        let opening = self.rt.state.open_list().unwrap().opening;
        self.element(&format!("follows-list-{opening}")).rect
    }

    /// The one edit written, which the store then keeps as `follows`.
    fn kept_as(&mut self, edits: &mut FollowEdits, follows: FollowsState) -> FollowEdit {
        let edit = edits.take().expect("the press is written");
        edits.publish(follows);
        self.next_message();
        edit
    }

    /// Back on the Sources sheet, at See Follows, drawn whole.
    fn assert_back_on_see_follows(&self) {
        assert_eq!(self.list_focus(), None);
        assert_eq!(self.source_focus(), Some(SourceFocus::SeeFollows));
        let view = self.element("sources-viewport").rect;
        assert!(inside(view, self.element("reveal-SeeFollows").rect));
    }
}

fn press_at(rt: &mut Runtime<Guide>, x: f32, y: f32) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    draw(rt);
}

/// Wherever it is drawn, also half out of view.
fn middle(rect: [f32; 4]) -> (f32, f32) {
    (rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.)
}

#[test]
fn the_sources_sheet_says_what_is_followed_and_offers_the_list_once_it_is_read() {
    for (form, size) in ALL_SIZES {
        let (mut home, edits) = sources(form, size, FollowsState::Loading);
        for (follows, line, opens) in [
            (FollowsState::Loading, "Reading Follows…", false),
            (kept([]), "Nothing followed yet.", true),
            (following(&["Alpha FC"]), "1 team followed.", true),
            (kept([phrase("Orbit Cup")]), "1 title followed.", true),
            (
                kept([team("Alpha FC"), phrase("Orbit Cup"), phrase("Orbit Play")]),
                "1 team and 2 titles followed.",
                true,
            ),
            (FollowsState::Off, FOLLOWS_OFF, false),
        ] {
            let off = matches!(follows, FollowsState::Off);
            edits.publish(follows);
            home.next_message();
            draw(&mut home.rt);
            let said = home.line(line);
            assert!(
                said.rect[3] <= if off { 3. } else { 2. } * 26. * home.rt.state.layout.unit + 0.5
            );
            assert_eq!(home.says("See Follows"), !off, "{line}");

            home.rt.state.source.sheet.as_mut().unwrap().focus = SourceFocus::ClearHistory;
            home.keys([Key::Down]);
            let next = if opens {
                SourceFocus::SeeFollows
            } else {
                SourceFocus::HubSetUp
            };
            assert_eq!(home.source_focus(), Some(next), "{size:?}: {line}");
            if opens {
                let view = home.element("sources-viewport").rect;
                assert!(inside(view, home.element("reveal-SeeFollows").rect));
                home.keys([Key::Down]);
                assert_eq!(home.source_focus(), Some(SourceFocus::HubSetUp));
            }
        }
    }
}

#[test]
fn see_follows_opens_the_list_in_the_place_of_sources_and_back_returns_to_it() {
    let follows = kept([phrase("Orbit Cup"), team("Alpha FC")]);
    let (mut home, _edits) = sources(FormFactor::Television, TV, follows);
    *home
        .rt
        .state
        .source
        .field(sparrow_tv_guide::setup::SetupField::M3u) = "typed".to_owned();
    home.see_follows();
    assert_eq!(home.list_focus(), Some(Row(0)));
    assert!(home.row(0).rect[1] < home.row(1).rect[1]);
    assert!(home.says("Alpha FC") && home.says("Team"));
    assert!(home.says("Orbit Cup") && home.says("Title"));
    assert!(home.says("Press a row to remove it, or to follow it again."));
    assert!(!home.says("See Follows"), "one sheet is drawn");

    assert!(back(&mut home.rt));
    home.assert_back_on_see_follows();
    assert!(home.rt.state.source.draft().has_m3u, "with what was typed");
    assert!(back(&mut home.rt));
    assert_eq!(home.source_focus(), None);
}

#[test]
fn with_nothing_followed_the_list_says_how_to_follow() {
    for (form, size) in ALL_SIZES {
        let (home, _edits) = list(form, size, kept([]));
        assert_eq!(home.list_focus(), Some(Close));
        // The menu key may be the Shield's own, so a television names the hold.
        let line = home.line(match form {
            FormFactor::Television => "Hold OK on an Event on Home to follow a team or a title.",
            _ => "Follow a team or a title from an Event on Home.",
        });
        assert!(whole(&line), "{size:?}");
        assert!(!home.says("Press a row to remove it, or to follow it again."));
    }
}

/// Back is in the tests above. A held Back closes one sheet.
#[test]
fn each_way_out_closes_only_the_list_and_blank_space_keeps_it() {
    let (mut home, _edits) = sources(FormFactor::Desktop, DESKTOP, following(&["Alpha FC"]));
    for way in ["escape", "g", "close by key", "close", "scrim"] {
        home.see_follows();
        let panel = home.element("follows").rect;
        press_at(&mut home.rt, panel[0] + 10., bottom(panel) - 10.);
        assert_eq!(home.list_focus(), Some(Row(0)), "blank space");
        match way {
            "escape" => {
                home.keys([Key::Escape]);
                home.rt.repeat_key(KeyEvent::from(Key::Escape));
                draw(&mut home.rt);
            }
            "g" => home.keys([Key::Text("g".into())]),
            "close by key" => home.keys([Key::Up, Key::Enter]),
            "close" => click(&mut home.rt, "follows-close"),
            _ => press_at(&mut home.rt, panel[0] - 10., 10.),
        }
        home.assert_back_on_see_follows();
    }
}

/// A control that confirms acts on a key only where it is seen, so the sheet
/// has to know where it is scrolled to after the list gave way.
#[test]
fn the_sheet_that_comes_back_still_confirms_what_it_shows() {
    let (mut home, _edits) = list(FormFactor::Desktop, (960., 400.), kept([]));
    assert!(back(&mut home.rt));
    home.assert_back_on_see_follows();
    home.keys([Key::Up]);
    assert_eq!(home.source_focus(), Some(SourceFocus::ClearHistory));
    home.keys([Key::Enter]);
    assert!(home.says("Press again to clear"));
}

#[test]
fn the_keys_keep_the_focused_row_in_view_and_a_new_opening_starts_at_the_top() {
    for (form, size) in [(FormFactor::Television, TV), (FormFactor::Desktop, DESKTOP)] {
        let (mut home, _edits) = list(form, size, many(30));
        let first = home.row(0).rect;
        for row in 1..30 {
            home.keys([Key::Down]);
            assert_eq!(home.list_focus(), Some(Row(row)));
            assert!(inside(home.list_area(), home.row(row).rect), "{row}");
        }
        assert!(home.row(0).rect[1] < first[1]);
        home.keys([Key::Down]);
        assert_eq!(home.list_focus(), Some(Row(29)));
        home.keys([Key::Left, Key::Right]);
        assert_eq!(home.list_focus(), Some(Row(29)));

        assert!(back(&mut home.rt));
        home.see_follows();
        assert_eq!(home.row(0).rect, first);
        home.keys(vec![Key::Down; 29]);
        home.keys(vec![Key::Up; 30]);
        assert_eq!(home.list_focus(), Some(Close));
        assert_eq!(home.row(0).rect, first, "Close shows the top");
    }
}

/// OK on a row the viewer cannot see would change it unseen. A row that is
/// partly in view counts as away for a key, and the pointer presses what it is
/// on.
#[test]
fn ok_brings_a_row_that_was_scrolled_away_back_and_then_acts_on_it() {
    for (form, size) in ALL_SIZES {
        let (mut home, mut edits) = list(form, size, many(30));
        for away in [0, 29] {
            let wheel = |home: &mut Home, dy: f32| {
                let (x, y) = middle(home.list_area());
                home.rt.wheel(x, y, dy);
                draw(&mut home.rt);
            };
            assert_eq!(home.list_focus(), Some(Row(away)));
            assert!(inside(home.list_area(), home.row(away).rect), "{size:?}");
            let layout = home.rt.state.layout;
            let [top, under] = guide_view::follows_sheet::row_at(layout, away);
            let [_, first, ..] = home.row(0).rect;
            let [_, y, _, h] = home.row(away).rect;
            assert!((y - first - top).abs() < 0.5 && (h - under + top).abs() < 0.5);

            wheel(&mut home, if away == 0 { -h * 0.75 } else { 5000. });
            assert!(!inside(home.list_area(), home.row(away).rect), "{size:?}");
            home.keys([Key::Enter]);
            assert!(edits.take().is_none(), "{size:?}: {away}");
            draw(&mut home.rt);
            assert!(inside(home.list_area(), home.row(away).rect), "{size:?}");
            home.keys([Key::Enter]);
            let edit = edits.take().expect("the second press acts");
            assert_eq!(edit.target, team(&format!("Team{away} FC")));
            home.answer(edit, Err(FollowsError::Unavailable));
            home.keys(vec![Key::Down; 29]);
            draw(&mut home.rt);
        }
    }
}

/// A second press in the same place undoes the first, so the list may not move
/// under the pointer.
#[test]
fn a_press_on_a_row_the_edge_cuts_acts_where_it_is_drawn() {
    let (mut home, mut edits) = list(FormFactor::Desktop, DESKTOP, many(30));
    let area = home.list_area();
    let (x, y) = middle(area);
    home.rt.wheel(x, y, -10.);
    draw(&mut home.rt);
    assert!(home.row(0).rect[1] < area[1], "the wheel scrolls it");
    let cut = (0..30).find(|&row| bottom(home.row(row).rect) > bottom(area) + 1.);
    let cut = cut.unwrap();
    let before = home.row(cut).rect;
    press_at(&mut home.rt, x, before[1] + 5.);
    let edit = edits.take().unwrap();
    assert_eq!(edit.target, team(&format!("Team{cut} FC")));
    assert_eq!(edit.want, FollowState::Removed);
    assert_eq!(home.list_focus(), Some(Row(cut)));
    assert_eq!(home.row(cut).rect, before);
}

#[test]
fn on_a_phone_a_swipe_writes_nothing_and_a_tap_on_a_scrolled_row_writes_once() {
    let (mut home, mut edits) = list(FormFactor::Handheld, PORTRAIT, many(30));
    assert!(home.row(0).rect[3] >= 48., "room for a finger");
    let (x, y) = middle(home.row(3).rect);
    home.rt.touch(1, Started, x, y, 0.);
    for step in 1..=5 {
        let at = 0.016 * f64::from(step);
        home.rt.touch(1, Moved, x, y - 30. * step as f32, at);
        home.rt.frame(0.016);
    }
    home.rt.touch(1, Ended, x, y - 150., 0.1);
    draw(&mut home.rt);
    assert!(home.row(3).rect[1] < y - 60., "it scrolled");
    assert!(edits.take().is_none());

    let (x, y) = middle(home.row(6).rect);
    home.rt.touch(2, Started, x, y, 5.);
    home.rt.touch(2, Ended, x, y, 5.05);
    draw(&mut home.rt);
    assert_eq!(edits.take().unwrap().target, team("Team6 FC"));
    assert!(edits.take().is_none());
}

#[test]
fn a_press_removes_a_follow_and_a_second_press_brings_it_back() {
    let (mut home, mut edits) = list(
        FormFactor::Television,
        TV,
        following(&["Alpha FC", "Beta United"]),
    );
    home.keys([Key::Enter]);
    assert!(!home.says("Press to follow again"), "not before it is kept");
    let edit = home.kept_as(&mut edits, following(&["Beta United"]));
    assert_eq!(
        (&edit.target, edit.want),
        (&team("Alpha FC"), FollowState::Removed)
    );
    assert!(home.says("Alpha FC") && home.says(" · Removed"));
    assert!(home.says("Press to follow again"));
    assert_eq!(home.list_focus(), Some(Row(0)), "in its place");
    home.answer(edit, Ok(Durability::Durable));

    home.keys([Key::Enter]);
    let edit = home.kept_as(&mut edits, following(&["Beta United", "Alpha FC"]));
    assert_eq!(
        (&edit.target, edit.want),
        (&team("Alpha FC"), FollowState::Active)
    );
    assert!(!home.says(" · Removed"));
    assert!(home.row(0).rect[1] < home.row(1).rect[1], "in its place");
}

/// The same words can be a team and a title. Their rows are told apart without
/// the words.
#[test]
fn a_row_is_its_own_follow_whatever_its_words() {
    let (mut home, mut edits) = list(
        FormFactor::Television,
        TV,
        kept([phrase("Orbit Cup"), team("Orbit Cup")]),
    );
    home.keys([Key::Down, Key::Enter]);
    let edit = home.kept_as(&mut edits, kept([team("Orbit Cup")]));
    assert_eq!(edit.target, phrase("Orbit Cup"));
    assert!(home.says("Team") && home.says("Press to follow again"));
    home.names_nothing_in_its_keys("Orbit");
}

/// A press that began on a followed row would bring back the Follow that
/// something else removed meanwhile.
#[test]
fn a_press_whose_row_changed_under_it_writes_nothing() {
    let (mut home, mut edits) = list(FormFactor::Desktop, DESKTOP, following(&["Alpha FC"]));
    let (x, y) = middle(home.row(0).rect);
    home.rt.pointer_down(x, y);
    edits.publish(kept([]));
    home.next_message();
    assert!(home.says("Press to follow again"));
    home.rt.pointer_up(x, y);
    draw(&mut home.rt);
    assert!(edits.take().is_none());
}

#[test]
fn a_press_in_the_list_means_the_row_on_screen() {
    let (mut home, mut edits) = list(FormFactor::Television, TV, following(&["Alpha FC"]));
    home.ok_meets_the_removal(&mut edits, &team("Alpha FC"));
}

#[test]
fn one_press_is_written_at_a_time_in_the_list_and_in_an_event_sheet() {
    let (mut home, mut edits) = list(
        FormFactor::Television,
        TV,
        following(&["Alpha FC", "Beta United"]),
    );
    home.keys([Key::Enter]);
    let edit = edits.take().unwrap();
    home.keys([Key::Enter, Key::Down, Key::Enter]);
    assert_eq!(home.list_focus(), Some(Row(1)), "focus still moves");
    assert!(back(&mut home.rt) && back(&mut home.rt));
    home.open_follows(0);
    home.keys([Key::Enter]);
    assert!(edits.take().is_none());

    home.answer(edit, Err(FollowsError::Unavailable));
    assert_eq!(home.said(), (None, Some(NOT_SAVED)), "not this sheet's");
    home.keys([Key::Enter]);
    let edit = edits.take().expect("the next press is written");
    assert!(back(&mut home.rt));
    home.rt.state.open_sources();
    home.see_follows();
    home.answer(edit, Err(FollowsError::Unavailable));
    assert_eq!(home.rt.state.list_words(), None, "nor the list's");
    assert_eq!(home.rt.state.toast(), Some(NOT_SAVED));
}

#[test]
fn the_lists_words_show_in_it_and_after_it_in_a_toast_over_sources() {
    for (form, size) in ALL_SIZES {
        for (outcome, words) in [
            (Ok(Durability::Uncertain), UNCERTAIN),
            (Err(FollowsError::Full), FULL),
            (Err(FollowsError::Unavailable), NOT_SAVED),
        ] {
            let (mut home, mut edits) = list(form, size, following(&["Alpha FC"]));
            let first = home.row(0).rect;
            home.keys([Key::Enter]);
            let edit = edits.take().unwrap();
            home.answer(edit, outcome);
            draw(&mut home.rt);
            assert_eq!(home.rt.state.toast(), None);
            let line = home.line(words);
            assert!(whole(&line), "{size:?}: {words}");
            assert!(inside(home.element("follows").rect, line.rect));
            assert!(bottom(line.rect) <= first[1], "{size:?}: {words}");

            assert!(back(&mut home.rt));
            let elements = home.rt.elements();
            let drawn_at = |found: &dyn Fn(&ElementInfo) -> bool| elements.iter().position(found);
            let sheet = drawn_at(&|e| e.key.as_deref() == Some("sources"));
            let toast = drawn_at(&|e| e.text.as_deref() == Some(words));
            assert!(toast > sheet, "{size:?}: it shows over the sheet");
            home.see_follows();
            assert_eq!(home.rt.state.list_words(), None, "another opening");
            assert_eq!(home.rt.state.toast(), Some(words));
        }
    }
}

/// Home would reorder its cards at each press, unseen, so it waits. The list
/// draws only what changes one of its rows.
#[test]
fn home_waits_under_the_list_and_takes_the_newest_follows_after_it() {
    for way in ["back", "new sheet"] {
        let (mut home, edits) = list(FormFactor::Desktop, DESKTOP, following(&["Alpha FC"]));
        assert!(home.marks(NEXT));
        let drawn = home.drawn();
        edits.publish(following(&["Alpha FC", "Gamma FC"]));
        home.next_message();
        assert_eq!(home.drawn(), drawn, "no row reads otherwise");
        let revision = home.rt.state.home.revision();
        edits.publish(following(&["Gamma FC"]));
        home.next_message();
        assert!(home.drawn() > drawn && home.says("Press to follow again"));
        assert_eq!(home.rt.state.home.revision(), revision);

        match way {
            "back" => home.keys([Key::Escape]),
            _ => home.rt.update(|s, tx| {
                s.close_sources(tx);
                s.open_sources();
            }),
        }
        draw(&mut home.rt);
        assert_ne!(home.rt.state.home.revision(), revision, "{way}");
        let followed = |home: &Home, index| home.star(NEXT, index).is_some();
        assert!(!followed(&home, 0) && followed(&home, 1), "{way}");
        edits.publish_pulled(kept([]));
        home.next_message();
        assert!(home.marks(NEXT), "{way}: the Hub's wait for the minute");
        edits.publish(kept([]));
        home.next_message();
        assert!(!home.marks(NEXT), "{way}: and a press changes it at once");
    }
}

/// Home and the sheet under the list read what was published, also when its own
/// message is late: the star would stand beside "Nothing followed yet."
#[test]
fn home_and_sources_agree_as_the_list_closes() {
    for way in ["back", "new sheet"] {
        for off in [false, true] {
            let (mut home, edits) = list(FormFactor::Television, TV, following(&["Alpha FC"]));
            assert!(home.marks(NEXT));
            edits.publish_unseen(if off { FollowsState::Off } else { kept([]) });
            match way {
                "back" => assert!(back(&mut home.rt)),
                _ => home.rt.update(|s, tx| {
                    s.close_sources(tx);
                    s.open_sources();
                }),
            }
            draw(&mut home.rt);
            let line = if off {
                FOLLOWS_OFF
            } else {
                "Nothing followed yet."
            };
            assert!(home.says(line), "{way}");
            assert!(!home.marks(NEXT), "{way}");
            if way == "back" && off {
                assert_eq!(home.source_focus(), Some(SourceFocus::Ambient));
            }
            let drawn = home.drawn();
            edits.wake();
            home.next_message();
            assert_eq!(home.drawn(), drawn, "{way}: it was taken already");
        }
    }
}

/// What the list showed, Home shows too, without waiting for the minute.
#[test]
fn closing_the_list_gives_home_what_the_hub_brought_before_it_opened() {
    let (mut home, edits) = sources(FormFactor::Desktop, DESKTOP, kept([]));
    edits.publish_pulled(following(&["Alpha FC"]));
    home.next_message();
    assert!(!home.marks(NEXT));
    home.see_follows();
    home.keys([Key::Escape]);
    assert!(home.marks(NEXT));

    // Also what comes while it is open, and is still on its way as it closes.
    home.see_follows();
    edits.publish_pulled(kept([]));
    home.message_waits();
    home.rt.update(|s, tx| s.close_follows(tx));
    draw(&mut home.rt);
    assert!(!home.marks(NEXT));
}

/// A removal on another device reads as one made here, and what that device
/// followed adds no row under the viewer's finger.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "builds what the store's merge would publish"
)]
fn what_the_hub_changed_shows_in_the_rows_the_list_opened_with() {
    let item = |value: &str, state: &str, revision: u64| {
        sparrow_core::HubFollow::read(&format!(
            r#"{{"kind":"team","value":"{value}","state":"{state}","revision":{revision},"updatedAt":"2026-12-08T10:00:00.000Z"}}"#
        ))
    };
    let FollowsState::Ready(opened) = kept([phrase("Orbit Cup"), team("Alpha FC")]) else {
        unreachable!()
    };
    let mut held = (*opened).clone();
    held.merge_hub(&[item("Alpha FC", "active", 1)]);
    let mut pulled = held.clone();
    pulled.merge_hub(&[
        item("Alpha FC", "removed", 2),
        item("Gamma FC", "active", 1),
    ]);
    assert!(!pulled.is_active(&team("Alpha FC")) && pulled.is_active(&team("Gamma FC")));

    let held = FollowsState::Ready(Arc::new(held));
    let (mut home, edits) = list(FormFactor::Television, TV, held);
    let drawn = home.drawn();
    edits.publish_pulled(FollowsState::Ready(Arc::new(pulled)));
    home.next_message();
    assert!(home.drawn() > drawn);
    assert_eq!(home.rt.state.open_list().unwrap().list.rows().len(), 2);
    let mark = home.line(" · Removed").rect;
    assert!(inside(home.row(0).rect, mark), "in the row of Alpha FC");
}

#[test]
fn opening_lists_follows_whose_message_is_still_on_its_way() {
    let (mut home, edits) = sources(FormFactor::Television, TV, kept([]));
    home.go_to_source(SourceFocus::SeeFollows);
    edits.publish_unseen(following(&["Alpha FC"]));
    home.keys([Key::Enter]);
    assert_eq!(home.list_focus(), Some(Row(0)));
    assert!(home.says("Alpha FC"));
}

#[test]
fn a_new_catalog_leaves_the_list_open_and_no_key_opens_an_event_under_it() {
    let (mut home, _edits) = list(FormFactor::Desktop, DESKTOP, following(&["Alpha FC"]));
    let generation = home.rt.state.home.generation();
    load(&home.rt.state.catalog, &matches(), "");
    home.until(|s| s.home.generation() != generation && s.home.state() == HomeState::Ready);
    assert_eq!(home.list_focus(), Some(Row(0)));
    home.keys([Key::ContextMenu, Key::Text("i".into())]);
    assert_eq!(home.sheet_focus(), None);
    assert_eq!(home.list_focus(), Some(Row(0)));
}

#[test]
fn follows_that_stop_being_readable_close_the_list_and_take_its_button() {
    for open in [true, false] {
        let (mut home, edits) = sources(FormFactor::Television, TV, following(&["Alpha FC"]));
        home.go_to_source(SourceFocus::SeeFollows);
        if open {
            home.keys([Key::Enter]);
        }
        edits.publish(FollowsState::Off);
        home.next_message();
        assert_eq!(home.list_focus(), None);
        assert_eq!(home.source_focus(), Some(SourceFocus::Ambient));
        assert!(home.says(FOLLOWS_OFF) && !home.marks(NEXT));
    }
}

#[test]
fn a_long_name_gives_way_to_the_word_that_says_it_is_removed() {
    let long = format!("{} FC", "Alphabetical Athletic ".repeat(6));
    for (form, size) in ALL_SIZES {
        let (mut home, mut edits) = list(form, size, following(&[&long]));
        home.keys([Key::Enter]);
        home.kept_as(&mut edits, kept([]));
        draw(&mut home.rt);
        let row = home.row(0).rect;
        let mark = home.line(" · Removed");
        assert!(whole(&mark) && inside(row, mark.rect), "{size:?}");
        let name = home.line(text(&long).as_str()).rect;
        assert!(name[0] >= row[0] && right(name) <= mark.rect[0] + 0.5);
    }
}

#[test]
fn the_list_takes_the_channel_keys_and_presses_beside_it() {
    let (mut home, mut edits) = list(FormFactor::Desktop, DESKTOP, following(&["Alpha FC"]));
    assert!(back(&mut home.rt) && back(&mut home.rt));
    home.dock();
    let dock = middle(home.element("player-dock").rect);
    home.rt.state.open_sources();
    draw(&mut home.rt);
    home.see_follows();
    home.sent_by_now();
    for k in [Key::Up, Key::Down] {
        let mods = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        home.rt.key(KeyEvent { key: k, mods });
    }
    home.keys([Key::Media(rune::MediaKey::Next)]);
    home.sent_nothing();
    press_at(&mut home.rt, dock.0, dock.1);
    home.sent_nothing();
    home.assert_back_on_see_follows();
    assert!(edits.take().is_none());
}

/// Agent Control and the Shield's dump name the list's focus by its index.
#[test]
fn diagnostics_name_the_lists_focus_and_never_a_row() {
    let (mut home, _edits) = list(
        FormFactor::Desktop,
        DESKTOP,
        following(&["Alpha FC", "Beta United"]),
    );
    let told = |home: &mut Home, keys: &[Key]| {
        home.keys(keys.iter().cloned());
        let (guide, workflows) = home.rt.state.catalog.guide_diagnostics();
        assert!(workflows.sources_open);
        guide.focus_name()
    };
    assert_eq!(told(&mut home, &[Key::Down]), "follows:row:1");
    assert_eq!(told(&mut home, &[Key::Up, Key::Up]), "follows:close");
    home.keys([Key::Enter]);
    let (guide, _) = home.rt.state.catalog.guide_diagnostics();
    assert_eq!(guide.follows, None);
}

fn secondary(rt: &mut Runtime<Guide>, (x, y): (f32, f32)) {
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    draw(rt);
}

/// A card with one service tunes at a click, so the pointer needs this way.
#[test]
fn a_secondary_press_on_an_event_card_opens_its_follow_rows() {
    let mut listed = matches();
    listed.push((LINEAR.to_owned(), "Orbit One".to_owned()));
    let mut home = home(FormFactor::Desktop, DESKTOP, &listed);
    home.until(|s| !matches!(s.catalog.published_follows().state, FollowsState::Loading));
    home.watch(LINEAR, "Orbit One");
    home.dock();
    home.sent_by_now();
    let first = home.key_of(0);
    let channel = home.key_at(HomeRow::Watched, 0);
    let before = home.focus();
    for nothing in [format!("{first}-more"), channel, "search-open".to_owned()] {
        let at = home.rt.find(&nothing).expect(&nothing);
        secondary(&mut home.rt, at);
        assert_eq!(home.sheet_focus(), None, "{nothing}");
        assert_eq!(home.focus(), before, "{nothing}");
        assert!(home.rt.state.playback.dock_focus, "{nothing}");
    }
    for index in [1, 0] {
        let at = home.rt.find(&home.key_of(index)).unwrap();
        secondary(&mut home.rt, at);
        assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
        assert_eq!(home.rt.state.home.focus(), card(index));
        assert!(!home.rt.state.playback.dock_focus);
        home.sent_nothing();
        assert!(back(&mut home.rt));
    }
    let at = home.rt.find(&home.key_of(0)).unwrap();
    home.rt.state.open_sources();
    draw(&mut home.rt);
    secondary(&mut home.rt, at);
    assert_eq!(home.sheet_focus(), None, "under the Sources sheet");
}
