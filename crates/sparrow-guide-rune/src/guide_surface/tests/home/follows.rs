//! Following from an Event's sheet, and what Home shows of it. How Follows rank
//! and match is tested with `HomeScreen`, and how they are kept with the
//! installed catalog.

use super::*;
use crate::guide_surface::{
    follows::{FOLLOWS_OFF, FULL, FollowOrigin, NOT_SAVED, UNCERTAIN},
    source_flow::SourceFocus,
};
use guide_view::carrier_sheet::follow_key;
use rune::ElementInfo;
use sparrow_core::{FollowState, FollowTarget, FollowText, Follows};
use sparrow_guide_session::catalog::{FollowEdit, FollowEdits};
use sparrow_installed_catalog::{Durability, FollowsError, FollowsState};
use sparrow_tv_guide::{
    guide_screen::{GroupVisibilityChange, ScreenAction},
    home::CarrierFocus,
};

mod hold;
mod list;

const ALL_SIZES: [(FormFactor, (f32, f32)); 8] = [
    (FormFactor::Television, TV),
    (FormFactor::Television, DESKTOP),
    (FormFactor::Desktop, DESKTOP),
    (FormFactor::Desktop, (900., 520.)),
    (FormFactor::Handheld, PORTRAIT),
    (FormFactor::Handheld, (320., 640.)),
    (FormFactor::Handheld, LANDSCAPE),
    (FormFactor::Handheld, (800., 1280.)),
];

fn text(text: &str) -> FollowText {
    FollowText::stored(text).unwrap()
}

fn team(side: &str) -> FollowTarget {
    FollowTarget::Team(text(side))
}

fn kept(targets: impl IntoIterator<Item = FollowTarget>) -> FollowsState {
    let mut follows = Follows::default();
    for target in targets {
        let now = Local::now().to_utc();
        assert_eq!(follows.set(&target, FollowState::Active, now), Ok(true));
    }
    FollowsState::Ready(Arc::new(follows))
}

fn following(teams: &[&str]) -> FollowsState {
    kept(teams.iter().map(|side| team(side)))
}

/// Next up: Alpha against Beta on two services, then Alpha against Gamma.
fn matches() -> Vec<(String, String)> {
    channels(&[
        (ORBIT, event("Alpha FC", "Beta United", 5)),
        (TIDE, event("Alpha FC", "Beta United", 5)),
        (ORBIT, event("Alpha FC", "Gamma FC", 10)),
    ])
}

/// One title on two services.
fn cup_final() -> Vec<(String, String)> {
    let starts =
        (Local::now() + TimeDelta::minutes(5)).with_timezone(&chrono_tz::Europe::Stockholm);
    let name = starts
        .format("%H:%M Orbit Cup Final %-d/%-m XYZSE")
        .to_string();
    channels(&[(ORBIT, name.clone()), (TIDE, name)])
}

/// Home whose Follow edits the test answers, with none followed.
fn answering(
    form: FormFactor,
    size: (f32, f32),
    listed: &[(String, String)],
) -> (Home, FollowEdits) {
    let mut home = home(form, size, listed);
    let loading = |s: &Guide| matches!(s.catalog.published_follows().state, FollowsState::Loading);
    until(&mut home.rt, |s| !loading(s));
    let edits = home.rt.state.catalog.take_follow_edits();
    (home, edits)
}

impl Home {
    /// Opens the card at `index` on its Follow rows.
    fn open_follows(&mut self, index: usize) {
        self.set_focus(card(index));
        self.keys([Key::ContextMenu]);
        assert_eq!(self.sheet_focus(), Some(CarrierFocus::Follow(0)));
    }

    fn sheet_focus(&self) -> Option<CarrierFocus> {
        let (chooser, _) = self.rt.state.home.chooser()?;
        Some(chooser.focus().clone())
    }

    /// The element key of a Follow row of the open sheet.
    fn follow_key(&self, slot: usize) -> String {
        let (_, card) = self.rt.state.home.chooser().unwrap();
        let follows = self.rt.state.home.sheet_follows().unwrap();
        follow_key(card, slot, &follows.rows()[slot])
    }

    fn element(&self, key: &str) -> ElementInfo {
        let elements = self.rt.elements();
        let found = elements.iter().find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("missing {key}")).clone()
    }

    fn names_nothing_in_its_keys(&self, text: &str) {
        let elements = self.rt.elements();
        let named = elements.iter().find(|e| e.path.contains(text));
        assert!(named.is_none(), "{:?}", named.map(|e| &e.path));
    }

    fn line(&self, text: &str) -> ElementInfo {
        let elements = self.rt.elements();
        let found = elements.iter().find(|e| e.text.as_deref() == Some(text));
        found.unwrap_or_else(|| panic!("missing {text}")).clone()
    }

    /// Whether a card in `row` is drawn there with the star.
    fn marks(&self, row: HomeRow) -> bool {
        let home = &self.rt.state.home;
        let cards = home.rows().iter().find(|r| r.kind == row);
        let mut cards = 0..cards.map_or(0, |row| row.cards.len());
        cards.any(|index| self.star(row, index).is_some())
    }

    /// The elements drawn in `row` for its card at `index`, the card's own
    /// first. An Event has a card of one key in each row it is in.
    fn card_in(&self, row: HomeRow, index: usize) -> Vec<ElementInfo> {
        let row_key = format!("home-row-{}", row.name());
        let mut elements = self.rt.elements();
        let mut keep = |key: &str| {
            let top = elements.iter().find(|e| e.key.as_deref() == Some(key));
            let top = top.map(|e| e.path.clone());
            let below = top.as_ref().map(|path| format!("{path}/"));
            elements.retain(|e| {
                Some(&e.path) == top.as_ref()
                    || below
                        .as_ref()
                        .is_some_and(|below| e.path.starts_with(below))
            });
        };
        keep(&row_key);
        keep(&self.key_at(row, index));
        elements
    }

    /// The star drawn in `row` on its card at `index`.
    fn star(&self, row: HomeRow, index: usize) -> Option<ElementInfo> {
        let mut card = self.card_in(row, index).into_iter();
        card.find(|e| e.label.as_deref() == Some("Followed"))
    }

    /// Saves a Channel Group choice, and has it answered with `saved`. Returns
    /// whether the answer drew anything.
    fn group_choice(&mut self, saved: bool) -> bool {
        self.rt.update(|s, tx| {
            let change = GroupVisibilityChange::ShowAll;
            s.group_action(ScreenAction::GroupVisibilityChanged(change), tx);
        });
        loop {
            let told = self.rt.state.inbox.recv_timeout(Duration::from_secs(30));
            let told = told.unwrap();
            if let Message::GroupSaved(write, _) = told {
                let drawn = self.drawn();
                self.rt.state.sender.send(Message::GroupSaved(write, saved));
                self.rt.frame(0.);
                return self.drawn() != drawn;
            }
            self.rt.state.sender.send(told);
            self.rt.frame(0.);
        }
    }

    /// Delivers what the catalog published or answered, until `done`.
    fn until(&mut self, done: impl Fn(&Guide) -> bool) {
        until(&mut self.rt, done);
    }

    /// How often the view was built. Settling the motion before builds it once
    /// more, so this lets that happen first.
    fn drawn(&mut self) -> u64 {
        self.rt.frame(0.);
        self.rt.present_view_commits()
    }

    /// Delivers the next thing the catalog tells the Guide.
    fn next_message(&mut self) {
        self.message_waits();
        self.rt.frame(0.);
    }

    /// Waits for it, and leaves it for the next frame to deliver.
    fn message_waits(&mut self) {
        let told = self.rt.state.inbox.recv_timeout(Duration::from_secs(30));
        self.rt.state.sender.send(told.unwrap());
    }

    /// The focused Follow row is followed until one frame brings both that it
    /// no longer is and an OK, which the viewer meant for what they saw.
    fn ok_meets_the_removal(&mut self, edits: &mut FollowEdits, target: &FollowTarget) {
        edits.publish(kept([]));
        self.message_waits();
        self.keys([Key::Enter]);
        assert!(edits.take().is_none(), "nothing is followed again");
        self.keys([Key::Enter]);
        let edit = edits.take().expect("the row now says it would be");
        assert_eq!((&edit.target, edit.want), (target, FollowState::Active));
    }

    fn answer(&mut self, edit: FollowEdit, outcome: Result<Durability, FollowsError>) {
        assert!(edit.reply.send(outcome).is_ok());
        self.until(|s| !s.follow_pending);
    }

    /// What the open sheet's line says of a Follow press, and what the toast
    /// says.
    fn said(&self) -> (Option<&'static str>, Option<&'static str>) {
        (self.rt.state.sheet_words(), self.rt.state.toast())
    }
}

fn right(rect: [f32; 4]) -> f32 {
    rect[0] + rect[2]
}

fn bottom(rect: [f32; 4]) -> f32 {
    rect[1] + rect[3]
}

/// Half a pixel of rounding is no overlap.
fn inside(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0] - 0.5
        && inner[1] >= outer[1] - 0.5
        && right(inner) <= right(outer) + 0.5
        && bottom(inner) <= bottom(outer) + 0.5
}

/// Through the real store: the row follows what was written, the card gets its
/// star and a place in For you once the sheet is closed.
#[test]
fn a_click_on_a_follow_row_follows_the_side_and_a_second_one_stops() {
    let mut home = home(FormFactor::Desktop, DESKTOP, &matches());
    home.until(|s| !matches!(s.catalog.published_follows().state, FollowsState::Loading));
    home.choose(0);
    let follow = home.follow_key(0);
    assert!(home.says("Follow Alpha FC") && home.says("Follow Beta United"));
    click(&mut home.rt, &follow);
    home.until(|s| !s.follow_pending);
    assert!(home.says("Following Alpha FC"), "and the sheet stays open");
    assert!(!home.marks(NEXT), "no card changes under the sheet");
    assert!(back(&mut home.rt));
    assert!(home.marks(NEXT) && home.marks(HomeRow::ForYou));

    home.choose(0);
    let stop = home.follow_key(0);
    click(&mut home.rt, &stop);
    home.until(|s| !s.follow_pending);
    assert!(home.says("Follow Alpha FC"));
    assert!(back(&mut home.rt));
    assert!(!home.marks(NEXT) && !home.marks(HomeRow::ForYou));
}

/// The row never runs ahead of the store, and until the press is answered no
/// row takes another, in this sheet or in another Event's.
#[test]
fn one_press_is_written_at_a_time() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    let edit = edits.take().expect("the press is written");
    assert_eq!(
        (&edit.target, edit.want),
        (&team("Alpha FC"), FollowState::Active)
    );
    assert!(home.says("Follow Alpha FC"), "not before it is published");

    home.keys([Key::Enter, Key::Down, Key::Enter]);
    assert!(back(&mut home.rt));
    home.open_follows(1);
    home.keys([Key::Down, Key::Enter]);
    assert!(edits.take().is_none());

    edits.publish(following(&["Alpha FC"]));
    home.answer(edit, Ok(Durability::Durable));
    home.keys([Key::Enter]);
    let edit = edits.take().expect("the next press is written");
    assert_eq!(edit.target, team("Gamma FC"));
}

/// The answer finds the edit published, also when its own message is late. What
/// comes second changes nothing, so nothing is drawn for it.
#[test]
fn a_press_ends_with_the_row_changed_whatever_arrives_first() {
    for publication_first in [true, false] {
        let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
        home.open_follows(0);
        home.keys([Key::Enter]);
        let edit = edits.take().unwrap();
        let published = following(&["Alpha FC"]);
        let drawn = if publication_first {
            edits.publish(published);
            home.next_message();
            assert!(home.says("Following Alpha FC"));
            let drawn = home.drawn();
            home.answer(edit, Ok(Durability::Durable));
            drawn
        } else {
            edits.publish_unseen(published);
            home.answer(edit, Ok(Durability::Durable));
            assert!(home.says("Following Alpha FC"));
            let drawn = home.drawn();
            edits.wake();
            home.next_message();
            drawn
        };
        assert_eq!(home.drawn(), drawn, "{publication_first}");
    }
}

/// A card that gains or loses its star behind the Guide costs no frame.
#[test]
fn follows_published_while_the_guide_is_shown_draw_nothing() {
    let (mut home, edits) = answering(FormFactor::Desktop, DESKTOP, &matches());
    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    draw(&mut home.rt);
    let drawn = home.drawn();
    edits.publish(following(&["Alpha FC"]));
    home.next_message();
    assert_eq!(home.drawn(), drawn);
    let clock = home.rt.clock();
    home.rt.state.show(Shown::Home, clock);
    draw(&mut home.rt);
    assert!(home.marks(NEXT));
}

/// A press that began on "Follow" and ends on the "Following" that took its
/// place would undo what the first press did.
#[test]
fn a_press_whose_row_changed_under_it_writes_nothing() {
    let (mut home, mut edits) = answering(FormFactor::Desktop, DESKTOP, &matches());
    home.choose(0);
    let (x, y) = home.rt.find(&home.follow_key(0)).unwrap();
    home.rt.pointer_down(x, y);
    edits.publish(following(&["Alpha FC"]));
    home.next_message();
    assert!(home.says("Following Alpha FC"));
    home.rt.pointer_up(x, y);
    home.rt.frame(0.);
    assert!(edits.take().is_none());

    home.rt.pointer_down(x, y);
    home.rt.pointer_up(x, y);
    home.rt.frame(0.);
    assert_eq!(edits.take().unwrap().want, FollowState::Removed);
}

#[test]
fn a_press_in_an_events_sheet_means_the_row_on_screen() {
    let title = FollowTarget::Phrase(text("Orbit Cup Final"));
    for (listed, target) in [(matches(), team("Alpha FC")), (cup_final(), title)] {
        let (mut home, mut edits) = answering(FormFactor::Television, TV, &listed);
        edits.publish(kept([target.clone()]));
        home.next_message();
        home.open_follows(0);
        home.ok_meets_the_removal(&mut edits, &target);
    }
}

#[test]
fn back_before_the_answer_lets_the_press_finish_on_home() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    let edit = edits.take().unwrap();
    assert!(back(&mut home.rt));
    assert!(!home.marks(NEXT));
    edits.publish(following(&["Alpha FC"]));
    home.answer(edit, Ok(Durability::Durable));
    assert!(home.marks(NEXT) && home.marks(HomeRow::ForYou));
}

#[test]
fn a_new_catalog_closes_the_sheet_and_lets_the_press_finish() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    let edit = edits.take().unwrap();
    let generation = home.rt.state.home.generation();
    load(&home.rt.state.catalog, &matches(), "");
    home.until(|s| s.home.generation() != generation && s.home.state() == HomeState::Ready);
    assert_eq!(home.sheet_focus(), None);
    home.answer(edit, Err(FollowsError::Unavailable));
    assert_eq!(home.said(), (None, Some(NOT_SAVED)));
    home.open_follows(0);
    home.keys([Key::Enter]);
    assert!(edits.take().is_some(), "the next press is written");
}

#[test]
fn each_outcome_says_its_own_words_and_the_row_says_the_rest() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    for (outcome, words) in [
        (Err(FollowsError::Unavailable), NOT_SAVED),
        (Err(FollowsError::Full), FULL),
    ] {
        home.keys([Key::Enter]);
        let edit = edits.take().unwrap();
        assert_eq!(home.said(), (None, None), "a press clears the last one's");
        home.answer(edit, outcome);
        assert_eq!(home.said(), (Some(words), None));
        assert!(home.says(words) && home.says("Follow Alpha FC"));
    }
    home.keys([Key::Enter]);
    edits.publish(following(&["Alpha FC"]));
    let edit = edits.take().unwrap();
    home.answer(edit, Ok(Durability::Uncertain));
    assert_eq!(home.said(), (Some(UNCERTAIN), None));
    assert!(home.says("Following Alpha FC"));

    // The stopping catalog worker drops a press unanswered.
    home.keys([Key::Enter]);
    drop(edits.take().unwrap());
    home.until(|s| !s.follow_pending);
    assert_eq!(home.said(), (None, None));

    drop(edits);
    home.keys([Key::Enter]);
    assert_eq!(home.said(), (Some(NOT_SAVED), None), "nothing takes it");
    assert!(!home.rt.state.follow_pending);
}

/// They are about the Event they were pressed for, so another Event's sheet
/// never takes them for its own.
#[test]
fn follow_words_stand_in_their_own_events_sheet_and_else_in_the_toast() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    home.answer(edits.take().unwrap(), Err(FollowsError::Full));
    assert_eq!(home.said(), (Some(FULL), None));
    assert!(!home.says("Choose where to watch"));
    assert!(back(&mut home.rt));
    assert_eq!(home.said(), (None, Some(FULL)));
    home.open_follows(1);
    assert_eq!(home.said(), (None, Some(FULL)));
    assert!(back(&mut home.rt));
    home.open_follows(0);
    assert_eq!(home.said(), (Some(FULL), None));

    // The newest line shows, and a press leaves one that is not about Follows.
    const OTHER: &str = "This action is unavailable.";
    let clock = home.rt.clock();
    home.rt.state.say(OTHER, clock);
    home.keys([Key::Enter]);
    assert_eq!(home.said(), (None, Some(OTHER)));
    home.answer(edits.take().unwrap(), Err(FollowsError::Full));
    assert_eq!(home.said(), (Some(FULL), None));
    home.rt.frame(4.);
    assert_eq!(home.said(), (None, None));
}

/// A Channel Group choice is saved from another sheet, and its answer can come
/// after a Follow press was answered, or before one.
#[test]
fn a_group_choice_and_a_follow_press_end_only_their_own_words() {
    const GROUPS: &str = "Couldn’t save channel groups.";
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    home.answer(edits.take().unwrap(), Err(FollowsError::Full));
    assert!(!home.group_choice(true), "nothing to draw");
    assert_eq!(home.said(), (Some(FULL), None));

    assert!(home.group_choice(false));
    assert_eq!(home.said(), (None, Some(GROUPS)), "the newest");
    home.keys([Key::Enter]);
    home.answer(edits.take().unwrap(), Ok(Durability::Durable));
    assert_eq!(home.said(), (None, Some(GROUPS)));
    assert!(home.says(GROUPS));
    assert!(home.group_choice(true));
    assert_eq!(home.said(), (None, None));
    assert!(!home.says(GROUPS));
}

/// On every size a Follow press's words stay clear of the heading, the close
/// button and the list, and the list stays where it was. Without the sheet they
/// fit the window.
#[test]
fn follow_words_cover_nothing_and_show_whole() {
    for (form, size) in ALL_SIZES {
        let (mut home, _edits) = answering(form, size, &matches());
        home.open_follows(0);
        let first = home.follow_key(0);
        let before = home.element(&first).rect;
        let sheet = FollowOrigin::Event(home.card(0).key().clone());
        for words in [NOT_SAVED, UNCERTAIN, FULL] {
            let clock = home.rt.clock();
            home.rt.state.say_of_follow(words, sheet.clone(), clock);
            home.rt.state.sender.send(Message::Redraw);
            draw(&mut home.rt);
            let line = home.line(words);
            assert!(whole(&line), "{size:?}: {words}");
            assert!(inside(home.element("carrier-sheet").rect, line.rect));
            assert!(line.rect[1] >= bottom(home.element("carrier-close").rect));
            assert!(bottom(line.rect) <= before[1], "{size:?}: {words}");
            assert_eq!(home.element(&first).rect, before, "{size:?}");

            assert!(back(&mut home.rt));
            let toast = home.line(words);
            assert!(whole(&toast), "{size:?}: {words}");
            let window = [0., 0., size.0, size.1];
            assert!(inside(window, toast.rect), "{size:?}: {:?}", toast.rect);
            home.open_follows(0);
        }
    }
}

/// A press that fails after the viewer went on to Watch on a portrait phone.
#[test]
fn follow_words_show_on_watch_clear_of_the_players_buttons() {
    for size in [PORTRAIT, (320., 640.), (360., 780.)] {
        let (mut home, mut edits) = answering(FormFactor::Handheld, size, &matches());
        home.open_follows(0);
        home.keys([Key::Enter]);
        let edit = edits.take().unwrap();
        assert!(back(&mut home.rt));
        let channel = home.channel(1);
        home.publish(&channel, Phase::Playing, false);
        click(&mut home.rt, "player-dock");
        assert!(home.watching(), "{size:?}");
        home.answer(edit, Err(FollowsError::Unavailable));
        draw(&mut home.rt);
        let toast = home.line(NOT_SAVED);
        assert!(whole(&toast), "{size:?}");
        assert!(inside([0., 0., size.0, size.1], toast.rect), "{size:?}");
        let elements = home.rt.elements();
        let covers = |e: &ElementInfo| {
            e.rect[0] < right(toast.rect)
                && right(e.rect) > toast.rect[0]
                && e.rect[1] < bottom(toast.rect)
                && bottom(e.rect) > toast.rect[1]
        };
        let mut buttons = 0;
        for button in elements.iter().filter(|e| e.role == "button") {
            buttons += 1;
            assert!(!covers(button), "{size:?}: {:?}", button.label);
        }
        assert!(buttons > 5, "{size:?}: the player is drawn");
    }
}

/// Whether a text's lines are all drawn.
fn whole(line: &ElementInfo) -> bool {
    let [width, height] = line.text_size.unwrap();
    let style = line.text_style.as_ref().unwrap();
    let lines = (height / style.line_height).round();
    let [left, top, end, under] = line.inset;
    width + left + end <= line.rect[2] + 0.5
        && height + top + under <= line.rect[3] + 0.5
        && lines <= 2.
        && !line.text.as_ref().unwrap().contains('…')
}

/// A title's note takes the room its lines need above the first service, and so
/// does the line that stands for the rows when Follows could not be read.
#[test]
fn the_lines_under_the_follow_rows_keep_clear_of_the_services() {
    let phrases = [text("Orbit Cup Final"), text("Orbit Cup")].map(FollowTarget::Phrase);
    let [whole_title, part] = phrases;
    for (form, size) in ALL_SIZES {
        let (mut home, edits) = answering(form, size, &cup_final());
        for (follows, line) in [
            (kept([part.clone()]), "Matches a title you follow."),
            (
                kept([whole_title.clone(), part.clone()]),
                "Also matches another title you follow.",
            ),
            (FollowsState::Off, FOLLOWS_OFF),
        ] {
            edits.publish(follows);
            home.next_message();
            home.choose(0);
            let note = home.line(line);
            assert!(whole(&note), "{size:?}: {line}");
            let entry = home.element(&home.entry_key(0)).rect;
            assert!(bottom(note.rect) <= entry[1], "{size:?}: {line}");
            if form == FormFactor::Handheld && !line.starts_with("Follows") {
                let row = home.element(&home.follow_key(0)).rect;
                assert!(row[3] >= 48., "{size:?}: a finger needs {row:?}");
            }
            assert!(back(&mut home.rt));
        }
    }
}

/// A key is seen in the element tree, so it holds no text of the playlist.
#[test]
fn two_sides_that_read_the_same_are_two_rows_that_name_no_side_in_their_keys() {
    const SIDE: &str = "www.gamma.invalid";
    let listed = channels(&[ORBIT, TIDE].map(|group| (group, event(SIDE, SIDE, 5))));
    let (mut home, _edits) = answering(FormFactor::Desktop, DESKTOP, &listed);
    home.choose(0);
    let elements = home.rt.elements();
    let line = format!("Can’t follow {SIDE}.");
    let rows = elements.iter().filter(|e| e.text.as_ref() == Some(&line));
    assert_eq!(rows.count(), 2);
    assert_ne!(home.follow_key(0), home.follow_key(1));
    for slot in [0, 1] {
        home.element(&home.follow_key(slot));
    }
    home.names_nothing_in_its_keys("gamma");
}

#[test]
fn a_side_that_cannot_be_followed_takes_no_press_and_lets_the_wheel_scroll() {
    let listed: Vec<_> = (0..SERVICES)
        .map(|i| {
            (
                format!("Service{i} XYZ SE"),
                event("Gamma FC", "www.gamma.invalid", 5),
            )
        })
        .collect();
    let (mut home, mut edits) = answering(FormFactor::Desktop, DESKTOP, &listed);
    home.open_follows(0);
    let row = home.follow_key(1);
    assert!(home.says("Can’t follow www.gamma.invalid."));
    click(&mut home.rt, &row);
    assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
    assert!(edits.take().is_none());
    home.keys([Key::Down]);
    assert_eq!(home.chosen(), Some((0, 0)), "and no focus");

    let before = home.element(&row).rect[1];
    let (x, y) = home.rt.find(&row).unwrap();
    home.rt.wheel(x, y, -60.);
    draw(&mut home.rt);
    assert!(home.element(&row).rect[1] < before);
}

/// Back up the list, the keys bring the rows over it into view again.
#[test]
fn the_keys_reach_the_follow_rows_from_the_end_of_the_list() {
    let (mut home, _edits) = answering(FormFactor::Desktop, DESKTOP, &many_services());
    home.choose(0);
    home.keys(vec![Key::Down; SERVICES]);
    assert_eq!(home.chosen(), Some((SERVICES - 1, 0)));
    let first = home.follow_key(0);
    let top = home.element("carrier-list").rect[1];
    assert!(bottom(home.element(&first).rect) <= top, "scrolled away");
    home.keys(vec![Key::Up; SERVICES + 1]);
    assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
    assert!(home.element(&first).rect[1] >= top);
}

/// The star leads the time, which is cut before the star is, and both end
/// before the "+N" chip, down to the narrowest card a phone gives.
#[test]
fn the_star_leads_the_time_line_inside_every_followed_card() {
    let tomorrow = event("Alpha FC", "Beta United", 60 * 24);
    let listed = channels(&[
        (ORBIT, event("Alpha FC", "Beta United", 5)),
        (ORBIT, tomorrow.clone()),
        (TIDE, tomorrow),
        (ORBIT, event("Gamma FC", "Delta United", 10)),
    ]);
    for (form, size) in ALL_SIZES {
        let (mut home, edits) = answering(form, size, &listed);
        edits.publish(following(&["Alpha FC"]));
        home.next_message();
        for (row, index) in [(NEXT, 0), (HomeRow::Later, 0)] {
            // The pointer's focus scrolls nothing, and Later is the last row.
            let down = if row == NEXT { -1e4 } else { 1e4 };
            home.rt.state.home.scroll_by(down);
            home.set_focus(HomeFocus::Card { row, index });
            let key = home.key_at(row, index);
            let star = home
                .star(row, index)
                .unwrap_or_else(|| panic!("{size:?} {row:?}"));
            assert!((star.rect[2] - star.rect[3]).abs() < 0.5, "{:?}", star.rect);
            let elements = home.card_in(row, index);
            let card = elements[0].rect;
            assert!(inside(card, star.rect), "{size:?} {row:?}");
            let end = (elements.iter())
                .find(|e| e.key.as_deref() == Some(&format!("{key}-more")))
                .map_or(right(card), |more| more.rect[0]);
            assert!(right(star.rect) <= end, "{size:?} {row:?}");
            let time = elements.iter().find(|e| {
                let line = e.text.as_deref().unwrap_or_default();
                line.starts_with("Starts ") || line.starts_with("Tomorrow ")
            });
            if let Some(time) = time {
                assert!(time.rect[0] >= right(star.rect), "{size:?} {row:?}");
                assert!(right(time.rect) <= end + 0.5, "{size:?} {row:?}");
            }
        }
        assert!(home.star(NEXT, 1).is_none(), "not followed");
    }
}

/// On a card that Activate tunes at once there is no other way to the sheet.
#[test]
fn the_menu_key_and_i_open_the_sheet_on_its_follow_rows_without_tuning() {
    let listed = channels(&[(ORBIT, event("Alpha FC", "Beta United", -10))]);
    let mut home = home(FormFactor::Desktop, DESKTOP, &listed);
    home.until(|s| !matches!(s.catalog.published_follows().state, FollowsState::Loading));
    for k in [Key::ContextMenu, Key::Text("i".into())] {
        home.keys([k]);
        assert_eq!(home.sheet_focus(), Some(CarrierFocus::Follow(0)));
        home.sent_nothing();
        assert!(back(&mut home.rt));
    }
    home.keys([Key::Enter]);
    home.tuned();
    assert_eq!(home.sheet_focus(), None);
}

#[test]
fn the_follow_keys_do_nothing_away_from_homes_event_cards() {
    let mut listed = matches();
    listed.push((LINEAR.to_owned(), "Orbit One".to_owned()));
    let mut home = home(FormFactor::Handheld, PORTRAIT, &listed);
    home.until(|s| !matches!(s.catalog.published_follows().state, FollowsState::Loading));
    home.watch(LINEAR, "Orbit One");
    let keys = [Key::ContextMenu, Key::Text("i".into())];
    let shut = |home: &mut Home, place: &str| {
        home.keys(keys.clone());
        assert_eq!(home.sheet_focus(), None, "{place}");
    };
    for k in keys.clone() {
        home.rt.repeat_key(KeyEvent::from(k));
    }
    draw(&mut home.rt);
    assert_eq!(home.sheet_focus(), None, "held");
    home.set_focus(WATCHED);
    shut(&mut home, "a Channel card");
    home.set_focus(HomeFocus::Toolbar(ToolbarFocus::Search));
    shut(&mut home, "the toolbar");
    home.set_focus(FIRST);

    let clock = home.rt.clock();
    home.rt.state.show(Shown::Guide, clock);
    shut(&mut home, "the Guide");
    home.rt.state.show(Shown::Home, clock);
    home.keys([Key::Text("/".into())]);
    shut(&mut home, "Search");
    while home.rt.state.search.flow.state().view() != SearchView::Closed {
        assert!(back(&mut home.rt));
    }
    home.rt.state.open_sources();
    shut(&mut home, "the Sources sheet");
    assert!(back(&mut home.rt));

    home.dock();
    home.set_focus(FIRST);
    assert!(home.rt.state.playback.dock_focus);
    shut(&mut home, "the dock");
    click(&mut home.rt, "player-dock");
    assert!(home.watching());
    shut(&mut home, "Watch");
    let channel = home.channel(1);
    home.publish(&channel, Phase::Playing, true);
    shut(&mut home, "fullscreen");
    home.publish(&channel, Phase::Playing, false);
    assert!(back(&mut home.rt));

    home.set_focus(FIRST);
    home.keys([Key::ContextMenu]);
    assert!(home.sheet_focus().is_some(), "and there it opens");
}

impl Home {
    /// The minute, at which Home builds itself again.
    fn next_minute(&mut self) {
        self.rt.frame(61.);
        self.rt.settle_all();
    }
}

/// What the Hub brings comes at a moment the viewer did not choose: no card
/// moves, and nothing is drawn, until Home builds itself again.
#[test]
fn what_the_hub_changed_waits_for_homes_next_minute() {
    let (mut home, edits) = answering(FormFactor::Television, TV, &matches());
    let drawn = home.drawn();
    edits.publish_pulled(following(&["Alpha FC"]));
    home.next_message();
    assert!(!home.marks(NEXT));
    assert_eq!(home.drawn(), drawn, "nothing to draw");
    home.next_minute();
    assert!(home.marks(NEXT));
    home.next_minute();
    assert!(home.marks(NEXT), "and it stays");
}

/// The answer to a press wakes the Guide too, and a failed one changed nothing.
#[test]
fn a_press_that_failed_does_not_bring_the_hubs_change_to_home_early() {
    let (mut home, mut edits) = answering(FormFactor::Television, TV, &matches());
    home.open_follows(0);
    home.keys([Key::Enter]);
    let edit = edits.take().unwrap();
    assert!(back(&mut home.rt));
    edits.publish_pulled(following(&["Alpha FC"]));
    home.next_message();
    home.answer(edit, Err(FollowsError::Unavailable));
    assert!(!home.marks(NEXT));
    home.next_minute();
    assert!(home.marks(NEXT));
}

/// A press anywhere, also one made through another holder of the catalog,
/// changes Home at once and takes what the Hub brought before it along.
#[test]
fn a_press_changes_home_at_once_with_what_the_hub_brought_before_it() {
    let (mut home, edits) = answering(FormFactor::Desktop, DESKTOP, &matches());
    edits.publish_pulled(following(&["Gamma FC"]));
    home.next_message();
    assert!(!home.marks(NEXT));
    edits.publish(following(&["Alpha FC", "Gamma FC"]));
    home.next_message();
    assert!(home.marks(NEXT));
}

/// The star in an Event's sheet is the newest, and what it showed reaches Home
/// as it closes, not behind it.
#[test]
fn an_events_sheet_opened_before_the_minute_shows_what_the_hub_changed() {
    let (mut home, edits) = answering(FormFactor::Television, TV, &matches());
    edits.publish_pulled(following(&["Alpha FC"]));
    home.next_message();
    home.open_follows(0);
    assert!(home.says("Following Alpha FC"));
    home.next_minute();
    assert!(!home.marks(NEXT), "not behind the sheet");
    assert!(back(&mut home.rt));
    home.rt.frame(0.);
    assert!(home.marks(NEXT));
}

/// What the diagnostics say of Follows: how many there are, and no name.
#[test]
fn the_diagnostics_count_follows_and_name_none() {
    let (mut home, edits) = answering(FormFactor::Desktop, DESKTOP, &matches());
    let sport = FollowTarget::Sport(sparrow_core::SportId::new("xyz_ball").unwrap());
    let phrase = FollowTarget::Phrase(text("Orbit Cup"));
    edits.publish(kept([team("Alpha FC"), phrase, sport]));
    home.next_message();
    // Two Events, each in For you and in Next up.
    let guide = home.rt.state.catalog.guide_diagnostics().0;
    let follows = home.rt.state.catalog.follows_diagnostics();
    let dump = format!("{} {}", guide.home_fields(), follows.follows_fields());
    assert!(
        dump.ends_with(
            " home_followed=4 follows=ready follows_teams=1 follows_phrases=1 follows_records=3 \
             follows_waiting=2"
        ),
        "{dump}"
    );
    home.rt.state.open_sources();
    home.rt.state.source.sheet.as_mut().unwrap().focus = SourceFocus::Diagnostics;
    home.keys([Key::Enter]);
    let copied = home.rt.state.source.sheet.as_ref().unwrap();
    let copied = copied.diagnostics.clone().unwrap();
    let lines: Vec<_> = (copied.lines())
        .filter(|line| line.starts_with("home.") || line.starts_with("follows."))
        .collect();
    assert_eq!(
        lines,
        [
            "home.followed=4",
            "follows.state=ready",
            "follows.teams=1",
            "follows.phrases=1",
            "follows.records=3",
            // The team and the title: no device sends a Sport.
            "follows.waiting=2",
        ]
    );
    let told = format!("{dump}\n{copied}\n{follows:?}").to_lowercase();
    for name in ["alpha", "beta", "gamma", "orbit", "xyz_ball"] {
        assert!(!told.contains(name), "{name} in {told}");
    }
}
