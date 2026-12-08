use std::{
    cell::{Cell, RefCell},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use gpui::{
    App, AppContext as _, Bounds, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, Pixels,
    PlatformInput, Point, TestAppContext, VisualTestContext, Window, WindowHandle, px, size,
};
use sparrow_hub_client::{Durability, HubStatus};
use sparrow_installed_catalog::{
    HubSettings, InstalledCatalog, SavedSourceLocations, SourceConfigurationUpdate, StoredHub,
};
use sparrow_tv_guide::{guide_screen::ScreenKey, now_focus::Direction, setup::SetupField};
use tempfile::TempDir;

use super::{HubDraft, HubRemoval};
use crate::{
    Catalog, ClipboardTarget, DraftField, DraftForm, DraftStatus, FieldEdit, FormFactor, GuideHost,
    GuideSurface, HostEvent, SourceEvent, TextEditorHost,
    guide_surface::source_flow::CLEAR_CONFIRM,
    guide_surface::source_flow::FieldRequest,
    guide_view::{self, HubSection, SourceFocus},
};

const TOKEN: &str = "tok-3f9a!~private";
const SAVED: &str = "https://hub.example.invalid";
/// A bound on work that runs on real threads, as a loopback request or a
/// catalog write. It only bounds a hang, so it is long enough that a
/// loaded machine cannot fail the tests that wait a real 5 s with it.
const DEADLINE: Duration = Duration::from_secs(60);

/// What the Guide asked of the host's drafts.
#[derive(Default)]
struct Calls {
    begun: Vec<(u64, DraftForm)>,
    closed: Vec<(u64, DraftForm)>,
    /// Session, editor generation and field.
    edited: Vec<(u64, u64, DraftField)>,
    submitted: Vec<(u64, u64, DraftForm)>,
    finished: Vec<(u64, u64, DraftForm, bool)>,
    /// Editor generations the Guide closed.
    closed_editors: Vec<u64>,
    /// Presses that ended the open editor as a press elsewhere does.
    cancelled: usize,
    /// What Copy diagnostics put on the clipboard.
    copied: Vec<String>,
}

struct HubTestHost {
    form_factor: FormFactor,
    calls: RefCell<Calls>,
    /// Turns away every Hub draft begun while set.
    refuse_hub_drafts: Cell<bool>,
    /// Turns away every Source draft begun while set.
    refuse_source_drafts: Cell<bool>,
}

impl TextEditorHost for HubTestHost {
    fn open_query(&self, _: u64, _: [i32; 4], _: &str) -> bool {
        true
    }
    fn close_editor(&self, generation: u64) {
        self.calls.borrow_mut().closed_editors.push(generation);
    }
    fn begin_draft(&self, session: u64, _: Option<SavedSourceLocations>) -> bool {
        if self.refuse_source_drafts.get() {
            return false;
        }
        self.calls
            .borrow_mut()
            .begun
            .push((session, DraftForm::Sources));
        true
    }
    fn begin_hub_draft(&self, session: u64) -> bool {
        if self.refuse_hub_drafts.get() {
            return false;
        }
        self.calls
            .borrow_mut()
            .begun
            .push((session, DraftForm::Hub));
        true
    }
    fn close_draft(&self, session: u64, form: DraftForm) {
        self.calls.borrow_mut().closed.push((session, form));
    }
    fn edit_field(&self, session: u64, generation: u64, field: DraftField, _: [i32; 4]) -> bool {
        self.calls
            .borrow_mut()
            .edited
            .push((session, generation, field));
        true
    }
    fn clear_field(&self, _: u64, _: u64, _: SetupField) -> bool {
        false
    }
    fn submit_draft(&self, session: u64, attempt: u64, form: DraftForm) -> bool {
        self.calls
            .borrow_mut()
            .submitted
            .push((session, attempt, form));
        true
    }
    fn finish_save(&self, session: u64, attempt: u64, form: DraftForm, saved: bool) {
        self.calls
            .borrow_mut()
            .finished
            .push((session, attempt, form, saved));
    }
    fn cancel_editor(&self) {
        self.calls.borrow_mut().cancelled += 1;
    }
}

impl HubTestHost {
    const ID: u64 = 1;
}

impl GuideHost for HubTestHost {
    fn id(&self) -> u64 {
        Self::ID
    }
    fn form_factor(&self) -> FormFactor {
        self.form_factor
    }
    fn finish(&self, _: &mut Window) {}
    fn copy_diagnostics(&self, _: ClipboardTarget, text: &str, _: &mut App) -> bool {
        self.calls.borrow_mut().copied.push(text.to_owned());
        true
    }
}

/// A Hub on loopback that gives every request the same answer, unless told
/// otherwise, and keeps each request, head and body. Its thread ends when it
/// drops.
struct Fake {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
    answers: Arc<Mutex<Answers>>,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the listener from its accept.
        let _ = TcpStream::connect(self.host());
        if let Some(listener) = self.listener.take() {
            listener.join().unwrap();
        }
    }
}

/// What a [`Fake`] answers: `every` request, or `checks` for a check's GET
/// when set, `reads` for a read of the Hub's Watch History, and `follows`
/// for a read of its Follows.
struct Answers {
    every: String,
    checks: Option<String>,
    reads: String,
    follows: String,
}

/// A page of the Hub's Watch History that holds nothing more to read.
const NOTHING_TO_READ: &str = r#"{"records":[],"cursor":"start","hasMore":false}"#;

fn response(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}

impl Fake {
    fn start(status: &str, headers: &str, body: &str) -> Self {
        let answers = Arc::new(Mutex::new(Answers {
            every: response(status, headers, body),
            checks: None,
            reads: response("200 OK", "", NOTHING_TO_READ),
            follows: response("200 OK", "", r#"{"follows":[]}"#),
        }));
        let answering = Arc::clone(&answers);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let listener = thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let mut request = Vec::new();
                let mut byte = [0; 1];
                while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    request.push(byte[0]);
                }
                let length = String::from_utf8_lossy(&request)
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                let mut body = vec![0; length];
                if stream.read_exact(&mut body).is_ok() {
                    request.extend(body);
                }
                let answer = {
                    let answers = answering.lock().unwrap();
                    match &answers.checks {
                        _ if request.starts_with(b"GET /v1/history") => answers.reads.clone(),
                        _ if request.starts_with(b"GET /v1/follows") => answers.follows.clone(),
                        Some(check) if request.starts_with(b"GET ") => check.clone(),
                        _ => answers.every.clone(),
                    }
                };
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        Self {
            address,
            requests,
            answers,
            stop,
            listener: Some(listener),
        }
    }

    /// Answers every request from now on so.
    fn answer(&self, status: &str, headers: &str, body: &str) {
        self.answers.lock().unwrap().every = response(status, headers, body);
    }

    /// Answers a check's GET from now on so, and other requests as before.
    fn answer_checks(&self, status: &str, headers: &str, body: &str) {
        self.answers.lock().unwrap().checks = Some(response(status, headers, body));
    }

    /// Answers a read of the Hub's Follows from now on so.
    fn answer_follows(&self, status: &str, body: &str) {
        self.answers.lock().unwrap().follows = response(status, "", body);
    }

    /// Answers a read of the Hub's Watch History from now on so.
    fn answer_reads(&self, body: &str) {
        self.answers.lock().unwrap().reads = response("200 OK", "", body);
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// The port, as the status line shows it after the host.
    fn host(&self) -> &str {
        self.address.trim_start_matches("http://")
    }
}

/// Checks that the one request was the Hub check with the token.
fn assert_checked_once(fake: &Fake) {
    let requests = fake.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let head = requests[0].to_ascii_lowercase();
    assert!(head.starts_with("get /v1/events/enrich http/1.1\r\n"));
    assert!(head.contains(&format!(
        "\r\nauthorization: bearer {}\r\n",
        TOKEN.to_ascii_lowercase()
    )));
}

struct World {
    window: WindowHandle<GuideSurface>,
    host: Rc<HubTestHost>,
    data: TempDir,
    catalog: Arc<Catalog>,
}

impl World {
    /// A Sources sheet on a real catalog in a fresh data directory, with a
    /// saved Hub at `saved`, and both of its drafts open.
    fn open(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
        saved: Option<&str>,
    ) -> Self {
        Self::open_with(cx, form_factor, size, |data| {
            if let Some(address) = saved {
                save_hub(data, address);
            }
        })
    }

    /// As [`Self::open`], with the data directory prepared by `prepare`.
    fn open_with(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let data = TempDir::new().unwrap();
        prepare(data.path());
        Self::open_in(cx, form_factor, size, data, false)
    }

    /// As [`Self::open_with`], on a catalog with a generation, whose host is
    /// in the foreground and has drawn its first frame: the history driver
    /// runs, as in the app, and asks for a pass and a read once a check
    /// succeeds, from its first wait after this on.
    fn open_ready(cx: &mut TestAppContext, prepare: impl FnOnce(&Path)) -> Self {
        Self::open_on(cx, &["Coral Sound"], true, prepare)
    }

    /// As [`Self::open_ready`], with these Channels in group `XYZ SE`.
    /// A surface on a catalog of `channels`, with a host window active
    /// and its first frame presented when `ready`.
    fn open_on(
        cx: &mut TestAppContext,
        channels: &[&str],
        ready: bool,
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let channels: Vec<(String, String)> = (channels.iter())
            .map(|name| ("XYZ SE".to_owned(), (*name).to_owned()))
            .collect();
        let (data, installed) = crate::guide_surface::input::tests::fixture_catalog(&channels);
        drop(installed);
        prepare(data.path());
        Self::open_in(cx, FormFactor::Desktop, (1280., 720.), data, ready)
    }

    fn open_in(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        (width, height): (f32, f32),
        data: TempDir,
        ready: bool,
    ) -> Self {
        // The catalog and the Hub run on their own runtimes and wake the
        // Guide's tasks from their threads.
        cx.executor().allow_parking();
        let catalog = Arc::new(Catalog::new(None));
        let mut hub = catalog.hub_state();
        catalog.start(data.path().to_path_buf());
        if ready {
            catalog.set_active(HubTestHost::ID, true);
            catalog.guide_presented();
        }
        // The catalog is open, and its last publication out, once the Hub
        // settings are read.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let read = hub.wait_for(|state| state.status() != HubStatus::Loading);
                tokio::time::timeout(DEADLINE, read).await
            })
            .expect("the Hub settings are read in time")
            .unwrap();
        Self::show(cx, form_factor, (width, height), data, catalog)
    }

    /// A Sources sheet on a catalog that never started, so it has no Hub
    /// client, shown as when the client could not start.
    fn open_without_hub(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let world = Self::show(
            cx,
            FormFactor::Desktop,
            (1280., 720.),
            TempDir::new().unwrap(),
            Arc::new(Catalog::new(None)),
        );
        world
            .window
            .update(cx, |view, _, cx| {
                view.hub_state_changed(sparrow_hub_client::HubState::OFF, cx);
            })
            .unwrap();
        world
    }

    fn show(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        (width, height): (f32, f32),
        data: TempDir,
        catalog: Arc<Catalog>,
    ) -> Self {
        let host = Rc::new(HubTestHost {
            form_factor,
            calls: RefCell::default(),
            refuse_hub_drafts: Cell::new(false),
            refuse_source_drafts: Cell::new(false),
        });
        let guide_host: Rc<dyn GuideHost> = host.clone();
        let surface = Arc::clone(&catalog);
        cx.update(|cx| cx.set_reduce_motion(true));
        let window = cx.add_window(|window, cx| GuideSurface::new(guide_host, surface, window, cx));
        cx.simulate_window_resize(window.into(), size(px(width), px(height)));
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.activation = Some(1);
                view.arrival.presented = true;
                // Home has nothing to show without Sources, and its
                // loading screen would cover the sheet.
                view.show(super::super::Shown::Guide, cx);
                // Without a host, no publication carries an activation, so
                // the Guide would wait for the catalog behind the arrival.
                view.screen.catalog_open_failed();
                view.open_sources(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let world = Self {
            window,
            host,
            data,
            catalog,
        };
        world.open_drafts(cx);
        world
    }

    /// Reports each draft begun so far as open, as the host does.
    fn open_drafts(&self, cx: &mut TestAppContext) {
        let begun = self.host.calls.borrow().begun.clone();
        for (session, _) in begun {
            self.source_event(cx, session, SourceEvent::Draft(DraftStatus::Opened));
        }
    }

    /// Waits for a notification of the surface that finds `done` true, as
    /// [`wait_until`](crate::guide_surface::input::tests::wait_until) does,
    /// naming the line that called it as what it waited for.
    #[track_caller]
    fn wait_until(&self, cx: &mut TestAppContext, done: impl Fn(&GuideSurface) -> bool) {
        let what = format!("the condition at {}", std::panic::Location::caller());
        crate::guide_surface::input::tests::wait_until(cx, self.window, &what, done);
    }

    fn view<T>(&self, cx: &mut TestAppContext, read: impl FnOnce(&GuideSurface) -> T) -> T {
        self.window.update(cx, |view, _, _| read(view)).unwrap()
    }

    fn sources_session(&self, cx: &mut TestAppContext) -> u64 {
        self.view(cx, |view| view.source.as_ref().unwrap().draft.session)
    }

    /// The field an editor is open on, and its generation.
    fn editing(&self, cx: &mut TestAppContext) -> Option<(u64, DraftField)> {
        self.view(cx, |view| match view.source.as_ref()?.request? {
            FieldRequest::Edit(generation, field, _) => Some((generation, field)),
            FieldRequest::Clear(..) => None,
        })
    }

    fn hub_session(&self, cx: &mut TestAppContext) -> u64 {
        self.view(cx, |view| {
            view.source
                .as_ref()
                .and_then(|source| source.hub.get())
                .expect("the sheet has a Hub draft")
                .session
        })
    }

    fn focus(&self, cx: &mut TestAppContext) -> Option<SourceFocus> {
        self.view(cx, GuideSurface::source_focus)
    }

    fn feedback(&self, cx: &mut TestAppContext) -> Option<&'static str> {
        self.view(cx, |view| {
            view.source.as_ref().and_then(|source| source.feedback())
        })
    }

    /// The line under the sheet's title, as drawn: `None` is the privacy
    /// line.
    fn subtitle(&self, cx: &mut TestAppContext) -> Option<&'static str> {
        self.view(cx, |view| {
            view.source.as_ref().and_then(|source| source.subtitle())
        })
    }

    /// Why a Hub Save failed, as the Hub section draws it.
    fn hub_failure(&self, cx: &mut TestAppContext) -> Option<&'static str> {
        self.view(cx, |view| {
            HubDraft::panel(view.source.as_ref().unwrap(), &view.hub).failure
        })
    }

    fn section(&self, cx: &mut TestAppContext) -> HubSection {
        self.view(cx, |view| {
            view.source.as_ref().unwrap().hub_section(&view.hub)
        })
    }

    fn status_line(&self, cx: &mut TestAppContext) -> String {
        self.view(cx, |view| {
            HubDraft::panel(view.source.as_ref().unwrap(), &view.hub).status
        })
    }

    fn remove_armed(&self, cx: &mut TestAppContext) -> bool {
        self.view(cx, |view| {
            view.source
                .as_ref()
                .is_some_and(|source| source.armed(SourceFocus::HubRemove))
        })
    }

    fn settings_file(&self) -> PathBuf {
        self.data.path().join("private-v1").join("hub-v1.json")
    }

    fn source_event(&self, cx: &mut TestAppContext, session: u64, update: SourceEvent) {
        self.window
            .update(cx, |view, window, cx| {
                view.host_event(HostEvent::Source { session, update }, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, key: ScreenKey) {
        self.window
            .update(cx, |view, window, cx| view.press(key, false, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn key(&self, cx: &mut TestAppContext, key: &str) {
        let event = KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        self.window
            .update(cx, |view, window, cx| view.key(&event, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// Moves focus down by remote until it reaches `control`, never onto a
    /// Hub control the section hides.
    fn down_to(&self, cx: &mut TestAppContext, control: SourceFocus) {
        for _ in 0..4 {
            let focus = self.focus(cx).expect("the sheet is open");
            assert!(self.section(cx).shows(focus), "{focus:?} is hidden");
            if focus == control {
                return;
            }
            self.press(cx, ScreenKey::Arrow(Direction::Down));
        }
        assert_eq!(self.focus(cx), Some(control), "Down reaches it");
    }

    /// The centre of where `control` was last painted, in window pixels.
    /// GPUI records it only where its debug assertions are on.
    fn painted(&self, cx: &mut TestAppContext, control: SourceFocus) -> Option<Point<Pixels>> {
        self.window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let bounds = VisualTestContext::from_window(self.window.into(), cx)
            .debug_bounds(guide_view::hub_selector(control));
        assert!(
            bounds.is_some() || !cfg!(debug_assertions),
            "{control:?} is painted"
        );
        bounds.map(|bounds| bounds.center())
    }

    /// Where `control` was last painted, or `None` when it was not.
    fn painted_or_none(
        &self,
        cx: &mut TestAppContext,
        control: SourceFocus,
    ) -> Option<Point<Pixels>> {
        self.window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        VisualTestContext::from_window(self.window.into(), cx)
            .debug_bounds(guide_view::hub_selector(control))
            .map(|bounds| bounds.center())
    }

    /// Asserts that all of `control` was painted inside a window of `size`.
    /// GPUI records where only with its debug assertions.
    fn assert_painted_in_window(
        &self,
        cx: &mut TestAppContext,
        control: SourceFocus,
        (width, height): (f32, f32),
    ) {
        self.painted(cx, control);
        let Some(bounds) = VisualTestContext::from_window(self.window.into(), cx)
            .debug_bounds(guide_view::hub_selector(control))
        else {
            return;
        };
        let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
        let (left, right) = (f32::from(bounds.left()), f32::from(bounds.right()));
        assert!(
            top >= 0. && left >= 0. && bottom <= height && right <= width,
            "{control:?} at {bounds:?}"
        );
    }

    /// Where the text of why a Hub Save failed was last painted, in window
    /// pixels. GPUI records it only where its debug assertions are on.
    fn painted_failure(&self, cx: &mut TestAppContext) -> Option<Bounds<Pixels>> {
        self.window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let bounds = VisualTestContext::from_window(self.window.into(), cx)
            .debug_bounds(guide_view::HUB_FAILURE_SELECTOR);
        assert!(
            bounds.is_some() || !cfg!(debug_assertions),
            "the failure is painted"
        );
        bounds
    }

    /// Where `control` was last painted, once [`Self::painted`] painted it.
    fn bounds(&self, cx: &mut TestAppContext, control: SourceFocus) -> Option<Bounds<Pixels>> {
        VisualTestContext::from_window(self.window.into(), cx)
            .debug_bounds(guide_view::hub_selector(control))
    }

    /// The sheet control a press at a window point lands on.
    fn target(&self, cx: &mut TestAppContext, at: Point<Pixels>) -> Option<SourceFocus> {
        self.window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let sheet = layout.region(layout.m.sheet);
                view.source_sheet_target(
                    sheet,
                    [
                        f32::from(at.x) / layout.unit - sheet.origin[0],
                        f32::from(at.y) / layout.unit - sheet.origin[1],
                    ],
                )
            })
            .unwrap()
    }

    /// Asserts that a press where `control` was painted lands on it.
    fn assert_hit_where_painted(&self, cx: &mut TestAppContext, control: SourceFocus) {
        if let Some(at) = self.painted(cx, control) {
            assert_eq!(self.target(cx, at), Some(control), "{at:?}");
        }
    }

    /// Presses `control` where it was painted. Television has no pointer, so
    /// there the remote focuses it and presses OK, as it does where GPUI
    /// records no bounds.
    fn press_on(&self, cx: &mut TestAppContext, control: SourceFocus) {
        let at = match self.host.form_factor {
            FormFactor::Television => None,
            _ => self.painted(cx, control),
        };
        let Some(at) = at else {
            self.activate(cx, control);
            return;
        };
        cx.update_window(self.window.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
    }

    /// Focuses `control` by remote and presses OK.
    fn activate(&self, cx: &mut TestAppContext, control: SourceFocus) {
        self.window
            .update(cx, |view, _, _| view.focus_source(control))
            .unwrap();
        self.press(cx, ScreenKey::Activate);
    }

    /// Opens the editor on a field by remote, and returns its draft's
    /// session and the editor's generation.
    fn open_editor(&self, cx: &mut TestAppContext, field: DraftField) -> (u64, u64) {
        let control = match field {
            DraftField::M3u => SourceFocus::M3u,
            DraftField::Epg => SourceFocus::Epg,
            DraftField::HubAddress => SourceFocus::HubAddress,
            DraftField::HubToken => SourceFocus::HubToken,
        };
        self.activate(cx, control);
        let session = match field.form() {
            DraftForm::Sources => self.sources_session(cx),
            DraftForm::Hub => self.hub_session(cx),
        };
        let (edited, generation, edited_field) = *self
            .host
            .calls
            .borrow()
            .edited
            .last()
            .expect("the editor opened");
        assert_eq!((edited, edited_field), (session, field));
        assert_eq!(self.editing(cx), Some((generation, field)));
        (session, generation)
    }

    /// Types into a field as the host's editor reports it: opens the editor
    /// by remote, then commits text.
    fn type_into(&self, cx: &mut TestAppContext, field: DraftField) {
        let (session, generation) = self.open_editor(cx, field);
        self.source_event(
            cx,
            session,
            SourceEvent::Field {
                generation,
                field,
                edit: FieldEdit::Committed,
                has_text: true,
            },
        );
    }
}

/// Saves Sources whose playlist is at `m3u`.
fn save_sources(root: &Path, m3u: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let catalog = InstalledCatalog::prepare(root)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        let update = SourceConfigurationUpdate::parse(m3u.to_owned(), None).unwrap();
        catalog.replace_configuration(update).await.unwrap();
    });
}

/// Follows `team` in the data directory at `root`, as an earlier run did.
fn save_follows(root: &Path, team: &str) {
    use sparrow_core::{FollowState, FollowTarget, FollowText};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let catalog = InstalledCatalog::prepare(root)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        catalog.load_follows().await.unwrap();
        let team = FollowTarget::Team(FollowText::stored(team).unwrap());
        let written = catalog.set_follow(team, FollowState::Active, chrono::Utc::now());
        assert_eq!(written.await, Ok(Durability::Durable));
    });
}

fn save_hub(root: &Path, address: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let catalog = InstalledCatalog::prepare(root)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        let settings = HubSettings::from_draft(None, address, TOKEN).unwrap();
        #[expect(
            clippy::disallowed_methods,
            reason = "a saved Hub is seeded before the app starts"
        )]
        let _ = catalog
            .save_hub_settings(StoredHub::new(settings))
            .await
            .unwrap();
    });
}

/// A phone too narrow for Test connection and Remove Hub side by side.
const NARROW_PHONE: (f32, f32) = (320., 640.);

const PROFILES: [(FormFactor, (f32, f32)); 4] = [
    (FormFactor::Television, (1920., 1080.)),
    (FormFactor::Desktop, (1280., 720.)),
    // Pocket portrait.
    (FormFactor::Handheld, (412., 915.)),
    (FormFactor::Handheld, NARROW_PHONE),
];

#[gpui::test]
fn a_first_hub_is_set_up_by_remote_and_by_presses_where_painted(cx: &mut TestAppContext) {
    for (form_factor, size) in PROFILES {
        let world = World::open(cx, form_factor, size, None);
        assert_eq!(world.section(cx), HubSection::Offer);
        assert_eq!(
            world.status_line(cx),
            "Not set up. Sparrow works fully without a Hub."
        );
        world
            .window
            .update(cx, |view, _, _| view.focus_source(SourceFocus::Ambient))
            .unwrap();
        world.down_to(cx, SourceFocus::HubSetUp);
        world.assert_hit_where_painted(cx, SourceFocus::HubSetUp);

        // A press on the button reveals the form and moves into it.
        world.press_on(cx, SourceFocus::HubSetUp);
        assert_eq!(world.section(cx), HubSection::Form);
        assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
        for control in [
            SourceFocus::HubAddress,
            SourceFocus::HubToken,
            SourceFocus::HubSave,
        ] {
            world.down_to(cx, control);
            world.assert_hit_where_painted(cx, control);
        }
        world.press(cx, ScreenKey::Arrow(Direction::Up));
        assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));

        // A press on a field opens the Hub draft's editor on it.
        world.press_on(cx, SourceFocus::HubAddress);
        let session = world.hub_session(cx);
        let edited = world.host.calls.borrow().edited.last().copied();
        assert!(
            matches!(edited, Some((s, _, DraftField::HubAddress)) if s == session),
            "{form_factor:?}"
        );
    }
}

#[gpui::test]
fn a_saved_hubs_controls_take_remote_focus_and_presses_where_painted(cx: &mut TestAppContext) {
    for (form_factor, size) in PROFILES {
        let world = World::open(cx, form_factor, size, Some(SAVED));
        assert_eq!(world.section(cx), HubSection::Saved);
        assert_eq!(
            world.status_line(cx),
            "Set up for hub.example.invalid. Not checked yet."
        );
        world
            .window
            .update(cx, |view, _, _| view.focus_source(SourceFocus::Ambient))
            .unwrap();
        world.down_to(cx, SourceFocus::HubTest);
        world.assert_hit_where_painted(cx, SourceFocus::HubTest);
        let paired = size != NARROW_PHONE;
        if let (Some(test), Some(remove)) = (
            world.painted(cx, SourceFocus::HubTest),
            world.painted(cx, SourceFocus::HubRemove),
        ) {
            assert_eq!(test.y == remove.y, paired, "{form_factor:?} {size:?}");
            assert!(remove.x > test.x || remove.y > test.y);
        }
        // Side by side, Right reaches Remove and Down passes it.
        if paired {
            world.press(cx, ScreenKey::Arrow(Direction::Right));
            assert_eq!(world.focus(cx), Some(SourceFocus::HubRemove));
            world.press(cx, ScreenKey::Arrow(Direction::Left));
            assert_eq!(world.focus(cx), Some(SourceFocus::HubTest));
            world.press(cx, ScreenKey::Arrow(Direction::Down));
            assert_eq!(world.focus(cx), Some(SourceFocus::HubShare));
            world.press(cx, ScreenKey::Arrow(Direction::Up));
            world.press(cx, ScreenKey::Arrow(Direction::Right));
        } else {
            world.press(cx, ScreenKey::Arrow(Direction::Down));
        }
        assert_eq!(world.focus(cx), Some(SourceFocus::HubRemove));
        world.assert_hit_where_painted(cx, SourceFocus::HubRemove);
        for control in [
            SourceFocus::HubShare,
            SourceFocus::HubAddress,
            SourceFocus::HubToken,
            SourceFocus::HubSave,
        ] {
            world.down_to(cx, control);
            world.assert_hit_where_painted(cx, control);
        }
        world.press(cx, ScreenKey::Arrow(Direction::Down));
        assert_ne!(
            world.focus(cx),
            Some(SourceFocus::HubSave),
            "Down leaves the section"
        );
        world.press(cx, ScreenKey::Arrow(Direction::Up));
        assert_eq!(world.focus(cx), Some(SourceFocus::HubSave));
    }
}

#[gpui::test]
fn a_save_the_hub_refuses_stores_nothing_and_says_so(cx: &mut TestAppContext) {
    let fake = Fake::start(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"no"}}"#,
    );
    // Short enough that the field and its failure need scrolling to.
    const WINDOW: (f32, f32) = (1280., 400.);
    let world = World::open(cx, FormFactor::Desktop, WINDOW, None);
    let session = world.hub_session(cx);
    world
        .window
        .update(cx, |view, _, _| view.focus_source(SourceFocus::HubSetUp))
        .unwrap();
    world.press(cx, ScreenKey::Activate);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);

    world.down_to(cx, SourceFocus::HubSave);
    world.press(cx, ScreenKey::Activate);
    assert_eq!(
        world.host.calls.borrow().submitted,
        [(session, 1, DraftForm::Hub)]
    );
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt: 1,
            address: fake.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });

    assert_eq!(world.feedback(cx), Some("The Hub refused this token."));
    assert_checked_once(&fake);
    assert_eq!(
        world.host.calls.borrow().finished,
        [(session, 1, DraftForm::Hub, false)],
        "the draft stays open to correct"
    );
    assert!(!world.settings_file().exists(), "nothing was saved");
    assert_eq!(world.view(cx, |view| view.hub.status()), HubStatus::Off);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));

    // The failure is the Hub form's, drawn as one in its section between
    // the token it points at and Save and test, and in view with that
    // field. The title keeps its privacy line, and the Hub's own status
    // line stays.
    assert_eq!(world.subtitle(cx), None);
    assert_eq!(world.hub_failure(cx), Some("The Hub refused this token."));
    assert_eq!(
        world.status_line(cx),
        "Not set up. Sparrow works fully without a Hub."
    );
    world.assert_painted_in_window(cx, SourceFocus::HubToken, WINDOW);
    if let Some(failure) = world.painted_failure(cx) {
        let token = world.bounds(cx, SourceFocus::HubToken).unwrap();
        world.painted(cx, SourceFocus::HubSave);
        let save = world.bounds(cx, SourceFocus::HubSave).unwrap();
        assert!(
            token.bottom() <= failure.top() && failure.bottom() <= save.top(),
            "{token:?}, {failure:?}, {save:?}"
        );
        // Under the token with the gap between the two fields.
        let address = world.bounds(cx, SourceFocus::HubAddress).unwrap();
        let fields_gap = token.top() - address.bottom();
        let gap = failure.top() - token.bottom();
        assert!(
            (gap - fields_gap).abs() < px(1.),
            "{gap:?} under the token, {fields_gap:?} between the fields"
        );
        assert!(
            failure.top() >= px(0.) && failure.bottom() <= px(WINDOW.1),
            "{failure:?} is in view"
        );
    }
}

/// A refused Save points at the token field, but a reply that lands while
/// the list of Follows is over the sheet leaves the list where it is, and
/// closing the list comes back on See Follows, not on the field.
#[gpui::test]
fn a_save_refused_under_the_list_of_follows_returns_to_see_follows(cx: &mut TestAppContext) {
    let fake = Fake::start(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"no"}}"#,
    );
    let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
        save_follows(data, "Alpha FC");
    });
    world.wait_until(cx, |view| {
        guide_view::FollowsSection::of(&view.follows, &view.hub).opens()
    });
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    world.activate(cx, SourceFocus::SeeFollows);
    let open = |world: &World, cx: &mut TestAppContext| {
        world.view(cx, |view| view.follows_list().is_some())
    };
    assert!(open(&world, cx), "the list opened while the Save waits");
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt: 1,
            address: fake.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });
    assert_eq!(world.feedback(cx), Some("The Hub refused this token."));
    assert!(open(&world, cx), "the reply left the list open");
    world.key(cx, "escape");
    assert!(!open(&world, cx));
    assert_eq!(world.focus(cx), Some(SourceFocus::SeeFollows));
}

#[gpui::test]
fn test_connection_checks_the_saved_hub_and_remove_needs_a_second_press(cx: &mut TestAppContext) {
    const ALLOWED: &str = r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#;
    let fake = Fake::start("405 Method Not Allowed", "Allow: POST\r\n", ALLOWED);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
    assert!(
        fake.requests().is_empty(),
        "opening the sheet checks nothing"
    );

    world
        .window
        .update(cx, |view, _, _| view.focus_source(SourceFocus::HubTest))
        .unwrap();
    world.press(cx, ScreenKey::Activate);
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Connected);
    assert_checked_once(&fake);
    assert_eq!(
        world.status_line(cx),
        format!("Connected to {}.", fake.host())
    );
    // A blank address keeps the saved one, which the field shows with its
    // scheme, so http and https on this device read apart.
    assert_eq!(
        world.view(cx, |view| {
            HubDraft::panel(view.source.as_ref().unwrap(), &view.hub).saved_origin
        }),
        Some(fake.address.clone())
    );

    // Remove arms on the first press, as Clear watch history does, and any
    // other input disarms it.
    let arm = |cx: &mut TestAppContext| {
        world.press(cx, ScreenKey::Activate);
        assert!(world.remove_armed(cx));
    };
    world
        .window
        .update(cx, |view, _, _| view.focus_source(SourceFocus::HubRemove))
        .unwrap();
    arm(cx);
    world.key(cx, "tab");
    assert!(!world.remove_armed(cx), "Tab");
    arm(cx);
    cx.executor().advance_clock(CLEAR_CONFIRM);
    assert!(!world.remove_armed(cx), "four seconds");
    arm(cx);
    world.key(cx, "ctrl-enter");
    assert!(!world.remove_armed(cx), "a modified Enter");
    assert!(world.settings_file().exists(), "nothing was removed");
    assert_eq!(
        world.view(cx, |view| view.hub.status()),
        HubStatus::Connected
    );

    let removed_draft = world.hub_session(cx);
    arm(cx);
    world.press(cx, ScreenKey::Activate);
    world.wait_until(cx, |view| {
        view.hub.status() == HubStatus::Off
            && view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub removed.")
    });
    assert!(!world.settings_file().exists());
    assert_eq!(world.section(cx), HubSection::Offer);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp));
    let calls = world.host.calls.borrow();
    assert!(calls.closed.contains(&(removed_draft, DraftForm::Hub)));
    assert_eq!(
        calls.begun.last().map(|&(_, form)| form),
        Some(DraftForm::Hub),
        "a fresh Hub draft"
    );
    assert_eq!(fake.requests().len(), 1, "a removal makes no request");
}

#[gpui::test]
fn diagnostics_name_the_hubs_state_and_never_its_address_or_token(cx: &mut TestAppContext) {
    const ALLOWED: &str = r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#;
    let fake = Fake::start("405 Method Not Allowed", "Allow: POST\r\n", ALLOWED);
    // One Event on a followed side, so the Follows' counts are not zero.
    let alpha = crate::guide_surface::home_ui::tests::event("Alpha FC", "Beta FC", 5);
    let world = World::open_on(cx, &[alpha.as_str()], false, |data| {
        save_hub(data, &fake.address);
        save_follows(data, "Alpha FC");
    });
    // Home builds once a host activates the catalog.
    world.catalog.set_active(HubTestHost::ID, true);
    world.wait_until(cx, |view| view.home.diagnostics().followed > 0);
    // What Copy diagnostics put on the clipboard, the Activity dump's Hub
    // fields and the Hub diagnostics themselves, as text.
    let report = |cx: &mut TestAppContext| {
        world.activate(cx, SourceFocus::Diagnostics);
        let shown = world
            .view(cx, |view| view.source.as_ref()?.diagnostics.clone())
            .expect("Diagnostics opened");
        world.activate(cx, SourceFocus::CopyDiagnostics);
        let copied = world.host.calls.borrow().copied.last().cloned();
        assert_eq!(copied.as_ref(), Some(&shown), "Copy copies what is shown");
        world.activate(cx, SourceFocus::Diagnostics);
        let sports = world.view(cx, |view| view.home.diagnostics().sports);
        let hub = world.catalog.hub_diagnostics(sports);
        let text = format!("{shown}\n{}\n{hub:?}", hub.hub_fields());
        for private in [fake.host(), "127.0.0.1", TOKEN, "Alpha", "Beta"] {
            assert!(!text.contains(private), "{text}");
        }
        // The followed Event is in For you as well as Next up.
        let followed = world.view(cx, |view| view.home.diagnostics().followed);
        assert_eq!(followed, 2);
        let follows: Vec<_> = (shown.lines())
            .filter(|line| line.starts_with("home.") || line.starts_with("follows."))
            .collect();
        assert_eq!(
            follows,
            [
                "home.followed=2",
                "follows.state=ready",
                "follows.teams=1",
                "follows.phrases=0",
                "follows.records=1",
                "follows.waiting=1",
            ]
        );
        (shown, hub.hub_fields())
    };
    // Follows wait to sync: no round runs before the host is ready.
    const FOLLOWS_LINES: [&str; 8] = [
        "hub.follows=waiting",
        "hub.follows-age-seconds=none",
        "hub.follows-over=0",
        "hub.follows-other=0",
        "hub.follows-unresolved=0",
        "hub.follows-unkept=0",
        "hub.follows-unreadable=0",
        "hub.follows-unrepresentable=0",
    ];
    const FOLLOWS_FIELDS: &str = " hub_follows=waiting hub_follows_age=none hub_follows_over=0 \
         hub_follows_other=0 hub_follows_unresolved=0 hub_follows_unkept=0 \
         hub_follows_unreadable=0 hub_follows_unrepresentable=0";

    let (copied, dump) = report(cx);
    let lines: Vec<_> = copied.lines().collect();
    assert_eq!(
        lines[lines.len() - 14..],
        [
            &[
                "hub.state=unchecked",
                "hub.contact-age-seconds=none",
                "hub.sports=0",
                "hub.sharing=off",
                "hub.sent-age-seconds=none",
                "hub.read-age-seconds=none",
            ][..],
            &FOLLOWS_LINES[..],
        ]
        .concat()
    );
    assert_eq!(
        dump,
        format!(
            "hub=unchecked hub_age=none hub_sports=0 hub_sharing=off hub_sent_age=none \
             hub_read_age=none{FOLLOWS_FIELDS}"
        )
    );

    world
        .window
        .update(cx, |view, _, _| view.focus_source(SourceFocus::HubTest))
        .unwrap();
    world.press(cx, ScreenKey::Activate);
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Connected);
    let (copied, dump) = report(cx);
    let lines: Vec<_> = copied.lines().collect();
    assert_eq!(lines[lines.len() - 8..], FOLLOWS_LINES);
    let lines = &lines[..lines.len() - 8];
    assert_eq!(lines[lines.len() - 6], "hub.state=ok");
    // The age is the real time since the check, so only its form is fixed.
    let age = |text: &str, prefix: &str| {
        text.strip_prefix(prefix)
            .and_then(|age| age.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("{text}"))
    };
    assert!(age(lines[lines.len() - 5], "hub.contact-age-seconds=") < 60);
    let dump = dump
        .strip_suffix(&format!(
            " hub_sports=0 hub_sharing=off hub_sent_age=none hub_read_age=none{FOLLOWS_FIELDS}"
        ))
        .unwrap();
    assert!(age(dump, "hub=ok hub_age=") < 60);
}

/// The Hub's answer to a check it accepts.
const ACCEPTED: (&str, &str, &str) = (
    "405 Method Not Allowed",
    "Allow: POST\r\n",
    r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#,
);

/// Hands the host's copy of the Hub draft to the Guide, as the Activity does
/// after a Save press.
fn submit_hub(world: &World, cx: &mut TestAppContext, address: &str, token: &str) -> u64 {
    submit_hub_after(world, cx, address, token, |_| {})
}

/// As [`submit_hub`], with `meanwhile` done between the press and the hand-over.
fn submit_hub_after(
    world: &World,
    cx: &mut TestAppContext,
    address: &str,
    token: &str,
    meanwhile: impl FnOnce(&mut GuideSurface),
) -> u64 {
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    world
        .window
        .update(cx, |view, _, _| meanwhile(view))
        .unwrap();
    let (submitted, attempt, form) = *world.host.calls.borrow().submitted.last().unwrap();
    assert_eq!((submitted, form), (session, DraftForm::Hub));
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt,
            address: address.to_owned(),
            token: token.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });
    session
}

#[gpui::test]
fn a_save_the_hub_accepts_stores_it_and_opens_a_fresh_draft(cx: &mut TestAppContext) {
    let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let session = submit_hub(&world, cx, &fake.address, TOKEN);

    assert_eq!(world.feedback(cx), Some("Hub saved."));
    assert_checked_once(&fake);
    assert!(world.settings_file().exists());
    assert_eq!(
        world.view(cx, |view| view.hub.status()),
        HubStatus::Connected
    );
    assert_eq!(world.section(cx), HubSection::Saved);
    let calls = world.host.calls.borrow();
    assert_eq!(calls.finished, [(session, 1, DraftForm::Hub, true)]);
    assert!(
        !calls.closed.contains(&(session, DraftForm::Hub)),
        "the host closes a saved draft itself"
    );
    drop(calls);
    let renewed = world.hub_session(cx);
    assert_ne!(renewed, session, "nothing typed is kept");
    assert!(
        world
            .host
            .calls
            .borrow()
            .begun
            .contains(&(renewed, DraftForm::Hub))
    );
}

#[gpui::test]
fn a_new_address_without_a_token_is_refused_before_any_request(cx: &mut TestAppContext) {
    let saved = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let other = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&saved.address));
    world.type_into(cx, DraftField::HubAddress);
    // The wheel scrolled the sheet to its end meanwhile.
    let session = submit_hub_after(&world, cx, &other.address, "", |view| {
        view.source.as_mut().unwrap().scroll = Some(1.0e6);
    });
    world.assert_painted_in_window(cx, SourceFocus::HubToken, (1280., 720.));

    assert_eq!(
        world.feedback(cx),
        Some("Enter the device token again for the new address.")
    );
    assert!(other.requests().is_empty(), "the saved token stays home");
    assert!(saved.requests().is_empty());
    assert_eq!(
        world.host.calls.borrow().finished,
        [(session, 1, DraftForm::Hub, false)]
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    assert_eq!(world.hub_session(cx), session, "the draft stays to correct");
}

/// A Save of one form renews only that form's draft: an editor open on the
/// other form's field keeps its text, generation and focus, also when the
/// Save fails.
#[gpui::test]
fn a_save_of_one_form_leaves_an_edit_in_the_other_alone(cx: &mut TestAppContext) {
    // Sources saved while a Hub field is edited.
    let channels = Fake::start(
        "200 OK",
        "",
        "#EXTM3U\n#EXTINF:-1 group-title=\"Coast\",Coral Sound\nhttp://127.0.0.1:9/a.ts\n",
    );
    let playlist = format!("{}/list.m3u", channels.address);
    // Saved Sources, so an active catalog shows the sheet and not Setup.
    let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
        save_sources(data, &playlist);
    });
    // The save publishes a status, which must carry this activation.
    world.catalog.set_active(1, true);
    world.wait_until(cx, |view| view.activation.is_some());
    world.open_drafts(cx);
    world.type_into(cx, DraftField::M3u);
    let sources = world.sources_session(cx);
    world.activate(cx, SourceFocus::Save);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.activate(cx, SourceFocus::HubSetUp);
    let (hub, generation) = world.open_editor(cx, DraftField::HubAddress);
    world.source_event(
        cx,
        sources,
        SourceEvent::Submit {
            attempt,
            m3u: playlist.clone(),
            epg: None,
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });
    assert_eq!(world.feedback(cx), Some("Sources saved."));
    assert_ne!(world.sources_session(cx), sources, "a fresh Sources draft");
    assert_eq!(world.hub_session(cx), hub);
    assert_eq!(
        world.editing(cx),
        Some((generation, DraftField::HubAddress))
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
    let calls = world.host.calls.borrow();
    assert!(!calls.closed_editors.contains(&generation));
    assert!(!calls.closed.contains(&(hub, DraftForm::Hub)));
    drop(calls);
    drop(world);

    // A Hub saved while a Source field is edited.
    let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let hub = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    world.source_event(
        cx,
        hub,
        SourceEvent::HubSubmit {
            attempt,
            address: fake.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub saved.")
    });
    assert_ne!(world.hub_session(cx), hub, "a fresh Hub draft");
    assert_eq!(world.sources_session(cx), sources);
    assert_eq!(world.editing(cx), Some((generation, DraftField::M3u)));
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
    let calls = world.host.calls.borrow();
    assert!(!calls.closed_editors.contains(&generation));
    assert!(!calls.closed.contains(&(sources, DraftForm::Sources)));
    drop(calls);
    drop(world);

    // A Hub Save refused while a Source field is edited: the field it points
    // at is focused once that edit ends, so Enter still commits the edit.
    let refusing = Fake::start(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"no"}}"#,
    );
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let hub = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    world.source_event(
        cx,
        hub,
        SourceEvent::HubSubmit {
            attempt,
            address: refusing.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("The Hub refused this token.")
    });
    assert_eq!(world.editing(cx), Some((generation, DraftField::M3u)));
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    assert_eq!(
        world.feedback(cx),
        Some("The Hub refused this token."),
        "an edit of Sources leaves the Hub's failure shown"
    );
    drop(world);

    // Sources refused while a Hub field is edited.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.type_into(cx, DraftField::M3u);
    let sources = world.sources_session(cx);
    world.activate(cx, SourceFocus::Save);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.activate(cx, SourceFocus::HubSetUp);
    let (hub, generation) = world.open_editor(cx, DraftField::HubAddress);
    world.source_event(
        cx,
        sources,
        SourceEvent::Submit {
            attempt,
            m3u: "not an address".to_owned(),
            epg: None,
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("Enter a valid channel source URL.")
    });
    assert_eq!(
        world.editing(cx),
        Some((generation, DraftField::HubAddress))
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
    world.source_event(
        cx,
        hub,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
    assert_eq!(
        world.feedback(cx),
        Some("Enter a valid channel source URL."),
        "an edit of the Hub leaves the Sources failure shown"
    );
}

/// A press on another field while one is edited ends that edit, as a press
/// elsewhere does, and focuses the field pressed. A press on the field being
/// edited does nothing.
#[gpui::test]
fn a_press_on_another_field_ends_the_edit_and_focuses_it(cx: &mut TestAppContext) {
    // A pointer press needs where a field was painted, which GPUI records
    // only with its debug assertions.
    if !cfg!(debug_assertions) {
        return;
    }
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.press_on(cx, SourceFocus::HubSetUp);
    world.press_on(cx, SourceFocus::HubAddress);
    let session = world.hub_session(cx);
    let (first, field) = world.editing(cx).expect("an editor opened");
    assert_eq!(field, DraftField::HubAddress);

    world.press_on(cx, SourceFocus::HubAddress);
    assert_eq!(world.editing(cx), Some((first, field)), "the same field");
    assert_eq!(world.host.calls.borrow().cancelled, 0);

    world.press_on(cx, SourceFocus::HubToken);
    assert_eq!(world.host.calls.borrow().cancelled, 1, "the edit ends");
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));

    // Once the host reports the edit ended, a press opens the field.
    world.source_event(
        cx,
        session,
        SourceEvent::Field {
            generation: first,
            field,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.editing(cx), None);
    world.press_on(cx, SourceFocus::HubToken);
    let (second, field) = world.editing(cx).expect("an editor opened");
    assert_eq!(field, DraftField::HubToken);
    assert!(second > first);
}

/// Without a Hub client nothing could be saved, so Save asks the host for
/// no token.
#[gpui::test]
fn a_save_without_a_hub_asks_for_no_token(cx: &mut TestAppContext) {
    let world = World::open_without_hub(cx);
    assert!(world.view(cx, |view| view.catalog.hub().is_none()));
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    world.activate(cx, SourceFocus::HubSave);
    assert!(world.host.calls.borrow().submitted.is_empty());
    assert_eq!(world.feedback(cx), Some("Couldn’t save the Hub settings."));
}

/// A press elsewhere while a failed Save waits for an editor to close wins:
/// the viewer chose where focus goes.
#[gpui::test]
fn a_press_while_a_failed_save_waits_keeps_the_viewers_choice(cx: &mut TestAppContext) {
    let refusing = Fake::start(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"no"}}"#,
    );
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let hub = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    world.source_event(
        cx,
        hub,
        SourceEvent::HubSubmit {
            attempt,
            address: refusing.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("The Hub refused this token.")
    });
    // The refusal points at the token; the viewer presses the address, in
    // the pointer handler's order: the edit ends, then the control is
    // pressed.
    world
        .window
        .update(cx, |view, window, cx| {
            view.host.cancel_editor();
            view.press_source(SourceFocus::HubAddress, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(world.host.calls.borrow().cancelled, 1, "the edit ends");
    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
}

/// A removal reports to the sheet that asked for it, and not to one opened
/// while it ran.
#[gpui::test]
fn a_removal_speaks_only_to_the_sheet_that_asked(cx: &mut TestAppContext) {
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    let asked = world.view(cx, |view| view.source.as_ref().unwrap().sheet);
    world.activate(cx, SourceFocus::HubRemove);
    assert!(world.remove_armed(cx));
    world
        .window
        .update(cx, |view, window, cx| {
            view.press(ScreenKey::Activate, false, window, cx);
            view.close_sources(cx);
            view.open_sources(cx);
        })
        .unwrap();
    world.open_drafts(cx);
    world.type_into(cx, DraftField::HubToken);
    let hub = world.hub_session(cx);
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    assert!(!world.settings_file().exists());

    // The first sheet's removal reports, whenever it does.
    world
        .window
        .update(cx, |view, _, cx| {
            view.hub_removed(
                HubRemoval {
                    sheet: asked,
                    press: 1,
                },
                Some(Durability::Durable),
                cx,
            );
        })
        .unwrap();
    assert_eq!(world.feedback(cx), None, "the new sheet did not ask");
    assert_eq!(world.hub_session(cx), hub, "its draft stays");
    assert!(world.view(cx, |view| {
        view.source
            .as_ref()
            .and_then(|source| source.hub.get())
            .is_some_and(|hub| hub.has_token)
    }));
}

/// A Save or a Remove that finishes while the surface is hidden resets the
/// Hub draft, and its message waits for the viewer.
#[gpui::test]
fn a_hidden_surface_resets_its_hub_draft_and_keeps_the_message(cx: &mut TestAppContext) {
    let hub_draft = |world: &World, cx: &mut TestAppContext| {
        world.view(cx, |view| {
            view.source
                .as_ref()
                .and_then(|source| source.hub.get())
                .map(|hub| (hub.session, hub.has_address, hub.has_token))
        })
    };
    // Hidden as the host hides it: the activation ends.
    let hide = |view: &mut GuideSurface, cx: &mut gpui::Context<GuideSurface>| {
        view.activation = None;
        view.source_visibility_changed(cx);
    };

    let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    let begun = world.host.calls.borrow().begun.len();
    world
        .window
        .update(cx, |view, _, cx| hide(view, cx))
        .unwrap();
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt,
            address: fake.address.clone(),
            token: TOKEN.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub saved.")
    });
    assert_eq!(hub_draft(&world, cx), None, "nothing typed is kept");
    assert_eq!(
        world.host.calls.borrow().begun.len(),
        begun,
        "a hidden surface asks for no draft"
    );
    drop(world);

    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    world.type_into(cx, DraftField::HubToken);
    assert!(hub_draft(&world, cx).is_some_and(|(_, _, token)| token));
    world.activate(cx, SourceFocus::HubRemove);
    world
        .window
        .update(cx, |view, window, cx| {
            view.press(ScreenKey::Activate, false, window, cx);
            hide(view, cx);
        })
        .unwrap();
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub removed.")
    });
    assert_eq!(hub_draft(&world, cx), None, "nothing typed is kept");
}

/// Runs one of the Hub's futures to its end, as another part of the app
/// would.
fn finish<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

const REFUSED: (&str, &str, &str) = (
    "401 Unauthorized",
    "",
    r#"{"error":{"code":"unauthorized","message":"no"}}"#,
);

/// A token typed for one Hub, as no other Hub's token.
const TYPED: &str = "tok-typed-for-the-shown-hub";

/// Whether any request `fake` received carried the token typed for another
/// Hub.
fn heard_typed(fake: &Fake) -> bool {
    fake.requests()
        .iter()
        .any(|head| head.to_ascii_lowercase().contains(TYPED))
}

/// Paints the surface now, as the next frame would.
fn redraw(world: &World, cx: &mut TestAppContext) {
    world
        .window
        .update(cx, |_, window, _| window.refresh())
        .unwrap();
    cx.run_until_parked();
}

/// A Save is pressed on the Hub the sheet painted. A newer Hub whose state
/// reached the surface but not the screen does not take the blank address,
/// so the token typed for the Hub shown never goes to it: not on this
/// Save, and not on a second one once the newer Hub is painted.
#[gpui::test]
fn a_save_is_pressed_on_the_hub_the_sheet_painted(cx: &mut TestAppContext) {
    let shown = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let newer = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&shown.address));
    world.type_into(cx, DraftField::HubToken);
    let painted = world.view(cx, |view| view.hub.revision());
    assert_eq!(
        world.view(cx, |view| view.source.as_ref().unwrap().hub_painted.get()),
        painted
    );

    // Another Hub is saved, and its state reaches the surface before a frame.
    let hub = world.catalog.hub().unwrap();
    let press = hub.begin_save(painted).unwrap();
    let saved = finish(hub.save(press, newer.address.clone(), TOKEN.to_owned()));
    assert!(matches!(saved, Some(Ok(_))));
    let checked = newer.requests().len();
    let state = world.catalog.hub_state().borrow().clone();
    let newer_revision = state.revision();
    assert_ne!(newer_revision, painted);
    let session = world.hub_session(cx);
    world
        .window
        .update(cx, |view, window, cx| {
            view.hub_state_changed(state, cx);
            view.focus_source(SourceFocus::HubSave);
            view.press(ScreenKey::Activate, false, window, cx);
        })
        .unwrap();
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt,
            address: String::new(),
            token: TYPED.to_owned(),
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });

    assert_eq!(
        world.feedback(cx),
        Some("The saved Hub changed. Enter its address and token.")
    );
    assert_eq!(
        newer.requests().len(),
        checked,
        "the newer Hub hears nothing"
    );
    assert!(shown.requests().is_empty());
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));

    // What was typed is gone, on the host too. The sheet paints the newer
    // Hub, and a second Save with nothing entered again sends what the
    // host now holds: nothing.
    assert!(
        world
            .host
            .calls
            .borrow()
            .closed
            .contains(&(session, DraftForm::Hub))
    );
    world.open_drafts(cx);
    let renewed = world.hub_session(cx);
    assert_ne!(renewed, session);
    redraw(&world, cx);
    assert_eq!(
        world.view(cx, |view| view.source.as_ref().unwrap().hub_painted.get()),
        newer_revision
    );
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.source_event(
        cx,
        renewed,
        SourceEvent::HubSubmit {
            attempt,
            address: String::new(),
            token: String::new(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub saved.")
    });
    assert!(!heard_typed(&newer), "the newer Hub never hears the token");
    assert!(shown.requests().is_empty());
}

/// What was typed belongs to the Hub shown when its edit began: a newer Hub
/// painted since then does not take it.
#[gpui::test]
fn typed_text_belongs_to_the_hub_shown_when_its_edit_began(cx: &mut TestAppContext) {
    let shown = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let newer = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&shown.address));
    world.type_into(cx, DraftField::HubToken);

    // Another Hub is saved, and the sheet paints it.
    let hub = world.catalog.hub().unwrap();
    let press = hub.begin_save(world.view(cx, |view| view.hub.revision()));
    let saved = finish(hub.save(press.unwrap(), newer.address.clone(), TOKEN.to_owned()));
    assert!(matches!(saved, Some(Ok(_))));
    let newer_revision = world.catalog.hub_state().borrow().revision();
    world.wait_until(cx, |view| view.hub.revision() == newer_revision);
    redraw(&world, cx);
    assert_eq!(
        world.view(cx, |view| view.source.as_ref().unwrap().hub_painted.get()),
        newer_revision
    );
    // A later edit, begun while the newer Hub is shown, does not move what
    // was typed to it.
    let (session, generation) = world.open_editor(cx, DraftField::HubAddress);
    world.source_event(
        cx,
        session,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );

    let session = submit_hub(&world, cx, "", TYPED);
    assert_eq!(
        world.feedback(cx),
        Some("The saved Hub changed. Enter its address and token.")
    );
    assert!(!heard_typed(&newer));
    assert!(shown.requests().is_empty());
    assert_ne!(world.hub_session(cx), session, "what was typed is gone");
}

/// With no Hub saved, the form stays while it is in use: a Save pressed
/// after Remove in the same sheet keeps it through its check, and when the
/// Save fails, its field is focused.
#[gpui::test]
fn a_save_after_remove_keeps_the_form_while_it_waits(cx: &mut TestAppContext) {
    let refusing = Fake::start(REFUSED.0, REFUSED.1, REFUSED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubRemove);
    world
        .window
        .update(cx, |view, window, cx| {
            view.press(ScreenKey::Activate, false, window, cx);
            view.focus_source(SourceFocus::HubSave);
            view.press(ScreenKey::Activate, false, window, cx);
            let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
            let update = SourceEvent::HubSubmit {
                attempt,
                address: refusing.address.clone(),
                token: TOKEN.to_owned(),
            };
            view.host_event(HostEvent::Source { session, update }, window, cx);
        })
        .unwrap();
    world.wait_until(cx, |view| view.hub.saved().is_none());
    assert_eq!(world.section(cx), HubSection::Form, "while the Save waits");
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("The Hub refused this token.")
    });
    assert_eq!(world.section(cx), HubSection::Form);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    assert_eq!(world.hub_session(cx), session);
}

/// With no Hub saved, a Save waiting for its draft keeps the form though
/// nothing was typed: the Hub was removed elsewhere after the press.
#[gpui::test]
fn a_waiting_save_keeps_the_form_when_the_hub_goes(cx: &mut TestAppContext) {
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    assert_eq!(world.section(cx), HubSection::Form, "while the Save waits");
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSave));

    // The Remove came after the press, and once the Save is answered the
    // form, holding nothing, gives way to "Set up a Hub".
    world.source_event(
        cx,
        session,
        SourceEvent::HubSubmit {
            attempt,
            address: String::new(),
            token: String::new(),
        },
    );
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .is_some_and(|source| source.feedback().is_some())
    });
    assert_eq!(
        world.feedback(cx),
        Some("Save or Remove was pressed again before this Save finished.")
    );
    assert_eq!(world.section(cx), HubSection::Offer);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp));
    // With no form left, the section still says why, before its button.
    assert_eq!(world.subtitle(cx), None);
    if let Some(failure) = world.painted_failure(cx) {
        world.painted(cx, SourceFocus::HubSetUp);
        let set_up = world.bounds(cx, SourceFocus::HubSetUp).unwrap();
        assert!(failure.bottom() <= set_up.top(), "{failure:?}, {set_up:?}");
    }
}

/// A Hub removed elsewhere while a field of this sheet's form is edited
/// leaves the form, its editor and what is typed into it where they are.
#[gpui::test]
fn a_hub_removed_elsewhere_leaves_an_open_hub_editor_shown(cx: &mut TestAppContext) {
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    let (session, generation) = world.open_editor(cx, DraftField::HubToken);
    assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    assert_eq!(world.section(cx), HubSection::Form, "while it is edited");
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    assert_eq!(world.editing(cx), Some((generation, DraftField::HubToken)));

    world.source_event(
        cx,
        session,
        SourceEvent::Field {
            generation,
            field: DraftField::HubToken,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.section(cx), HubSection::Form, "while it holds text");
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    drop(world);

    // Once nothing keeps the form, however its editor or Save ended, it
    // gives way and focus moves to "Set up a Hub".
    for (ending, edit, has_text) in [
        ("cancelled", FieldEdit::Cancelled, false),
        ("committed empty", FieldEdit::Committed, false),
    ] {
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
        let (session, generation) = world.open_editor(cx, DraftField::HubToken);
        assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
        world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
        world.source_event(
            cx,
            session,
            SourceEvent::Field {
                generation,
                field: DraftField::HubToken,
                edit,
                has_text,
            },
        );
        assert_eq!(world.section(cx), HubSection::Offer, "{ending}");
        assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp), "{ending}");
    }

    // The host turns away a Save that kept the form.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    assert_eq!(world.section(cx), HubSection::Form, "while the Save waits");
    world.source_event(
        cx,
        session,
        SourceEvent::Draft(DraftStatus::SaveRejected { attempt }),
    );
    assert_eq!(world.section(cx), HubSection::Offer, "rejected");
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp), "rejected");
}

/// A Hub edit the Guide ends without hearing its outcome, as a change of
/// layout does, starts the Hub draft over: what the host stored for it
/// before the Guide heard is gone, so no Save sends it.
#[gpui::test]
fn a_hub_edit_ended_by_a_resize_leaves_no_text_on_the_host(cx: &mut TestAppContext) {
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    let (session, generation) = world.open_editor(cx, DraftField::HubToken);
    cx.simulate_window_resize(world.window.into(), size(px(600.), px(400.)));
    redraw(&world, cx);
    assert_eq!(world.editing(cx), None, "the new layout ended the edit");
    // The host stored the token before its notice arrived.
    world.source_event(
        cx,
        session,
        SourceEvent::Field {
            generation,
            field: DraftField::HubToken,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert!(
        world
            .host
            .calls
            .borrow()
            .closed
            .contains(&(session, DraftForm::Hub)),
        "the draft holding the token is closed"
    );
    let renewed = world.hub_session(cx);
    assert_ne!(renewed, session);
    assert!(
        world
            .host
            .calls
            .borrow()
            .begun
            .contains(&(renewed, DraftForm::Hub))
    );
    world.open_drafts(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (submitted, _, form) = *world.host.calls.borrow().submitted.last().unwrap();
    assert_eq!(
        (submitted, form),
        (renewed, DraftForm::Hub),
        "the Save takes the empty draft"
    );
}

/// A Hub draft renewed after a forced edit end keeps whether the viewer
/// opened the form, and focus follows the section as drawn: Enter acts on
/// the control shown.
#[gpui::test]
fn a_renewed_hub_draft_leaves_focus_on_a_drawn_control(cx: &mut TestAppContext) {
    let enter_sets_up = |world: &World, cx: &mut TestAppContext| {
        assert_eq!(world.section(cx), HubSection::Offer);
        assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp));
        let edits = world.host.calls.borrow().edited.len();
        world.press(cx, ScreenKey::Activate);
        assert_eq!(world.section(cx), HubSection::Form, "Set up a Hub acted");
        assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
        assert_eq!(world.host.calls.borrow().edited.len(), edits, "no editor");
    };

    // A saved Hub's token edited, the Hub removed elsewhere, then the
    // layout changes: the form was shown only for its editor.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    world.open_editor(cx, DraftField::HubToken);
    assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    cx.simulate_window_resize(world.window.into(), size(px(600.), px(400.)));
    redraw(&world, cx);
    world.open_drafts(cx);
    enter_sets_up(&world, cx);
    drop(world);

    // "Set up a Hub" pressed and the address edited, then the surface is
    // hidden and the layout changes: the draft reopened on return is not
    // revealed, since what was typed is gone.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.open_editor(cx, DraftField::HubAddress);
    world
        .window
        .update(cx, |view, _, cx| {
            view.activation = None;
            view.source_visibility_changed(cx);
        })
        .unwrap();
    cx.simulate_window_resize(world.window.into(), size(px(600.), px(400.)));
    redraw(&world, cx);
    world
        .window
        .update(cx, |view, _, cx| {
            view.activation = Some(2);
            view.source_visibility_changed(cx);
        })
        .unwrap();
    redraw(&world, cx);
    world.open_drafts(cx);
    enter_sets_up(&world, cx);
}

/// A Hub draft renewed while the form is shown replaces the old one in one
/// step: focus stays where the viewer left it, and Enter acts there.
#[gpui::test]
fn a_renewed_hub_draft_keeps_focus_where_the_viewer_left_it(cx: &mut TestAppContext) {
    // The token edited on a first set-up, then the layout changes.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    let (session, _) = world.open_editor(cx, DraftField::HubToken);
    cx.simulate_window_resize(world.window.into(), size(px(600.), px(400.)));
    redraw(&world, cx);
    world.open_drafts(cx);
    let renewed = world.hub_session(cx);
    assert_ne!(renewed, session);
    assert_eq!(world.section(cx), HubSection::Form);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubToken));
    world.painted(cx, SourceFocus::HubToken);
    world.press(cx, ScreenKey::Activate);
    let (edited, _, field) = *world.host.calls.borrow().edited.last().unwrap();
    assert_eq!((edited, field), (renewed, DraftField::HubToken));
    drop(world);

    // The Hub draft did not open; "Set up a Hub" pressed and focus moved
    // on, then the surface is hidden and shown again.
    for (left_on, field) in [
        (SourceFocus::HubToken, Some(DraftField::HubToken)),
        (SourceFocus::HubSave, None),
    ] {
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
        world.host.refuse_hub_drafts.set(true);
        world
            .window
            .update(cx, |view, _, cx| view.open_sources(cx))
            .unwrap();
        world.open_drafts(cx);
        world.activate(cx, SourceFocus::HubSetUp);
        world.down_to(cx, left_on);
        world.host.refuse_hub_drafts.set(false);
        for activation in [None, Some(2)] {
            world
                .window
                .update(cx, |view, _, cx| {
                    view.activation = activation;
                    view.source_visibility_changed(cx);
                })
                .unwrap();
        }
        world.open_drafts(cx);
        let renewed = world.hub_session(cx);
        assert_eq!(world.section(cx), HubSection::Form, "{left_on:?}");
        assert_eq!(world.focus(cx), Some(left_on));
        world.painted(cx, left_on);
        world.press(cx, ScreenKey::Activate);
        let calls = world.host.calls.borrow();
        match field {
            Some(field) => {
                let (edited, _, edited_field) = *calls.edited.last().unwrap();
                assert_eq!((edited, edited_field), (renewed, field));
            }
            None => {
                let (submitted, _, form) = *calls.submitted.last().unwrap();
                assert_eq!((submitted, form), (renewed, DraftForm::Hub));
            }
        }
    }
}

/// A form's Save failure outlasts a draft of the other form that could not
/// be opened, again; a notice gives way to it at once.
#[gpui::test]
fn an_open_failure_leaves_a_forms_failure_and_replaces_a_notice(cx: &mut TestAppContext) {
    let unopened_hub = Some("Couldn’t open the Hub settings.");
    let missing = Some("Enter the channel source.");
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.host.refuse_hub_drafts.set(true);
    world
        .window
        .update(cx, |view, _, cx| view.open_sources(cx))
        .unwrap();
    world.open_drafts(cx);
    world.activate(cx, SourceFocus::Save);
    assert_eq!(world.subtitle(cx), missing);
    // Asked for again, and refused again.
    world
        .window
        .update(cx, |view, _, cx| view.source_visibility_changed(cx))
        .unwrap();
    assert_eq!(world.subtitle(cx), missing, "refused again");
    world.host.refuse_hub_drafts.set(false);
    world
        .window
        .update(cx, |view, _, cx| view.source_visibility_changed(cx))
        .unwrap();
    world.open_drafts(cx);
    assert_eq!(world.subtitle(cx), missing, "the Hub draft opened");
    drop(world);

    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    world.activate(cx, SourceFocus::HubRemove);
    world.press(cx, ScreenKey::Activate);
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.subtitle()) == Some("Hub removed.")
    });
    let hub = world.hub_session(cx);
    world.source_event(cx, hub, SourceEvent::Draft(DraftStatus::OpenRejected));
    assert_eq!(world.subtitle(cx), unopened_hub);
}

/// A Save's or Remove's reply is handled on the state it produced, though
/// the surface has not yet heard that state: here it never does.
#[gpui::test]
fn a_reply_is_handled_on_the_state_it_produced(cx: &mut TestAppContext) {
    let deaf = |world: &World, cx: &mut TestAppContext| {
        world
            .window
            .update(cx, |view, _, _| view._hub_updates = gpui::Task::ready(()))
            .unwrap();
    };
    let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    deaf(&world, cx);
    submit_hub(&world, cx, &fake.address, TOKEN);
    assert_eq!(world.feedback(cx), Some("Hub saved."));
    assert_eq!(
        world.view(cx, |view| view.hub.status()),
        HubStatus::Connected
    );
    assert_eq!(world.section(cx), HubSection::Saved);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSave));
    drop(world);

    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    deaf(&world, cx);
    world.activate(cx, SourceFocus::HubRemove);
    world.press(cx, ScreenKey::Activate);
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub removed.")
    });
    assert_eq!(world.view(cx, |view| view.hub.status()), HubStatus::Off);
    assert_eq!(world.section(cx), HubSection::Offer);
    assert_eq!(world.focus(cx), Some(SourceFocus::HubSetUp));
}

/// A Save in the other form, pressed, accepted or failed, leaves a draft
/// that could not be opened saying so; once the line it brought goes, the
/// title says so again.
#[gpui::test]
fn an_open_failure_lasts_through_the_other_forms_save(cx: &mut TestAppContext) {
    let unopened_hub = Some("Couldn’t open the Hub settings.");
    // The Hub draft could not be opened; Sources are saved, then refused.
    let channels = Fake::start(
        "200 OK",
        "",
        "#EXTM3U\n#EXTINF:-1 group-title=\"Coast\",Coral Sound\nhttp://127.0.0.1:9/a.ts\n",
    );
    let playlist = format!("{}/list.m3u", channels.address);
    let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
        save_sources(data, &playlist);
    });
    world.catalog.set_active(1, true);
    world.wait_until(cx, |view| view.activation.is_some());
    world.host.refuse_hub_drafts.set(true);
    world
        .window
        .update(cx, |view, _, cx| view.open_sources(cx))
        .unwrap();
    world.open_drafts(cx);
    assert_eq!(world.subtitle(cx), unopened_hub);
    let mut save_sources_with = |m3u: &str, done: Option<&'static str>| {
        world.type_into(cx, DraftField::M3u);
        let sources = world.sources_session(cx);
        world.activate(cx, SourceFocus::Save);
        assert_eq!(world.subtitle(cx), unopened_hub, "Save pressed");
        let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
        world.source_event(
            cx,
            sources,
            SourceEvent::Submit {
                attempt,
                m3u: m3u.to_owned(),
                epg: None,
            },
        );
        world.wait_until(cx, |view| {
            view.source.as_ref().and_then(|source| source.subtitle()) == done
        });
        world.open_drafts(cx);
        // An edit of the playlist ends the Save's line.
        let (session, generation) = world.open_editor(cx, DraftField::M3u);
        world.source_event(
            cx,
            session,
            SourceEvent::Field {
                generation,
                field: DraftField::M3u,
                edit: FieldEdit::Cancelled,
                has_text: false,
            },
        );
        assert_eq!(world.subtitle(cx), unopened_hub, "after {done:?}");
    };
    save_sources_with(&playlist, Some("Sources saved."));
    save_sources_with("not an address", Some("Enter a valid channel source URL."));
    drop(world);

    // The Source draft could not be opened; the Hub refuses, then accepts.
    let unopened_sources = Some("Couldn’t open Source Configuration.");
    let refusing = Fake::start(REFUSED.0, REFUSED.1, REFUSED.2);
    let accepting = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.host.refuse_source_drafts.set(true);
    world
        .window
        .update(cx, |view, _, cx| view.open_sources(cx))
        .unwrap();
    world.open_drafts(cx);
    assert_eq!(world.subtitle(cx), unopened_sources);
    world.activate(cx, SourceFocus::HubSetUp);
    for (hub, done) in [(&refusing, None), (&accepting, Some("Hub saved."))] {
        world.type_into(cx, DraftField::HubAddress);
        world.type_into(cx, DraftField::HubToken);
        let session = world.hub_session(cx);
        world.activate(cx, SourceFocus::HubSave);
        assert_eq!(world.subtitle(cx), unopened_sources, "Save pressed");
        let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
        world.source_event(
            cx,
            session,
            SourceEvent::HubSubmit {
                attempt,
                address: hub.address.clone(),
                token: TOKEN.to_owned(),
            },
        );
        world.wait_until(cx, |view| {
            view.source.as_ref().is_some_and(|source| {
                source.hub.get().is_none_or(|hub| hub.session != session)
                    || source.hub_failure().is_some()
            })
        });
        assert_eq!(world.subtitle(cx), done.or(unopened_sources));
        world.open_drafts(cx);
    }
    // An edit of the Hub form ends "Hub saved.".
    let (session, generation) = world.open_editor(cx, DraftField::HubAddress);
    world.source_event(
        cx,
        session,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.subtitle(cx), unopened_sources);
}

/// "Couldn't open …" belongs to the form whose draft did not open: an
/// editor of the other form leaves it, and it goes when that draft opens.
#[gpui::test]
fn a_draft_that_did_not_open_keeps_its_message_until_it_opens(cx: &mut TestAppContext) {
    // The host turns the Hub draft away at once.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.open_editor(cx, DraftField::HubAddress);
    world.host.refuse_hub_drafts.set(true);
    cx.simulate_window_resize(world.window.into(), size(px(600.), px(400.)));
    redraw(&world, cx);
    let hub_failed = Some("Couldn’t open the Hub settings.");
    assert_eq!(world.feedback(cx), hub_failed);
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    assert_eq!(world.feedback(cx), hub_failed, "a Source editor opened");
    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.feedback(cx), hub_failed, "and cancelled");
    world.host.refuse_hub_drafts.set(false);
    world
        .window
        .update(cx, |view, _, cx| view.source_visibility_changed(cx))
        .unwrap();
    let hub = world.hub_session(cx);
    world.source_event(cx, hub, SourceEvent::Draft(DraftStatus::Opened));
    assert_eq!(world.feedback(cx), None, "the Hub draft opened");
    drop(world);

    // The host turns the Source draft away.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    let sources = world.sources_session(cx);
    world.source_event(cx, sources, SourceEvent::Draft(DraftStatus::OpenRejected));
    let sources_failed = Some("Couldn’t open Source Configuration.");
    assert_eq!(world.feedback(cx), sources_failed);
    world.activate(cx, SourceFocus::HubSetUp);
    let (hub, generation) = world.open_editor(cx, DraftField::HubAddress);
    assert_eq!(world.feedback(cx), sources_failed, "a Hub editor opened");
    world.source_event(
        cx,
        hub,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.feedback(cx), sources_failed, "and cancelled");
    world.source_event(cx, sources, SourceEvent::Draft(DraftStatus::Opened));
    assert_eq!(world.feedback(cx), None, "the Source draft opened");
    drop(world);

    // The host turns the Source draft of a sheet away at once.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.host.refuse_source_drafts.set(true);
    world
        .window
        .update(cx, |view, _, cx| view.open_sources(cx))
        .unwrap();
    world.open_drafts(cx);
    assert_eq!(world.feedback(cx), sources_failed);
    world.activate(cx, SourceFocus::HubSetUp);
    world.open_editor(cx, DraftField::HubAddress);
    assert_eq!(world.feedback(cx), sources_failed, "a Hub editor opened");
}

/// A failure's message belongs to its form: opening or cancelling an
/// editor of the other form leaves it, in either order.
#[gpui::test]
fn opening_the_other_forms_editor_leaves_a_failure_shown(cx: &mut TestAppContext) {
    // The Hub refused, then a Source field is opened and cancelled.
    let refusing = Fake::start(REFUSED.0, REFUSED.1, REFUSED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    submit_hub(&world, cx, &refusing.address, TOKEN);
    let refused = Some("The Hub refused this token.");
    assert_eq!(world.feedback(cx), refused);
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    assert_eq!(world.feedback(cx), refused, "opened");
    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.feedback(cx), refused, "cancelled");
    drop(world);

    // Sources refused, then a Hub field is opened and cancelled.
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.type_into(cx, DraftField::M3u);
    let sources = world.sources_session(cx);
    world.activate(cx, SourceFocus::Save);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.source_event(
        cx,
        sources,
        SourceEvent::Submit {
            attempt,
            m3u: "not an address".to_owned(),
            epg: None,
        },
    );
    let invalid = Some("Enter a valid channel source URL.");
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == invalid
    });
    world.activate(cx, SourceFocus::HubSetUp);
    let (hub, generation) = world.open_editor(cx, DraftField::HubAddress);
    assert_eq!(world.feedback(cx), invalid, "opened");
    world.source_event(
        cx,
        hub,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Cancelled,
            has_text: false,
        },
    );
    assert_eq!(world.feedback(cx), invalid, "cancelled");

    // A refusal before the draft is handed over is the form's failure too.
    world.activate(cx, SourceFocus::Save);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.source_event(
        cx,
        sources,
        SourceEvent::Draft(DraftStatus::SaveRejected { attempt }),
    );
    let unsaved = Some("Couldn’t save sources.");
    assert_eq!(world.feedback(cx), unsaved);
    world.open_editor(cx, DraftField::HubAddress);
    assert_eq!(world.feedback(cx), unsaved);
}

/// A Save pressed after Remove in the same sheet keeps its draft and
/// reports for itself, though the removal finishes first.
#[gpui::test]
fn a_save_pressed_after_remove_reports_for_itself(cx: &mut TestAppContext) {
    let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let session = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubRemove);
    assert!(world.remove_armed(cx));
    world
        .window
        .update(cx, |view, window, cx| {
            view.press(ScreenKey::Activate, false, window, cx);
            view.focus_source(SourceFocus::HubSave);
            view.press(ScreenKey::Activate, false, window, cx);
            let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
            let update = SourceEvent::HubSubmit {
                attempt,
                address: fake.address.clone(),
                token: TOKEN.to_owned(),
            };
            view.host_event(HostEvent::Source { session, update }, window, cx);
        })
        .unwrap();
    world.wait_until(cx, |view| {
        view.source
            .as_ref()
            .and_then(|source| source.hub.get())
            .is_some_and(|hub| hub.pending.is_none())
    });

    assert_eq!(world.feedback(cx), Some("Hub saved."));
    assert_checked_once(&fake);
    assert!(world.settings_file().exists());
    assert_eq!(
        world.view(cx, |view| view.hub.status()),
        HubStatus::Connected
    );
    assert_eq!(
        world.host.calls.borrow().finished,
        [(session, 1, DraftForm::Hub, true)]
    );
}

/// Focus a failed Hub Save left waiting for an editor goes nowhere the
/// sheet no longer shows: the Hub was removed meanwhile, and the form,
/// which holds nothing typed, gave way to "Set up a Hub".
#[gpui::test]
fn waiting_focus_on_a_removed_hub_stays_on_a_shown_control(cx: &mut TestAppContext) {
    let refusing = Fake::start(REFUSED.0, REFUSED.1, REFUSED.2);
    let world = World::open(
        cx,
        FormFactor::Desktop,
        (1280., 720.),
        Some(&refusing.address),
    );
    let hub = world.hub_session(cx);
    world.activate(cx, SourceFocus::HubSave);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    // Nothing typed: the saved settings are checked, and refused.
    world.source_event(
        cx,
        hub,
        SourceEvent::HubSubmit {
            attempt,
            address: String::new(),
            token: String::new(),
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("The Hub refused this token.")
    });
    assert!(finish(world.catalog.hub().unwrap().remove()).is_some());
    world.wait_until(cx, |view| view.hub.status() == HubStatus::Off);
    assert_eq!(world.section(cx), HubSection::Offer);

    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
}

#[gpui::test]
fn closing_the_hub_draft_lets_a_waiting_sources_focus_through(cx: &mut TestAppContext) {
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.type_into(cx, DraftField::M3u);
    let sources = world.sources_session(cx);
    world.activate(cx, SourceFocus::Save);
    let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
    world.activate(cx, SourceFocus::HubSetUp);
    let (_, generation) = world.open_editor(cx, DraftField::HubAddress);
    world.source_event(
        cx,
        sources,
        SourceEvent::Submit {
            attempt,
            m3u: "not an address".to_owned(),
            epg: None,
        },
    );
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("Enter a valid channel source URL.")
    });
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));

    world
        .window
        .update(cx, |view, _, _| view.close_hub_draft())
        .unwrap();
    assert!(
        world
            .host
            .calls
            .borrow()
            .closed_editors
            .contains(&generation)
    );
    assert_eq!(world.editing(cx), None);
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
}

/// A Save that succeeds drops the focus its form's earlier failure left
/// waiting for an editor.
#[gpui::test]
fn a_save_that_succeeds_drops_its_forms_waiting_focus(cx: &mut TestAppContext) {
    let refusing = Fake::start(REFUSED.0, REFUSED.1, REFUSED.2);
    let accepting = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
    world.activate(cx, SourceFocus::HubSetUp);
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    let hub = world.hub_session(cx);
    let submit = |world: &World, cx: &mut TestAppContext, address: &str| {
        let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
        world.source_event(
            cx,
            hub,
            SourceEvent::HubSubmit {
                attempt,
                address: address.to_owned(),
                token: TOKEN.to_owned(),
            },
        );
    };
    world.activate(cx, SourceFocus::HubSave);
    let (sources, generation) = world.open_editor(cx, DraftField::M3u);
    submit(&world, cx, &refusing.address);
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("The Hub refused this token.")
    });
    // Saved again while the Sources editor stays open.
    world
        .window
        .update(cx, |view, _, _| view.submit_hub_draft())
        .unwrap();
    submit(&world, cx, &accepting.address);
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Hub saved.")
    });
    assert_eq!(world.section(cx), HubSection::Saved);

    world.source_event(
        cx,
        sources,
        SourceEvent::Field {
            generation,
            field: DraftField::M3u,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::M3u));
    drop(world);

    // Sources refused, then saved, while a Hub field is edited.
    let channels = Fake::start(
        "200 OK",
        "",
        "#EXTM3U\n#EXTINF:-1 group-title=\"Coast\",Coral Sound\nhttp://127.0.0.1:9/a.ts\n",
    );
    let playlist = format!("{}/list.m3u", channels.address);
    let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
        save_sources(data, &playlist);
    });
    world.catalog.set_active(1, true);
    world.wait_until(cx, |view| view.activation.is_some());
    world.open_drafts(cx);
    world.type_into(cx, DraftField::M3u);
    let sources = world.sources_session(cx);
    let submit = |world: &World, cx: &mut TestAppContext, m3u: &str| {
        let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
        world.source_event(
            cx,
            sources,
            SourceEvent::Submit {
                attempt,
                m3u: m3u.to_owned(),
                epg: None,
            },
        );
    };
    world.activate(cx, SourceFocus::Save);
    world.activate(cx, SourceFocus::HubSetUp);
    let (hub, generation) = world.open_editor(cx, DraftField::HubAddress);
    submit(&world, cx, "not an address");
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback())
            == Some("Enter a valid channel source URL.")
    });
    world
        .window
        .update(cx, |view, _, _| assert!(view.submit_source_draft(false)))
        .unwrap();
    submit(&world, cx, &playlist);
    world.wait_until(cx, |view| {
        view.source.as_ref().and_then(|source| source.feedback()) == Some("Sources saved.")
    });

    world.source_event(
        cx,
        hub,
        SourceEvent::Field {
            generation,
            field: DraftField::HubAddress,
            edit: FieldEdit::Committed,
            has_text: true,
        },
    );
    assert_eq!(world.focus(cx), Some(SourceFocus::HubAddress));
}

/// Test does nothing while this sheet's own Save waits: that Save checks
/// what it saves.
#[gpui::test]
fn test_waits_out_the_sheets_own_save(cx: &mut TestAppContext) {
    const SHOWN: &str = "A message shown while the Save waits.";
    let saved = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let other = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
    let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&saved.address));
    world.type_into(cx, DraftField::HubAddress);
    world.type_into(cx, DraftField::HubToken);
    submit_hub_after(&world, cx, &other.address, TOKEN, |view| {
        view.source.as_mut().unwrap().say(Some(SHOWN));
        view.test_hub();
        let source = view.source.as_mut().unwrap();
        assert_eq!(source.feedback(), Some(SHOWN), "Test did nothing");
        source.say(None);
    });

    assert_eq!(world.feedback(cx), Some("Hub saved."));
    assert_checked_once(&other);
    assert!(saved.requests().is_empty());
}

/// Sport on Home: what the surface asks the Hub, when, and what it draws.
mod sport {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use chrono::{DateTime, Datelike, TimeDelta, Utc};
    use gpui::{
        AppContext as _, Bounds, Pixels, PlatformInput, Point, TestAppContext, TouchEvent, TouchId,
        TouchPhase, VisualTestContext, px,
    };
    use sparrow_core::Sport;
    use sparrow_hub_client::{HubError, HubStatus};
    use sparrow_tv_guide::home::{
        HomeCard, HomeFocus, HomeHistory, HomeRead, HomeRow, Viewed, ViewedSubject,
    };

    use super::{Fake, TOKEN, World};
    use crate::{
        DraftField, FormFactor, HostEvent,
        guide_surface::{
            GuideSurface, home_ui::Shown, input::tests::find, input::tests::host_event,
            input::tests::load_m3u, pointer_ui::HitTarget,
        },
    };

    const GROUP: &str = "Orbit Play XYZ SE";
    const ENRICH: &str = "POST /v1/events/enrich ";
    const JSON: &str = "Content-Type: application/json\r\n";
    const FOOTBALL: &str = r#""state":"ready","sport":"football","confidence":0.9"#;

    /// The one clock of a test: its listings, its Watch History and Home's
    /// clock. Noon UTC on the 15th of the real month, an hour no listing
    /// spelled in Stockholm's time can be ambiguous at.
    fn fixture_now() -> DateTime<Utc> {
        Utc::now()
            .date_naive()
            .with_day(15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
    }

    /// A status-first Event Channel name for a match `minutes` from `now`.
    fn event(now: DateTime<Utc>, home: &str, away: &str, minutes: i64) -> (String, String) {
        let starts = now + TimeDelta::minutes(minutes);
        let name = format!(
            "NEXT | {home} VS {away} | {} UTC",
            starts.format("%a %d %b %H:%M")
        );
        (GROUP.to_owned(), name)
    }

    /// A time-first Event Channel name for a match `minutes` from `now` on
    /// `service`, a Service Label of [`GROUP`], as the provider lists most.
    fn listed(
        now: DateTime<Utc>,
        home: &str,
        away: &str,
        service: &str,
        minutes: i64,
    ) -> (String, String) {
        let local =
            (now + TimeDelta::minutes(minutes)).with_timezone(&chrono_tz::Europe::Stockholm);
        let name = format!(
            "{} {home} \u{2027} {away} {service} {}/{} XYZSE",
            local.format("%H:%M"),
            local.day(),
            local.month()
        );
        (GROUP.to_owned(), name)
    }

    /// A Hub that answers each of two Events with `states`, in the order
    /// they are asked.
    fn answering(states: [&str; 2]) -> Fake {
        let [first, second] = states;
        let body = format!(r#"{{"results":[{{"key":"0",{first}}},{{"key":"1",{second}}}]}}"#);
        Fake::start("200 OK", JSON, &body)
    }

    fn asked(fake: &Fake) -> Vec<String> {
        fake.requests()
            .into_iter()
            .filter(|request| request.starts_with(ENRICH))
            .collect()
    }

    fn viewed(now: DateTime<Utc>, home: &str, away: &str, days_ago: i64) -> Viewed {
        Viewed {
            ended_at: now - TimeDelta::days(days_ago),
            watched_seconds: 3_600,
            group: GROUP.into(),
            name: format!("{home} {away}"),
            subject: Some(ViewedSubject {
                title: format!("{home} - {away}"),
                sides: Some((home.into(), away.into())),
                label: None,
                starts_at: now - TimeDelta::days(days_ago),
            }),
        }
    }

    /// Home on the surface of `world` at `now`, showing `events`, with
    /// `history` and the first Events read answered.
    fn home_showing(
        cx: &mut TestAppContext,
        world: &World,
        now: DateTime<Utc>,
        events: &[(String, String)],
        history: Vec<Viewed>,
    ) -> tempfile::TempDir {
        world
            .window
            .update(cx, |view, _, cx| {
                view.close_sources(cx);
                view.show(Shown::Home, cx);
                let _ = view.set_clock(now.fixed_offset());
                view.home.set_history(HomeHistory::Ready(history.into()));
            })
            .unwrap();
        let directory = load_m3u(cx, world.window, events, true);
        // As an Events read's completion does.
        world
            .window
            .update(cx, |view, _, cx| view.dispatch_home_reads(cx))
            .unwrap();
        cx.run_until_parked();
        directory
    }

    /// Two Events on Orbit Play in Next up, Alpha first, and a match only
    /// Watch History knows.
    fn home_with_events(cx: &mut TestAppContext, world: &World) -> tempfile::TempDir {
        let now = fixture_now();
        home_showing(
            cx,
            world,
            now,
            &orbit_play(now),
            vec![viewed(now, "Ghost FC", "Phantom FC", 1)],
        )
    }

    /// A press made through another holder of the same catalog, as Agent
    /// Control makes one, reaches Home at once with a Hub saved as without
    /// one: only what the Hub's rounds write waits for Home's next rebuild.
    #[gpui::test]
    fn a_press_through_another_holder_reaches_home_at_once(cx: &mut TestAppContext) {
        for hub in [false, true] {
            let fake = answering([FOOTBALL, FOOTBALL]);
            let saved = hub.then_some(fake.address.as_str());
            let world = World::open(cx, FormFactor::Desktop, (1280., 720.), saved);
            let _directory = home_with_events(cx, &world);
            world.wait_until(cx, |view| {
                matches!(
                    view.follows,
                    sparrow_installed_catalog::FollowsState::Ready(_)
                )
            });
            let alpha = sparrow_core::FollowTarget::Team(
                sparrow_core::FollowText::stored("Alpha FC").unwrap(),
            );
            let _written = world
                .catalog
                .set_follow(alpha, sparrow_core::FollowState::Active);
            world.wait_until(cx, |view| {
                matches!(
                    &view.follows,
                    sparrow_installed_catalog::FollowsState::Ready(follows) if follows.active_teams().count() == 1
                )
            });
            let marked = world.view(cx, |view| {
                (view.home.rows().iter())
                    .flat_map(|row| row.cards.iter().filter_map(HomeCard::event))
                    .any(|card| card.followed() && card.title().contains("Alpha FC"))
            });
            assert!(marked, "hub saved: {hub}");
        }
    }

    /// When the surface's Sports timer ends, on the test clock.
    fn deadline(cx: &mut TestAppContext, world: &World) -> Option<Instant> {
        world.view(cx, |view| view.sports_timer.as_ref().map(|(at, _)| *at))
    }

    /// Asserts the surface's Sports timer ends `wait` after a moment from
    /// `armed` to now on the test clock, and returns its end. While a test
    /// waits on a real loopback request, the test scheduler moves its clock
    /// by the real time that passes, so when Home set it is known only to
    /// lie in that stretch.
    fn assert_armed(
        cx: &mut TestAppContext,
        world: &World,
        armed: Instant,
        wait: Duration,
    ) -> Instant {
        let now = cx.executor().now();
        let at = deadline(cx, world).expect("a Sports timer");
        assert!(
            armed + wait <= at && at <= now + wait,
            "{wait:?} after a moment in {armed:?}..={now:?}, not {at:?}"
        );
        at
    }

    /// Moves the test clock to `at`.
    fn advance_to(cx: &mut TestAppContext, at: Instant) {
        let now = cx.executor().now();
        cx.executor()
            .advance_clock(at.saturating_duration_since(now));
    }

    fn sports(view: &GuideSurface) -> Vec<Option<Sport>> {
        view.home
            .rows()
            .iter()
            .flat_map(|row| row.cards.iter().filter_map(HomeCard::event))
            .map(|card| card.sport())
            .collect()
    }

    fn for_you(view: &GuideSurface) -> Vec<String> {
        (view.home.rows().iter())
            .filter(|row| row.kind == HomeRow::ForYou)
            .flat_map(|row| row.cards.iter().filter_map(HomeCard::event))
            .filter_map(|card| card.sides().map(|(home, _)| home.to_owned()))
            .collect()
    }

    /// Where a Sport suffix was last drawn in `place`: its line, the value
    /// before it, and the suffix, found by the text it draws. GPUI records
    /// it only where its debug assertions are on.
    struct Drawn {
        line: Bounds<Pixels>,
        value: Bounds<Pixels>,
        suffix: Bounds<Pixels>,
    }

    fn bounds(visual: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
        visual.debug_bounds(Box::leak(selector.into_boxed_str()))
    }

    fn drawn(cx: &mut TestAppContext, world: &World, place: &str, suffix: &str) -> Option<Drawn> {
        world.window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(world.window.into(), cx);
        let line = bounds(&mut visual, format!("{place} line {suffix}"));
        let value = bounds(&mut visual, format!("{place} value {suffix}"));
        let drawn = bounds(&mut visual, format!("{place} suffix {suffix}"));
        let found = line.zip(value).zip(drawn);
        assert!(
            found.is_some() || !cfg!(debug_assertions),
            "{place} draws {suffix:?}"
        );
        found.map(|((line, value), suffix)| Drawn {
            line,
            value,
            suffix,
        })
    }

    /// Asserts `suffix` was drawn whole on the first, shown, row of its
    /// line in `place`, after its value.
    fn assert_drawn_whole(cx: &mut TestAppContext, world: &World, place: &str, suffix: &str) {
        let Some(Drawn {
            line,
            value,
            suffix: drawn,
        }) = drawn(cx, world, place, suffix)
        else {
            return;
        };
        assert_eq!(
            (drawn.top(), drawn.left()),
            (line.top(), value.right()),
            "{place}: {suffix:?} at {drawn:?} after {value:?} on the shown row of {line:?}"
        );
        assert!(drawn.right() <= line.right(), "{place}: {suffix:?} not cut");
        assert!(drawn.size.width > gpui::px(0.));
    }

    fn send(cx: &mut TestAppContext, world: &World, input: PlatformInput) {
        cx.update_window(world.window.into(), |_, window, cx| {
            window.dispatch_event(input, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn home_asks_about_what_it_presents_five_seconds_after_its_events_and_labels_them(
        cx: &mut TestAppContext,
    ) {
        let fake = answering([
            FOOTBALL,
            r#""state":"ready","sport":"equestrian","confidence":0.8"#,
        ]);
        let world = World::open(
            cx,
            FormFactor::Television,
            (1920., 1080.),
            Some(&fake.address),
        );
        let armed = cx.executor().now();
        let _directory = home_with_events(cx, &world);
        let due = assert_armed(cx, &world, armed, Duration::from_secs(5));
        advance_to(cx, due - Duration::from_millis(1));
        cx.run_until_parked();
        assert!(asked(&fake).is_empty(), "not before five seconds");

        cx.executor().advance_clock(Duration::from_millis(1));
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        let asked = asked(&fake);
        assert_eq!(asked.len(), 1);
        for presented in ["Alpha FC", "Beta FC", "Gamma FC", "Delta FC"] {
            assert!(asked[0].contains(presented), "{}", asked[0]);
        }
        for history in ["Ghost", "Phantom"] {
            assert!(!asked[0].contains(history), "Watch History is never sent");
        }
        assert_eq!(world.view(cx, |view| view.home.diagnostics().sports), 2);
        assert_eq!(
            world.view(cx, sports),
            [Some(Sport::Football), Some(Sport::Equestrian)]
        );

        // Drawn whole on the service line of a card and, for the focused
        // card, in the band.
        world
            .window
            .update(cx, |view, _, cx| {
                assert!(view.home.set_focus(HomeFocus::Card {
                    row: HomeRow::NextUp,
                    index: 0,
                }));
                cx.notify();
            })
            .unwrap();
        assert_drawn_whole(cx, &world, "card", "\u{a0}· likely football");
        assert_drawn_whole(cx, &world, "band", "\u{a0}· likely football");
        assert_eq!(deadline(cx, &world), None, "nothing is left to ask");
        cx.executor().advance_clock(Duration::from_secs(3_600));
        cx.run_until_parked();
        assert_eq!(self::asked(&fake).len(), 1);
    }

    /// The answer to Home's first read: Alpha pending for 30 seconds,
    /// Gamma football; and then Alpha's, ice hockey. A completion that
    /// changes nothing drawn asks for no repaint, so each completion a test
    /// waits on here changes a label.
    fn pending_then_ready() -> Fake {
        answering([r#""state":"pending","retryAfterSeconds":30"#, FOOTBALL])
    }

    fn alpha_is_ice_hockey(fake: &Fake) {
        let ready = r#""state":"ready","sport":"ice_hockey","confidence":0.7"#;
        let body = format!(r#"{{"results":[{{"key":"0",{ready}}}]}}"#);
        fake.answer("200 OK", JSON, &body);
    }

    #[gpui::test]
    fn a_pending_answer_is_asked_again_after_the_wait_it_names(cx: &mut TestAppContext) {
        let fake = pending_then_ready();
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        let _directory = home_with_events(cx, &world);
        cx.executor().advance_clock(Duration::from_secs(5));
        let armed = cx.executor().now();
        world.wait_until(cx, |view| sports(view) == [None, Some(Sport::Football)]);
        alpha_is_ice_hockey(&fake);
        let due = assert_armed(cx, &world, armed, Duration::from_secs(30));
        advance_to(cx, due - Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(deadline(cx, &world), Some(due), "the wait is not over");
        assert_eq!(asked(&fake).len(), 1);
        cx.executor().advance_clock(Duration::from_secs(1));
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        let asked = asked(&fake);
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains("Alpha FC") && !asked[1].contains("Gamma FC"));
        assert_eq!(deadline(cx, &world), None, "nothing is left to ask");
    }

    #[gpui::test]
    fn a_hidden_surface_keeps_its_deadline_and_waits_only_what_remains(cx: &mut TestAppContext) {
        let fake = pending_then_ready();
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        let _directory = home_with_events(cx, &world);
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| sports(view) == [None, Some(Sport::Football)]);
        alpha_is_ice_hockey(&fake);
        let due = deadline(cx, &world).expect("Alpha's wait");
        advance_to(cx, due - Duration::from_secs(10));
        cx.run_until_parked();

        // Hidden for five seconds, then shown again.
        world
            .window
            .update(cx, |view, _, cx| {
                view.catalog_update(None, crate::Phase::Ready, 0, None, false, cx);
            })
            .unwrap();
        assert_eq!(deadline(cx, &world), None, "inactive");
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        world
            .window
            .update(cx, |view, _, cx| {
                view.activation = Some(2);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(deadline(cx, &world), Some(due), "the same deadline");
        assert_eq!(asked(&fake).len(), 1);
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        assert_eq!(asked(&fake).len(), 2);
    }

    /// A request the Hub could not take (a 429 with the wait it names, a
    /// 503 with none) settles nothing and changes nothing drawn: the next
    /// timer is armed with no repaint.
    #[gpui::test]
    fn a_completion_that_changes_nothing_drawn_arms_the_timer_without_a_repaint(
        cx: &mut TestAppContext,
    ) {
        for (status, headers, wait) in [
            ("429 Too Many Requests", "Retry-After: 30\r\n", 30),
            ("503 Service Unavailable", "", 10),
        ] {
            let fake = Fake::start(status, headers, "");
            let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
            let _directory = home_with_events(cx, &world);
            // Home's read, taken and sent here so that its outcome is
            // handed over below.
            let (read, (sent, request)) = world
                .window
                .update(cx, |view, _, cx| {
                    let now = cx.background_executor().now() + Duration::from_secs(5);
                    view.home.sports_timer_fired(now);
                    let Ok([HomeRead::Sports(read)]) = <[_; 1]>::try_from(view.home.take_reads())
                    else {
                        panic!("one Sports read");
                    };
                    let permit = view.hub.permit().expect("a saved Hub");
                    let request = (view.catalog.hub())
                        .and_then(|hub| hub.enrich(permit, read.events()))
                        .expect("the Hub takes the request");
                    (read, request)
                })
                .unwrap();
            let enriched = cx.foreground_executor().clone().block_test(request);
            assert!(enriched.is_some(), "{status}: an outcome");
            cx.run_until_parked();
            let view = world.window.root(cx).unwrap();
            let notified = Rc::new(Cell::new(0));
            let _observing = cx.update(|cx| {
                let notified = Rc::clone(&notified);
                cx.observe(&view, move |_, _| notified.set(notified.get() + 1))
            });
            let armed = cx.executor().now();
            world
                .window
                .update(cx, |view, _, cx| {
                    view.sports_read_finished(read, sent, enriched, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(notified.get(), 0, "{status}: no repaint");
            assert_eq!(
                deadline(cx, &world),
                Some(armed + Duration::from_secs(wait)),
                "{status}"
            );
            assert_eq!(asked(&fake).len(), 1);
        }
    }

    #[gpui::test]
    fn no_timer_runs_without_a_hub_before_the_first_frame_or_while_inactive(
        cx: &mut TestAppContext,
    ) {
        let wants = |cx: &mut TestAppContext, world: &World| {
            (world.window)
                .update(cx, |view, _, cx| {
                    let now = cx.background_executor().now();
                    view.home.arm_sports_timer(now).is_some()
                })
                .unwrap()
        };
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
        world
            .window
            .update(cx, |view, _, _| view.arrival.presented = false)
            .unwrap();
        let _directory = home_with_events(cx, &world);
        assert!(!wants(cx, &world));
        assert_eq!(deadline(cx, &world), None);

        let fake = answering([r#""state":"unknown""#, r#""state":"unknown""#]);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        world
            .window
            .update(cx, |view, _, _| view.arrival.presented = false)
            .unwrap();
        let _directory = home_with_events(cx, &world);
        let armed = cx.executor().now();
        assert!(wants(cx, &world));
        assert_eq!(deadline(cx, &world), None, "no frame yet");
        host_event(cx, world.window, HostEvent::Presented);
        assert_armed(cx, &world, armed, Duration::from_secs(5));
        world
            .window
            .update(cx, |view, _, cx| {
                view.catalog_update(None, crate::Phase::Ready, 0, None, false, cx);
            })
            .unwrap();
        assert_eq!(deadline(cx, &world), None, "inactive");
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert!(asked(&fake).is_empty());
    }

    #[gpui::test]
    fn a_refused_token_turns_sport_off_until_a_check_succeeds(cx: &mut TestAppContext) {
        const REFUSED: &str = r#"{"error":{"code":"unauthorized","message":"no"}}"#;
        const ALLOWED: &str = r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#;
        let fake = Fake::start("401 Unauthorized", "", REFUSED);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        let _directory = home_with_events(cx, &world);
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| {
            view.hub.status() == HubStatus::Failed(HubError::Refused)
        });
        assert_eq!(asked(&fake).len(), 1);
        assert_eq!(world.view(cx, |view| view.hub.permit()), None);
        assert_eq!(deadline(cx, &world), None);

        // A Test that fails otherwise leaves the token refused.
        fake.answer("502 Bad Gateway", "", "");
        world.catalog.hub().unwrap().test();
        world.wait_until(cx, |view| {
            view.hub.status() == HubStatus::Failed(HubError::Unexpected)
        });
        assert_eq!(world.view(cx, |view| view.hub.permit()), None);
        cx.executor().advance_clock(Duration::from_secs(3_600));
        cx.run_until_parked();
        assert_eq!(asked(&fake).len(), 1, "nothing is asked again");

        // One that succeeds starts Sport over, after the first wait.
        fake.answer(
            "200 OK",
            JSON,
            &format!(r#"{{"results":[{{"key":"0",{FOOTBALL}}},{{"key":"1",{FOOTBALL}}}]}}"#),
        );
        fake.answer_checks("405 Method Not Allowed", "Allow: POST\r\n", ALLOWED);
        let armed = cx.executor().now();
        world.catalog.hub().unwrap().test();
        world.wait_until(cx, |view| view.hub.status() == HubStatus::Connected);
        let due = assert_armed(cx, &world, armed, Duration::from_secs(5));
        advance_to(cx, due);
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        assert_eq!(asked(&fake).len(), 2);
    }

    fn touch(phase: TouchPhase, position: Point<Pixels>) -> PlatformInput {
        PlatformInput::Touch(TouchEvent {
            id: TouchId(0),
            phase,
            position,
            predicted_position: None,
            force: None,
        })
    }

    /// An answer that comes under a finger moves no card: the tap opens the
    /// card it pressed. On a phone, a finger reaches the surface as raw
    /// touch, never as a mouse press.
    #[gpui::test]
    fn a_tap_on_a_phone_opens_the_card_it_pressed_whatever_answer_came_under_it(
        cx: &mut TestAppContext,
    ) {
        let fake = answering([FOOTBALL, FOOTBALL]);
        let world = World::open(cx, FormFactor::Handheld, (412., 915.), Some(&fake.address));
        let now = fixture_now();
        // Alpha, a watched team, is three hours off; Gamma, on now, would
        // go before it once football weighs.
        let _directory = home_showing(
            cx,
            &world,
            now,
            &[
                event(now, "Alpha FC", "Beta FC", 180),
                event(now, "Gamma FC", "Delta FC", 10),
            ],
            vec![
                viewed(now, "Alpha FC", "One FC", 1),
                viewed(now, "Two FC", "Alpha FC", 2),
            ],
        );
        assert_eq!(world.view(cx, for_you), ["Alpha FC"]);
        let alpha = find(cx, world.window, |hit| {
            hit == Some(HitTarget::Home(HomeFocus::Card {
                row: HomeRow::ForYou,
                index: 0,
            }))
        });
        send(cx, &world, touch(TouchPhase::Started, alpha));
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        assert_eq!(world.view(cx, for_you), ["Alpha FC"], "nothing moved");
        send(cx, &world, touch(TouchPhase::Ended, alpha));
        let chosen = world.view(cx, |view| {
            (view.home.chooser())
                .and_then(|(_, card)| card.sides().map(|(home, _)| home.to_owned()))
        });
        assert_eq!(chosen.as_deref(), Some("Alpha FC"), "the tap opens Alpha");
    }

    /// A refused token that comes under a finger moves no card either: the
    /// labels go in place, and the tap opens the card it pressed, a card
    /// For you held only by its Sport.
    #[gpui::test]
    fn a_tap_on_a_phone_opens_the_card_it_pressed_whatever_refusal_came_under_it(
        cx: &mut TestAppContext,
    ) {
        const REFUSED: &str = r#"{"error":{"code":"unauthorized","message":"no"}}"#;
        // Alpha and Gamma football; the Epsilon Cup, asked last, pending,
        // so that a second request goes out and is refused.
        let pending = r#""state":"pending","retryAfterSeconds":30"#;
        let body = format!(
            r#"{{"results":[{{"key":"0",{FOOTBALL}}},{{"key":"1",{FOOTBALL}}},{{"key":"2",{pending}}}]}}"#
        );
        let fake = Fake::start("200 OK", JSON, &body);
        let world = World::open(cx, FormFactor::Handheld, (412., 915.), Some(&fake.address));
        let now = fixture_now();
        let _directory = home_showing(
            cx,
            &world,
            now,
            &[
                // Both far enough off that a tap opens the Carrier
                // chooser, which says which card it opened.
                event(now, "Alpha FC", "Beta FC", 180),
                event(now, "Gamma FC", "Delta FC", 150),
                event(now, "Epsilon Cup", "Zeta Cup", 200),
            ],
            vec![
                viewed(now, "Alpha FC", "One FC", 1),
                viewed(now, "Two FC", "Alpha FC", 2),
            ],
        );
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| {
            sports(view).iter().filter(|sport| sport.is_some()).count() >= 2
        });
        // The next minute's rebuild gives Gamma For you's Sport tier.
        world
            .window
            .update(cx, |view, _, cx| {
                let _ = view.set_clock((now + TimeDelta::minutes(1)).fixed_offset());
                view.sync_view(cx);
            })
            .unwrap();
        let held = world.view(cx, for_you);
        let index = held.iter().position(|home| home == "Gamma FC");
        let index = index.unwrap_or_else(|| panic!("Gamma by its Sport in {held:?}"));
        let gamma = find(cx, world.window, |hit| {
            hit == Some(HitTarget::Home(HomeFocus::Card {
                row: HomeRow::ForYou,
                index,
            }))
        });

        fake.answer("401 Unauthorized", "", REFUSED);
        let due = deadline(cx, &world).expect("the Epsilon Cup's wait");
        advance_to(cx, due - Duration::from_millis(100));
        cx.run_until_parked();
        send(cx, &world, touch(TouchPhase::Started, gamma));
        advance_to(cx, due);
        world.wait_until(cx, |view| {
            view.hub.status() == HubStatus::Failed(HubError::Refused)
        });
        assert_eq!(asked(&fake).len(), 2, "the second request was refused");
        assert!(world.view(cx, sports).iter().all(Option::is_none));
        assert_eq!(world.view(cx, for_you), held, "nothing moved");
        send(cx, &world, touch(TouchPhase::Ended, gamma));
        let chosen = world.view(cx, |view| {
            (view.home.chooser())
                .and_then(|(_, card)| card.sides().map(|(home, _)| home.to_owned()))
        });
        assert_eq!(chosen.as_deref(), Some("Gamma FC"), "the tap opens Gamma");
    }

    /// Home on a `form_factor` window of `size`, its two Events, as
    /// `events` lists them at a time, labelled as `states` give, once the
    /// Hub has answered.
    fn labelled(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
        events: impl Fn(DateTime<Utc>) -> [(String, String); 2],
        states: [&str; 2],
    ) -> (Fake, World, tempfile::TempDir) {
        let fake = answering(states);
        let world = World::open(cx, form_factor, size, Some(&fake.address));
        let now = fixture_now();
        let directory = home_showing(cx, &world, now, &events(now), Vec::new());
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| sports(view).iter().all(Option::is_some));
        (fake, world, directory)
    }

    /// Two matches on Orbit Play, as the provider lists most Events.
    fn orbit_play(now: DateTime<Utc>) -> [(String, String); 2] {
        [
            listed(now, "Alpha FC", "Beta FC", "Orbit Play", 5),
            listed(now, "Gamma FC", "Delta FC", "Orbit Play", 10),
        ]
    }

    const SIZES: [(FormFactor, (f32, f32)); 3] = [
        (FormFactor::Television, (1920., 1080.)),
        (FormFactor::Desktop, (1280., 720.)),
        (FormFactor::Handheld, (412., 915.)),
    ];

    #[gpui::test]
    fn a_card_names_the_sport_on_its_service_line_on_every_form_factor(cx: &mut TestAppContext) {
        for (form_factor, size) in SIZES {
            let (_fake, world, _directory) =
                labelled(cx, form_factor, size, orbit_play, [FOOTBALL, FOOTBALL]);
            assert_drawn_whole(cx, &world, "card", "\u{a0}· likely football");
        }
    }

    #[gpui::test]
    fn a_long_service_name_keeps_its_line_and_the_sport_goes(cx: &mut TestAppContext) {
        const LONG: &str = "Northern Lights Championship Sports Extra XYZ SE";
        const CUE: &str = r#""state":"ready","sport":"cue_darts","confidence":0.9"#;
        for (form_factor, size) in SIZES {
            let long = |now| {
                let in_long = |(_, name): (String, String)| (LONG.to_owned(), name);
                [
                    in_long(event(now, "Alpha FC", "Beta FC", 5)),
                    in_long(event(now, "Gamma FC", "Delta FC", 10)),
                ]
            };
            let (_fake, world, _directory) = labelled(cx, form_factor, size, long, [CUE, CUE]);
            let Some(Drawn {
                line,
                value,
                suffix,
            }) = drawn(cx, &world, "card", "\u{a0}· likely cue sports or darts")
            else {
                continue;
            };
            assert!(
                suffix.top() >= line.bottom(),
                "{form_factor:?}: the suffix goes"
            );
            // The service name is drawn as with no Sport: from the line's
            // start, whole if it fits and cut at the line's end if not.
            assert_eq!((value.top(), value.left()), (line.top(), line.left()));
            assert!(value.right() <= line.right(), "{form_factor:?}");
        }
    }

    const REJECTED: &str = r#""state":"rejected""#;

    /// Saves `address` from the Sources sheet over Home, and returns what
    /// the sheet then says.
    fn save_over_home(
        cx: &mut TestAppContext,
        world: &World,
        address: &str,
    ) -> Option<&'static str> {
        world
            .window
            .update(cx, |view, _, cx| view.open_sources(cx))
            .unwrap();
        world.open_drafts(cx);
        world.type_into(cx, DraftField::HubAddress);
        world.type_into(cx, DraftField::HubToken);
        super::submit_hub(world, cx, address, TOKEN);
        let said = world.feedback(cx);
        world
            .window
            .update(cx, |view, _, cx| view.close_sources(cx))
            .unwrap();
        cx.run_until_parked();
        said
    }

    /// A Save that fails, or that saves the settings already saved, leaves
    /// the Hub's permission as it was, and Home keeps what it learned: a
    /// label stays drawn and a rejected Event is not sent again. Only other
    /// settings start Sport over.
    #[gpui::test]
    fn only_a_save_of_other_settings_makes_home_forget_its_answers(cx: &mut TestAppContext) {
        let fake = answering([FOOTBALL, REJECTED]);
        fake.answer_checks(super::ACCEPTED.0, super::ACCEPTED.1, super::ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        let _directory = home_with_events(cx, &world);
        cx.executor().advance_clock(Duration::from_secs(5));
        world.wait_until(cx, |view| sports(view) == [Some(Sport::Football), None]);
        assert_eq!(deadline(cx, &world), None, "nothing is left to ask");

        // Each Save is judged on its own, right after it.
        let unreachable = Fake::start("502 Bad Gateway", "", "");
        for (after, address, saved) in [
            ("a failed Save", &unreachable.address, false),
            ("the same settings saved", &fake.address, true),
        ] {
            let said = save_over_home(cx, &world, address);
            assert_eq!(said == Some("Hub saved."), saved, "{after}: {said:?}");
            assert_eq!(
                world.view(cx, sports),
                [Some(Sport::Football), None],
                "{after}"
            );
            assert_drawn_whole(cx, &world, "card", "\u{a0}· likely football");
            assert_eq!(deadline(cx, &world), None, "{after}");
        }
        cx.executor().advance_clock(Duration::from_secs(3_600));
        cx.run_until_parked();
        assert_eq!(
            asked(&fake).len(),
            1,
            "the rejected Event is not sent again"
        );

        let other = Fake::start(super::ACCEPTED.0, super::ACCEPTED.1, super::ACCEPTED.2);
        let armed = cx.executor().now();
        assert_eq!(
            save_over_home(cx, &world, &other.address),
            Some("Hub saved.")
        );
        assert_eq!(world.view(cx, sports), [None, None]);
        assert_armed(cx, &world, armed, Duration::from_secs(5));
    }

    /// A Quality Variant's chip sits right after the service name. The
    /// Sport follows the chip when all three fit, and goes whole when not.
    #[gpui::test]
    fn a_cards_quality_chip_follows_its_service_name_and_the_sport_the_chip(
        cx: &mut TestAppContext,
    ) {
        const GOLF: &str = r#""state":"ready","sport":"golf","confidence":0.9"#;
        const CUE: &str = r#""state":"ready","sport":"cue_darts","confidence":0.9"#;
        let uhd = |now| {
            [
                listed(now, "4K: Alpha FC", "Beta FC", "Orbit Play", 5),
                listed(now, "4K: Gamma FC", "Delta FC", "Orbit Play", 10),
            ]
        };
        for (form_factor, size) in SIZES {
            for (state, suffix, fits) in [
                (GOLF, "\u{a0}· likely golf", true),
                (CUE, "\u{a0}· likely cue sports or darts", false),
            ] {
                let (_fake, world, _directory) =
                    labelled(cx, form_factor, size, uhd, [state, state]);
                let Some(Drawn {
                    line,
                    value,
                    suffix: drawn,
                }) = drawn(cx, &world, "card", suffix)
                else {
                    continue;
                };
                let mut visual = VisualTestContext::from_window(world.window.into(), cx);
                let chip = bounds(&mut visual, "card chip UHD".to_owned()).expect("a UHD chip");
                assert_eq!(value.left(), line.left(), "{form_factor:?}");
                let gap = chip.left() - value.right();
                assert!(
                    gap > px(0.) && gap < px(16.),
                    "{form_factor:?}: the chip right after the name, not {gap:?} on"
                );
                assert!(
                    chip.top() >= line.top() && chip.bottom() <= line.bottom(),
                    "{form_factor:?}: the chip on the shown row"
                );
                if fits {
                    assert_eq!(
                        (drawn.top(), drawn.left()),
                        (line.top(), chip.right()),
                        "{form_factor:?}: {suffix:?} after the chip"
                    );
                    assert!(drawn.right() <= line.right(), "{form_factor:?}: not cut");
                } else {
                    assert!(
                        drawn.top() >= line.bottom(),
                        "{form_factor:?}: the suffix goes"
                    );
                }
            }
        }
    }
}

mod share {
    use std::path::Path;

    use gpui::{TestAppContext, VisualTestContext};
    use sparrow_core::ReceivedViewing;
    use sparrow_installed_catalog::WatchHistoryState;
    use sparrow_installed_catalog::{InstalledCatalog, WatchRecord, WatchRecordId, WatchedChannel};
    use sparrow_tv_guide::{
        guide_screen::ScreenKey,
        home::{HomeHistory, HomeRow, HomeState},
    };

    use std::io::{Read as _, Write as _};

    use sparrow_hub_client::{Durability, HubError, HubStatus};
    use sparrow_installed_catalog::{DeviceId, HubPosition, HubSettings, HubSync, StoredHub};

    use super::{Fake, PROFILES, SAVED, TOKEN, World, save_hub};
    use crate::{
        FormFactor, SourceEvent,
        guide_surface::{
            home_ui::{ReceivedChange, home_history, received_change},
            hub_flow::{
                CLEAR_SHARED, DEVICE_UNKNOWN, HubDraft, SHARE_FAILED, SHARE_OFF,
                SHARE_OFF_UNCERTAIN, SHARE_ON, SharePress, clear_line,
            },
        },
        guide_view::{self, HubSection, SourceFocus},
    };

    /// The line under Share watch history, and whether it says why sending
    /// failed.
    fn share_line(world: &World, cx: &mut TestAppContext) -> (String, bool) {
        let line = world.view(cx, |view| {
            HubDraft::panel(view.source.as_ref().unwrap(), &view.hub).share_line
        });
        (line.text, line.failed)
    }

    fn sharing(world: &World, cx: &mut TestAppContext) -> bool {
        world.view(cx, |view| view.hub.sharing().is_some())
    }

    /// Where `selector` was last painted, inside a window of `size`.
    #[track_caller]
    fn assert_line_in_window(
        world: &World,
        cx: &mut TestAppContext,
        selector: &'static str,
        (width, height): (f32, f32),
    ) {
        world.window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let bounds = VisualTestContext::from_window(world.window.into(), cx).debug_bounds(selector);
        // GPUI records where only with its debug assertions.
        assert!(
            bounds.is_some() || !cfg!(debug_assertions),
            "{selector} is painted"
        );
        let Some(bounds) = bounds else {
            return;
        };
        let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
        assert!(top >= 0. && bottom <= height && f32::from(bounds.right()) <= width);
    }

    #[gpui::test]
    fn sharing_is_turned_on_and_off_by_remote_and_by_presses_where_painted(
        cx: &mut TestAppContext,
    ) {
        for (form_factor, size) in PROFILES {
            let world = World::open(cx, form_factor, size, Some(SAVED));
            assert!(!sharing(&world, cx), "off by default");
            assert_eq!(share_line(&world, cx), (SHARE_OFF.to_owned(), false));
            assert_eq!(world.view(cx, |view| clear_line(&view.hub)), None);

            // By remote: Down from Test, or from Remove where they stack.
            world
                .window
                .update(cx, |view, _, _| view.focus_source(SourceFocus::HubTest))
                .unwrap();
            world.down_to(cx, SourceFocus::HubShare);
            world.assert_hit_where_painted(cx, SourceFocus::HubShare);
            world.assert_painted_in_window(cx, SourceFocus::HubShare, size);
            assert_line_in_window(&world, cx, guide_view::SHARE_LINE_SELECTOR, size);
            let before = world.painted(cx, SourceFocus::HubTest);

            world.press_on(cx, SourceFocus::HubShare);
            world.wait_until(cx, |view| view.hub.sharing().is_some());
            assert_eq!(
                share_line(&world, cx),
                (format!("Nothing sent yet. {SHARE_ON}"), false),
                "{form_factor:?}"
            );
            assert_eq!(
                world.view(cx, |view| clear_line(&view.hub)),
                Some(CLEAR_SHARED)
            );
            // Clear's line moves the Hub section down, and the control,
            // which focus keeps in view, is still hit where it is painted.
            world
                .window
                .update(cx, |view, _, _| view.focus_source(SourceFocus::HubTest))
                .unwrap();
            if let (Some(before), Some(after)) = (before, world.painted(cx, SourceFocus::HubTest)) {
                assert!(after.y > before.y, "{form_factor:?} {size:?}");
            }
            world.assert_hit_where_painted(cx, SourceFocus::HubTest);
            world.down_to(cx, SourceFocus::HubShare);
            world.assert_hit_where_painted(cx, SourceFocus::HubShare);
            assert_line_in_window(&world, cx, guide_view::SHARE_LINE_SELECTOR, size);
            world
                .window
                .update(cx, |view, _, _| {
                    view.focus_source(SourceFocus::ClearHistory)
                })
                .unwrap();
            world.press(
                cx,
                ScreenKey::Arrow(sparrow_tv_guide::now_focus::Direction::Down),
            );
            assert_line_in_window(&world, cx, guide_view::HISTORY_LINE_SELECTOR, size);

            world.activate(cx, SourceFocus::HubShare);
            world.wait_until(cx, |view| view.hub.sharing().is_none());
            assert_eq!(share_line(&world, cx), (SHARE_OFF.to_owned(), false));
            assert_eq!(world.view(cx, |view| clear_line(&view.hub)), None);
            assert_eq!(world.feedback(cx), None, "nothing went wrong");
        }
    }

    /// Records one viewing of `Coral Sound`: its id.
    fn record_viewing(root: &Path) -> WatchRecordId {
        let started = chrono::DateTime::parse_from_rfc3339("2026-12-05T19:40:00Z")
            .unwrap()
            .to_utc();
        let record = WatchRecord::new(
            WatchRecordId::random(),
            started,
            started + chrono::Duration::seconds(65),
            60,
            WatchedChannel::new("Coral Sound", "XYZ SE", None).unwrap(),
        );
        let id = record.id().clone();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let catalog = InstalledCatalog::prepare(root)
                    .unwrap()
                    .finish_open()
                    .await
                    .unwrap();
                catalog.load_watch_history().await.unwrap();
                catalog.close_viewing(record).await.unwrap();
            });
        id
    }

    /// Seeds a Hub at `address` with sharing on, as an earlier run left it,
    /// and, with `through`, the Hub's account of this device's records up to
    /// that one.
    fn seed_sharing(root: &Path, address: &str, through: Option<WatchRecordId>) {
        let settings = HubSettings::from_draft(None, address, TOKEN).unwrap();
        let stored = StoredHub::new(settings).share(true);
        let consent = stored.consent().unwrap().clone();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let catalog = InstalledCatalog::prepare(root)
                    .unwrap()
                    .finish_open()
                    .await
                    .unwrap();
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a saved Hub is seeded before the app starts"
                )]
                let _ = catalog.save_hub_settings(stored).await.unwrap();
                let position = through.map(|through| HubPosition::new(consent, through));
                let sync = HubSync::new(DeviceId::random(), position);
                #[expect(
                    clippy::disallowed_methods,
                    reason = "what an earlier run kept is seeded before the app starts"
                )]
                let _ = catalog.save_hub_sync(sync).await.unwrap();
            });
    }

    /// Presses Test connection, as the owner does to have sending go again.
    fn test_connection(world: &World, cx: &mut TestAppContext) {
        world.activate(cx, SourceFocus::HubTest);
    }

    const ACCEPTED: (&str, &str, &str) = super::ACCEPTED;
    const UNAUTHORIZED: &str = r#"{"error":{"code":"unauthorized"}}"#;
    const MISCONFIGURED: &str = r#"{"error":{"code":"misconfigured"}}"#;

    /// A page holding one viewing of `name` another device sent, ended
    /// `ended` from now, read up to `cursor`.
    fn viewing_from_another_device(name: &str, ended: chrono::TimeDelta, cursor: &str) -> String {
        let ended = chrono::Utc::now() + ended;
        let stamp =
            |at: chrono::DateTime<chrono::Utc>| at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        serde_json::json!({
            "records": [{
                "id": WatchRecordId::random().as_str(), "deviceId": "other-device",
                "startedAt": stamp(ended - chrono::TimeDelta::minutes(30)),
                "endedAt": stamp(ended), "watchedSeconds": 1_200,
                "channelName": name, "group": "XYZ SE",
            }],
            "cursor": cursor, "hasMore": false,
        })
        .to_string()
    }

    fn watched_card(world: &World, cx: &mut TestAppContext) -> Option<String> {
        watched_cards(world, cx).into_iter().next()
    }

    /// Watched before's cards, by family title.
    fn watched_cards(world: &World, cx: &mut TestAppContext) -> Vec<String> {
        world.view(cx, |view| {
            (0..)
                .map_while(|index| view.home.card(HomeRow::Watched, index))
                .filter_map(|card| Some(card.channel()?.family().title().to_owned()))
                .collect()
        })
    }

    /// Rebuilds Home as the clock's minute does, with the clock moved
    /// `ahead`, and lets the reads that asks for go.
    fn tick(world: &World, cx: &mut TestAppContext, ahead: chrono::TimeDelta) {
        world
            .window
            .update(cx, |view, _, cx| {
                let _ = view.set_clock(view.now + ahead);
                view.dispatch_home_reads(cx);
            })
            .unwrap();
    }

    /// Clears Watch History as the sheet's Clear does: whether it cleared.
    /// The sheet's toast follows on another runtime; the outcome it shows
    /// is this one.
    fn clear(world: &World) -> bool {
        let cleared = world.catalog.clear_watch_history().unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(super::DEADLINE, cleared).await })
            .expect("the clear is reported")
            .unwrap_or(false)
    }

    /// What another device sent ranks Home, by the Channel it names, but
    /// only from the next rebuild Home makes anyway: an arrival never moves
    /// a card, and one that ended far after this device's clock waits for
    /// it. Clear takes it away at once, and succeeds only once the file
    /// holding it is written too, which a write that failed is tried again
    /// for.
    #[gpui::test]
    fn what_other_devices_sent_ranks_home_from_its_next_rebuild_until_cleared(
        cx: &mut TestAppContext,
    ) {
        let fake = Fake::start("200 OK", "", r#"{"results":[]}"#);
        fake.answer_checks(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        // This device has watched nothing: what ranks was received. No
        // frame is presented yet, so the history driver reads nothing.
        let world = World::open_on(cx, &["Coral Sound", "Tide News"], false, |data| {
            seed_sharing(data, &fake.address, None);
        });
        world.catalog.set_active(super::HubTestHost::ID, true);
        // The test moves Home's clock itself: a real minute passing while
        // it waits would rebuild Home at a moment it does not choose.
        world
            .window
            .update(cx, |view, _, _| view.clock = None)
            .unwrap();
        world.wait_until(cx, |view| view.hub.received().is_some());
        let loaded = world.view(cx, |view| view.hub.clone());
        assert_eq!(
            received_change(None, loaded.received()),
            ReceivedChange::Keep,
            "nothing was kept: nothing to rank"
        );
        // No write of what is received can be made from here: its pending
        // path is taken. Nothing was to be written before.
        let pending = world
            .data
            .path()
            .join("private-v1")
            .join(".hub-received-v1.pending");
        std::fs::create_dir(&pending).unwrap();
        // Home has settled: this device's history and Home's first reads,
        // each of which rebuilds it, are in.
        world.wait_until(cx, |view| {
            matches!(view.watch_history, WatchHistoryState::Ready(_))
                && view.home.state() != HomeState::Loading
        });
        // Only now may the history driver read.
        world.catalog.guide_presented();

        let revision = world.view(cx, |view| view.home.revision());
        let hour_ago = chrono::TimeDelta::hours(-1);
        fake.answer_reads(&viewing_from_another_device("Coral Sound", hour_ago, "c1"));
        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub
                .received()
                .is_some_and(|received| !received.viewings().is_empty())
        });
        let read = world.view(cx, |view| view.hub.clone());
        assert_eq!(
            received_change(loaded.received(), read.received()),
            ReceivedChange::Stage
        );
        assert_eq!(
            received_change(None, read.received()),
            ReceivedChange::Stage,
            "and so does what an earlier run kept, read after the first Home"
        );
        assert_eq!(
            world.view(cx, |view| view.home.revision()),
            revision,
            "nothing moved"
        );
        assert_eq!(watched_card(&world, cx), None);
        tick(&world, cx, chrono::TimeDelta::zero());
        world.wait_until(cx, |view| view.home.card(HomeRow::Watched, 0).is_some());
        assert_eq!(watched_cards(&world, cx), ["Coral Sound"]);

        // A device whose clock is two days behind sent a viewing that ends
        // that far after this one's: it counts only once this clock is
        // within a day of it.
        let ahead = chrono::TimeDelta::days(2);
        fake.answer_reads(&viewing_from_another_device("Tide News", ahead, "c2"));
        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub
                .received()
                .is_some_and(|received| received.viewings().len() == 2)
        });
        tick(&world, cx, chrono::TimeDelta::zero());
        assert_eq!(watched_cards(&world, cx), ["Coral Sound"], "held");
        tick(
            &world,
            cx,
            chrono::TimeDelta::days(1) + chrono::TimeDelta::minutes(1),
        );
        world.wait_until(cx, |view| view.home.card(HomeRow::Watched, 1).is_some());
        let ranked = world.view(cx, |view| view.hub.received().cloned());
        assert_eq!(
            ranked.as_ref().map(|ranked| ranked.viewings().len()),
            Some(2),
            "no other read"
        );

        // The file cannot be written: Clear fails, though the local history
        // cleared, and Home has forgotten what was received.
        assert!(!clear(&world));
        world.wait_until(cx, |view| {
            view.hub
                .received()
                .is_some_and(|received| received.viewings().is_empty())
        });
        let cleared = world.view(cx, |view| view.hub.clone());
        assert_eq!(
            received_change(ranked.as_ref(), cleared.received()),
            ReceivedChange::Rank
        );
        assert_eq!(watched_card(&world, cx), None, "gone at once");

        std::fs::remove_dir(&pending).unwrap();
        assert!(clear(&world), "written at last");
    }

    /// A viewing the Hub gives back as another device's that this device
    /// recorded too counts once, as this device's own.
    #[gpui::test]
    fn a_viewing_this_device_recorded_counts_once(cx: &mut TestAppContext) {
        let mut id = None;
        let world = World::open_ready(cx, |data| id = Some(record_viewing(data)));
        let id = id.unwrap();
        world.wait_until(cx, |view| {
            matches!(view.watch_history, WatchHistoryState::Ready(_))
        });
        let received = |id: &str| {
            ReceivedViewing::from_kept(
                &serde_json::json!({
                    "id": id,
                    "startedAt": "2026-12-05T19:40:00.000Z", "endedAt": "2026-12-05T19:41:05.000Z",
                    "watchedSeconds": 60, "channelName": "Coral Sound", "group": "XYZ SE",
                })
                .to_string(),
            )
            .unwrap()
        };
        let echoed = [
            received(id.as_str()),
            received(WatchRecordId::random().as_str()),
        ];
        let counted = world.view(cx, |view| {
            match home_history(&view.watch_history, &echoed, view.now.to_utc()).0 {
                HomeHistory::Ready(viewed) => viewed.len(),
                other => panic!("not ranked: {other:?}"),
            }
        });
        assert_eq!(counted, 2, "this device's, and the other one");
    }

    /// The Follows line with no Hub saved says only what is followed, as
    /// before Follows were synced. With one saved it adds how they stand:
    /// waiting until a round went through, then synced.
    #[gpui::test]
    fn the_follows_line_says_how_follows_stand_with_the_saved_hub(cx: &mut TestAppContext) {
        let line = |world: &World, cx: &mut TestAppContext| {
            world.view(cx, |view| {
                guide_view::FollowsSection::of(&view.follows, &view.hub).line()
            })
        };
        let none = World::open_ready(cx, |data| super::save_follows(data, "Alpha FC"));
        none.wait_until(cx, |view| {
            matches!(
                view.follows,
                sparrow_installed_catalog::FollowsState::Ready(_)
            )
        });
        assert_eq!(line(&none, cx), "1 team followed.");
        drop(none);

        let fake = Fake::start("200 OK", "", r#"{"follows":[]}"#);
        fake.answer_checks(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open_ready(cx, |data| save_hub(data, &fake.address));
        world.wait_until(cx, |view| {
            matches!(
                view.follows,
                sparrow_installed_catalog::FollowsState::Ready(_)
            )
        });
        assert_eq!(
            line(&world, cx),
            "Nothing followed yet. Waiting to sync with your Hub."
        );
        // The first round goes 5 s after the first frame.
        world.wait_until(cx, |view| {
            view.hub
                .follows_sync()
                .is_some_and(|sync| sync.synced_age().is_some())
        });
        assert_eq!(
            line(&world, cx),
            "Nothing followed yet. Synced with your Hub."
        );
        let requests = fake.requests();
        assert!(
            requests
                .iter()
                .any(|request| request.starts_with("GET /v1/follows ")),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|request| request.starts_with("POST /v1/follows "))
        );
        // A press the Hub has yet to take waits, though the last round
        // went through.
        let alpha =
            sparrow_core::FollowTarget::Team(sparrow_core::FollowText::stored("Alpha FC").unwrap());
        let _written = world
            .catalog
            .set_follow(alpha, sparrow_core::FollowState::Active);
        world.wait_until(cx, |view| {
            matches!(
                &view.follows,
                sparrow_installed_catalog::FollowsState::Ready(follows) if follows.waiting() == 1
            )
        });
        assert_eq!(
            line(&world, cx),
            "1 team followed. Waiting to sync with your Hub."
        );
    }

    /// A saved Hub whose list of Follows is answered `status` and `body`,
    /// once the first round, 5 s after the first frame, has ended.
    fn after_a_round(cx: &mut TestAppContext, status: &str, body: &str) -> (World, Fake) {
        let fake = Fake::start("200 OK", "", r#"{"follows":[]}"#);
        fake.answer_checks(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        fake.answer_follows(status, body);
        let world = World::open_ready(cx, |data| save_hub(data, &fake.address));
        world.wait_until(cx, |view| {
            view.hub
                .follows_sync()
                .is_some_and(|sync| sync != sparrow_hub_client::FollowsSync::default())
        });
        (world, fake)
    }

    fn follows_word(world: &World) -> &'static str {
        world.catalog.hub_diagnostics(0).follows
    }

    /// No Hub: `none`; a round that went through with nothing waiting:
    /// `ok`, with its age; a press since: `waiting`.
    #[gpui::test]
    fn the_follows_word_is_none_without_a_hub_and_ok_once_synced(cx: &mut TestAppContext) {
        let none = World::open_ready(cx, |_| {});
        assert_eq!(follows_word(&none), "none");
        drop(none);
        let (world, _fake) = after_a_round(cx, "200 OK", r#"{"follows":[]}"#);
        let hub = world.catalog.hub_diagnostics(0);
        assert_eq!(hub.follows, "ok");
        assert!(hub.follows_age_seconds.is_some_and(|age| age < 60));
        assert_eq!(
            hub.follows_counts,
            sparrow_hub_client::FollowsCounts::default()
        );
        // A press, sent half a minute later.
        let alpha =
            sparrow_core::FollowTarget::Team(sparrow_core::FollowText::stored("Alpha FC").unwrap());
        let _written = world
            .catalog
            .set_follow(alpha, sparrow_core::FollowState::Active);
        world.wait_until(cx, |view| {
            matches!(
                &view.follows,
                sparrow_installed_catalog::FollowsState::Ready(follows) if follows.waiting() == 1
            )
        });
        assert_eq!(follows_word(&world), "waiting");
    }

    /// A list holding what this device cannot read: `over`, counted, and
    /// the Follows line says so.
    #[gpui::test]
    fn the_follows_word_is_over_when_the_list_held_what_was_not_read(cx: &mut TestAppContext) {
        // The marker team is listed in a form this build cannot keep.
        let list = r#"{"follows":[{"kind":"team"},{"kind":"sport","value":"xyz_ball","state":"active","revision":1,"updatedAt":"2026-12-08T10:00:00.000Z"},{"kind":"team","value":"Alpha FC","state":"active","revision":1,"updatedAt":"2026-12-08T10:00:00Z"}]}"#;
        let (world, _fake) = after_a_round(cx, "200 OK", list);
        let hub = world.catalog.hub_diagnostics(0);
        assert_eq!(hub.follows, "over");
        let counts = hub.follows_counts;
        assert_eq!((counts.unreadable, counts.other, counts.unkept), (1, 1, 1));
        // No surface names what the Hub listed.
        world.activate(cx, SourceFocus::Diagnostics);
        let shown = world
            .view(cx, |view| view.source.as_ref()?.diagnostics.clone())
            .expect("Diagnostics opened");
        let follows = world.catalog.follows_diagnostics();
        let text = format!(
            "{shown}\n{}\n{}\n{hub:?}\n{follows:?}",
            hub.hub_fields(),
            follows.follows_fields()
        );
        assert!(text.contains("hub.follows-unkept=1"), "{text}");
        for marker in ["Alpha", "xyz_ball"] {
            assert!(!text.contains(marker), "{marker} in {text}");
        }
        let line = world.view(cx, |view| {
            guide_view::FollowsSection::of(&view.follows, &view.hub).line()
        });
        assert_eq!(
            line,
            "Nothing followed yet. This device couldn’t read all Follows from your Hub."
        );
    }

    /// A round the Hub failed: `failed`, and the line says this device will
    /// try again.
    #[gpui::test]
    fn the_follows_word_is_failed_after_a_failed_round(cx: &mut TestAppContext) {
        let (world, _fake) = after_a_round(cx, "400 Bad Request", "{}");
        assert_eq!(follows_word(&world), "failed");
        let line = world.view(cx, |view| {
            guide_view::FollowsSection::of(&view.follows, &view.hub).line()
        });
        assert_eq!(
            line,
            "Nothing followed yet. Couldn’t sync with your Hub. This device will try again."
        );
    }

    /// Follows that could not be read: `follows-off`, and the line is as it
    /// was.
    #[gpui::test]
    fn the_follows_word_is_follows_off_when_they_could_not_be_read(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        let world = World::open_ready(cx, |data| {
            save_hub(data, SAVED);
            let private = data.join("private-v1");
            std::fs::create_dir_all(&private).unwrap();
            std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
            let file = private.join("follows-v1.json");
            std::fs::write(&file, "not JSON").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        });
        world.wait_until(cx, |view| {
            matches!(view.follows, sparrow_installed_catalog::FollowsState::Off)
        });
        assert_eq!(follows_word(&world), "follows-off");
    }

    /// Every line that says what sharing does, or what Clear forgets while
    /// it is on, fits its box at TV size and on the narrowest phone.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_sharing_lines_fit_their_boxes() {
        guide_view::assert_lines_fit(
            &[
                SHARE_OFF,
                SHARE_ON,
                &format!("Nothing sent yet. {SHARE_ON}"),
                DEVICE_UNKNOWN,
            ],
            &[CLEAR_SHARED],
        );
    }

    /// Sending is started the way the owner can start it, by Test
    /// connection: the line then says why it stopped, or the standing
    /// sentence once something was sent, never an age.
    #[gpui::test]
    fn the_line_says_why_sending_stopped_and_carries_no_age(cx: &mut TestAppContext) {
        let fake = Fake::start("500 Internal Server Error", "", "{}");
        fake.answer_checks(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let mut id = None;
        let world = World::open_ready(cx, |data| {
            save_hub(data, &fake.address);
            id = Some(record_viewing(data));
        });
        let id = id.unwrap().as_str().to_owned();
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        assert_eq!(
            share_line(&world, cx),
            (format!("Nothing sent yet. {SHARE_ON}"), false)
        );
        // Sharing shows on only once the record holding it is written, and
        // the device's id is written before that.
        let sync = std::fs::read_to_string(
            world
                .data
                .path()
                .join("private-v1")
                .join("hub-sync-v1.json"),
        )
        .unwrap();
        let device = sync
            .split_once(r#""deviceId":""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(device, _)| device.to_owned())
            .unwrap_or_else(|| panic!("a device id in {sync}"));

        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub
                .sharing()
                .is_some_and(|sharing| sharing.failed().is_some())
        });
        assert_eq!(
            share_line(&world, cx),
            (
                "The Hub gave an answer this version doesn’t understand.".to_owned(),
                true
            )
        );

        let accounted =
            format!(r#"{{"results":[{{"status":"inserted","record":{{"id":"{id}"}}}}]}}"#);
        fake.answer("200 OK", "", &accounted);
        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub
                .sharing()
                .is_some_and(|sharing| sharing.sent_age().is_some())
        });
        assert_eq!(share_line(&world, cx), (SHARE_ON.to_owned(), false));
        // A read of the other devices' viewings may follow the upload.
        let body = (fake.requests().into_iter().rev())
            .find(|request| request.starts_with("POST "))
            .unwrap();
        assert!(body.starts_with("POST /v1/history "), "{body}");
        assert!(body.contains("Coral Sound") && body.contains(&id));

        // Diagnostics say sharing is on and when it last sent, and never
        // the device's id, a record or its text.
        let hub = world.catalog.hub_diagnostics(0);
        assert!(hub.sharing);
        assert!(hub.sent_age_seconds.is_some_and(|age| age < 60));
        assert!(hub.hub_fields().contains(" hub_sharing=on hub_sent_age="));
        world.activate(cx, SourceFocus::Diagnostics);
        let shown = world
            .view(cx, |view| view.source.as_ref()?.diagnostics.clone())
            .expect("Diagnostics opened");
        assert!(shown.contains("\nhub.sharing=on\n"), "{shown}");
        let text = format!(
            "{shown}\n{}\n{hub:?}\n{:?}",
            hub.hub_fields(),
            world.view(cx, |view| format!("{:?}", view.hub))
        );
        for private in [device.as_str(), id.as_str(), "Coral Sound"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        world.activate(cx, SourceFocus::Diagnostics);

        // Off and on again, nothing is accounted for under the new
        // consent; then the Hub refuses the token, which the status line
        // says and this line does not repeat; once a later check finds
        // something else, the refusal is still the reason sending stays
        // paused until a check succeeds.
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_none());
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        assert_eq!(
            share_line(&world, cx),
            (format!("Nothing sent yet. {SHARE_ON}"), false)
        );
        fake.answer_checks("401 Unauthorized", "", UNAUTHORIZED);
        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub.status() == HubStatus::Failed(HubError::Refused)
        });
        assert_eq!(
            share_line(&world, cx),
            (format!("Nothing sent yet. {SHARE_ON}"), false),
            "the status line says it"
        );
        assert!(sharing(&world, cx), "a refused token keeps the setting");
        fake.answer_checks("500 Internal Server Error", "", MISCONFIGURED);
        test_connection(&world, cx);
        world.wait_until(cx, |view| {
            view.hub.status() == HubStatus::Failed(HubError::Misconfigured)
        });
        assert_eq!(
            share_line(&world, cx),
            (
                "The Hub refused this device’s token. Set it up again.".to_owned(),
                true
            )
        );
    }

    /// After a restart, a device whose records the Hub has accounted for
    /// does not say nothing was sent.
    #[gpui::test]
    fn after_a_restart_the_line_says_nothing_was_sent_only_when_nothing_was(
        cx: &mut TestAppContext,
    ) {
        for (accounted, line) in [
            (true, SHARE_ON.to_owned()),
            (false, format!("Nothing sent yet. {SHARE_ON}")),
        ] {
            let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
                let id = record_viewing(data);
                seed_sharing(data, SAVED, accounted.then_some(id));
            });
            assert!(sharing(&world, cx));
            assert_eq!(share_line(&world, cx), (line, false), "{accounted}");
        }
    }

    /// Lets every command the Hub took before this run, by saving the same
    /// settings again behind them.
    fn settle_hub(world: &World) {
        let hub = world.catalog.hub().unwrap();
        let shown = world.catalog.hub_state().borrow().revision();
        let press = hub.begin_save(shown).unwrap();
        let saved = hub.save(press, String::new(), String::new());
        let saved = world
            .catalog
            .runtime()
            .unwrap()
            .block_on(async { tokio::time::timeout(super::DEADLINE, saved).await });
        assert!(saved.unwrap().unwrap().is_ok());
    }

    /// A press asks for the other state from the one painted, though a
    /// change from another surface reached this one first.
    #[gpui::test]
    fn a_press_asks_for_the_other_state_from_the_one_painted(cx: &mut TestAppContext) {
        let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        assert_eq!(share_line(&world, cx), (SHARE_OFF.to_owned(), false));
        let hub = world.catalog.hub().unwrap();
        let shown = world.catalog.hub_state().borrow().revision();
        let elsewhere = hub.share_history(shown, true).unwrap();
        let shared = world.catalog.runtime().unwrap().block_on(elsewhere);
        assert_eq!(shared, Some(Ok(Durability::Durable)));
        let published = world.catalog.hub_state().borrow().clone();
        world
            .window
            .update(cx, |view, _, cx| {
                view.hub_state_changed(published, cx);
                view.share_history(cx);
            })
            .unwrap();
        settle_hub(&world);
        cx.run_until_parked();
        assert!(
            sharing(&world, cx),
            "painted off, so the press asked for on"
        );
        assert_eq!(world.feedback(cx), None, "which held already");
    }

    /// Two presses before the sheet repaints ask for the same state: the
    /// second finds it held or being written, and is no failure.
    #[gpui::test]
    fn a_second_press_before_the_repaint_is_no_failure(cx: &mut TestAppContext) {
        let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        world
            .window
            .update(cx, |view, _, cx| {
                view.share_history(cx);
                view.share_history(cx);
            })
            .unwrap();
        settle_hub(&world);
        cx.run_until_parked();
        assert!(sharing(&world, cx));
        assert_eq!(world.feedback(cx), None);
    }

    /// While the sheet's own Save waits for its draft, a press of Share
    /// watch history does nothing, as Test does.
    #[gpui::test]
    fn a_press_while_the_sheets_save_waits_does_nothing(cx: &mut TestAppContext) {
        let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        let session = world.hub_session(cx);
        world.activate(cx, SourceFocus::HubSave);
        world.activate(cx, SourceFocus::HubShare);
        let (_, attempt, _) = *world.host.calls.borrow().submitted.last().unwrap();
        world.source_event(
            cx,
            session,
            SourceEvent::HubSubmit {
                attempt,
                address: String::new(),
                token: String::new(),
            },
        );
        world.wait_until(cx, |view| {
            view.source
                .as_ref()
                .is_some_and(|source| source.feedback().is_some())
        });
        settle_hub(&world);
        cx.run_until_parked();
        assert!(!sharing(&world, cx));
    }

    /// A Hub that answers checks and holds every upload open, unanswered:
    /// it says when an upload arrives and when its sender let it go.
    struct HeldUploads {
        address: String,
        arrived: std::sync::mpsc::Receiver<()>,
        closed: std::sync::mpsc::Receiver<()>,
    }

    impl HeldUploads {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let (arrive, arrived) = std::sync::mpsc::channel();
            let (close, closed) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let (arrive, close) = (arrive.clone(), close.clone());
                    std::thread::spawn(move || {
                        let mut head = Vec::new();
                        let mut byte = [0; 1];
                        while !head.ends_with(b"\r\n\r\n")
                            && matches!(stream.read(&mut byte), Ok(1))
                        {
                            head.push(byte[0]);
                        }
                        if head.starts_with(b"GET ") {
                            let (status, headers, body) = ACCEPTED;
                            let _ =
                                stream.write_all(super::response(status, headers, body).as_bytes());
                            return;
                        }
                        let _ = arrive.send(());
                        let _ = stream.read_to_end(&mut Vec::new());
                        let _ = close.send(());
                    });
                }
            });
            Self {
                address,
                arrived,
                closed,
            }
        }
    }

    /// The press that confirms a clear ends an upload in flight at once,
    /// though the clear itself waits its turn behind other work, and none
    /// starts until the clear has finished.
    #[gpui::test]
    fn a_clear_ends_an_upload_in_flight_from_its_press(cx: &mut TestAppContext) {
        use super::DEADLINE;
        let held = HeldUploads::start();
        let world = World::open_ready(cx, |data| {
            save_hub(data, &held.address);
            record_viewing(data);
        });
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        test_connection(&world, cx);
        held.arrived.recv_timeout(DEADLINE).unwrap();

        // Both of the catalog's threads are busy, so the clear's command
        // waits.
        let runtime = world.catalog.runtime().unwrap();
        let (started, busy) = std::sync::mpsc::channel();
        let release: Vec<_> = (0..2)
            .map(|_| {
                let (release, released) = std::sync::mpsc::channel::<()>();
                let started = started.clone();
                runtime.spawn(async move {
                    started.send(()).unwrap();
                    let _ = released.recv();
                });
                release
            })
            .collect();
        for _ in 0..2 {
            busy.recv_timeout(DEADLINE).unwrap();
        }
        let cleared = world.catalog.clear_watch_history().unwrap();
        held.closed
            .recv_timeout(DEADLINE)
            .expect("the upload ends at the press");
        drop(release);
        let cleared = runtime.block_on(async { tokio::time::timeout(DEADLINE, cleared).await });
        assert_eq!(cleared.unwrap(), Ok(true));
    }

    #[gpui::test]
    fn the_control_shows_only_with_a_saved_hub(cx: &mut TestAppContext) {
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), None);
        assert_eq!(world.section(cx), HubSection::Offer);
        assert!(!world.section(cx).shows(SourceFocus::HubShare));
        assert_eq!(world.painted_or_none(cx, SourceFocus::HubShare), None);
        world.activate(cx, SourceFocus::HubShare);
        assert!(!sharing(&world, cx));
        assert_eq!(world.feedback(cx), None);
    }

    /// Only the latest press of Share watch history in a sheet speaks: an
    /// earlier press's failure, answered late, never shows beside the
    /// state a later press made.
    #[gpui::test]
    fn only_the_latest_share_press_speaks(cx: &mut TestAppContext) {
        let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        world
            .window
            .update(cx, |view, _, cx| {
                view.share_history(cx);
                view.share_history(cx);
            })
            .unwrap();
        settle_hub(&world);
        cx.run_until_parked();
        let sheet = world.view(cx, |view| view.source.as_ref().unwrap().sheet);
        let answer = |press, on, shared, cx: &mut TestAppContext| {
            world
                .window
                .update(cx, |view, _, cx| {
                    let hub_press = view.source.as_ref().unwrap().hub_presses;
                    let pressed = SharePress {
                        sheet,
                        press,
                        hub_press,
                        on,
                    };
                    view.share_answered(pressed, shared, cx);
                })
                .unwrap();
            world.feedback(cx)
        };
        assert_eq!(answer(1, true, None, cx), None, "an earlier press");
        assert_eq!(answer(2, true, None, cx), Some(SHARE_FAILED), "the latest");
    }

    /// Off that took effect but may not be kept says so, as Remove does;
    /// On says nothing, since a restart that loses it shows it off.
    #[gpui::test]
    fn an_off_that_may_not_be_kept_says_so(cx: &mut TestAppContext) {
        let fake = Fake::start(ACCEPTED.0, ACCEPTED.1, ACCEPTED.2);
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(&fake.address));
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        let sheet = world.view(cx, |view| view.source.as_ref().unwrap().sheet);
        let uncertain = |on, cx: &mut TestAppContext| {
            world
                .window
                .update(cx, |view, _, cx| {
                    let source = view.source.as_ref().unwrap();
                    let pressed = SharePress {
                        sheet,
                        press: source.share_presses,
                        hub_press: source.hub_presses,
                        on,
                    };
                    view.share_answered(pressed, Some(Durability::Uncertain), cx);
                })
                .unwrap();
            world.feedback(cx)
        };
        assert_eq!(uncertain(true, cx), None);
        assert_eq!(uncertain(false, cx), Some(SHARE_OFF_UNCERTAIN));
    }

    /// No id for this device can be read: none is made up, nothing is
    /// sent, and the line says why.
    #[gpui::test]
    fn the_line_says_when_this_devices_id_cannot_be_read(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let world = World::open_with(cx, FormFactor::Desktop, (1280., 720.), |data| {
            seed_sharing(data, SAVED, None);
            let sync = data.join("private-v1").join("hub-sync-v1.json");
            std::fs::set_permissions(sync, std::fs::Permissions::from_mode(0o644)).unwrap();
        });
        assert!(sharing(&world, cx));
        assert_eq!(share_line(&world, cx), (DEVICE_UNKNOWN.to_owned(), true));
    }

    /// A share's answer arriving after a Remove pressed since says
    /// nothing: the Remove speaks for itself.
    #[gpui::test]
    fn a_share_answer_never_speaks_over_a_later_remove(cx: &mut TestAppContext) {
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        let off = world.view(cx, |view| {
            let source = view.source.as_ref().unwrap();
            SharePress {
                sheet: source.sheet,
                press: source.share_presses,
                hub_press: source.hub_presses,
                on: false,
            }
        });
        world.activate(cx, SourceFocus::HubRemove);
        world.press(cx, ScreenKey::Activate);
        world.wait_until(cx, |view| view.hub.saved().is_none());
        assert_eq!(world.feedback(cx), Some("Hub removed."));
        world
            .window
            .update(cx, |view, _, cx| {
                view.share_answered(off, Some(Durability::Uncertain), cx);
            })
            .unwrap();
        assert_eq!(world.feedback(cx), Some("Hub removed."));
    }

    #[gpui::test]
    fn remove_turns_sharing_off(cx: &mut TestAppContext) {
        let world = World::open(cx, FormFactor::Desktop, (1280., 720.), Some(SAVED));
        world.activate(cx, SourceFocus::HubShare);
        world.wait_until(cx, |view| view.hub.sharing().is_some());
        world.activate(cx, SourceFocus::HubRemove);
        world.press(cx, ScreenKey::Activate);
        world.wait_until(cx, |view| view.hub.saved().is_none());
        assert!(!sharing(&world, cx));
        assert_eq!(world.view(cx, |view| clear_line(&view.hub)), None);
    }
}
