use super::DiagnosticCopy;
use super::{Guide, Message};
use rune::{Key, TextEdit, Tx};
use sparrow_core::CatalogStatus;
use sparrow_guide_session::{
    catalog::{SourceSaveFailure, refresh_summary},
    safe_source_diagnostics,
};
use sparrow_installed_catalog::{GuideBackdrop, SavedSourceLocations};
use sparrow_language::{Text, text};
use sparrow_tv_guide::setup::{CatalogProgress, DraftView, SetupField, SetupMessage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceFocus {
    #[default]
    Close,
    Backdrop,
    Ambient,
    Language,
    Update,
    AutomaticUpdates,
    Refresh,
    Diagnostics,
    DiagnosticText,
    CopyDiagnostics,
    M3u,
    Epg,
    Save,
}

const REFRESH_FAILED: Text = text(
    "Couldn’t refresh sources.",
    "Kunde inte uppdatera källorna.",
);

#[derive(Default)]
pub(crate) struct Sheet {
    pub focus: SourceFocus,

    pub refreshing: bool,
    pub diagnostics: Option<String>,
    pub copy: DiagnosticCopy,
    pub feedback: Option<Text>,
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
    pub(super) pending_automatic_updates: Option<(u64, bool)>,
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
    Seed(Result<Option<SavedSourceLocations>, ()>),
    Saved(Result<CatalogStatus, SourceSaveFailure>),
    Refreshed(Text),
    Retry(Option<CatalogProgress>),
    Backdrop(u64, bool),
    Ambient(u64, bool),
    Language(bool),
    AutomaticUpdates(u64, bool),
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
        self.sync_update_toolbar();
        if !self.update.enabled()
            && let Some(sheet) = &mut self.source.sheet
            && matches!(
                sheet.focus,
                SourceFocus::Update | SourceFocus::AutomaticUpdates
            )
        {
            sheet.focus = SourceFocus::Language;
        }
        true
    }

    pub(crate) fn open_sources(&mut self) {
        self.source.reset();
        self.source.sheet = Some(Sheet::default());
        self.hover = None;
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
    /// Whether the board is opaque `INK` instead of letting the backdrop show between and
    /// through its cards. Rune can then shift the drawn cards as the board scrolls, which
    /// the Shield's GPU needs.
    pub(crate) fn solid_board(&self) -> bool {
        match self.backdrop() {
            GuideBackdrop::Flat => true,
            GuideBackdrop::AuroraDrift => false,
            GuideBackdrop::NordicGradient | GuideBackdrop::ChannelTint => {
                self.form == sparrow_guide_session::FormFactor::Television
            }
        }
    }
    pub(crate) fn ambient_light(&self) -> bool {
        self.source
            .pending_ambient
            .map_or_else(|| self.catalog.ambient_light(), |(_, value)| value)
    }
    pub(crate) fn automatic_updates(&self) -> bool {
        self.source
            .pending_automatic_updates
            .map_or_else(|| self.catalog.automatic_updates(), |(_, value)| value)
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
                    sheet.feedback = Some(text(
                        "Couldn’t save backdrop.",
                        "Kunde inte spara bakgrunden.",
                    ));
                }
                return !ok;
            }
            SourceResult::Ambient(id, ok) if source.pending_ambient.is_some_and(|p| p.0 == id) => {
                source.pending_ambient = None;
                if !ok
                    && current
                    && let Some(sheet) = &mut source.sheet
                {
                    sheet.feedback = Some(text(
                        "Couldn’t save ambient light.",
                        "Kunde inte spara stämningsljuset.",
                    ));
                }
                return !ok;
            }
            SourceResult::Language(false) if current => {
                let Some(sheet) = &mut source.sheet else {
                    return false;
                };
                sheet.feedback = Some(text(
                    "Couldn’t save the language.",
                    "Kunde inte spara språket.",
                ));
            }
            SourceResult::AutomaticUpdates(id, ok)
                if source.pending_automatic_updates.is_some_and(|p| p.0 == id) =>
            {
                source.pending_automatic_updates = None;
                if !ok
                    && current
                    && let Some(sheet) = &mut source.sheet
                {
                    sheet.feedback = Some(text(
                        "Couldn’t save automatic updates.",
                        "Kunde inte spara valet av automatiska uppdateringar.",
                    ));
                }
                self.start_automatic_update();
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
                                sheet.feedback =
                                    Some(text("Sources saved.", "Källorna är sparade."));
                            }
                        }
                        Err(reason) => {
                            sheet.feedback = Some(match reason {
                                SourceSaveFailure::M3u => {
                                    sheet.focus = SourceFocus::M3u;
                                    text(
                                        "Enter a valid channel source URL.",
                                        "Ange en giltig adress till kanalkällan.",
                                    )
                                }
                                SourceSaveFailure::Epg => {
                                    sheet.focus = SourceFocus::Epg;
                                    text(
                                        "Enter a valid Programme Guide URL.",
                                        "Ange en giltig adress till programguiden.",
                                    )
                                }
                                SourceSaveFailure::Unavailable => {
                                    text("Couldn’t save sources.", "Kunde inte spara källorna.")
                                }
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
            Key::Enter if !tx.key_repeat() => return self.source_action(focus, false, tx),
            Key::Left | Key::Right
                if matches!(focus, Backdrop | Ambient | Language | AutomaticUpdates) =>
            {
                return self.source_action(focus, *key == Key::Left, tx);
            }
            Key::Up | Key::Down => {
                let status = &self.status;
                let expanded = sheet.diagnostics.is_some();
                let order = [
                    Close,
                    Backdrop,
                    Ambient,
                    Language,
                    Update,
                    AutomaticUpdates,
                    Refresh,
                    Diagnostics,
                    DiagnosticText,
                    CopyDiagnostics,
                    M3u,
                    Epg,
                    Save,
                ];
                let mut controls = order.into_iter().filter(|item| match item {
                    Update | AutomaticUpdates => self.update.enabled(),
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
            Language => {
                let language = self.catalog.language().borrow().other();
                let saved = self.catalog.set_language(language);
                sheet.feedback = None;
                self.source_task(
                    async move { SourceResult::Language(preference_saved(saved).await) },
                );
            }
            AutomaticUpdates => {
                sheet.feedback = None;
                let enabled = !self.automatic_updates();
                let saved = self.catalog.set_automatic_updates(enabled);
                self.source.pending_automatic_updates = Some((id, enabled));
                self.source_task(async move {
                    SourceResult::AutomaticUpdates(id, preference_saved(saved).await)
                });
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
                    } => UpdateCommand::Start { automatic: false },
                    Downloading { .. } => UpdateCommand::Cancel,
                    ReadyToRestart { .. } | ReadyToInstall { .. } | PermissionRequired { .. } => {
                        UpdateCommand::Finish
                    }
                    Disabled | Checking | Installing { .. } => return false,
                });
            }
            Refresh if !sheet.refreshing => {
                let Some(refresh) = self.catalog.refresh_now() else {
                    sheet.feedback = Some(REFRESH_FAILED);
                    return true;
                };
                sheet.refreshing = true;
                sheet.feedback = None;
                self.source_task(async move {
                    SourceResult::Refreshed(
                        refresh
                            .await
                            .map_or(REFRESH_FAILED, |report| refresh_summary(&report)),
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
                    sheet.feedback = Some(text("Enter the channel source.", "Ange kanalkällan."));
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
