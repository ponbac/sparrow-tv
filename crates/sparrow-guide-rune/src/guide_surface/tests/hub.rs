use super::*;
use follows_list::FollowsSection;
use guide_view::sources::control_key;
use hub_flow::HubSection::{Form, Offer, Saved};
use source_flow::{
    EditField,
    SourceFocus::{self, *},
    SourceResult,
};
use sparrow_hub_client::HubStatus;
use sparrow_installed_catalog::{HubDraft, HubSettings, InstalledCatalog, StoredHub};
use std::{
    io::{Read, Write as _},
    net::{TcpListener as Listener, TcpStream},
    path::Path,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

const TOKEN: &str = "tok-3f9a!~private";
/// A token typed for one Hub, which no other Hub may hear.
const TYPED: &str = "tok-typed-for-the-shown-hub";
pub(super) const SAVED: &str = "https://hub.example.invalid";
pub(super) const ACCEPTED: (&str, &str) = (
    "405 Method Not Allowed\r\nAllow: POST",
    r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#,
);
pub(super) const REFUSED: (&str, &str) = (
    "401 Unauthorized",
    r#"{"error":{"code":"unauthorized","message":"no"}}"#,
);
const FORGOTTEN: &str = "Enter the device token again.";
const NOTHING_TO_READ: &str = r#"{"records":[],"cursor":"start","hasMore":false}"#;
const NO_FOLLOWS: &str = r#"{"follows":[]}"#;
const CHANGED: &str = "The saved Hub changed. Enter its address and token.";

/// A Hub on loopback that keeps each request in lower case, head and body. Its
/// thread ends when it drops.
pub(super) struct Fake {
    pub address: String,
    answers: Arc<Mutex<Answers>>,
    requests: Arc<Mutex<Vec<String>>>,
    gate: Arc<Mutex<()>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// What a [`Fake`] answers: a check's GET, a read of the Watch History of other
/// devices or of the Follows, and everything else.
struct Answers {
    check: String,
    read: String,
    follows: String,
    question: String,
}

fn response((status, body): (&str, &str)) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

impl Fake {
    /// A Hub that gives every request the same answer, but that it has nothing
    /// to read.
    pub fn start(answer: (&str, &str)) -> Self {
        let answers = Arc::new(Mutex::new(Answers {
            check: response(answer),
            read: response(("200 OK", NOTHING_TO_READ)),
            follows: response(("200 OK", NO_FOLLOWS)),
            question: response(answer),
        }));
        let given = Arc::clone(&answers);
        let listener = Listener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(Mutex::new(()));
        let (log, stopped, opened) = (Arc::clone(&requests), Arc::clone(&stop), Arc::clone(&gate));
        let thread = std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let mut request = Vec::new();
                let mut byte = [0; 1];
                while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    request.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let length = (head.lines())
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map_or(0, |length| length.parse().unwrap());
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                let is = |start: &str| head.starts_with(start);
                let (check, read) = (is("get "), is("get /v1/history"));
                let follows = is("get /v1/follows");
                let body = String::from_utf8(body).unwrap().to_ascii_lowercase();
                log.lock().unwrap().push(head + &body);
                drop(opened.lock().unwrap());
                let answers = given.lock().unwrap();
                let answer = if read {
                    answers.read.clone()
                } else if follows {
                    answers.follows.clone()
                } else if check {
                    answers.check.clone()
                } else {
                    answers.question.clone()
                };
                drop(answers);
                // A Save that was superseded no longer listens.
                stream.write_all(answer.as_bytes()).ok();
            }
        });
        Self {
            address,
            answers,
            requests,
            gate,
            stop,
            thread: Some(thread),
        }
    }

    /// Keeps every answer back while the guard lives.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.gate.lock().unwrap()
    }

    pub fn answer_checks(&self, answer: (&str, &str)) {
        self.answers.lock().unwrap().check = response(answer);
    }

    pub fn answer_reads(&self, body: &str) {
        self.answers.lock().unwrap().read = response(("200 OK", body));
    }

    pub fn answer_follows(&self, answer: (&str, &str)) {
        self.answers.lock().unwrap().follows = response(answer);
    }

    pub fn answer_questions(&self, answer: (&str, &str)) {
        self.answers.lock().unwrap().question = response(answer);
    }

    /// The questions about Events.
    pub fn asked(&self) -> Vec<String> {
        let mut heard = self.heard();
        heard.retain(|request| request.starts_with("post /v1/events/enrich "));
        heard
    }

    pub fn heard(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn assert_checked_once_with_the_token(&self) {
        self.assert_checked_once_with(TOKEN);
    }

    fn assert_checked_once_with(&self, token: &str) {
        let heard = self.heard();
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert!(heard[0].starts_with("get /v1/events/enrich http/1.1\r\n"));
        assert!(heard[0].contains(&format!("\r\nauthorization: bearer {token}\r\n")));
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread from its accept.
        TcpStream::connect(self.address.trim_start_matches("http://")).unwrap();
        self.thread.take().unwrap().join().unwrap();
    }
}

pub(super) fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// The catalog kept in `root`, to seed before the app starts.
pub(super) async fn open_catalog(root: &Path) -> Arc<InstalledCatalog> {
    let catalog = InstalledCatalog::prepare(root).unwrap();
    catalog.finish_open().await.unwrap()
}

/// The Hub at `address` with [`TOKEN`], as a Save stores it.
pub(super) fn stored(address: &str) -> StoredHub {
    StoredHub::new(HubSettings::from_draft(None, &HubDraft::filled(None, address, TOKEN)).unwrap())
}

pub(super) fn save_settings(root: &Path, address: &str) {
    block_on(async {
        let catalog = open_catalog(root).await;
        // `allow`: the Rune crates are also linted with a list without it.
        #[allow(
            clippy::disallowed_methods,
            reason = "a saved Hub is seeded before the app starts"
        )]
        let saved = catalog.save_hub_settings(stored(address)).await;
        assert!(saved.is_ok());
    });
}

fn is_stored(dir: &tempfile::TempDir) -> bool {
    dir.path().join("private-v1/hub-v1.json").exists()
}

/// The Sources sheet of an app with one Channel, and a Hub saved at `saved`
/// before it started.
pub(super) fn sheet(
    form: FormFactor,
    size: (f32, f32),
    saved: Option<&str>,
) -> (Runtime<Guide>, tempfile::TempDir) {
    sheet_with(form, size, |root| {
        if let Some(address) = saved {
            save_settings(root, address);
        }
    })
}

/// The same, over what `seed` left in the app's directory.
pub(super) fn sheet_with(
    form: FormFactor,
    size: (f32, f32),
    seed: impl FnOnce(&Path),
) -> (Runtime<Guide>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let catalog = Arc::new(Catalog::new(None));
    catalog.start(dir.path().to_owned());
    load(
        &catalog,
        &[("XYZ SE".to_owned(), "Orbit Play".to_owned())],
        "",
    );
    catalog.set_active(HOST, true);
    let picture = (form == FormFactor::Desktop).then(Pixels::new);
    let guide = Guide::for_host(catalog, picture, size, HOST, form);
    let mut rt = runtime(guide, size);
    until(&mut rt, sections_are_read);
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    rt.settle_all();
    (rt, dir)
}

pub(super) fn desktop(saved: Option<&str>) -> (Runtime<Guide>, tempfile::TempDir) {
    sheet(FormFactor::Desktop, SIZE, saved)
}

pub(super) fn focus(rt: &Runtime<Guide>) -> SourceFocus {
    rt.state.source.sheet.as_ref().unwrap().focus
}

pub(super) fn feedback(s: &Guide) -> Option<&'static str> {
    s.source.sheet.as_ref().unwrap().feedback
}

fn failure(s: &Guide) -> Option<&'static str> {
    s.source.sheet.as_ref().unwrap().hub.failure
}

fn saving(s: &Guide) -> bool {
    s.source.sheet.as_ref().unwrap().hub.saving()
}

pub(super) fn says(rt: &Runtime<Guide>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.text.as_deref() == Some(text))
}

/// Presses a control wherever it is, as OK on it does.
pub(super) fn press(rt: &mut Runtime<Guide>, control: SourceFocus) {
    press_all(rt, &[control]);
}

/// Presses controls in turn, the last before an answer to the first can come.
pub(super) fn press_all(rt: &mut Runtime<Guide>, controls: &[SourceFocus]) {
    // Input runs in a frame after the one that drew what it is about.
    rt.frame(0.);
    rt.update(|s, tx| {
        for control in controls {
            s.source_action(*control, false, tx);
        }
    });
    rt.frame(0.);
    rt.settle_all();
}

fn type_into(rt: &mut Runtime<Guide>, field: SourceFocus, text: &str) {
    press(rt, field);
    key(rt, Key::Text(text.into()));
    key(rt, Key::Enter);
    assert!(rt.state.source.editor.is_none());
}

/// Brings a control into view and presses the mouse on it. Returns where, for
/// the release.
pub(super) fn hold_on(rt: &mut Runtime<Guide>, control: SourceFocus) -> (f32, f32) {
    let name = control_key(control, &rt.state.hub);
    rt.update(|_, tx| {
        tx.instant();
        tx.scroll_into_view(&name);
    });
    rt.frame(0.);
    let [x, y, w, h] = in_view(rt, &name);
    let at = (x + w / 2., y + h / 2.);
    rt.pointer_move(at.0, at.1);
    rt.pointer_down(at.0, at.1);
    at
}

/// Presses a control where it is drawn, as a mouse does.
fn click_on(rt: &mut Runtime<Guide>, control: SourceFocus) {
    let (x, y) = hold_on(rt, control);
    // The button is held for a frame, which draws what the press ended.
    rt.frame(1. / 60.);
    rt.pointer_up(x, y);
    rt.frame(0.);
    rt.settle_all();
}

/// Types the Hub at `address` with [`TOKEN`], and waits for its Save.
pub(super) fn save(rt: &mut Runtime<Guide>, address: &str) {
    type_into(rt, HubAddress, address);
    type_into(rt, HubToken, TOKEN);
    press(rt, HubSave);
    until(rt, |s| !saving(s));
}

fn editing(rt: &Runtime<Guide>) -> Option<hub_flow::HubField> {
    match rt.state.source.editor {
        Some((EditField::Hub(field), _)) => Some(field),
        _ => None,
    }
}

/// Types into a field that a mouse opens, and leaves its editor open.
fn click_and_type(rt: &mut Runtime<Guide>, field: SourceFocus, text: &str) {
    click_on(rt, field);
    assert!(editing(rt).is_some(), "{field:?}");
    key(rt, Key::Text(text.into()));
}

/// Selects what an open editor holds, so typing replaces it.
fn select_all(rt: &mut Runtime<Guide>) {
    rt.key(KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods {
            ctrl: true,
            ..Mods::NONE
        },
    });
    rt.frame(0.);
}

/// Moves focus down to `control` by remote.
pub(super) fn down_to(rt: &mut Runtime<Guide>, control: SourceFocus) {
    for _ in 0..12 {
        if focus(rt) == control {
            return;
        }
        key(rt, Key::Down);
    }
    panic!("Down never reaches {control:?}");
}

/// The drawn rectangle of an element, which must be all in view.
pub(super) fn in_view(rt: &mut Runtime<Guide>, name: &str) -> [f32; 4] {
    rt.settle_all();
    rt.frame(0.);
    let ([x, y, w, h], _) = rt
        .presented(name)
        .unwrap_or_else(|| panic!("missing {name}"));
    let ([_, top, _, height], _) = rt.presented("sources-viewport").unwrap();
    assert!(
        y >= top - 0.5 && y + h <= top + height + 0.5,
        "{name} at {y}+{h} in {top}+{height}"
    );
    [x, y, w, h]
}

fn control(control: SourceFocus) -> String {
    format!("sources-{control:?}")
}

/// Another window's Save of the Hub at `address`.
pub(super) fn save_elsewhere(rt: &Runtime<Guide>, address: &str) {
    let hub = rt.state.catalog.hub().unwrap();
    let shown = rt.state.catalog.hub_state().borrow().revision();
    let press = hub.begin_save(shown).unwrap();
    let saved = block_on(hub.save(press, HubDraft::filled(None, address, TOKEN)));
    assert!(matches!(saved, Some(Ok(_))));
}

pub(super) fn remove_elsewhere(rt: &Runtime<Guide>) {
    let shown = rt.state.catalog.hub_state().borrow().revision();
    let removed = block_on(rt.state.catalog.hub().unwrap().remove(shown));
    assert!(matches!(removed, Some(Ok(_))));
}

/// The last is a phone too narrow for Test connection and Remove Hub side by
/// side.
pub(super) const DEVICES: [(FormFactor, (f32, f32)); 4] = [
    (FormFactor::Television, (960., 540.)),
    (FormFactor::Desktop, SIZE),
    (FormFactor::Handheld, (412., 915.)),
    (FormFactor::Handheld, (320., 640.)),
];

#[test]
fn set_up_a_hub_reveals_the_form_and_each_control_comes_into_view() {
    for (form, size) in DEVICES {
        let (mut rt, _dir) = sheet(form, size, None);
        assert_eq!(rt.state.hub_section(), Offer);
        assert!(says(&rt, "Not set up. Zippa works fully without a Hub."));
        down_to(&mut rt, SeeFollows);
        key(&mut rt, Key::Down);
        assert_eq!(focus(&rt), HubSetUp);
        in_view(&mut rt, "sources-HubSetUp");
        key(&mut rt, Key::Enter);
        assert_eq!((rt.state.hub_section(), focus(&rt)), (Form, HubAddress));
        for next in [HubAddress, HubToken, HubSave] {
            assert_eq!(focus(&rt), next);
            in_view(&mut rt, &control(next));
            key(&mut rt, Key::Down);
        }
        assert_eq!(focus(&rt), Refresh, "Down leaves the section");
        key(&mut rt, Key::Up);
        key(&mut rt, Key::Up);
        key(&mut rt, Key::Enter);
        let (field, _) = rt.state.source.editor.as_ref().unwrap();
        assert_eq!(*field, EditField::Hub(hub_flow::HubField::Token));
    }
}

/// The sheet finds a control that a key has to bring back where it is drawn.
pub(super) fn assert_confirming_rows_are_where_drawn(rt: &mut Runtime<Guide>) {
    let ([_, top, ..], _) = rt.presented("sources-viewport").unwrap();
    let scrolled = rt.scroll_offset_f64("sources-viewport").unwrap().1 as f32;
    let shared = rt.state.hub.sharing().is_some();
    let follows = FollowsSection::of(&rt.state.follows, &rt.state.hub);
    for confirms in [ClearHistory, HubRemove] {
        let ([_, drawn, ..], _) = rt.presented(&control(confirms)).unwrap();
        let [row, _] = rt.state.layout.confirming_row(confirms, shared, follows);
        let found = row - scrolled + top;
        assert!((found - drawn).abs() < 1., "{confirms:?}: {found}, {drawn}");
    }
}

#[test]
fn a_saved_hub_shows_test_and_remove_in_a_row_where_they_fit() {
    for (form, size) in DEVICES {
        let (mut rt, _dir) = sheet(form, size, Some(SAVED));
        assert_eq!(rt.state.hub_section(), Saved);
        assert!(says(
            &rt,
            "Set up for hub.example.invalid. Not checked yet."
        ));
        down_to(&mut rt, HubTest);
        let test = control_key(HubTest, &rt.state.hub);
        let test = in_view(&mut rt, &test);
        let paired = size.0 != 320.;
        if paired {
            key(&mut rt, Key::Down);
            assert_eq!(focus(&rt), HubShare, "Down passes Remove");
            key(&mut rt, Key::Up);
            key(&mut rt, Key::Right);
        } else {
            key(&mut rt, Key::Down);
        }
        assert_eq!(focus(&rt), HubRemove);
        let remove = in_view(&mut rt, "sources-HubRemove");
        assert_eq!(test[1] == remove[1], paired, "{form:?} {size:?}");
        assert_confirming_rows_are_where_drawn(&mut rt);
        key(&mut rt, if paired { Key::Left } else { Key::Up });
        assert_eq!(focus(&rt), HubTest);
        key(&mut rt, Key::Up);
        assert_eq!(focus(&rt), SeeFollows);
        down_to(&mut rt, HubSave);
        in_view(&mut rt, "sources-HubSave");
    }
}

#[test]
fn a_refused_save_stores_nothing_and_shows_why_at_the_token() {
    let fake = Fake::start(REFUSED);
    // Short enough that the field and the line under it need scrolling to.
    let (mut rt, dir) = sheet(FormFactor::Desktop, (960., 400.), None);
    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubAddress, &fake.address);
    type_into(&mut rt, HubToken, TOKEN);
    down_to(&mut rt, HubSave);
    let held = fake.hold();
    key(&mut rt, Key::Enter);
    assert!(says(&rt, "Checking the Hub…"));
    drop(held);
    until(&mut rt, |s| failure(s).is_some());
    fake.assert_checked_once_with_the_token();
    assert_eq!(failure(&rt.state), Some("The Hub refused this token."));
    assert_eq!(feedback(&rt.state), None, "the sheet's own line stays");
    assert_eq!(rt.state.hub.status(), HubStatus::Off);
    assert!(!is_stored(&dir));
    assert_eq!(focus(&rt), HubToken);
    let token = in_view(&mut rt, "sources-HubToken");
    let why = in_view(&mut rt, "sources-HubFailure");
    let ([_, save, ..], _) = rt.presented("sources-HubSave").unwrap();
    assert!(token[1] + token[3] <= why[1] && why[1] + why[3] <= save);
    assert!(says(&rt, "Token entered"), "the form stays to correct");
}

/// The answer points at a field of the sheet that the list stands in for.
#[test]
fn a_save_refused_under_the_list_of_follows_returns_to_see_follows() {
    let fake = Fake::start(REFUSED);
    let (mut rt, _dir) = desktop(None);
    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubAddress, &fake.address);
    type_into(&mut rt, HubToken, TOKEN);
    let held = fake.hold();
    press_all(&mut rt, &[HubSave, SeeFollows]);
    drop(held);
    until(&mut rt, |s| failure(s).is_some());
    assert!(rt.state.open_list().is_some());
    key(&mut rt, Key::Escape);
    assert_eq!(focus(&rt), SeeFollows);
    in_view(&mut rt, "reveal-SeeFollows");
    assert!(says(&rt, "The Hub refused this token."));
}

#[test]
fn an_accepted_save_stores_the_hub_and_forgets_what_was_typed() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, dir) = desktop(None);
    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubAddress, &format!("  {} ", fake.address));
    type_into(&mut rt, HubToken, TOKEN);
    press(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub saved."));
    fake.assert_checked_once_with_the_token();
    assert!(is_stored(&dir));
    assert_eq!(rt.state.hub_section(), Saved);
    let host = fake.address.trim_start_matches("http://");
    assert!(says(&rt, &format!("Connected to {host}.")));
    assert!(says(&rt, "Saved, not shown") && says(&rt, &fake.address));
    press(&mut rt, HubToken);
    assert_eq!(rt.state.source.editor.as_ref().unwrap().1.text, "");
}

/// No key press, no tree and no diagnostic may carry the token, on any device.
#[test]
fn the_token_is_masked_while_typed_and_never_leaves_the_form() {
    for (form, size) in DEVICES {
        let (mut rt, _dir) = sheet(form, size, None);
        let hidden = |rt: &Runtime<Guide>| {
            for text in [
                format!("{:?}", rt.elements()),
                rt.accessibility_json().to_string(),
                format!("{:?} {:?}", rt.state, rt.state.catalog.hub_diagnostics(0)),
            ] {
                assert!(!text.contains(TOKEN));
            }
        };
        press(&mut rt, HubSetUp);
        press(&mut rt, HubAddress);
        key(&mut rt, Key::Text(SAVED.into()));
        assert!(
            rt.accessibility_json().to_string().contains(SAVED),
            "the viewer can check the address"
        );
        // Next on Android's keyboard is a Tab.
        let done = match form {
            FormFactor::Television => Key::Tab,
            _ => Key::Enter,
        };
        key(&mut rt, done.clone());
        assert!(!rt.accessibility_json().to_string().contains(SAVED));
        press(&mut rt, HubToken);
        let keyboard = size.1 / 2.;
        if form != FormFactor::Desktop {
            rt.set_keyboard_inset(keyboard);
            rt.frame(0.);
            rt.settle_all();
            let (_, y) = rt.find("source-editor").unwrap();
            assert!(y < size.1 - keyboard, "{form:?}: editor at {y}");
        }
        key(&mut rt, Key::Text(TOKEN.into()));
        let (_, edit) = rt.state.source.editor.as_ref().unwrap();
        assert_eq!(
            (edit.is_secure(), edit.text.as_str()),
            (true, TOKEN),
            "{form:?}"
        );
        assert!(rt.has_secure_focus(), "{form:?}");
        hidden(&rt);
        key(&mut rt, done);
        assert!(rt.state.source.editor.is_none());
        assert!(says(&rt, "Token entered"));
        hidden(&rt);
        key(&mut rt, Key::Escape);
        rt.update(|s, _| s.open_sources());
        rt.frame(0.);
        press(&mut rt, HubSetUp);
        assert!(!says(&rt, "Token entered"), "closing the sheet forgets it");
    }
}

#[test]
fn a_new_address_needs_the_token_again_before_any_request() {
    let saved = Fake::start(ACCEPTED);
    let other = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&saved.address));
    type_into(&mut rt, HubAddress, &other.address);
    // The wheel has taken the form out of view when the answer comes.
    let (x, y) = rt.find("sources-viewport").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -5000.).at(x, y));
    rt.frame(0.);
    press(&mut rt, HubSave);
    until(&mut rt, |s| failure(s).is_some());
    assert_eq!(
        failure(&rt.state),
        Some("Enter the device token again for the new address.")
    );
    assert_eq!(focus(&rt), HubToken);
    in_view(&mut rt, "sources-HubToken");
    assert!(saved.heard().is_empty() && other.heard().is_empty());
}

#[test]
fn test_connection_checks_once_and_remove_needs_a_second_press() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, dir) = desktop(Some(&fake.address));
    assert!(fake.heard().is_empty(), "opening the sheet checks nothing");
    press(&mut rt, HubTest);
    until(&mut rt, |s| s.hub.status() == HubStatus::Connected);
    fake.assert_checked_once_with_the_token();

    let armed = |rt: &Runtime<Guide>| says(rt, "Press again to remove");
    press(&mut rt, HubRemove);
    assert!(armed(&rt));
    key(&mut rt, Key::Tab);
    rt.frame(0.);
    assert!(!armed(&rt), "another key");
    press(&mut rt, HubRemove);
    rt.frame(4.1);
    assert!(!armed(&rt), "four seconds");
    press(&mut rt, HubRemove);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            ctrl: true,
            ..Mods::NONE
        },
    });
    rt.frame(0.);
    assert!(!armed(&rt), "a modified Enter");
    press(&mut rt, HubRemove);
    press(&mut rt, ClearHistory);
    assert!(!armed(&rt), "a press on the other control that confirms");
    assert!(says(&rt, "Press again to clear"));
    press(&mut rt, HubRemove);
    assert!(armed(&rt), "its first press did not count for this one");
    assert!(is_stored(&dir));

    press(&mut rt, HubRemove);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub removed."));
    assert!(!is_stored(&dir));
    assert_eq!((rt.state.hub_section(), focus(&rt)), (Offer, HubSetUp));
    assert_eq!(fake.heard().len(), 1, "a removal makes no request");
}

#[test]
fn copied_diagnostics_name_the_hubs_state_but_not_the_hub() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&fake.address));
    let mut report = |test: bool| {
        if test {
            press(&mut rt, HubTest);
            until(&mut rt, |s| s.hub.status() == HubStatus::Connected);
        }
        press(&mut rt, Diagnostics);
        press(&mut rt, CopyDiagnostics);
        let copied = rt.take_copy_request().unwrap().content().text().to_owned();
        press(&mut rt, Diagnostics);
        let dump = rt.state.catalog.hub_diagnostics(0).hub_fields();
        for private in [fake.address.as_str(), "127.0.0.1", TOKEN] {
            assert!(!copied.contains(private) && !dump.contains(private));
        }
        (copied, dump)
    };
    let (copied, dump) = report(false);
    assert!(copied.ends_with(
        "\nhub.state=unchecked\nhub.contact-age-seconds=none\nhub.sports=0\
         \nhub.sharing=off\nhub.sent-age-seconds=none\nhub.read-age-seconds=none\
         \nhub.follows=waiting\nhub.follows-age-seconds=none\nhub.follows-over=0\
         \nhub.follows-other=0\nhub.follows-unresolved=0\nhub.follows-unkept=0\
         \nhub.follows-unreadable=0\nhub.follows-unrepresentable=0"
    ));
    // No round runs before the first picture.
    const FOLLOWS: &str = " hub_follows=waiting hub_follows_age=none hub_follows_over=0 \
         hub_follows_other=0 hub_follows_unresolved=0 hub_follows_unkept=0 \
         hub_follows_unreadable=0 hub_follows_unrepresentable=0";
    assert_eq!(
        dump,
        format!(
            "hub=unchecked hub_age=none hub_sports=0 hub_sharing=off hub_sent_age=none \
             hub_read_age=none{FOLLOWS}"
        )
    );
    let (copied, dump) = report(true);
    assert!(copied.contains("\nhub.state=ok\nhub.contact-age-seconds="));
    let dump = dump.strip_suffix(FOLLOWS).unwrap();
    let age = dump.strip_prefix("hub=ok hub_age=").unwrap();
    let age = age
        .strip_suffix(" hub_sports=0 hub_sharing=off hub_sent_age=none hub_read_age=none")
        .unwrap();
    assert!(age.parse::<u64>().unwrap() < 60);
}

/// Each form keeps its own text, editor and failure through the other's Save.
#[test]
fn saving_one_form_leaves_the_other_alone() {
    let refusing = Fake::start(REFUSED);
    let (mut rt, _dir) = desktop(Some(SAVED));
    type_into(&mut rt, HubToken, TOKEN);
    press(&mut rt, Save);
    assert_eq!(feedback(&rt.state), Some("Enter the channel source."));
    // A saved playlist. The fixture's server is gone, so it stays as it was.
    type_into(&mut rt, M3u, "http://127.0.0.1:9/catalog.m3u");
    press(&mut rt, Save);
    press(&mut rt, HubAddress);
    key(&mut rt, Key::Text("typing".into()));
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Sources saved."));
    assert!(!rt.state.source.draft().has_m3u);
    let (field, edit) = rt.state.source.editor.as_ref().unwrap();
    assert_eq!(*field, EditField::Hub(hub_flow::HubField::Address));
    assert_eq!((edit.text.as_str(), focus(&rt)), ("typing", HubAddress));
    key(&mut rt, Key::Escape);
    assert!(says(&rt, "Token entered"));

    // A failed Hub Save leaves the playlist's editor open, and focus goes to
    // the token when it closes.
    type_into(&mut rt, HubAddress, &refusing.address);
    press_all(&mut rt, &[HubSave, M3u]);
    key(&mut rt, Key::Text("typing".into()));
    until(&mut rt, |s| failure(s).is_some());
    assert!(rt.state.source.editor.is_some());
    assert_eq!(focus(&rt), M3u);
    key(&mut rt, Key::Enter);
    assert!(rt.state.source.draft().has_m3u);
    assert_eq!(focus(&rt), HubToken);
    in_view(&mut rt, "sources-HubFailure");

    // A press elsewhere ends the edit, and the viewer's choice wins.
    press_all(&mut rt, &[HubSave, M3u]);
    until(&mut rt, |s| failure(s).is_some());
    press(&mut rt, Ambient);
    assert!(rt.state.source.editor.is_none());
    assert_eq!(focus(&rt), Ambient);
    press(&mut rt, Backdrop);
    assert!(failure(&rt.state).is_some(), "it stays with its form");
}

#[test]
fn a_removal_speaks_only_to_the_sheet_that_asked() {
    let (mut rt, dir) = desktop(Some(SAVED));
    press(&mut rt, HubRemove);
    rt.update(|s, tx| {
        s.source_action(HubRemove, false, tx);
        s.close_sources(tx);
        s.open_sources();
    });
    let mut messages = until_answered(&rt);
    let answer = messages.pop().unwrap();
    for msg in messages {
        rt.state.sender.send(msg);
    }
    until(&mut rt, |s| s.hub.status() == HubStatus::Off);
    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubToken, TOKEN);
    rt.state.sender.send(answer);
    rt.frame(0.);
    assert!(!is_stored(&dir));
    assert_eq!(feedback(&rt.state), None);
    assert!(says(&rt, "Token entered"));
}

/// A removal closes the Hub's editor, and the field that waited for it gets
/// focus then, not after the next edit.
#[test]
fn a_removal_hands_focus_to_the_field_that_waited_for_the_editor() {
    let (mut rt, _dir) = desktop(Some(SAVED));
    type_into(&mut rt, M3u, "not a source");
    rt.update(|s, tx| {
        for control in [HubRemove, HubRemove, Save, HubAddress] {
            s.source_action(control, false, tx);
        }
    });
    // The Save fails while the editor is open, and the removal answers after it.
    let mut messages = until_answered(&rt);
    let removed = messages.pop().unwrap();
    for msg in messages {
        rt.state.sender.send(msg);
    }
    until(&mut rt, |s| {
        feedback(s) == Some("Enter a valid channel source URL.")
    });
    assert_eq!(editing(&rt), Some(hub_flow::HubField::Address));
    assert_eq!(focus(&rt), HubAddress);
    rt.state.sender.send(removed);
    rt.frame(0.);
    assert_eq!(feedback(&rt.state), Some("Hub removed."));
    assert!(rt.state.source.editor.is_none());
    assert_eq!(focus(&rt), M3u);

    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubAddress, SAVED);
    assert_eq!(focus(&rt), HubAddress, "the edit ends where it was");
}

/// A press on Save before the sheet showed the newer Hub means the one it
/// showed. Neither hears the token.
#[test]
fn a_typed_token_goes_to_no_newer_hub() {
    let shown = Fake::start(ACCEPTED);
    let newer = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&shown.address));
    type_into(&mut rt, HubToken, TYPED);
    save_elsewhere(&rt, &newer.address);
    rt.update(|s, tx| {
        s.source_action(HubSave, false, tx);
    });
    until(&mut rt, |s| failure(s).is_some() && !saving(s));
    assert_eq!(failure(&rt.state), Some(CHANGED));
    assert_eq!(focus(&rt), HubAddress);
    assert!(!says(&rt, "Token entered"), "nothing typed is kept");
    press(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub saved."));
    assert!(newer.heard().iter().all(|head| !head.contains(TYPED)));
    assert!(shown.heard().is_empty());
}

/// Another sheet of the app `rt` shows.
fn second_sheet(rt: &Runtime<Guide>) -> Runtime<Guide> {
    let guide = Guide::new(Arc::clone(&rt.state.catalog), Pixels::new(), SIZE);
    let mut second = runtime(guide, SIZE);
    until(&mut second, |s| s.hub.status() != HubStatus::Loading);
    second.update(|s, _| s.open_sources());
    second.frame(0.);
    second.settle_all();
    second
}

/// A token belongs to the Hub shown when it was typed. Once another sheet
/// replaced or removed that Hub it goes, so the next one typed is for the Hub
/// shown then, or for the address typed after it.
#[test]
fn a_token_goes_when_another_sheet_changes_the_hub() {
    const NEXT: &str = "tok-typed-after-the-change";
    for replaced in [true, false] {
        for editing_it in [false, true] {
            for names_the_old in [false, true] {
                let case = format!("{replaced} {editing_it} {names_the_old}");
                let old = Fake::start(ACCEPTED);
                let newer = Fake::start(ACCEPTED);
                let (mut rt, _dir) = desktop(Some(&old.address));
                let mut second = second_sheet(&rt);
                click_and_type(&mut rt, HubToken, TYPED);
                if !editing_it {
                    key(&mut rt, Key::Enter);
                    assert!(says(&rt, "Token entered"));
                }
                let shown = rt.state.hub.revision();
                if replaced {
                    save(&mut second, &newer.address);
                    assert_eq!(feedback(&second.state), Some("Hub saved."));
                } else {
                    press_all(&mut second, &[HubRemove, HubRemove]);
                    until(&mut second, |s| feedback(s).is_some());
                    assert_eq!(feedback(&second.state), Some("Hub removed."));
                }
                until(&mut rt, |s| s.hub.revision() != shown);
                rt.frame(0.);
                assert_eq!(editing(&rt), None, "{case}");
                assert!(!rt.has_secure_focus() && rt.find("source-editor").is_none());
                assert!(!says(&rt, "Token entered"), "{case}");
                assert!(says(&rt, FORGOTTEN), "{case}");
                assert_eq!(
                    (rt.state.hub_section(), focus(&rt)),
                    (if replaced { Saved } else { Form }, HubToken)
                );

                // Over a removed Hub the next token waits for an address.
                if names_the_old {
                    click_and_type(&mut rt, HubAddress, &old.address);
                    click_on(&mut rt, HubSave);
                    until(&mut rt, |s| !saving(s) && failure(s).is_some());
                    assert!(old.heard().is_empty(), "{case}: no token is typed");
                }
                click_and_type(&mut rt, HubToken, NEXT);
                if !replaced && !names_the_old {
                    click_and_type(&mut rt, HubAddress, &newer.address);
                }
                click_on(&mut rt, HubSave);
                until(&mut rt, |s| !saving(s) && feedback(s).is_some());
                assert_eq!(feedback(&rt.state), Some("Hub saved."), "{case}");

                let next = format!("bearer {NEXT}\r\n");
                let heard = |fake: &Fake| {
                    let heard = fake.heard();
                    assert!(heard.iter().all(|one| !one.contains(TYPED)), "{case}");
                    heard.iter().filter(|one| one.contains(&next)).count()
                };
                let expected = if names_the_old { (1, 0) } else { (0, 1) };
                assert_eq!((heard(&old), heard(&newer)), expected, "{case}");
            }
        }
    }
}

/// An address is no secret and names its own Hub.
#[test]
fn a_typed_address_stays_when_another_sheet_changes_the_hub() {
    for editing_it in [false, true] {
        let (mut rt, _dir) = desktop(Some(SAVED));
        click_and_type(&mut rt, HubToken, TYPED);
        click_and_type(&mut rt, HubAddress, "https://other.example.invalid");
        click_and_type(&mut rt, HubToken, TYPED);
        click_on(&mut rt, HubAddress);
        if !editing_it {
            key(&mut rt, Key::Tab);
        }
        remove_elsewhere(&rt);
        until(&mut rt, |s| s.hub.status() == HubStatus::Off);
        assert!(says(&rt, FORGOTTEN));
        assert_eq!(editing(&rt).is_some(), editing_it);
        key(&mut rt, Key::Tab);
        assert!(says(&rt, "Address entered"));
        assert!(!says(&rt, "Token entered"));
    }
}

/// The sheet's own Save is a new Hub too, and the form is done with the token.
#[test]
fn the_sheets_own_save_does_not_ask_for_the_token_again() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(SAVED));
    type_into(&mut rt, HubAddress, &fake.address);
    type_into(&mut rt, HubToken, TYPED);
    let held = fake.hold();
    press(&mut rt, HubSave);
    drop(held);
    // One message a frame, so each state it passes through is drawn.
    let messages = until_answered(&rt);
    for msg in messages {
        rt.state.sender.send(msg);
        rt.frame(0.);
        assert!(!says(&rt, FORGOTTEN));
    }
    assert_eq!(feedback(&rt.state), Some("Hub saved."));
}

#[test]
fn a_save_pressed_after_remove_keeps_the_form_and_reports_for_itself() {
    for (answer, says) in [
        (ACCEPTED, "Hub saved."),
        (REFUSED, "The Hub refused this token."),
    ] {
        let fake = Fake::start(answer);
        let (mut rt, _dir) = desktop(Some(SAVED));
        type_into(&mut rt, HubAddress, &fake.address);
        type_into(&mut rt, HubToken, TOKEN);
        rt.update(|s, tx| {
            for control in [HubRemove, HubRemove, HubSave] {
                s.source_action(control, false, tx);
            }
        });
        rt.frame(0.);
        while saving(&rt.state) {
            assert_ne!(rt.state.hub_section(), Offer, "while the Save waits");
            assert_eq!(feedback(&rt.state), None);
            let msg = rt.state.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            rt.state.sender.send(msg);
            rt.frame(0.);
        }
        assert_eq!(feedback(&rt.state).or(failure(&rt.state)), Some(says));
        fake.assert_checked_once_with_the_token();
    }
}

#[test]
fn a_hub_removed_elsewhere_leaves_the_form_while_it_is_used() {
    let (mut rt, _dir) = desktop(Some(SAVED));
    press(&mut rt, HubAddress);
    key(&mut rt, Key::Text("typing".into()));
    remove_elsewhere(&rt);
    until(&mut rt, |s| s.hub.status() == HubStatus::Off);
    assert_eq!((rt.state.hub_section(), focus(&rt)), (Form, HubAddress));
    assert_eq!(rt.state.source.editor.as_ref().unwrap().1.text, "typing");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.hub_section(), Form, "while it holds text");
    press(&mut rt, HubAddress);
    select_all(&mut rt);
    key(&mut rt, Key::Backspace);
    key(&mut rt, Key::Enter);
    assert_eq!((rt.state.hub_section(), focus(&rt)), (Offer, HubSetUp));
}

/// A Remove elsewhere supersedes a waiting Save. With no form left, the section
/// still says why.
#[test]
fn a_save_superseded_elsewhere_says_so() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&fake.address));
    let _held = fake.hold();
    down_to(&mut rt, HubSave);
    rt.update(|s, tx| {
        s.source_action(HubSave, false, tx);
    });
    remove_elsewhere(&rt);
    until(&mut rt, |s| !saving(s) && s.hub.status() == HubStatus::Off);
    assert_eq!(
        failure(&rt.state),
        Some("Save or Remove was pressed again before this Save finished.")
    );
    assert_eq!((rt.state.hub_section(), focus(&rt)), (Offer, HubSetUp));
    let why = in_view(&mut rt, "sources-HubFailure");
    assert!(why[3] > 0.);
}

#[test]
fn test_connection_waits_out_the_sheets_own_save() {
    let saved = Fake::start(ACCEPTED);
    let other = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&saved.address));
    type_into(&mut rt, HubAddress, &other.address);
    type_into(&mut rt, HubToken, TOKEN);
    rt.update(|s, tx| {
        s.source_action(HubSave, false, tx);
        s.source_action(HubTest, false, tx);
    });
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(feedback(&rt.state), Some("Hub saved."));
    other.assert_checked_once_with_the_token();
    assert!(saved.heard().is_empty());
}

/// A Hub that could not start has no client, and the sheet offers one anyway.
#[test]
fn without_a_client_each_press_says_it_failed() {
    let mut rt = Guide::new(Arc::new(Catalog::new(None)), Pixels::new(), SIZE)
        .app()
        .headless_runtime(SIZE, Env::default());
    rt.state.activation = Some(1);
    rt.frame(0.);
    rt.update(|s, _| {
        s.open_sources();
        s.hub = HubState::OFF;
    });
    rt.frame(0.);
    press(&mut rt, HubSetUp);
    type_into(&mut rt, HubToken, TOKEN);
    press(&mut rt, HubSave);
    assert_eq!(failure(&rt.state), Some("Couldn’t save the Hub settings."));
    assert!(!saving(&rt.state) && says(&rt, "Token entered"));

    // Test and Remove are only there for a saved Hub.
    let (saved, _dir) = desktop(Some(SAVED));
    rt.state.hub = saved.state.hub;
    rt.frame(0.);
    press(&mut rt, HubTest);
    assert_eq!(feedback(&rt.state), Some("Couldn’t test the Hub."));
    press(&mut rt, HubRemove);
    assert_eq!(feedback(&rt.state), None, "the first press only arms");
    press(&mut rt, HubRemove);
    assert_eq!(feedback(&rt.state), Some("Couldn’t remove the Hub."));
}

/// Leaving a field keeps what was typed, so a token never goes to another Hub
/// than the address in view names. Every step is a press or a Tab.
#[test]
fn an_address_and_a_token_typed_without_enter_go_to_that_hub_only() {
    for tab in [false, true] {
        let saved = Fake::start(ACCEPTED);
        let other = Fake::start(ACCEPTED);
        let (mut rt, _dir) = desktop(Some(&saved.address));
        click_and_type(&mut rt, HubAddress, &other.address);
        if tab {
            key(&mut rt, Key::Tab);
            assert_eq!(editing(&rt), None);
            assert!(says(&rt, "Address entered"));
        }
        click_and_type(&mut rt, HubToken, TYPED);
        if tab {
            key(&mut rt, Key::Tab);
            assert_eq!(editing(&rt), None);
            assert!(says(&rt, "Token entered"));
        }
        click_on(&mut rt, HubSave);
        until(&mut rt, |s| feedback(s).is_some());
        assert_eq!(feedback(&rt.state), Some("Hub saved."));
        other.assert_checked_once_with(TYPED);
        assert!(saved.heard().is_empty());
    }
}

/// A press on Save ends the edit and saves, also where a line about an earlier
/// Save stands between the field and the button.
#[test]
fn a_press_on_save_sends_the_token_still_in_its_editor() {
    let fake = Fake::start(REFUSED);
    let (mut rt, _dir) = desktop(Some(&fake.address));
    for (round, token) in (1..).zip([TYPED, "tok-typed-after-it"]) {
        click_on(&mut rt, HubToken);
        select_all(&mut rt);
        key(&mut rt, Key::Text(token.into()));
        click_on(&mut rt, HubSave);
        assert_eq!(editing(&rt), None);
        until(&mut rt, |s| !saving(s) && failure(s).is_some());
        let heard = fake.heard();
        assert_eq!(heard.len(), round);
        assert!(heard[round - 1].contains(&format!("bearer {token}\r\n")));
    }
}

#[test]
fn escape_and_closing_the_sheet_drop_what_was_being_typed() {
    let (mut rt, _dir) = desktop(Some(SAVED));
    click_and_type(&mut rt, HubToken, TYPED);
    key(&mut rt, Key::Escape);
    assert_eq!(editing(&rt), None);
    assert!(!says(&rt, "Token entered"));
    click_and_type(&mut rt, HubToken, TYPED);
    click(&mut rt, "sources-Close");
    assert!(rt.state.source.sheet.is_none() && rt.state.source.editor.is_none());
    // A playlist field is as it was: only Enter keeps it.
    rt.update(|s, _| s.open_sources());
    rt.frame(0.);
    press(&mut rt, M3u);
    key(&mut rt, Key::Text("http://127.0.0.1:9/catalog.m3u".into()));
    click_on(&mut rt, Ambient);
    assert!(!rt.state.source.draft().has_m3u);
}

#[test]
fn a_typed_token_goes_when_the_address_names_another_hub() {
    let first = Fake::start(REFUSED);
    let second = Fake::start(ACCEPTED);
    for saved in [None, Some(SAVED)] {
        let heard = first.heard().len();
        let (mut rt, _dir) = desktop(saved);
        if saved.is_none() {
            press(&mut rt, HubSetUp);
        }
        click_and_type(&mut rt, HubAddress, &first.address);
        click_and_type(&mut rt, HubToken, TYPED);
        click_on(&mut rt, HubSave);
        until(&mut rt, |s| failure(s).is_some());
        assert_eq!(first.heard().len(), heard + 1);

        // The same origin typed another way keeps it.
        click_on(&mut rt, HubAddress);
        key(&mut rt, Key::Text("/".into()));
        key(&mut rt, Key::Enter);
        assert!(says(&rt, "Token entered"));

        click_on(&mut rt, HubAddress);
        select_all(&mut rt);
        key(&mut rt, Key::Text(second.address.clone()));
        key(&mut rt, Key::Enter);
        assert!(!says(&rt, "Token entered"));
        assert!(says(
            &rt,
            "Enter the device token again for the new address."
        ));
        click_on(&mut rt, HubSave);
        until(&mut rt, |s| !saving(s) && failure(s).is_some());
        assert_eq!(focus(&rt), HubToken);
        assert!(second.heard().is_empty());
    }
}

/// Which Hub hears a token after every other order is tested with the Hub's
/// client.
#[test]
fn a_token_for_a_hub_that_was_never_named_reaches_no_other() {
    // Typed beside an address that does not parse, which is then cleared.
    let saved = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&saved.address));
    click_and_type(&mut rt, HubAddress, "hub");
    click_and_type(&mut rt, HubToken, TYPED);
    click_on(&mut rt, HubAddress);
    select_all(&mut rt);
    key(&mut rt, Key::Backspace);
    key(&mut rt, Key::Tab);
    assert!(!says(&rt, "Token entered"));
    click_on(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    saved.assert_checked_once_with_the_token();
}

/// Filling in the form from below is no change of Hub.
#[test]
fn a_token_typed_before_the_first_address_goes_with_it() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(None);
    press(&mut rt, HubSetUp);
    click_and_type(&mut rt, HubToken, TYPED);
    click_and_type(&mut rt, HubAddress, "hub");
    click_on(&mut rt, HubAddress);
    click_on(&mut rt, HubToken);
    click_on(&mut rt, HubAddress);
    select_all(&mut rt);
    key(&mut rt, Key::Text(fake.address.clone()));
    click_on(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    fake.assert_checked_once_with(TYPED);
}

/// Pausing, which Rune reports as lost focus, and the end of the activation.
#[test]
fn a_token_that_was_not_saved_goes_when_the_app_leaves_the_front() {
    let pause = |rt: &mut Runtime<Guide>| {
        rt.window_focus(true);
        rt.window_focus(false);
        rt.window_focus(true);
    };
    let deactivate = |rt: &mut Runtime<Guide>| {
        rt.state.sender.send(Message::Catalog {
            activation: None,
            refreshing: false,
            phase: Phase::Ready,
            revision: 1,
            status: None,
        });
    };
    let (television, phone) = (DEVICES[0], DEVICES[2]);
    type Leave = fn(&mut Runtime<Guide>);
    let ways: [(_, Leave); 4] = [
        (television, pause),
        (phone, pause),
        (phone, deactivate),
        ((FormFactor::Desktop, SIZE), deactivate),
    ];
    for ((form, size), leave) in ways {
        for entered in [false, true] {
            let (mut rt, _dir) = sheet(form, size, Some(SAVED));
            press(&mut rt, HubToken);
            key(&mut rt, Key::Text(TYPED.into()));
            if entered {
                key(&mut rt, Key::Enter);
                assert!(says(&rt, "Token entered"));
            }
            leave(&mut rt);
            rt.frame(0.);
            rt.frame(0.);
            assert_eq!(editing(&rt), None, "{form:?}");
            assert!(rt.find("source-editor").is_none() && !rt.has_secure_focus());
            assert!(!says(&rt, "Token entered"));
            assert!(says(&rt, "Enter the device token again."));
            let sheet = rt.state.source.sheet.as_ref().unwrap();
            assert_eq!(sheet.hub.text(hub_flow::HubField::Token), "");
        }
    }

    // An address is no secret.
    let (mut rt, _dir) = sheet(phone.0, phone.1, Some(SAVED));
    press(&mut rt, HubAddress);
    key(&mut rt, Key::Text("https://other.example.invalid".into()));
    pause(&mut rt);
    rt.frame(0.);
    assert_eq!(editing(&rt), None);
    assert!(says(&rt, "Address entered"));
}

/// A desktop window that lost focus is still in front: the viewer may be
/// copying the token from another one.
#[test]
fn a_desktop_window_keeps_the_form_while_another_has_focus() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(SAVED));
    rt.window_focus(true);
    type_into(&mut rt, HubAddress, &fake.address);
    click_and_type(&mut rt, HubToken, TYPED);
    rt.window_focus(false);
    rt.frame(0.);
    rt.window_focus(true);
    rt.frame(0.);
    click_on(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    fake.assert_checked_once_with(TYPED);
}

/// Rune joins the lines of a paste, which would make an address and a token
/// one host name.
#[test]
fn a_hub_field_takes_no_paste_of_more_than_one_line() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(None);
    press(&mut rt, HubSetUp);
    for field in [HubAddress, HubToken] {
        for inside in ["\n", "\r\n", "\t", "\u{2028}", "\u{b}"] {
            click_on(&mut rt, field);
            rt.paste(format!("{SAVED}{inside}{TYPED}"));
            rt.frame(0.);
            let text =
                |rt: &Runtime<Guide>| rt.state.source.editor.as_ref().unwrap().1.text.clone();
            assert_eq!(text(&rt), "", "{field:?} {inside:?}");
            assert!(says(
                &rt,
                "Nothing was pasted. Copy the address or the token alone, without a line break."
            ));
            // The line a keyboard inserts by itself.
            rt.key(KeyEvent::from(Key::Text(format!("{SAVED}\n{TYPED}"))));
            rt.frame(0.);
            assert_eq!(text(&rt), "");
            key(&mut rt, Key::Escape);
        }
    }
    // Nor a line break at an end, where the field already holds text: with the
    // caret after it, and in the middle of it.
    click_and_type(&mut rt, HubAddress, &fake.address);
    for _ in 0..2 {
        for pasted in [format!("\n{TYPED}"), format!("{TYPED}\r\n"), "\n".into()] {
            rt.paste(pasted.clone());
            rt.frame(0.);
            let (_, edit) = rt.state.source.editor.as_ref().unwrap();
            assert_eq!(edit.text, fake.address, "{pasted:?}");
            assert!(failure(&rt.state).is_some());
        }
        for _ in 0..4 {
            key(&mut rt, Key::Left);
        }
    }
    // Spaces around it are no part of it.
    select_all(&mut rt);
    rt.paste(format!(" {} ", fake.address));
    rt.frame(0.);
    assert_eq!(failure(&rt.state), None);
    click_on(&mut rt, HubToken);
    rt.paste(TYPED.to_owned());
    rt.frame(0.);
    click_on(&mut rt, HubSave);
    until(&mut rt, |s| feedback(s).is_some());
    fake.assert_checked_once_with(TYPED);
}

/// Tab leaves a Hub field in both directions and keeps its text. A playlist
/// field is as it was: only Next on a remote's keyboard ends its edit.
#[test]
fn tab_ends_a_hub_edit_in_both_directions_everywhere() {
    for (form, size) in [DEVICES[0], DEVICES[1], DEVICES[2]] {
        let (mut rt, _dir) = sheet(form, size, Some(SAVED));
        let tab = |rt: &mut Runtime<Guide>, shift| {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    shift,
                    ..Mods::NONE
                },
            });
            rt.frame(0.);
        };
        for shift in [false, true] {
            for (field, text) in [(HubAddress, SAVED), (HubToken, TYPED)] {
                press(&mut rt, field);
                select_all(&mut rt);
                key(&mut rt, Key::Text(format!("{text}{shift}")));
                tab(&mut rt, shift);
                assert_eq!(editing(&rt), None, "{form:?} {field:?} {shift}");
                let form = &rt.state.source.sheet.as_ref().unwrap().hub;
                let kept = match field {
                    HubAddress => form.text(hub_flow::HubField::Address),
                    _ => form.text(hub_flow::HubField::Token),
                };
                assert_eq!(kept, format!("{text}{shift}"));
            }
        }
        press(&mut rt, M3u);
        tab(&mut rt, true);
        assert!(rt.state.source.editor.is_some(), "{form:?}");
    }
}

/// Only an empty token keeps the saved one.
#[test]
fn a_token_of_spaces_is_not_taken_for_none() {
    let fake = Fake::start(ACCEPTED);
    let (mut rt, _dir) = desktop(Some(&fake.address));
    for blank in ["   ", "\u{a0}"] {
        click_on(&mut rt, HubToken);
        select_all(&mut rt);
        key(&mut rt, Key::Text(blank.into()));
        click_on(&mut rt, HubSave);
        until(&mut rt, |s| !saving(s) && failure(s).is_some());
        assert_eq!(
            failure(&rt.state),
            Some("Enter the device token exactly as the Hub gave it.")
        );
    }
    assert!(fake.heard().is_empty());
}

/// What was said or armed about one Hub does not stand under another.
#[test]
fn a_new_hub_ends_the_confirmation_and_the_failure_of_the_one_before() {
    let refusing = Fake::start(REFUSED);
    let accepting = Fake::start(ACCEPTED);
    let (mut rt, dir) = desktop(Some(SAVED));
    type_into(&mut rt, HubAddress, &accepting.address);
    type_into(&mut rt, HubToken, TOKEN);
    let held = accepting.hold();
    press_all(&mut rt, &[HubSave, HubRemove]);
    assert!(says(&rt, "Press again to remove"));
    drop(held);
    until(&mut rt, |s| feedback(s) == Some("Hub saved."));
    assert!(!says(&rt, "Press again to remove"));
    press(&mut rt, HubRemove);
    assert!(says(&rt, "Press again to remove"), "a first press again");
    assert!(is_stored(&dir));

    type_into(&mut rt, HubAddress, &refusing.address);
    type_into(&mut rt, HubToken, TOKEN);
    press(&mut rt, HubSave);
    until(&mut rt, |s| failure(s).is_some());
    let shown = rt.state.hub.revision();
    let third = Fake::start(ACCEPTED);
    save_elsewhere(&rt, &third.address);
    until(&mut rt, |s| s.hub.revision() != shown);
    assert_eq!(failure(&rt.state), Some(FORGOTTEN), "not the refusal");
}

/// Takes the answer to a Save or Remove out of the inbox, with what came before
/// it, and the answer last.
fn until_answered(rt: &Runtime<Guide>) -> Vec<Message> {
    let mut messages = Vec::new();
    loop {
        let msg = rt.state.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        let answer = matches!(
            msg,
            Message::Source(_, SourceResult::HubSaved(..) | SourceResult::HubRemoved(..))
        );
        messages.push(msg);
        if answer {
            return messages;
        }
    }
}

/// A refusal speaks of the Hub shown at the press. With another saved since it
/// says nothing, and no longer moves focus, whichever came first. The token it
/// was about is asked for again.
#[test]
fn a_failure_is_not_shown_under_a_hub_saved_since() {
    for (typed, expected) in [(false, None), (true, Some(FORGOTTEN))] {
        for answer_first in [false, true] {
            let refusing = Fake::start(REFUSED);
            let newer = Fake::start(ACCEPTED);
            let (mut rt, _dir) = desktop(Some(&refusing.address));
            if typed {
                type_into(&mut rt, HubToken, TYPED);
            }
            // No frame the presses draw can take the answer.
            let held = refusing.hold();
            press_all(&mut rt, &[HubSave, M3u]);
            drop(held);
            let mut messages = until_answered(&rt);
            if answer_first {
                for msg in messages.drain(..) {
                    rt.state.sender.send(msg);
                }
                rt.frame(0.);
                assert_eq!(failure(&rt.state), Some("The Hub refused this token."));
            }
            let shown = rt.state.hub.revision();
            save_elsewhere(&rt, &newer.address);
            for msg in messages {
                rt.state.sender.send(msg);
            }
            until(&mut rt, |s| s.hub.revision() != shown && !saving(s));
            assert_eq!(failure(&rt.state), expected, "answer first: {answer_first}");
            key(&mut rt, Key::Enter);
            assert!(rt.state.source.editor.is_none());
            assert_eq!(focus(&rt), M3u, "answer first: {answer_first}");
        }
    }
}

/// The sheet has one line for what its actions say. An answer about the Hub with
/// no words for that line leaves what another action said since the press.
#[test]
fn a_hub_answer_leaves_what_another_action_said() {
    const KEPT: Option<&str> = Some("Couldn’t clear watch history.");
    for (presses, refusal) in [
        (&[HubSave][..], Some("The Hub refused this token.")),
        (&[HubRemove, HubRemove], None),
    ] {
        let saved = Fake::start(REFUSED);
        let (mut rt, _dir) = desktop(Some(&saved.address));
        rt.update(|s, tx| {
            for control in [ClearHistory, ClearHistory].iter().chain(presses) {
                s.source_action(*control, false, tx);
            }
        });
        // Both storage steps fail, and the Hub's answer comes last.
        let (mut cleared, mut answered) = (None, None);
        while cleared.is_none() || answered.is_none() {
            match rt.state.inbox.recv_timeout(Duration::from_secs(5)).unwrap() {
                Message::Source(id, SourceResult::HistoryCleared(_)) => {
                    cleared = Some(Message::Source(id, SourceResult::HistoryCleared(false)));
                }
                Message::Source(id, SourceResult::HubRemoved(press, _)) => {
                    let failed = SourceResult::HubRemoved(press, Err(None));
                    answered = Some(Message::Source(id, failed));
                }
                msg @ Message::Source(_, SourceResult::HubSaved(..)) => answered = Some(msg),
                _ => {}
            }
        }
        rt.state.sender.send(cleared.unwrap());
        rt.frame(0.);
        assert_eq!(feedback(&rt.state), KEPT);
        if refusal.is_none() {
            // A failed removal says nothing under another Hub saved since.
            save_elsewhere(&rt, &Fake::start(ACCEPTED).address);
        }
        rt.state.sender.send(answered.unwrap());
        rt.frame(0.);
        assert_eq!((feedback(&rt.state), failure(&rt.state)), (KEPT, refusal));
    }
}

/// Remove is confirmed for the Hub the sheet shows, not for one saved since.
#[test]
fn a_remove_of_a_hub_replaced_meanwhile_says_nothing_was_removed() {
    let newer = Fake::start(ACCEPTED);
    let (mut rt, dir) = desktop(Some(SAVED));
    press(&mut rt, HubRemove);
    save_elsewhere(&rt, &newer.address);
    rt.update(|s, tx| {
        s.source_action(HubRemove, false, tx);
    });
    until(&mut rt, |s| feedback(s).is_some());
    assert_eq!(
        feedback(&rt.state),
        Some("Another Hub was saved meanwhile. Nothing was removed.")
    );
    assert!(is_stored(&dir));
    let saved = rt.state.hub.saved().unwrap();
    assert_eq!(saved.address().origin(), newer.address);
}

/// What ended one confirmation is heard later. It must not end the next.
#[test]
fn a_confirmation_armed_after_another_ended_stays_armed() {
    let (mut rt, _dir) = sheet(FormFactor::Desktop, (960., 400.), Some(SAVED));
    press(&mut rt, HubRemove);
    rt.update(|s, tx| {
        s.disarm_confirmation();
        s.source_action(HubRemove, false, tx);
    });
    rt.frame(0.);
    rt.frame(0.);
    assert!(says(&rt, "Press again to remove"));

    let (x, y) = rt.find("sources-viewport").unwrap();
    let scroll = |rt: &mut Runtime<Guide>, dy: f32| {
        let before = rt.scroll_offset_f64("sources-viewport").unwrap().1;
        rt.wheel_event(rune::WheelEvent::new(0., dy).at(x, y));
        rt.frame(0.);
        let now = rt.scroll_offset_f64("sources-viewport").unwrap().1;
        assert!((now - before).abs() > 1., "{before} to {now}");
    };
    scroll(&mut rt, -20.);
    rt.update(|s, tx| {
        s.source_action(HubTest, false, tx);
        s.source_action(HubRemove, false, tx);
    });
    rt.frame(0.);
    rt.frame(0.);
    assert!(says(&rt, "Press again to remove"), "a scroll before it");
    scroll(&mut rt, 20.);
    rt.frame(0.);
    assert!(!says(&rt, "Press again to remove"), "a scroll after it");
}

/// The Hub's messages redraw the sheet when they change it, and nothing else.
#[test]
fn a_hub_message_that_changes_nothing_drawn_redraws_nothing() {
    for saved in [None, Some(SAVED)] {
        let (mut rt, _dir) = desktop(saved);
        for open in [true, false] {
            if !open {
                key(&mut rt, Key::Escape);
                rt.settle_all();
                rt.frame(0.);
            }
            rt.frame(0.);
            let commits = rt.present_view_commits();
            rt.state.sender.send(Message::Hub);
            rt.frame(0.);
            rt.frame(0.);
            assert_eq!(rt.present_view_commits(), commits, "open: {open}");
        }
    }
}

/// Android's Rune view reports its first frame to the host. Rune never takes
/// the callback there, so none may wait.
#[test]
fn on_android_the_host_reports_the_first_frame() {
    for form in [FormFactor::Television, FormFactor::Handheld] {
        let mut guide = Guide::for_host(Arc::new(Catalog::new(None)), None, SIZE, HOST, form);
        let send = guide.attach_host(Default::default(), |_| {});
        let mut rt = guide.app().headless_runtime(SIZE, Env::default());
        rt.frame(0.);
        rt.frame(0.);
        assert_eq!(rt.state.first_frame, FirstFrame::Wanted, "{form:?}");
        send(host::Event::FirstFrame);
        rt.frame(0.);
        assert_eq!(rt.state.first_frame, FirstFrame::Presented, "{form:?}");
    }
}
