use super::DiagnosticCopy;
use super::{Deadline, Guide, Message, due};
use rune::{Key, KeyEvent, Mods, ScrollPos, TextEdit, Tx};
use sparrow_core::CatalogStatus;
use sparrow_guide_session::{
    catalog::{SourceSaveFailure, refresh_summary},
    safe_source_diagnostics,
};
use sparrow_installed_catalog::{GuideBackdrop, SavedSourceLocations, WatchHistoryState};
use sparrow_tv_guide::setup::{CatalogProgress, DraftView, SetupField, SetupMessage};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceFocus {
    #[default]
    Close,
    Backdrop,
    Ambient,
    ClearHistory,
    Update,
    Refresh,
    Diagnostics,
    DiagnosticText,
    CopyDiagnostics,
    M3u,
    Epg,
    Save,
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
/// How long the first press of the Watch history control counts.
const CLEAR_CONFIRM: f64 = 4.;

#[derive(Default)]
pub(crate) struct Sheet {
    pub focus: SourceFocus,

    pub refreshing: bool,
    pub diagnostics: Option<String>,
    pub copy: DiagnosticCopy,
    pub feedback: Option<&'static str>,
    clear_armed: Deadline<()>,
    /// The offset and height of the drawn part, in logical pixels.
    shown: Rc<Cell<(f32, f32)>>,
}

async fn preference_saved(result: Option<tokio::sync::oneshot::Receiver<bool>>) -> bool {
    match result {
        Some(receipt) => receipt.await.unwrap_or(false),
        None => false,
    }
}

#[derive(Default)]
pub(crate) struct SourceFlow {
    session: u64,
    sequence: u64,
    pub sheet: Option<Sheet>,
    m3u: String,
    epg: String,
    reading: bool,
    pub saving: bool,
    pub editor: Option<(SetupField, TextEdit)>,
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
}

impl Guide {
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
                Some(sheet) if sheet.clear_armed.is_some() => ClearHistoryControl::Armed,
                _ => ClearHistoryControl::Ready,
            },
        }
    }
    /// Ends a first press. What ends it may be input that nothing handles, after
    /// which Rune draws nothing, so the control asks for its own redraw.
    pub(crate) fn disarm_clear_history(&mut self) {
        let sheet = self.source.sheet.as_mut();
        if sheet.is_some_and(|sheet| sheet.clear_armed.take().is_some()) {
            self.sender.send(Message::Redraw);
        }
    }
    pub(super) fn poll_sources(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.source
            .sheet
            .as_mut()
            .is_some_and(|sheet| due(&mut sheet.clear_armed, clock, tx).is_some())
    }
    /// Sees every key before the Guide does: any but a plain Enter ends a first
    /// press, and only a plain Enter acts on the control. Returns whether the key
    /// was a modified Enter on it.
    pub(super) fn clear_history_key(&mut self, event: &KeyEvent) -> bool {
        if event.key == Key::Enter && event.mods == Mods::NONE {
            return false;
        }
        self.disarm_clear_history();
        event.key == Key::Enter
            && self
                .source
                .sheet
                .as_ref()
                .is_some_and(|sheet| sheet.focus == SourceFocus::ClearHistory)
    }
    /// Follows the sheet's scroll. The armed control may leave the view, so any
    /// movement ends a first press.
    pub(crate) fn sheet_scrolled(&self) -> impl Fn(ScrollPos) + 'static {
        let shown = self.source.sheet.as_ref().map(|s| Rc::clone(&s.shown));
        let armed = self.clear_history_control() == ClearHistoryControl::Armed;
        let sender = armed.then(|| self.sender.clone());
        move |at| {
            let Some(shown) = &shown else { return };
            let previous = shown.replace((at.offset[1], at.viewport[1]));
            if previous.0 != at.offset[1]
                && let Some(sender) = &sender
            {
                sender.send(Message::SheetScrolled);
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
    pub(crate) fn source_edit(&mut self, field: SetupField, tx: &mut Tx) {
        if !self.source.draft().busy {
            self.source.editor = Some((
                field,
                TextEdit::new(self.source.field(field).as_str()).secure(),
            ));
            tx.focus_when_shown("source-editor", false);
        }
    }
    pub(crate) fn finish_edit(&mut self, commit: bool, tx: &mut Tx) {
        let Some((field, edit)) = self.source.editor.take() else {
            return;
        };
        if commit {
            *self.source.field(field) = edit.text.trim().to_owned();
            if let Some(sheet) = &mut self.source.sheet {
                sheet.feedback = None;
            }
            if let Some(setup) = &mut self.setup {
                setup.field_committed(field, self.source.draft());
            }
        }
        tx.blur();
        self.sync(tx.clock());
    }
    fn source_task(&self, task: impl Future<Output = SourceResult> + Send + 'static) {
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
                    match result {
                        Ok(_) => {
                            self.open_sources();
                            if let Some(sheet) = &mut self.source.sheet {
                                sheet.feedback = Some("Sources saved.");
                            }
                        }
                        Err(reason) => {
                            sheet.feedback = Some(match reason {
                                SourceSaveFailure::M3u => {
                                    sheet.focus = SourceFocus::M3u;
                                    "Enter a valid channel source URL."
                                }
                                SourceSaveFailure::Epg => {
                                    sheet.focus = SourceFocus::Epg;
                                    "Enter a valid Programme Guide URL."
                                }
                                SourceSaveFailure::Unavailable => "Couldn’t save sources.",
                            });
                        }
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
            _ => return false,
        }
        true
    }
    pub(super) fn sheet_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        use SourceFocus::*;
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        let focus = sheet.focus;
        match key {
            Key::Escape if !tx.key_repeat() => self.close_sources(tx),
            Key::Enter if focus == ClearHistory && !tx.key_repeat() => {
                let (offset, height) = sheet.shown.get();
                let [top, bottom] = self.layout.clear_history_row();
                if top < offset || bottom > offset + height {
                    // The viewer has to see the confirmation a key answers, so a
                    // control that was scrolled away comes back first.
                    tx.instant();
                    tx.scroll_into_view(format!("sources-{focus:?}"));
                    return true;
                }
                return self.source_action(focus, false, tx);
            }
            Key::Enter if !tx.key_repeat() => return self.source_action(focus, false, tx),
            Key::Left | Key::Right if matches!(focus, Backdrop | Ambient) => {
                return self.source_action(focus, *key == Key::Left, tx);
            }
            Key::Up | Key::Down => {
                let history = self.clear_history_control().enabled();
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
                    Update => self.update.enabled(),
                    Refresh => status
                        .as_ref()
                        .is_some_and(|s| s.configuration().is_configured()),
                    Diagnostics => status.is_some(),
                    DiagnosticText | CopyDiagnostics => expanded,
                    _ => true,
                });
                let target = if *key == Key::Down {
                    controls.position(|c| c == focus);
                    controls.next()
                } else {
                    let mut controls = controls.rev();
                    controls.position(|c| c == focus);
                    controls.next()
                };
                let Some(target) = target else { return false };
                sheet.focus = target;
                tx.instant();
                if target == DiagnosticText {
                    tx.scroll_into_view("diagnostics-body");
                } else {
                    tx.scroll_into_view(format!("sources-{target:?}"));
                }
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
            self.finish_edit(false, tx);
        }
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        sheet.focus = focus;
        let confirmed = sheet
            .clear_armed
            .take()
            .is_some_and(|((), until)| tx.clock() < until);
        self.source.sequence += 1;
        let id = self.source.sequence;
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
                    sheet.clear_armed = Some(((), tx.clock() + CLEAR_CONFIRM));
                }
            }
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
                    sheet.diagnostics = self.status.as_ref().map(|status| {
                        safe_source_diagnostics(
                            status,
                            self.screen.families().len(),
                            self.screen.group_roster().len(),
                            self.catalog.hub_diagnostics(),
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
                    tx.instant();
                    tx.scroll_into_view("sources-M3u");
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
