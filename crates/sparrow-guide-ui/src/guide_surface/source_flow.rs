use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use chrono::{DateTime, SecondsFormat, Utc};
use gpui::{Context, Div, Task, Window};
use sparrow_core::{
    CatalogGeneration, CatalogStatus, EpgFailureKind, M3uFailureKind, SafeFailure,
    SnapshotOperation, SnapshotRecoveryReason, SourceAccessError, SourceKind, SourceReadError,
    SourceState, StoreError,
};

use sparrow_tv_guide::{
    guide_screen::ScreenKey,
    now_focus::Direction,
    setup::{CatalogProgress, DraftView, SetupField, SetupMessage},
};

use super::{
    FollowsDiagnostics, GuideSurface, HubDiagnostics,
    follows_ui::FollowsSlot,
    hub_flow::{self, HubDraft},
};
use sparrow_hub_client::{HubRevision, HubState};
use sparrow_installed_catalog::{FollowsState, SavedSourceLocations, WatchHistoryState};

use crate::{
    ClipboardTarget, DraftField, DraftForm, DraftStatus, FieldEdit, SourceEvent,
    catalog::{self, SourceSaveFailure},
    guide_view::{
        self, ClearHistoryControl, FollowsSection, HubSection, SheetContent, SourceFocus,
        SourcePanel,
    },
};

const SOURCE_OPEN_FAILED: &str = "Couldn’t open Source Configuration.";
const CLEAR_FAILED: &str = "Couldn’t clear watch history.";
/// How long a first press keeps a control that confirms armed: Clear watch
/// history or Remove Hub.
pub(super) const CLEAR_CONFIRM: Duration = Duration::from_secs(4);
/// Where the draft is shown. Both use one Activity draft session.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Presentation {
    Sheet,
    Setup,
}

/// Setup prefills its draft from the saved Source Configuration.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Seed {
    Off,
    /// The saved locations are being read for this session.
    Reading,
    /// The Activity was handed the saved locations; presence applies on Begun.
    Sent {
        has_m3u: bool,
        has_epg: bool,
    },
}

pub(super) struct SourceFlow {
    /// Names the sheet or Setup for the callbacks it starts: its first
    /// Source draft's session, kept when the draft is renewed.
    pub(super) sheet: u64,
    pub(super) presentation: Presentation,
    pub(super) draft: SourceDraft,
    pub(super) focus: SourceFocus,
    /// Where the wheel or a drag scrolled the sheet; arrows follow focus again.
    pub(super) scroll: Option<f32>,
    /// An edit or a clear the Activity has yet to report on, in either draft.
    pub(super) request: Option<FieldRequest>,
    refreshing: bool,
    pub(super) diagnostics: Option<String>,
    copy_attempt: u64,
    copy: DiagnosticCopy,
    /// What the sheet reports. Only its methods change it.
    feedback: Feedback,
    /// The control a first press armed.
    armed: Option<Armed>,
    /// Set while a pointer or touch press on a control is handled.
    pointer_press: bool,
    /// The Hub revision the sheet last painted. A Save is pressed on the
    /// settings shown, not on a state that has not reached the screen.
    pub(super) hub_painted: Cell<HubRevision>,
    /// Whether the sheet last painted Share watch history on: a press asks
    /// for the other, whatever reached the Hub's state since.
    pub(super) sharing_painted: Cell<bool>,
    /// Counts Save and Remove presses on the Hub in this sheet, so a
    /// removal that finishes after a later press leaves that press alone.
    pub(super) hub_presses: u64,
    /// Counts presses of Share watch history in this sheet, so only the
    /// latest one's answer speaks.
    pub(super) share_presses: u64,
    /// The Hub form's own draft. Only the sheet has one.
    pub(super) hub: HubSlot,
    /// The list of Follows, while it is open over the sheet.
    pub(super) follows: FollowsSlot,
}

/// Where the sheet keeps its Hub draft. Only [`GuideSurface::set_hub_draft`]
/// installs or drops one, and focus is reconciled with the section then.
pub(super) struct HubSlot(Option<HubDraft>);

impl HubSlot {
    pub(super) const fn get(&self) -> Option<&HubDraft> {
        self.0.as_ref()
    }

    pub(super) const fn get_mut(&mut self) -> Option<&mut HubDraft> {
        self.0.as_mut()
    }
}

/// What the sheet reports: one line, with the form whose failure it is,
/// and apart from it, for each form, that its draft could not be opened.
/// A line never ends another form's open failure; that ends only when the
/// form's draft opens, or with the sheet.
#[derive(Clone, Copy, Default)]
struct Feedback {
    line: Option<Line>,
    /// "Couldn't open …", by [`form_slot`], until that form's draft opens.
    unopened: [Option<&'static str>; 2],
}

#[derive(Clone, Copy)]
struct Line {
    text: &'static str,
    /// The form whose Save, or the draft it hands over, failed.
    failed: Option<DraftForm>,
}

const fn form_slot(form: DraftForm) -> usize {
    match form {
        DraftForm::Sources => 0,
        DraftForm::Hub => 1,
    }
}

impl Feedback {
    /// Whether the line is a Hub Save's failure, drawn in the Hub section.
    fn line_in_hub_section(&self) -> bool {
        self.line
            .is_some_and(|line| line.failed == Some(DraftForm::Hub))
    }

    fn first_unopened(&self) -> Option<&'static str> {
        self.unopened.into_iter().flatten().next()
    }

    /// What a new draft session of the same sheet keeps: the line, with
    /// its form. Whether a draft opens belongs to the session asking.
    const fn carried_over(self) -> Self {
        Self {
            line: self.line,
            unopened: [None; 2],
        }
    }
}

/// The Source form's native draft. A Sources save renews this and nothing
/// else, so the Hub form, an editor open on it and focus stay as they are.
pub(super) struct SourceDraft {
    pub(super) session: u64,
    seed: Seed,
    ready: bool,
    has_m3u: bool,
    has_epg: bool,
    next_attempt: u64,
    pending: Option<SourceSave>,
}

impl SourceDraft {
    const fn new(session: u64, seed: Seed) -> Self {
        Self {
            session,
            seed,
            ready: false,
            has_m3u: false,
            has_epg: false,
            next_attempt: 0,
            pending: None,
        }
    }
}

/// A control that [`SourceFocus::confirms`], after its first press.
struct Armed {
    control: SourceFocus,
    /// When the first press stops counting.
    deadline: Instant,
    /// Returns the control's label then.
    _label: Task<()>,
}

/// A field operation waiting for the Activity's field event.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum FieldRequest {
    /// An open editor, with the field a failed Save points at: an editor
    /// keeps focus until it closes, and focus moves there then.
    Edit(u64, DraftField, Option<SourceFocus>),
    Clear(u64, DraftField),
}

impl FieldRequest {
    pub(super) fn matches(self, generation: u64, field: DraftField) -> bool {
        match self {
            Self::Edit(pending, requested, _) | Self::Clear(pending, requested) => {
                pending == generation && requested == field
            }
        }
    }

    /// The focus waiting for this edit to end.
    pub(super) const fn waiting(self) -> Option<SourceFocus> {
        match self {
            Self::Edit(_, _, waiting) => waiting,
            Self::Clear(..) => None,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SourceSave {
    Request { attempt: u64, include_epg: bool },
    Admitted(u64),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DiagnosticCopy {
    Ready,
    Pending(u64),
    Copied,
    Failed,
}

impl DiagnosticCopy {
    const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Copy diagnostics",
            Self::Pending(_) => "Copying…",
            Self::Copied => "Copied",
            Self::Failed => "Clipboard unavailable",
        }
    }
}

impl SourceFlow {
    /// Enabled once Watch History loaded, whatever its record count: an open
    /// viewing's checkpoint can exist before any record closes.
    pub(super) fn clear_control(&self, history: &WatchHistoryState) -> ClearHistoryControl {
        match history {
            WatchHistoryState::Loading => ClearHistoryControl::Loading,
            WatchHistoryState::Off => ClearHistoryControl::Off,
            WatchHistoryState::Ready(_) if self.armed(SourceFocus::ClearHistory) => {
                ClearHistoryControl::Armed
            }
            WatchHistoryState::Ready(_) => ClearHistoryControl::Ready,
        }
    }

    pub(super) fn armed(&self, control: SourceFocus) -> bool {
        self.armed
            .as_ref()
            .is_some_and(|armed| armed.control == control)
    }

    pub(super) fn editing(&self) -> bool {
        matches!(self.request, Some(FieldRequest::Edit(..)))
    }

    /// What sizes the sheet's content.
    pub(super) fn content<'a>(
        &'a self,
        hub: &HubState,
        follows: &FollowsState,
    ) -> SheetContent<'a> {
        SheetContent {
            diagnostics: self.diagnostics.as_deref(),
            hub: self.hub_section(hub),
            hub_failure: self.hub_failure().is_some(),
            history_shared: hub.sharing().is_some(),
            follows: FollowsSection::of(follows, hub),
        }
    }

    /// The message the sheet shows, wherever it is drawn: the line, or
    /// else that a draft could not be opened.
    #[cfg(test)]
    pub(super) fn feedback(&self) -> Option<&'static str> {
        self.feedback
            .line
            .map(|line| line.text)
            .or_else(|| self.feedback.first_unopened())
    }

    /// The line under the sheet's title. A Hub Save's failure is drawn in
    /// the Hub section instead; with no line there, a draft that could not
    /// be opened says so.
    pub(super) fn subtitle(&self) -> Option<&'static str> {
        self.feedback
            .line
            .filter(|_| !self.feedback.line_in_hub_section())
            .map(|line| line.text)
            .or_else(|| self.feedback.first_unopened())
    }

    /// Why the Hub form's Save failed, drawn in the Hub section.
    pub(super) fn hub_failure(&self) -> Option<&'static str> {
        self.feedback
            .line
            .filter(|_| self.feedback.line_in_hub_section())
            .map(|line| line.text)
    }

    /// Shows a line that reports no form's failure, or none. A draft that
    /// could not be opened still says so.
    pub(super) fn say(&mut self, line: Option<&'static str>) {
        self.feedback.line = line.map(|text| Line { text, failed: None });
    }

    /// Shows why something asked of `form` failed: its Save, or the draft
    /// it hands over.
    pub(super) const fn report_failure(&mut self, form: DraftForm, line: &'static str) {
        self.feedback.line = Some(Line {
            text: line,
            failed: Some(form),
        });
    }

    /// Records that the host could not open `form`'s draft, until it opens.
    /// A notice, a line that reports no form's failure, gives way to it at
    /// once; a form's failure stays, and the title shows it first.
    pub(super) fn report_open_failure(&mut self, form: DraftForm, line: &'static str) {
        self.feedback.unopened[form_slot(form)] = Some(line);
        if self.feedback.line.is_some_and(|line| line.failed.is_none()) {
            self.feedback.line = None;
        }
    }

    /// Whether `form`'s draft could not be opened, and has not opened since.
    pub(super) const fn open_failed(&self, form: DraftForm) -> bool {
        self.feedback.unopened[form_slot(form)].is_some()
    }

    /// `form`'s draft opened: saying it could not ends.
    pub(super) const fn draft_opened(&mut self, form: DraftForm) {
        self.feedback.unopened[form_slot(form)] = None;
    }

    /// An editor of `form` opened, committed or was cancelled: the line
    /// goes, unless it reports the other form's failure.
    pub(super) fn editor_touched(&mut self, form: DraftForm) {
        if self
            .feedback
            .line
            .is_none_or(|line| line.failed.is_none_or(|failed| failed == form))
        {
            self.say(None);
        }
    }

    /// A Save in `form` succeeded: focus waiting for one of its fields no
    /// longer has a failure to show.
    pub(super) fn drop_waiting_focus(&mut self, form: DraftForm) {
        if let Some(FieldRequest::Edit(_, _, waiting)) = &mut self.request
            && waiting
                .and_then(SourceFocus::field)
                .is_some_and(|field| field.form() == form)
        {
            *waiting = None;
        }
    }

    /// What the Hub section shows now.
    pub(super) fn hub_section(&self, state: &HubState) -> HubSection {
        let editing = matches!(
            self.request,
            Some(FieldRequest::Edit(_, field, _)) if field.form() == DraftForm::Hub
        );
        HubDraft::section(self.hub.get(), editing, state)
    }

    /// The session of a form whose draft takes an edit now.
    fn editable_session(&self, form: DraftForm) -> Option<u64> {
        match form {
            DraftForm::Sources => {
                (self.draft.ready && self.draft.pending.is_none()).then_some(self.draft.session)
            }
            DraftForm::Hub => self.hub.get().and_then(HubDraft::editable_session),
        }
    }
}

impl GuideSurface {
    pub(super) fn source_editor_open(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| matches!(source.request, Some(FieldRequest::Edit(..))))
    }

    /// Ends an open editor whose outcome the Guide will not hear, as when
    /// the layout changes. The host may already hold what was typed into a
    /// Hub field, so the Hub draft starts over empty: no text stays there
    /// that the Guide does not account for.
    pub(super) fn retire_source_editor(&mut self) {
        let hub_edit = self.source.as_ref().is_some_and(|source| {
            matches!(
                source.request,
                Some(FieldRequest::Edit(_, field, _)) if field.form() == DraftForm::Hub
            )
        });
        self.close_source_editor(|_| true);
        if hub_edit {
            self.restart_hub_draft_after_forced_end();
        }
    }

    /// Installs or drops the sheet's Hub draft and returns the one it
    /// replaces. The section can change with it, so focus on a Hub control
    /// it no longer shows moves to one it does.
    pub(super) fn set_hub_draft(&mut self, draft: Option<HubDraft>) -> Option<HubDraft> {
        let source = self.source.as_mut()?;
        let previous = std::mem::replace(&mut source.hub.0, draft);
        self.reconcile_hub_focus();
        previous
    }

    /// Closes an editor open on a field `closes` picks. Focus waiting for
    /// it moves now.
    pub(super) fn close_source_editor(&mut self, closes: impl FnOnce(DraftField) -> bool) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let Some(FieldRequest::Edit(generation, field, waiting)) = source.request else {
            return;
        };
        if !closes(field) {
            return;
        }
        source.request = None;
        self.host.close_editor(generation);
        self.field_use_ended(waiting);
    }

    /// Focuses the field a failed Save points at and brings it into view.
    /// An open editor keeps focus until it closes.
    pub(super) fn point_at(&mut self, field: SourceFocus) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if let Some(FieldRequest::Edit(_, _, waiting)) = &mut source.request {
            *waiting = Some(field);
        } else {
            self.field_use_ended(Some(field));
        }
    }

    /// Every path that ends an editor or a waiting Save comes here: the
    /// Hub form may give way once neither keeps it. Focus moves to where a
    /// failed Save pointed (`waiting`) if the sheet still shows it, and
    /// focus on a Hub control the section no longer shows moves to one it
    /// does.
    pub(super) fn field_use_ended(&mut self, waiting: Option<SourceFocus>) {
        if let Some(field) = waiting
            && let Some(source) = self.source.as_mut()
            && source.hub_section(&self.hub).shows(field)
        {
            source.scroll = None;
            self.focus_source(field);
        }
        self.reconcile_hub_focus();
    }

    /// An edit or clear is in flight. Back may reach the host before the
    /// Activity mounts its editor, and must not close the draft then.
    pub(super) fn source_request_pending(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.request.is_some())
    }

    /// Setup's draft is missing or the Activity refused to open it.
    pub(super) fn setup_draft_missing(&self) -> bool {
        self.source.as_ref().is_none_or(|source| {
            source.presentation != Presentation::Setup
                || (!source.draft.ready
                    && source.draft.seed != Seed::Reading
                    && source.open_failed(DraftForm::Sources))
        })
    }

    pub(super) fn sources_sheet_open(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.presentation == Presentation::Sheet)
    }

    /// The Sources sheet is shown with Backdrop focused, so the backdrop
    /// previews under it: not while the list of Follows covers it.
    pub(super) fn backdrop_preview_focused(&self) -> bool {
        self.source.as_ref().is_some_and(|source| {
            source.presentation == Presentation::Sheet
                && source.focus == SourceFocus::Backdrop
                && source.follows.get().is_none()
        })
    }

    /// The Setup draft as the Setup state machine sees it.
    pub(super) fn setup_draft(&self) -> DraftView {
        self.source
            .as_ref()
            .filter(|source| source.presentation == Presentation::Setup)
            .map_or(
                DraftView {
                    busy: true,
                    ..DraftView::default()
                },
                |source| DraftView {
                    has_m3u: source.draft.has_m3u,
                    has_epg: source.draft.has_epg,
                    busy: !source.draft.ready
                        || source.request.is_some()
                        || source.draft.pending.is_some(),
                },
            )
    }

    pub(super) fn setup_saving(&self) -> bool {
        self.source.as_ref().is_some_and(|source| {
            source.presentation == Presentation::Setup
                && matches!(source.draft.pending, Some(SourceSave::Request { .. }))
        })
    }

    pub(super) fn source_visibility_changed(&mut self, cx: &mut Context<Self>) {
        let renew = self.source.as_ref().and_then(|source| {
            (self.activation.is_some() && !source.draft.ready && source.draft.pending.is_none())
                .then_some((source.feedback.carried_over(), source.presentation))
        });
        match renew {
            Some((_, Presentation::Sheet)) => self.renew_source_draft(),
            Some((kept, Presentation::Setup)) => {
                self.start_source_draft(kept, Presentation::Setup, cx);
            }
            None => {}
        }
        self.renew_hub_draft();
    }

    pub(super) fn open_sources(&mut self, cx: &mut Context<Self>) {
        self.begin_source_draft(Presentation::Sheet, cx);
        cx.notify();
    }

    pub(super) fn open_sources_on_update(&mut self, cx: &mut Context<Self>) {
        self.begin_source_draft(Presentation::Sheet, cx);
        if self.update.enabled()
            && let Some(source) = self.source.as_mut()
        {
            source.focus = SourceFocus::Update;
        }
        cx.notify();
    }

    fn activate_update(&self) {
        match &self.update.phase {
            crate::UpdatePhase::Idle
            | crate::UpdatePhase::UpToDate
            | crate::UpdatePhase::Failed { version: None, .. } => {
                self.host.check_for_update(true);
            }
            crate::UpdatePhase::Available { .. }
            | crate::UpdatePhase::Failed {
                version: Some(_), ..
            } => {
                self.host.start_update();
            }
            crate::UpdatePhase::Downloading { .. } => {
                self.host.cancel_update();
            }
            crate::UpdatePhase::ReadyToRestart { .. }
            | crate::UpdatePhase::ReadyToInstall { .. }
            | crate::UpdatePhase::PermissionRequired { .. } => {
                self.host.finish_update();
            }
            crate::UpdatePhase::Disabled
            | crate::UpdatePhase::Checking
            | crate::UpdatePhase::Installing { .. } => {}
        }
    }

    /// Opens the sheet or Setup on a new draft session, closing whatever was
    /// open. Setup reads the saved locations first and opens the Activity
    /// draft with them, so a correction starts prefilled.
    pub(super) fn begin_source_draft(
        &mut self,
        presentation: Presentation,
        cx: &mut Context<Self>,
    ) {
        self.start_source_draft(Feedback::default(), presentation, cx);
    }

    /// As [`Self::begin_source_draft`], keeping what `kept` reports.
    fn start_source_draft(
        &mut self,
        kept: Feedback,
        presentation: Presentation,
        cx: &mut Context<Self>,
    ) {
        if let Some(previous) = self.take_source(cx) {
            if let Some(FieldRequest::Edit(generation, ..)) = previous.request {
                self.host.close_editor(generation);
            }
            if let Some(hub) = previous.hub.0 {
                self.host.close_draft(hub.session, DraftForm::Hub);
            }
        }
        self.source_sequence += 1;
        let session = self.source_sequence;
        let (requested, seed) = match presentation {
            Presentation::Sheet => (self.host.begin_draft(session, None), Seed::Off),
            Presentation::Setup => (self.read_source_seed(session, cx), Seed::Reading),
        };
        self.source = Some(SourceFlow {
            sheet: session,
            presentation,
            draft: SourceDraft::new(session, seed),
            focus: SourceFocus::Close,
            scroll: None,
            request: None,
            refreshing: false,
            diagnostics: None,
            copy_attempt: 0,
            copy: DiagnosticCopy::Ready,
            feedback: kept,
            armed: None,
            pointer_press: false,
            hub_painted: Cell::new(HubState::LOADING.revision()),
            sharing_painted: Cell::new(false),
            hub_presses: 0,
            share_presses: 0,
            hub: HubSlot(None),
            follows: FollowsSlot::default(),
        });
        if !requested && let Some(source) = self.source.as_mut() {
            source.report_open_failure(DraftForm::Sources, SOURCE_OPEN_FAILED);
        }
        if !requested && let Some(setup) = self.setup.as_mut() {
            setup.show_message(SetupMessage::DraftUnavailable);
        }
        if presentation == Presentation::Sheet {
            self.begin_hub_draft(false);
        }
    }

    /// Replaces the sheet's Source draft with a new session and nothing
    /// else: the Hub form, an editor open on it, focus and the line shown
    /// stay.
    fn renew_source_draft(&mut self) {
        self.close_source_editor(|field| field.form() == DraftForm::Sources);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if let Some(FieldRequest::Clear(_, field)) = source.request
            && field.form() == DraftForm::Sources
        {
            source.request = None;
        }
        self.source_sequence += 1;
        let session = self.source_sequence;
        let requested = self.host.begin_draft(session, None);
        source.draft = SourceDraft::new(session, Seed::Off);
        if !requested {
            source.report_open_failure(DraftForm::Sources, SOURCE_OPEN_FAILED);
        }
    }

    fn read_source_seed(&mut self, session: u64, cx: &mut Context<Self>) -> bool {
        let Some(read) = self.catalog.saved_source_locations() else {
            return false;
        };
        cx.spawn(async move |view, cx| {
            let saved = read.await.unwrap_or(Err(()));
            let _ = view.update(cx, |view, cx| view.source_seed_read(session, saved, cx));
        })
        .detach();
        true
    }

    fn source_seed_read(
        &mut self,
        session: u64,
        saved: Result<Option<SavedSourceLocations>, ()>,
        cx: &mut Context<Self>,
    ) {
        // A renewal or a newer draft supersedes this read.
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.draft.session == session && source.draft.seed == Seed::Reading)
        else {
            return;
        };
        let seed = saved.unwrap_or_else(|()| {
            if let Some(setup) = self.setup.as_mut() {
                setup.show_message(SetupMessage::SavedAddressesUnavailable);
            }
            None
        });
        source.draft.seed = Seed::Sent {
            has_m3u: seed.is_some(),
            has_epg: seed.as_ref().is_some_and(SavedSourceLocations::has_epg),
        };
        if !self.host.begin_draft(session, seed) {
            source.report_open_failure(DraftForm::Sources, SOURCE_OPEN_FAILED);
            if let Some(setup) = self.setup.as_mut() {
                setup.show_message(SetupMessage::DraftUnavailable);
            }
        }
        cx.notify();
    }

    /// Takes the Sources session out, the one way one ends: the list of
    /// Follows over it closes first, by its own way out.
    fn take_source(&mut self, cx: &mut Context<Self>) -> Option<SourceFlow> {
        self.close_follows(cx);
        self.source.take()
    }

    pub(super) fn close_sources(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.take_source(cx) {
            if let Some(FieldRequest::Edit(generation, ..)) = source.request {
                self.host.close_editor(generation);
            }
            self.host
                .close_draft(source.draft.session, DraftForm::Sources);
            if let Some(hub) = source.hub.0 {
                self.host.close_draft(hub.session, DraftForm::Hub);
            }
            self.sync_view(cx);
        }
    }

    /// The Sources sheet as drawn: not while the list of Follows is drawn
    /// in its place, so the scrim is drawn once.
    pub(super) fn sources_sheet(&self, window: &Window) -> Option<Div> {
        let source = self.source.as_ref().filter(|source| {
            source.presentation == Presentation::Sheet && source.follows.get().is_none()
        })?;
        let status = self.catalog.status();
        Some(guide_view::sources_sheet(
            self.sheet_layout(window),
            SourcePanel {
                backdrop: self.backdrop(),
                status: status.as_deref(),
                ambient: self.ambient_light(),
                clear_control: source.clear_control(&self.watch_history),
                history_line: hub_flow::clear_line(&self.hub),
                update: &self.update,
                focus: source.focus,
                editing: source.editing(),
                scroll: source.scroll,
                has_m3u: source.draft.has_m3u,
                has_epg: source.draft.has_epg,
                saving: source.draft.pending.is_some(),
                refreshing: source.refreshing,
                diagnostics: source.diagnostics.as_deref(),
                copy_label: source.copy.label(),
                copied: source.copy == DiagnosticCopy::Copied,
                feedback: source.subtitle(),
                follows: FollowsSection::of(&self.follows, &self.hub),
                hub: HubDraft::panel(source, &self.hub),
            },
        ))
    }

    /// The Sources sheet control under a point in layout units.
    pub(super) fn source_sheet_target(
        &self,
        layout: guide_view::Layout,
        point: [f32; 2],
    ) -> Option<SourceFocus> {
        let source = self
            .source
            .as_ref()
            .filter(|source| source.presentation == Presentation::Sheet)?;
        guide_view::source_sheet_hit(
            layout,
            source.content(&self.hub, &self.follows),
            (
                source.clear_control(&self.watch_history).enabled(),
                self.update.enabled(),
            ),
            (source.focus, source.editing()),
            source.scroll,
            point,
        )
    }

    /// Scrolls the Sources sheet by `travel` layout units. Returns whether it moved.
    pub(super) fn scroll_sources(&mut self, layout: guide_view::Layout, travel: f32) -> bool {
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.presentation == Presentation::Sheet)
        else {
            return false;
        };
        let focus = (source.focus, source.editing());
        let content = source.content(&self.hub, &self.follows);
        let shown = guide_view::scroll_source_sheet(layout, content, focus, source.scroll, 0.);
        let scrolled =
            guide_view::scroll_source_sheet(layout, content, focus, source.scroll, travel);
        source.scroll = Some(scrolled);
        scrolled != shown
    }

    /// A pointer or touch press on a sheet control. It acts on the control
    /// where it is drawn, so the sheet stays there instead of following the
    /// new focus out from under the pointer.
    pub(super) fn press_source(
        &mut self,
        focus: SourceFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sheet = self.sheet_layout(window);
        if let Some(source) = &mut self.source {
            source.scroll = Some(guide_view::scroll_source_sheet(
                sheet,
                source.content(&self.hub, &self.follows),
                (source.focus, source.editing()),
                source.scroll,
                0.,
            ));
            source.pointer_press = true;
            // The viewer chose where focus goes.
            if let Some(FieldRequest::Edit(_, _, waiting)) = &mut source.request {
                *waiting = None;
            }
        }
        self.focus_source(focus);
        self.press(ScreenKey::Activate, false, window, cx);
        if let Some(source) = &mut self.source {
            source.pointer_press = false;
        }
    }

    pub(super) fn focus_source(&mut self, focus: SourceFocus) {
        if let Some(source) = &mut self.source {
            if source.focus != focus {
                source.armed = None;
            }
            source.focus = focus;
        }
    }

    /// Ends a first press, and redraws the label it changed.
    pub(super) fn disarm_confirmation(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = &mut self.source
            && source.armed.take().is_some()
        {
            cx.notify();
        }
    }

    /// The first press arms the focused control for [`CLEAR_CONFIRM`]. The
    /// second press checks the deadline; the timer only returns the label.
    fn arm_confirmation(&mut self, cx: &Context<Self>) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let deadline = cx.background_executor().now() + CLEAR_CONFIRM;
        let label = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(CLEAR_CONFIRM).await;
            let _ = view.update(cx, |view, cx| view.disarm_confirmation(cx));
        });
        source.armed = Some(Armed {
            control: source.focus,
            deadline,
            _label: label,
        });
    }

    fn clear_watch_history(&mut self, cx: &mut Context<Self>) {
        let Some(cleared) = self.catalog.clear_watch_history() else {
            self.show_feedback(Some(CLEAR_FAILED), cx);
            return;
        };
        cx.spawn(async move |view, cx| {
            let cleared = cleared.await.unwrap_or(false);
            let _ = view.update(cx, |view, cx| {
                view.show_feedback(
                    Some(if cleared {
                        "Watch history cleared."
                    } else {
                        CLEAR_FAILED
                    }),
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn retire_disabled_update_focus(&mut self) {
        if let Some(source) = &mut self.source
            && source.focus == SourceFocus::Update
        {
            source.focus = SourceFocus::Ambient;
        }
    }

    /// Moves the armed control's deadline, leaving its timer pending.
    #[cfg(test)]
    pub(super) fn set_clear_deadline(&mut self, at: Instant) {
        let armed = self.source.as_mut().and_then(|s| s.armed.as_mut());
        armed.expect("the control is armed").deadline = at;
    }

    pub(super) fn source_focus(&self) -> Option<SourceFocus> {
        self.source.as_ref().map(|source| source.focus)
    }

    /// Opens the Activity editor on one field of either draft. `false` means
    /// it could not open.
    pub(super) fn edit_source_field(
        &mut self,
        field: impl Into<DraftField>,
        rect: Option<[i32; 4]>,
    ) -> bool {
        let field = field.into();
        let Some((source, session)) = self.source.as_mut().and_then(|source| {
            let session = source.editable_session(field.form())?;
            Some((source, session))
        }) else {
            return false;
        };
        if field.form() == DraftForm::Hub {
            let painted = source.hub_painted.get();
            if let Some(hub) = source.hub.get_mut() {
                hub.edit_begins(painted);
            }
        }
        self.editor_generation += 1;
        let generation = self.editor_generation;
        source.request = Some(FieldRequest::Edit(generation, field, None));
        let opened =
            rect.is_some_and(|rect| self.host.edit_field(session, generation, field, rect));
        if !opened {
            source.request = None;
        }
        opened
    }

    /// Asks the Activity to empty one field. Its field event confirms it.
    pub(super) fn clear_source_field(&mut self, field: SetupField) -> bool {
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.draft.ready && source.draft.pending.is_none())
        else {
            return false;
        };
        self.editor_generation += 1;
        let generation = self.editor_generation;
        source.request = Some(FieldRequest::Clear(generation, field.into()));
        let requested = self
            .host
            .clear_field(source.draft.session, generation, field);
        if !requested {
            source.request = None;
        }
        requested
    }

    /// Asks the Activity to hand over the draft for saving.
    pub(super) fn submit_source_draft(&mut self, include_epg: bool) -> bool {
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.draft.ready && source.draft.pending.is_none())
        else {
            return false;
        };
        source.draft.next_attempt += 1;
        let attempt = source.draft.next_attempt;
        if self
            .host
            .submit_draft(source.draft.session, attempt, DraftForm::Sources)
        {
            source.draft.pending = Some(SourceSave::Request {
                attempt,
                include_epg,
            });
            source.say(None);
            true
        } else {
            false
        }
    }

    fn step_ambient(&mut self, cx: &Context<Self>) {
        let enabled = !self.ambient_light();
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let Some(saved) = self.catalog.set_ambient_light(enabled) else {
            source.say(Some("Couldn’t save ambient light."));
            return;
        };
        source.say(None);
        let sheet = source.sheet;
        let task = cx.spawn(async move |view, cx| {
            let success = saved.await.unwrap_or(false);
            let _ = view.update(cx, |view, cx| {
                view.pending_ambient = None;
                if !success && let Some(source) = view.source.as_mut().filter(|s| s.sheet == sheet)
                {
                    source.say(Some("Couldn’t save ambient light."));
                }
                cx.notify();
            });
        });
        self.pending_ambient = Some((enabled, task));
    }

    fn step_backdrop(&mut self, previous: bool, cx: &Context<Self>) {
        use sparrow_installed_catalog::GuideBackdrop::*;
        let choice = match (self.backdrop(), previous) {
            (Flat, false) | (ChannelTint, true) => NordicGradient,
            (NordicGradient, false) | (AuroraDrift, true) => ChannelTint,
            (ChannelTint, false) | (Flat, true) => AuroraDrift,
            (AuroraDrift, false) | (NordicGradient, true) => Flat,
        };
        let Some(source) = self.source.as_mut() else {
            return;
        };
        source.say(None);
        let sheet = source.sheet;
        let Some(saved) = self.catalog.save_backdrop(choice) else {
            source.say(Some("Couldn’t save backdrop."));
            return;
        };
        let task = cx.spawn(async move |view, cx| {
            let success = saved.await.unwrap_or(false);
            let _ = view.update(cx, |view, cx| {
                view.pending_backdrop = None;
                if !success && let Some(source) = view.source.as_mut().filter(|s| s.sheet == sheet)
                {
                    source.say(Some("Couldn’t save backdrop."));
                }
                cx.notify();
            });
        });
        self.pending_backdrop = Some((choice, task));
    }

    pub(super) fn source_key(&mut self, key: ScreenKey, window: &Window, cx: &mut Context<Self>) {
        let sheet = self.sheet_layout(window);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        // A key acts on the focused control, so a control the viewer scrolled
        // away comes back into view with it. A pointer press already acts on
        // what is drawn.
        let focus = (source.focus, source.editing());
        let shown = |source: &SourceFlow, hub, follows| {
            guide_view::source_focus_shown(
                sheet,
                source.content(hub, follows),
                focus,
                source.scroll,
            )
        };
        if !source.pointer_press && !shown(source, &self.hub, &self.follows) {
            source.scroll = None;
        }
        // A sheet too short for the whole control cannot show a key its
        // confirmation.
        let confirmable = source.pointer_press || shown(source, &self.hub, &self.follows);
        let status = self.catalog.status();
        let configured = status
            .as_ref()
            .is_some_and(|s| s.configuration().is_configured());
        let update_enabled = self.update.enabled();
        let history_enabled = source.clear_control(&self.watch_history).enabled();
        let follows = FollowsSection::of(&self.follows, &self.hub);
        let hub = source.hub_section(&self.hub);
        // Any press ends the first one; only a second press on the same
        // control in time acts.
        let now = cx.background_executor().now();
        let armed = source
            .armed
            .take()
            .is_some_and(|armed| armed.control == source.focus && now < armed.deadline);
        let key = match (source.focus, key) {
            (SourceFocus::Ambient, ScreenKey::Arrow(Direction::Left | Direction::Right)) => {
                ScreenKey::Activate
            }
            (_, key) => key,
        };
        match key {
            ScreenKey::Arrow(direction @ (Direction::Left | Direction::Right))
                if source.focus == SourceFocus::Backdrop =>
            {
                self.step_backdrop(direction == Direction::Left, cx)
            }
            ScreenKey::Arrow(direction) => {
                source.scroll = None;
                let paired = guide_view::hub_actions_paired(sheet);
                let rows: [(&[SourceFocus], bool); 20] = [
                    (&[SourceFocus::Close], true),
                    (&[SourceFocus::Backdrop], true),
                    (&[SourceFocus::Ambient], true),
                    (&[SourceFocus::ClearHistory], history_enabled),
                    (&[SourceFocus::SeeFollows], follows.opens()),
                    (&[SourceFocus::HubSetUp], hub.shows(SourceFocus::HubSetUp)),
                    (
                        if paired {
                            &[SourceFocus::HubTest, SourceFocus::HubRemove]
                        } else {
                            &[SourceFocus::HubTest]
                        },
                        hub.shows(SourceFocus::HubTest),
                    ),
                    (
                        &[SourceFocus::HubRemove],
                        hub.shows(SourceFocus::HubRemove) && !paired,
                    ),
                    (&[SourceFocus::HubShare], hub.shows(SourceFocus::HubShare)),
                    (
                        &[SourceFocus::HubAddress],
                        hub.shows(SourceFocus::HubAddress),
                    ),
                    (&[SourceFocus::HubToken], hub.shows(SourceFocus::HubToken)),
                    (&[SourceFocus::HubSave], hub.shows(SourceFocus::HubSave)),
                    (&[SourceFocus::Update], update_enabled),
                    (&[SourceFocus::Refresh], configured),
                    (&[SourceFocus::Diagnostics], status.is_some()),
                    (&[SourceFocus::DiagnosticText], source.diagnostics.is_some()),
                    (
                        &[SourceFocus::CopyDiagnostics],
                        source.diagnostics.is_some(),
                    ),
                    (&[SourceFocus::M3u], true),
                    (&[SourceFocus::Epg], true),
                    (&[SourceFocus::Save], true),
                ];
                source.focus = next_source_focus(&rows, source.focus, direction);
            }
            ScreenKey::Activate => match source.focus {
                SourceFocus::Backdrop => self.step_backdrop(false, cx),
                SourceFocus::Close => self.close_sources(cx),
                SourceFocus::Ambient => self.step_ambient(cx),
                SourceFocus::ClearHistory | SourceFocus::HubRemove if !confirmable => {}
                SourceFocus::ClearHistory if armed => self.clear_watch_history(cx),
                SourceFocus::ClearHistory if history_enabled => self.arm_confirmation(cx),
                SourceFocus::HubRemove if armed => self.remove_hub(cx),
                SourceFocus::HubRemove if hub == HubSection::Saved => self.arm_confirmation(cx),
                SourceFocus::HubSetUp => self.reveal_hub_form(),
                SourceFocus::HubTest => self.test_hub(),
                SourceFocus::HubShare if hub == HubSection::Saved => self.share_history(cx),
                SourceFocus::HubSave => self.submit_hub_draft(),
                SourceFocus::Update if update_enabled => self.activate_update(),
                SourceFocus::Refresh if configured => self.request_source_refresh(cx),
                SourceFocus::SeeFollows => self.open_follows(cx),

                SourceFocus::Diagnostics => {
                    source.diagnostics = if source.diagnostics.is_some() {
                        None
                    } else {
                        let home = self.home.diagnostics();
                        status.as_deref().map(|status| {
                            safe_source_diagnostics(
                                status,
                                self.screen.families().len(),
                                self.screen.group_roster().len(),
                                home.followed,
                                self.catalog.follows_diagnostics(),
                                self.catalog.hub_diagnostics(home.sports),
                            )
                        })
                    };
                    source.copy = DiagnosticCopy::Ready;
                }
                SourceFocus::CopyDiagnostics
                    if !matches!(source.copy, DiagnosticCopy::Pending(_)) =>
                {
                    if let Some(text) = source.diagnostics.as_deref() {
                        source.copy_attempt += 1;
                        let attempt = source.copy_attempt;
                        source.copy = if self.host.copy_diagnostics(
                            ClipboardTarget::Source {
                                sheet: source.sheet,
                                attempt,
                            },
                            text,
                            cx,
                        ) {
                            DiagnosticCopy::Pending(attempt)
                        } else {
                            DiagnosticCopy::Failed
                        };
                    }
                }
                focus if focus.is_field() => {
                    let Some(field) = focus.field() else {
                        return;
                    };
                    if source.editable_session(field.form()).is_none() {
                        cx.notify();
                        return;
                    }
                    let sheet = self.sheet_layout(window);
                    let rect = guide_view::source_editor_rect(sheet, window.scale_factor())
                        .map(|rect| sheet.to_window(rect, window.scale_factor()));
                    let opened = self.edit_source_field(field, rect);
                    if let Some(source) = self.source.as_mut() {
                        if opened {
                            source.editor_touched(field.form());
                        } else {
                            source.say(Some("Couldn’t open the keyboard."));
                        }
                    }
                }
                SourceFocus::Save if source.draft.ready && source.draft.pending.is_none() => {
                    if source.draft.has_m3u {
                        if !self.submit_source_draft(true)
                            && let Some(source) = self.source.as_mut()
                        {
                            source.report_failure(DraftForm::Sources, "Couldn’t save sources.");
                        }
                    } else {
                        source.focus = SourceFocus::M3u;
                        source.report_failure(DraftForm::Sources, "Enter the channel source.");
                    }
                }
                _ => {}
            },
        }
        cx.notify();
    }

    fn request_source_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.as_mut().filter(|source| !source.refreshing) else {
            return;
        };
        let Some(refresh) = self.catalog.refresh_now() else {
            source.say(Some("Couldn’t refresh sources."));
            return;
        };
        source.refreshing = true;
        source.say(None);
        let sheet = source.sheet;
        cx.spawn(async move |view, cx| {
            let feedback = refresh.await.map_or("Couldn’t refresh sources.", |report| {
                catalog::refresh_summary(&report)
            });
            let _ = view.update(cx, |view, cx| {
                if let Some(source) = view.source.as_mut().filter(|source| source.sheet == sheet) {
                    source.refreshing = false;
                    source.say(Some(feedback));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn source_event(
        &mut self,
        session: u64,
        update: SourceEvent,
        cx: &mut Context<Self>,
    ) {
        if self
            .source
            .as_ref()
            .and_then(|source| source.hub.get())
            .is_some_and(|hub| hub.session == session)
        {
            self.hub_event(session, update, cx);
            return;
        }
        if let SourceEvent::Copied { attempt, copied } = update {
            if let Some(source) = self.source.as_mut().filter(|source| {
                source.sheet == session && source.copy == DiagnosticCopy::Pending(attempt)
            }) {
                source.copy = if copied {
                    DiagnosticCopy::Copied
                } else {
                    DiagnosticCopy::Failed
                };
                cx.notify();
            }
            return;
        }
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.draft.session == session)
        else {
            return;
        };
        let setup = self
            .setup
            .as_mut()
            .filter(|_| source.presentation == Presentation::Setup);
        match update {
            SourceEvent::Draft(DraftStatus::Opened) => {
                source.draft.ready = true;
                if let Seed::Sent { has_m3u, has_epg } = source.draft.seed {
                    source.draft.has_m3u = has_m3u;
                    source.draft.has_epg = has_epg;
                }
                source.draft_opened(DraftForm::Sources);
                let draft = DraftView {
                    has_m3u: source.draft.has_m3u,
                    has_epg: source.draft.has_epg,
                    busy: false,
                };
                if let Some(setup) = setup {
                    setup.draft_opened(draft);
                }
            }
            SourceEvent::Draft(DraftStatus::OpenRejected) => {
                source.report_open_failure(DraftForm::Sources, SOURCE_OPEN_FAILED);
                if let Some(setup) = setup {
                    setup.show_message(SetupMessage::DraftUnavailable);
                }
            }
            SourceEvent::Draft(DraftStatus::SaveRejected { attempt })
                if matches!(
                    source.draft.pending,
                    Some(SourceSave::Request { attempt: pending, .. }) if pending == attempt
                ) =>
            {
                source.draft.pending = None;
                source.report_failure(DraftForm::Sources, "Couldn’t save sources.");
                if let Some(setup) = setup {
                    setup.show_message(SetupMessage::SaveFailed);
                }
            }
            SourceEvent::Field {
                generation,
                field,
                edit,
                has_text,
            } => {
                let Some(request) = source.request else {
                    return;
                };
                if !request.matches(generation, field) {
                    return;
                }
                let field = match field {
                    DraftField::M3u => SetupField::M3u,
                    DraftField::Epg => SetupField::Epg,
                    DraftField::HubAddress | DraftField::HubToken => return,
                };
                source.request = None;
                if matches!(edit, FieldEdit::Committed | FieldEdit::Cleared) {
                    match field {
                        SetupField::M3u => source.draft.has_m3u = has_text,
                        SetupField::Epg => source.draft.has_epg = has_text,
                    }
                    source.editor_touched(DraftForm::Sources);
                } else if matches!(edit, FieldEdit::Rejected) {
                    source.say(Some("Couldn’t open the keyboard."));
                } else {
                    source.editor_touched(DraftForm::Sources);
                }
                let draft = DraftView {
                    has_m3u: source.draft.has_m3u,
                    has_epg: source.draft.has_epg,
                    busy: false,
                };
                if let Some(setup) = setup {
                    match (edit, request) {
                        (FieldEdit::Committed, _) => setup.field_committed(field, draft),
                        (FieldEdit::Cleared, _) => setup.field_cleared(field),
                        (FieldEdit::Rejected, FieldRequest::Edit(..)) => {
                            setup.show_message(SetupMessage::KeyboardUnavailable);
                        }
                        (FieldEdit::Rejected, FieldRequest::Clear(..)) => {
                            setup.show_message(SetupMessage::DraftUnavailable);
                        }
                        _ => setup.reconcile_focus(draft),
                    }
                }
                self.field_use_ended(request.waiting());
            }
            SourceEvent::Submit { attempt, m3u, epg } => {
                let Some(SourceSave::Request {
                    attempt: pending,
                    include_epg,
                }) = source.draft.pending
                else {
                    return;
                };
                if pending != attempt {
                    return;
                }
                source.draft.pending = Some(SourceSave::Admitted(attempt));
                if let Some(setup) = setup {
                    setup.save_started();
                }
                let epg = epg.filter(|_| include_epg);
                if let Some(save) = self.catalog.save_sources(m3u, epg) {
                    cx.spawn(async move |view, cx| {
                        let result = save.await.unwrap_or(Err(SourceSaveFailure::Unavailable));
                        let _ = view.update(cx, |view, cx| {
                            view.source_saved(session, attempt, result, cx)
                        });
                    })
                    .detach();
                } else {
                    self.source_saved(session, attempt, Err(SourceSaveFailure::Unavailable), cx);
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn source_saved(
        &mut self,
        session: u64,
        attempt: u64,
        result: Result<CatalogStatus, SourceSaveFailure>,
        cx: &mut Context<Self>,
    ) {
        if result.is_ok() {
            self.screen.clear_group_selection();
        }
        let Some(source) = self.source.as_mut().filter(|source| {
            source.draft.session == session
                && source.draft.pending == Some(SourceSave::Admitted(attempt))
        }) else {
            self.sync_view(cx);
            return;
        };
        self.host
            .finish_save(session, attempt, DraftForm::Sources, result.is_ok());
        source.draft.pending = None;
        if source.presentation == Presentation::Setup {
            if result.is_ok() {
                // The Activity closed the draft. Setup continues without one.
                self.take_source(cx);
            }
            if let Some(setup) = self.setup.as_mut() {
                match &result {
                    Ok(status) => setup
                        .save_succeeded(CatalogProgress::from_status(status), status.generation()),
                    Err(failure) => setup.save_failed(match failure {
                        SourceSaveFailure::M3u => SetupMessage::InvalidM3u,
                        SourceSaveFailure::Epg => SetupMessage::InvalidEpg,
                        SourceSaveFailure::Unavailable => SetupMessage::SaveFailed,
                    }),
                }
            }
            self.sync_view(cx);
            return;
        }
        if result.is_ok() {
            source.drop_waiting_focus(DraftForm::Sources);
        }
        match result {
            Ok(_) if self.activation.is_some() => {
                source.say(Some("Sources saved."));
                self.renew_source_draft();
            }
            Ok(_) => {
                source.draft.ready = false;
                source.say(Some("Sources saved."));
            }
            Err(SourceSaveFailure::M3u) => {
                source.report_failure(DraftForm::Sources, "Enter a valid channel source URL.");
                self.point_at(SourceFocus::M3u);
            }
            Err(SourceSaveFailure::Epg) => {
                source.report_failure(DraftForm::Sources, "Enter a valid Programme Guide URL.");
                self.point_at(SourceFocus::Epg);
            }
            Err(SourceSaveFailure::Unavailable) => {
                source.report_failure(DraftForm::Sources, "Couldn’t save sources.");
            }
        }
        self.sync_view(cx);
    }
}

/// Where an arrow moves focus. `rows` lists the sheet's rows top to bottom,
/// each with whether it can take focus now. Up and Down reach the nearest row
/// that can, at its first control; Left and Right move within a row.
fn next_source_focus(
    rows: &[(&[SourceFocus], bool)],
    focus: SourceFocus,
    direction: Direction,
) -> SourceFocus {
    let Some(index) = rows.iter().position(|(row, _)| row.contains(&focus)) else {
        return focus;
    };
    let row = rows[index].0;
    let column = row
        .iter()
        .position(|&control| control == focus)
        .unwrap_or(0);
    let reachable = |(row, enabled): &(&[SourceFocus], bool)| enabled.then(|| row[0]);
    match direction {
        Direction::Up => rows[..index].iter().rev().find_map(reachable),
        Direction::Down => rows[index + 1..].iter().find_map(reachable),
        Direction::Left => column.checked_sub(1).map(|column| row[column]),
        Direction::Right => row.get(column + 1).copied(),
    }
    .unwrap_or(focus)
}

// The `sparrow-safe-diagnostics/v1` status projection, with counts of the rows
// loaded by this Guide.
// The sheet displays and copies one snapshot captured when Diagnostics opens.
fn safe_source_diagnostics(
    status: &CatalogStatus,
    families: usize,
    groups: usize,
    followed: u16,
    follows: FollowsDiagnostics,
    hub: HubDiagnostics,
) -> String {
    let configuration = status.configuration();
    let configured = |present| if present { "configured" } else { "absent" };
    let mut lines = vec![
        "sparrow-safe-diagnostics/v1".to_owned(),
        format!(
            "catalog.generation={}",
            status.generation().map_or_else(
                || "unavailable".to_owned(),
                |generation| generation.get().to_string()
            )
        ),
        format!(
            "configuration.m3u={}",
            configured(configuration.is_configured())
        ),
        format!("configuration.epg={}", configured(configuration.has_epg())),
    ];
    source_diagnostic_lines(&mut lines, "m3u", status.m3u());
    if let Some(epg) = status.epg() {
        source_diagnostic_lines(&mut lines, "epg", epg);
    } else {
        lines.push("epg.state=not-configured".into());
    }
    lines.push(format!("guide.loaded-families={families}"));
    lines.push(format!("guide.loaded-groups={groups}"));
    lines.push(format!("home.followed={followed}"));
    lines.extend(follows.lines());
    lines.push(format!("hub.state={}", hub.state));
    lines.push(format!("hub.contact-age-seconds={}", hub.age()));
    lines.push(format!("hub.sports={}", hub.sports));
    lines.push(format!("hub.sharing={}", hub.sharing()));
    lines.push(format!("hub.sent-age-seconds={}", hub.sent_age()));
    lines.push(format!("hub.read-age-seconds={}", hub.read_age()));
    lines.extend(hub.follows_lines());
    lines.join("\n")
}

fn source_diagnostic_lines(lines: &mut Vec<String>, prefix: &str, state: &SourceState) {
    let field = |name, value| format!("{prefix}.{name}={value}");
    match state {
        SourceState::Fresh { validated_at } => {
            lines.push(field("state", "fresh".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(Some(*validated_at), "none"),
            ));
        }
        SourceState::Stale {
            validated_at,
            next_attempt_at,
        } => {
            lines.push(field("state", "stale".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(Some(*validated_at), "none"),
            ));
            lines.push(field(
                "next-attempt-at",
                diagnostic_time(*next_attempt_at, "unscheduled"),
            ));
        }
        SourceState::Unavailable { failure } => {
            lines.push(field("state", "unavailable".into()));
            if let Some(failure) = failure {
                failure_diagnostic_lines(lines, prefix, failure);
            } else {
                lines.push(field("failure", "none".into()));
            }
        }
        SourceState::Refreshing {
            validated_at,
            started_at,
        } => {
            lines.push(field("state", "refreshing".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            lines.push(field(
                "started-at",
                diagnostic_time(Some(*started_at), "none"),
            ));
        }
        SourceState::Deferred {
            validated_at,
            deferred_at,
        } => {
            lines.push(field("state", "deferred".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            lines.push(field(
                "deferred-at",
                diagnostic_time(Some(*deferred_at), "none"),
            ));
        }
        SourceState::Failed {
            validated_at,
            next_attempt_at,
            failure,
        } => {
            lines.push(field("state", "failed".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            failure_diagnostic_lines(lines, prefix, failure);
            lines.push(field(
                "next-attempt-at",
                diagnostic_time(Some(*next_attempt_at), "none"),
            ));
        }
    }
}

fn diagnostic_time(at: Option<DateTime<Utc>>, absent: &str) -> String {
    at.map_or_else(
        || absent.to_owned(),
        |at| at.to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

fn failure_diagnostic_lines(lines: &mut Vec<String>, prefix: &str, failure: &SafeFailure) {
    let (tag, kind) = match failure {
        SafeFailure::SourceAccess { kind, .. } => ("source-access", *kind),
        SafeFailure::SourceRead { kind, .. } => ("source-read", *kind),
        SafeFailure::Snapshot { kind, .. } => ("snapshot", *kind),
        SafeFailure::SnapshotRecovery { kind, .. } => ("snapshot-recovery", *kind),
        SafeFailure::DecodedLimitExceeded { kind, .. } => ("decoded-limit-exceeded", *kind),
        SafeFailure::InvalidEncoding { kind } => ("invalid-encoding", *kind),
        SafeFailure::InvalidFormat { .. } => ("invalid-format", SourceKind::M3u),
        SafeFailure::InvalidEpgFormat { .. } => ("invalid-epg-format", SourceKind::Epg),
        SafeFailure::NoPlayableChannels => ("no-playable-channels", SourceKind::M3u),
        SafeFailure::NoEpgChannels => ("no-epg-channels", SourceKind::Epg),
    };
    let field = |name, value| format!("{prefix}.{name}={value}");
    lines.push(field("failure", tag.to_owned()));
    lines.push(field(
        "failure-source",
        match kind {
            SourceKind::M3u => "m3u",
            SourceKind::Epg => "epg",
        }
        .to_owned(),
    ));
    match failure {
        SafeFailure::SourceAccess {
            reason,
            retry_after,
            ..
        } => {
            let reason = match reason {
                SourceAccessError::Unavailable => "unavailable",
                SourceAccessError::Rejected => "rejected",
                SourceAccessError::TimedOut => "timed-out",
                SourceAccessError::InvalidResponse => "invalid-response",
            };
            lines.push(field("failure-reason", reason.into()));
            lines.push(field(
                "retry-after-seconds",
                retry_after.map_or_else(
                    || "none".into(),
                    |delay| {
                        delay
                            .as_secs()
                            .min(CatalogGeneration::MAX_SAFE_INTEGER)
                            .to_string()
                    },
                ),
            ));
        }
        SafeFailure::SourceRead { reason, .. } => {
            let reason = match reason {
                SourceReadError::Interrupted => "interrupted",
                SourceReadError::InvalidBody => "invalid-body",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::Snapshot {
            operation, reason, ..
        } => {
            let operation = match operation {
                SnapshotOperation::ScanCandidates => "scan-candidates",
                SnapshotOperation::OpenCandidate => "open-candidate",
                SnapshotOperation::AdoptCandidate => "adopt-candidate",
                SnapshotOperation::RevalidateCandidate => "revalidate-candidate",
                SnapshotOperation::BeginStage => "begin-stage",
                SnapshotOperation::WriteStage => "write-stage",
                SnapshotOperation::ReadStage => "read-stage",
                SnapshotOperation::PrepareActivation => "prepare-activation",
                SnapshotOperation::Activate => "activate",
                SnapshotOperation::Discard => "discard",
            };
            let reason = match reason {
                StoreError::Unavailable => "unavailable",
                StoreError::Capacity => "capacity",
                StoreError::Corrupt => "corrupt",
            };
            lines.push(field("failure-operation", operation.into()));
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::SnapshotRecovery { reason, .. } => {
            let reason = match reason {
                SnapshotRecoveryReason::MissingActivePointer => "missing-active-pointer",
                SnapshotRecoveryReason::CorruptActivePointer => "corrupt-active-pointer",
                SnapshotRecoveryReason::MissingManifest => "missing-manifest",
                SnapshotRecoveryReason::CorruptManifest => "corrupt-manifest",
                SnapshotRecoveryReason::MissingPayload => "missing-payload",
                SnapshotRecoveryReason::SourceMismatch => "source-mismatch",
                SnapshotRecoveryReason::LengthMismatch => "length-mismatch",
                SnapshotRecoveryReason::ChecksumMismatch => "checksum-mismatch",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::DecodedLimitExceeded { limit_bytes, .. } => {
            lines.push(field("limit-bytes", limit_bytes.to_string()));
        }
        SafeFailure::InvalidFormat { entry, reason } => {
            let reason = match reason {
                M3uFailureKind::MissingHeader => "missing-header",
                M3uFailureKind::MalformedMetadata => "malformed-metadata",
                M3uFailureKind::UnterminatedQuote => "unterminated-quote",
                M3uFailureKind::IncompleteEntry => "incomplete-entry",
                M3uFailureKind::EmptyName => "empty-name",
                M3uFailureKind::UnexpectedLocation => "unexpected-location",
                M3uFailureKind::UnsupportedPlaybackSource => "unsupported-playback-source",
            };
            lines.push(field(
                "entry",
                entry.map_or_else(|| "none".into(), |entry| entry.to_string()),
            ));
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::InvalidEpgFormat { reason } => {
            let reason = match reason {
                EpgFailureKind::MalformedXml => "malformed-xml",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::InvalidEncoding { .. }
        | SafeFailure::NoPlayableChannels
        | SafeFailure::NoEpgChannels => {}
    }
}
