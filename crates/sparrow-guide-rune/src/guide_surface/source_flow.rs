use super::DiagnosticCopy;
use super::drawn::Viewport;
use super::follows_list::{FollowsSection, OpenFollows};
use super::hub_flow::{HubField, HubForm};
use super::{Deadline, Guide, Message, due, guide_view};
use rune::{Key, KeyEvent, Mods, ScrollPos, ScrollSource, TextEdit, Tx};
use sparrow_core::CatalogStatus;
use sparrow_guide_session::{
    catalog::{SourceSaveFailure, refresh_summary},
    safe_source_diagnostics,
};
use sparrow_hub_client::{Durability, HubRemoveError, HubSaveError, HubShareError, HubState};
use sparrow_installed_catalog::{GuideBackdrop, SavedSourceLocations, WatchHistoryState};
use sparrow_tv_guide::setup::{CatalogProgress, DraftView, SetupField, SetupMessage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceFocus {
    #[default]
    Close,
    Backdrop,
    Ambient,
    ClearHistory,
    SeeFollows,
    HubSetUp,
    HubTest,
    HubRemove,
    HubShare,
    HubAddress,
    HubToken,
    HubSave,
    Update,
    Refresh,
    Diagnostics,
    DiagnosticText,
    CopyDiagnostics,
    M3u,
    Epg,
    Save,
}

impl SourceFocus {
    /// A control that acts only on a second press.
    const fn confirms(self) -> bool {
        matches!(self, Self::ClearHistory | Self::HubRemove)
    }
}

/// A text field of the sheet or of Setup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditField {
    Source(SetupField),
    Hub(HubField),
}

impl From<SetupField> for EditField {
    fn from(field: SetupField) -> Self {
        Self::Source(field)
    }
}

/// How an edit ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditEnd {
    /// Enter, or Next on a remote's keyboard.
    Entered,
    /// A press elsewhere, Tab, or lost focus.
    Left,
    /// Escape, or the sheet closing.
    Dropped,
}

impl EditEnd {
    /// Whether `field` keeps what was typed. Leaving a Hub field keeps it: if
    /// it went, an address left out would send the token to the saved Hub.
    const fn keeps(self, field: EditField) -> bool {
        match self {
            Self::Entered => true,
            Self::Left => matches!(field, EditField::Hub(_)),
            Self::Dropped => false,
        }
    }
}

/// The first press of a control that confirms. Each press has its own number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Confirmation {
    control: SourceFocus,
    press: u64,
}

/// What the Watch history control shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClearHistoryControl {
    /// Watch History has not been read yet.
    Loading,
    Ready,
    /// The first press armed it; a second press clears.
    Armed,
    /// This build cannot read Watch History.
    Off,
}

impl ClearHistoryControl {
    pub(crate) const fn enabled(self) -> bool {
        matches!(self, Self::Ready | Self::Armed)
    }
}

const CLEAR_FAILED: &str = "Couldn’t clear watch history.";
/// How long the first press of a control that confirms counts.
const CONFIRM: f64 = 4.;

#[derive(Default)]
pub(crate) struct Sheet {
    pub focus: SourceFocus,

    pub refreshing: bool,
    pub diagnostics: Option<String>,
    pub copy: DiagnosticCopy,
    pub feedback: Option<&'static str>,
    pub hub: HubForm,
    /// The list of Follows, while it is open in the sheet's place.
    pub(super) follows: Option<OpenFollows>,
    armed: Deadline<Confirmation>,
    /// The field a failed Save points at, while an editor still holds focus.
    pub(super) waiting: Option<SourceFocus>,
    view: Viewport,
}

impl Sheet {
    pub(crate) fn armed(&self, control: SourceFocus) -> bool {
        self.armed
            .is_some_and(|(armed, _)| armed.control == control)
    }

    /// Ends a first press, and reports whether there was one.
    pub(super) fn disarm(&mut self) -> bool {
        self.armed.take().is_some()
    }

    /// Ends `confirmation`, if it is still the one armed.
    pub(super) fn end(&mut self, confirmation: Confirmation) -> bool {
        let armed = self.armed.map(|(armed, _)| armed);
        armed == Some(confirmation) && self.disarm()
    }

    /// The element to scroll to for `focus`. A control comes with the line
    /// that says what it does, and a Hub field with the one that says why its Save failed.
    pub(super) fn reveal(&self, focus: SourceFocus, hub: &HubState) -> String {
        match focus {
            SourceFocus::DiagnosticText => "diagnostics-body".into(),
            SourceFocus::ClearHistory
            | SourceFocus::SeeFollows
            | SourceFocus::HubShare
            | SourceFocus::HubSave => {
                format!("reveal-{focus:?}")
            }
            SourceFocus::HubAddress | SourceFocus::HubToken if self.hub.failure.is_some() => {
                format!("reveal-{focus:?}")
            }
            _ => guide_view::sources::control_key(focus, hub),
        }
    }
}

async fn preference_saved(result: Option<tokio::sync::oneshot::Receiver<bool>>) -> bool {
    match result {
        Some(receipt) => receipt.await.unwrap_or(false),
        None => false,
    }
}

#[derive(Default)]
pub(crate) struct SourceFlow {
    pub(super) session: u64,
    sequence: u64,
    pub sheet: Option<Sheet>,
    m3u: String,
    epg: String,
    reading: bool,
    pub saving: bool,
    pub editor: Option<(EditField, TextEdit)>,
    pending_backdrop: Option<(u64, GuideBackdrop)>,
    pending_ambient: Option<(u64, bool)>,
}
impl SourceFlow {
    fn reset(&mut self) {
        self.session += 1;
        self.sheet = None;
        self.editor = None;
        self.m3u = String::new();
        self.epg = String::new();
        self.reading = false;
        self.saving = false;
    }
    pub(crate) fn draft(&self) -> DraftView {
        DraftView {
            has_m3u: !self.m3u.is_empty(),
            has_epg: !self.epg.is_empty(),
            busy: self.reading || self.saving || self.editor.is_some(),
        }
    }
    /// Closes the open editor if `closes` names its field. Focus goes to the
    /// field that waited for it, so a later edit finds nothing left to hand on.
    pub(super) fn close_editor(
        &mut self,
        closes: impl FnOnce(EditField) -> bool,
    ) -> Option<(EditField, TextEdit)> {
        let closed = self.editor.take_if(|(field, _)| closes(*field))?;
        if let Some(sheet) = &mut self.sheet
            && let Some(field) = sheet.waiting.take()
        {
            sheet.focus = field;
        }
        Some(closed)
    }
    pub(super) const fn editing_hub(&self) -> bool {
        matches!(self.editor, Some((EditField::Hub(_), _)))
    }
    /// Whether `field` holds text.
    pub(crate) fn holds(&self, field: EditField) -> bool {
        match field {
            EditField::Source(field) => self.draft().has(field),
            EditField::Hub(field) => self
                .sheet
                .as_ref()
                .is_some_and(|sheet| !sheet.hub.text(field).is_empty()),
        }
    }
    pub(super) fn field(&mut self, field: SetupField) -> &mut String {
        match field {
            SetupField::M3u => &mut self.m3u,
            SetupField::Epg => &mut self.epg,
        }
    }
}
pub(crate) enum SourceResult {
    HistoryCleared(bool),
    Seed(Result<Option<SavedSourceLocations>, ()>),
    Saved(Result<CatalogStatus, SourceSaveFailure>),
    Refreshed(&'static str),
    Retry(Option<CatalogProgress>),
    Backdrop(u64, bool),
    Ambient(u64, bool),
    HubSaved(u64, Result<Durability, Option<HubSaveError>>),
    HubRemoved(u64, Result<Durability, Option<HubRemoveError>>),
    HubShared {
        press: u64,
        on: bool,
        shared: Result<Durability, Option<HubShareError>>,
    },
}

impl Guide {
    /// What the sheet brings into view when it changes: the focus, why a Hub
    /// Save failed, and where the Hub section is, which the lines above it move
    /// with what is below. Nothing while the list of Follows is drawn in its
    /// place.
    pub(super) fn sheet_points_at(&self) -> Option<(SourceFocus, Option<&'static str>, f32)> {
        let sheet = (self.source.sheet.as_ref()).filter(|sheet| sheet.follows.is_none())?;
        let shared = self.hub.sharing().is_some();
        let follows = FollowsSection::of(&self.follows, &self.hub);
        let [hub, _] = (self.layout).confirming_row(SourceFocus::HubRemove, shared, follows);
        Some((sheet.focus, sheet.hub.failure, hub))
    }

    /// Apply the host updater's publication. Revision zero is an unversioned snapshot.
    pub(crate) fn set_update_snapshot(
        &mut self,
        snapshot: sparrow_guide_session::UpdateSnapshot,
    ) -> bool {
        if (snapshot.revision > 0 && snapshot.revision < self.update.revision)
            || snapshot == self.update
        {
            return false;
        }
        self.update = snapshot;
        self.place_toolbars();
        if !self.update.enabled()
            && let Some(sheet) = &mut self.source.sheet
            && sheet.focus == SourceFocus::Update
        {
            sheet.focus = SourceFocus::Ambient;
        }
        true
    }

    pub(crate) fn open_sources(&mut self) {
        self.source.reset();
        self.source.sheet = Some(Sheet::default());
        self.hover = None;
    }
    pub(super) fn open_sources_on_update(&mut self) {
        self.open_sources();
        if let Some(sheet) = &mut self.source.sheet {
            sheet.focus = SourceFocus::Update;
        }
    }
    pub(crate) fn close_sources(&mut self, tx: &mut Tx) {
        self.source.reset();
        tx.blur();
        self.sync(tx.clock());
    }
    pub(crate) fn backdrop(&self) -> GuideBackdrop {
        self.source
            .pending_backdrop
            .map_or_else(|| self.catalog.backdrop(), |(_, value)| value)
    }
    pub(crate) fn ambient_light(&self) -> bool {
        self.source
            .pending_ambient
            .map_or_else(|| self.catalog.ambient_light(), |(_, value)| value)
    }
    /// Enabled once Watch History loaded, whatever its record count: an open
    /// viewing's checkpoint can exist before any record closes.
    pub(crate) fn clear_history_control(&self) -> ClearHistoryControl {
        match &self.watch_history {
            WatchHistoryState::Loading => ClearHistoryControl::Loading,
            WatchHistoryState::Off => ClearHistoryControl::Off,
            WatchHistoryState::Ready(_) => match &self.source.sheet {
                Some(sheet) if sheet.armed(SourceFocus::ClearHistory) => ClearHistoryControl::Armed,
                _ => ClearHistoryControl::Ready,
            },
        }
    }
    /// Ends a first press. What ends it may be input that nothing handles, after
    /// which Rune draws nothing, so the control asks for its own redraw.
    pub(crate) fn disarm_confirmation(&mut self) {
        if self.source.sheet.as_mut().is_some_and(Sheet::disarm) {
            self.sender.send(Message::Redraw);
        }
    }
    pub(super) fn poll_sources(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.source
            .sheet
            .as_mut()
            .is_some_and(|sheet| due(&mut sheet.armed, clock, tx).is_some())
    }
    /// Sees every key before the Guide does: any but a plain Enter ends a first
    /// press, and only a plain Enter acts on a control that confirms. Returns
    /// whether the key was a modified Enter on one.
    pub(super) fn confirmation_key(&mut self, event: &KeyEvent) -> bool {
        if event.key == Key::Enter && event.mods == Mods::NONE {
            return false;
        }
        self.disarm_confirmation();
        event.key == Key::Enter
            && self
                .source
                .sheet
                .as_ref()
                .is_some_and(|sheet| sheet.focus.confirms())
    }
    /// Follows the sheet's scroll. The armed control may leave the view, so the
    /// viewer moving it at all ends a first press.
    pub(crate) fn sheet_scrolled(&self) -> impl Fn(ScrollPos) + 'static {
        let view = self.source.sheet.as_ref().map(|s| s.view.clone());
        // This hears of a scroll after the press that may come next, so it
        // names the confirmation it was drawn with.
        let armed = (self.source.sheet.as_ref())
            .and_then(|sheet| sheet.armed)
            .map(|(armed, _)| (armed, self.sender.clone()));
        move |at| {
            let moved = view.as_ref().is_some_and(|view| view.scrolled(at));
            // Rune moves the offset too: to a control it was asked to reveal,
            // then to a whole device pixel, and back inside a shorter sheet.
            // None of that is the viewer leaving the control.
            let by_viewer = matches!(
                at.source,
                ScrollSource::Direct | ScrollSource::Momentum | ScrollSource::EdgeReturn
            );
            if moved
                && by_viewer
                && let Some((armed, sender)) = &armed
            {
                sender.send(Message::Scrolled(*armed));
            }
        }
    }
    fn clear_watch_history(&mut self) {
        let Some(cleared) = self.catalog.clear_watch_history() else {
            if let Some(sheet) = &mut self.source.sheet {
                sheet.feedback = Some(CLEAR_FAILED);
            }
            return;
        };
        self.source_task(
            async move { SourceResult::HistoryCleared(cleared.await.unwrap_or(false)) },
        );
    }
    /// Opens the editor on `field`, unless its form is being saved.
    pub(crate) fn source_edit(&mut self, field: impl Into<EditField>, tx: &mut Tx) {
        let field = field.into();
        if self.source.editor.is_some() {
            return;
        }
        let edit = match field {
            EditField::Source(_) if self.source.draft().busy => return,
            EditField::Source(field) => TextEdit::new(self.source.field(field).as_str()).secure(),
            EditField::Hub(field) => {
                let Some(sheet) = self.source.sheet.as_mut().filter(|s| !s.hub.saving()) else {
                    return;
                };
                sheet.hub.edit_begins(field, &self.hub);
                let edit = TextEdit::new(sheet.hub.text(field));
                match field {
                    // Shown while it is typed, so the viewer can check it.
                    HubField::Address => edit,
                    HubField::Token => edit.secure(),
                }
            }
        };
        self.source.editor = Some((field, edit));
        tx.focus_when_shown("source-editor", false);
    }
    pub(crate) fn finish_edit(&mut self, end: EditEnd, tx: &mut Tx) {
        let sheet = self.source.sheet.as_ref();
        let handed_on = sheet.is_some_and(|sheet| sheet.waiting.is_some());
        let Some((field, edit)) = self.source.close_editor(|_| true) else {
            return;
        };
        if end.keeps(field) {
            match field {
                EditField::Source(field) => {
                    *self.source.field(field) = edit.text.trim().to_owned();
                    if let Some(sheet) = &mut self.source.sheet {
                        sheet.feedback = None;
                    }
                    if let Some(setup) = &mut self.setup {
                        setup.field_committed(field, self.source.draft());
                    }
                }
                EditField::Hub(field) => {
                    if let Some(sheet) = &mut self.source.sheet {
                        let text = edit.text.clone();
                        sheet.hub.commit(field, text, self.hub.saved());
                    }
                }
            }
        }
        // The Hub form may have been shown only for its editor.
        self.reconcile_hub_focus();
        if handed_on {
            self.reveal_focused_source(tx);
        }
        tx.blur();
        self.sync(tx.clock());
    }
    /// Focuses the field a failed Save asks to change. An open editor keeps
    /// focus until it closes.
    pub(super) fn point_at(&mut self, field: SourceFocus) {
        let editing = self.source.editor.is_some();
        if let Some(sheet) = &mut self.source.sheet {
            if editing {
                sheet.waiting = Some(field);
            } else {
                sheet.focus = field;
            }
        }
    }
    pub(super) fn reveal_focused_source(&self, tx: &mut Tx) {
        if let Some(sheet) = &self.source.sheet {
            tx.instant();
            tx.scroll_into_view(sheet.reveal(sheet.focus, &self.hub));
        }
    }
    pub(super) fn source_task(&self, task: impl Future<Output = SourceResult> + Send + 'static) {
        let session = self.source.session;
        self.deliver(async move { Some(Message::Source(session, task.await)) });
    }
    pub(super) fn seed_setup(&mut self) {
        self.source.reset();
        if let Some(read) = self.catalog.saved_source_locations() {
            self.source.reading = true;
            self.source_task(async move { SourceResult::Seed(read.await.unwrap_or(Err(()))) });
        } else if let Some(setup) = &mut self.setup {
            setup.show_message(SetupMessage::SavedAddressesUnavailable);
        }
    }
    pub(super) fn save_sources(&mut self, include_epg: bool) {
        let source = &mut self.source;
        if source.draft().busy {
            return;
        }
        source.saving = true;
        if let Some(setup) = &mut self.setup {
            setup.save_started();
        }
        if let Some(sheet) = &mut source.sheet {
            sheet.feedback = None;
        }
        let epg = (include_epg && !source.epg.is_empty()).then(|| source.epg.clone());
        let save = self.catalog.save_sources(source.m3u.clone(), epg);
        self.source_task(async move {
            SourceResult::Saved(match save {
                Some(save) => save.await.unwrap_or(Err(SourceSaveFailure::Unavailable)),
                None => Err(SourceSaveFailure::Unavailable),
            })
        });
    }
    pub(super) fn retry_setup(&mut self) {
        let Some(setup) = &mut self.setup else { return };
        if let Some(refresh) = self.catalog.refresh_now() {
            setup.retry_started();
            self.source_task(async move {
                SourceResult::Retry(
                    refresh
                        .await
                        .ok()
                        .map(|report| CatalogProgress::from_status(report.status())),
                )
            });
        } else {
            setup.show_message(SetupMessage::RetryUnavailable);
        }
    }
    pub(super) fn source_result(&mut self, session: u64, result: SourceResult) -> bool {
        let current = self.source.session == session;
        let source = &mut self.source;
        match result {
            SourceResult::Backdrop(id, ok)
                if source.pending_backdrop.is_some_and(|p| p.0 == id) =>
            {
                source.pending_backdrop = None;
                if !ok
                    && current
                    && let Some(sheet) = &mut source.sheet
                {
                    sheet.feedback = Some("Couldn’t save backdrop.");
                }
                return !ok;
            }
            SourceResult::Ambient(id, ok) if source.pending_ambient.is_some_and(|p| p.0 == id) => {
                source.pending_ambient = None;
                if !ok
                    && current
                    && let Some(sheet) = &mut source.sheet
                {
                    sheet.feedback = Some("Couldn’t save ambient light.");
                }
                return !ok;
            }
            SourceResult::Saved(result) => {
                if result.is_ok() {
                    self.screen.clear_group_selection();
                }
                if !current {
                    return result.is_ok();
                }
                source.saving = false;
                if let Some(setup) = &mut self.setup {
                    match result {
                        Ok(status) => {
                            source.reset();
                            setup.save_succeeded(
                                CatalogProgress::from_status(&status),
                                status.generation(),
                            );
                        }
                        Err(failure) => setup.save_failed(match failure {
                            SourceSaveFailure::M3u => SetupMessage::InvalidM3u,
                            SourceSaveFailure::Epg => SetupMessage::InvalidEpg,
                            SourceSaveFailure::Unavailable => SetupMessage::SaveFailed,
                        }),
                    }
                } else if let Some(sheet) = &mut source.sheet {
                    let mut field = None;
                    match result {
                        Ok(_) => {
                            // The Hub form keeps what is typed in it.
                            source.m3u.clear();
                            source.epg.clear();
                            sheet.feedback = Some("Sources saved.");
                        }
                        Err(reason) => {
                            sheet.feedback = Some(match reason {
                                SourceSaveFailure::M3u => {
                                    field = Some(SourceFocus::M3u);
                                    "Enter a valid channel source URL."
                                }
                                SourceSaveFailure::Epg => {
                                    field = Some(SourceFocus::Epg);
                                    "Enter a valid Programme Guide URL."
                                }
                                SourceSaveFailure::Unavailable => "Couldn’t save sources.",
                            });
                        }
                    }
                    if let Some(field) = field {
                        self.point_at(field);
                    }
                }
            }
            SourceResult::Seed(result) if current && source.reading => {
                source.reading = false;
                let Some(setup) = &mut self.setup else {
                    return false;
                };
                match result {
                    Ok(Some(seed)) => {
                        let (m3u, epg) = seed.into_locations();
                        source.m3u = m3u;
                        source.epg = epg.unwrap_or_default();
                    }
                    Err(()) => setup.show_message(SetupMessage::SavedAddressesUnavailable),
                    _ => {}
                }
                setup.draft_opened(source.draft());
            }
            SourceResult::Retry(progress) if current => {
                let Some(setup) = &mut self.setup else {
                    return false;
                };
                setup.retry_finished(
                    progress
                        .or_else(|| {
                            self.catalog
                                .status()
                                .as_deref()
                                .map(CatalogProgress::from_status)
                        })
                        .unwrap_or(CatalogProgress::Loading),
                );
            }
            SourceResult::HistoryCleared(cleared) if current => {
                let Some(sheet) = &mut source.sheet else {
                    return false;
                };
                sheet.feedback = Some(if cleared {
                    "Watch history cleared."
                } else {
                    CLEAR_FAILED
                });
            }
            SourceResult::Refreshed(feedback) if current => {
                let Some(sheet) = &mut source.sheet else {
                    return false;
                };
                sheet.refreshing = false;
                sheet.feedback = Some(feedback);
            }
            SourceResult::HubSaved(press, result) if current => {
                return self.hub_saved(press, result);
            }
            SourceResult::HubRemoved(press, removed) if current => {
                return self.hub_removed(press, removed);
            }
            SourceResult::HubShared { press, on, shared } if current => {
                return self.hub_shared(press, on, shared);
            }
            _ => return false,
        }
        true
    }
    pub(super) fn sheet_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        use SourceFocus::*;
        if self.open_list().is_some() {
            return self.follows_key(key, tx);
        }
        let follows = FollowsSection::of(&self.follows, &self.hub);
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        let focus = sheet.focus;
        match key {
            Key::Escape if !tx.key_repeat() => self.close_sources(tx),
            Key::Enter if focus.confirms() && !tx.key_repeat() => {
                let shared = self.hub.sharing().is_some();
                let row = self.layout.confirming_row(focus, shared, follows);
                if !sheet.view.holds(row) {
                    // The viewer has to see the confirmation a key answers, so a
                    // control that was scrolled away comes back first.
                    self.reveal_focused_source(tx);
                    return true;
                }
                return self.source_action(focus, false, tx);
            }
            Key::Enter if !tx.key_repeat() => return self.source_action(focus, false, tx),
            Key::Left | Key::Right if matches!(focus, Backdrop | Ambient) => {
                return self.source_action(focus, *key == Key::Left, tx);
            }
            Key::Right if focus == HubTest && self.layout.hub_actions_paired() => {
                sheet.focus = HubRemove;
            }
            Key::Left if focus == HubRemove && self.layout.hub_actions_paired() => {
                sheet.focus = HubTest;
            }
            Key::Up | Key::Down => {
                let history = self.clear_history_control().enabled();
                let hub = self.hub_section();
                // Remove shares Test's row when they are side by side.
                let paired = self.layout.hub_actions_paired();
                let row = if paired && focus == HubRemove {
                    HubTest
                } else {
                    focus
                };
                let Some(sheet) = &mut self.source.sheet else {
                    return false;
                };
                let status = &self.status;
                let expanded = sheet.diagnostics.is_some();
                let order = [
                    Close,
                    Backdrop,
                    Ambient,
                    ClearHistory,
                    SeeFollows,
                    HubSetUp,
                    HubTest,
                    HubRemove,
                    HubShare,
                    HubAddress,
                    HubToken,
                    HubSave,
                    Update,
                    Refresh,
                    Diagnostics,
                    DiagnosticText,
                    CopyDiagnostics,
                    M3u,
                    Epg,
                    Save,
                ];
                let mut controls = order.into_iter().filter(|item| match item {
                    ClearHistory => history,
                    SeeFollows => follows.opens(),
                    HubRemove if paired => false,
                    Update => self.update.enabled(),
                    Refresh => status
                        .as_ref()
                        .is_some_and(|s| s.configuration().is_configured()),
                    Diagnostics => status.is_some(),
                    DiagnosticText | CopyDiagnostics => expanded,
                    item => hub.shows(*item),
                });
                let target = if *key == Key::Down {
                    controls.position(|c| c == row);
                    controls.next()
                } else {
                    let mut controls = controls.rev();
                    controls.position(|c| c == row);
                    controls.next()
                };
                let Some(target) = target else { return false };
                sheet.focus = target;
                self.reveal_focused_source(tx);
            }
            _ => return false,
        }
        true
    }
    pub(crate) fn source_action(
        &mut self,
        focus: SourceFocus,
        previous: bool,
        tx: &mut Tx,
    ) -> bool {
        use SourceFocus::*;
        if self.source.editor.is_some() {
            // The viewer chose where focus goes.
            if let Some(sheet) = &mut self.source.sheet {
                sheet.waiting = None;
            }
            let end = match focus {
                Close => EditEnd::Dropped,
                _ => EditEnd::Left,
            };
            self.finish_edit(end, tx);
        }
        let hub = self.hub_section();
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        // A Hub form shown only for its editor just gave way.
        if !hub.shows(focus) {
            return true;
        }
        sheet.focus = focus;
        let confirmed = sheet
            .armed
            .take()
            .is_some_and(|(armed, until)| armed.control == focus && tx.clock() < until);
        self.source.sequence += 1;
        let id = self.source.sequence;
        let confirmation = Confirmation {
            control: focus,
            press: id,
        };
        match focus {
            Close => self.close_sources(tx),
            Backdrop => {
                use GuideBackdrop::*;
                sheet.feedback = None;
                let choice = match (self.backdrop(), previous) {
                    (Flat, false) | (ChannelTint, true) => NordicGradient,
                    (NordicGradient, false) | (AuroraDrift, true) => ChannelTint,
                    (ChannelTint, false) | (Flat, true) => AuroraDrift,
                    (AuroraDrift, false) | (NordicGradient, true) => Flat,
                };
                let saved = self.catalog.save_backdrop(choice);
                self.source.pending_backdrop = Some((id, choice));
                self.source_task(async move {
                    SourceResult::Backdrop(id, preference_saved(saved).await)
                });
            }
            Ambient => {
                sheet.feedback = None;
                let enabled = !self.ambient_light();
                let saved = self.catalog.set_ambient_light(enabled);
                self.source.pending_ambient = Some((id, enabled));
                self.source_task(async move {
                    SourceResult::Ambient(id, preference_saved(saved).await)
                });
            }
            ClearHistory => {
                sheet.feedback = None;
                if confirmed {
                    self.clear_watch_history();
                } else {
                    sheet.armed = Some((confirmation, tx.clock() + CONFIRM));
                }
            }
            SeeFollows => self.open_follows(id, tx.clock()),
            HubSetUp => {
                self.reveal_hub_form();
                self.reveal_focused_source(tx);
            }
            HubTest => self.test_hub(),
            HubRemove => {
                sheet.feedback = None;
                if confirmed {
                    self.remove_hub(id);
                } else {
                    sheet.armed = Some((confirmation, tx.clock() + CONFIRM));
                }
            }
            HubShare => self.share_history(id),
            HubAddress => self.source_edit(EditField::Hub(HubField::Address), tx),
            HubToken => self.source_edit(EditField::Hub(HubField::Token), tx),
            HubSave if !sheet.hub.saving() => self.save_hub(id),
            Update => {
                use crate::UpdateCommand;
                use sparrow_guide_session::UpdatePhase::*;
                return self.update_command(match self.update.phase {
                    Idle | UpToDate | Failed { version: None, .. } => {
                        UpdateCommand::Check { manual: true }
                    }
                    Available { .. }
                    | Failed {
                        version: Some(_), ..
                    } => UpdateCommand::Start,
                    Downloading { .. } => UpdateCommand::Cancel,
                    ReadyToRestart { .. } | ReadyToInstall { .. } | PermissionRequired { .. } => {
                        UpdateCommand::Finish
                    }
                    Disabled | Checking | Installing { .. } => return false,
                });
            }
            Refresh if !sheet.refreshing => {
                let Some(refresh) = self.catalog.refresh_now() else {
                    sheet.feedback = Some("Couldn’t refresh sources.");
                    return true;
                };
                sheet.refreshing = true;
                sheet.feedback = None;
                self.source_task(async move {
                    SourceResult::Refreshed(
                        refresh.await.map_or("Couldn’t refresh sources.", |report| {
                            refresh_summary(&report)
                        }),
                    )
                });
            }
            Diagnostics => {
                if sheet.diagnostics.take().is_none() {
                    let home = self.home.diagnostics();
                    sheet.diagnostics = self.status.as_ref().map(|status| {
                        safe_source_diagnostics(
                            status,
                            self.screen.families().len(),
                            self.screen.group_roster().len(),
                            home.followed,
                            self.catalog.follows_diagnostics(),
                            self.catalog.hub_diagnostics(home.sports),
                        )
                    });
                }
                sheet.copy = DiagnosticCopy::Ready;
            }
            CopyDiagnostics if !matches!(sheet.copy, DiagnosticCopy::Pending(_)) => {
                let Some(text) = sheet.diagnostics.as_ref() else {
                    return false;
                };
                sheet.copy = DiagnosticCopy::Pending(id);
                tx.copy_then(text.clone(), move |s: &mut Guide, result, _| {
                    if let Some(sheet) = &mut s.source.sheet
                        && sheet.copy == DiagnosticCopy::Pending(id)
                    {
                        sheet.copy = if result.is_ok() {
                            DiagnosticCopy::Copied
                        } else {
                            DiagnosticCopy::Failed
                        };
                    }
                });
            }
            M3u | Epg if !self.source.saving => self.source_edit(
                if focus == M3u {
                    SetupField::M3u
                } else {
                    SetupField::Epg
                },
                tx,
            ),
            Save if !self.source.saving => {
                if self.source.m3u.is_empty() {
                    sheet.focus = M3u;
                    sheet.feedback = Some("Enter the channel source.");
                    self.reveal_focused_source(tx);
                } else {
                    self.save_sources(true);
                }
            }
            _ => return false,
        }
        self.sync(tx.clock());
        true
    }
}
