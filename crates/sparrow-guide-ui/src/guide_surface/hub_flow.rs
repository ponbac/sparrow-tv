//! The Hub section of the Sources sheet: its own native draft, Save and test,
//! Test connection and Remove Hub. The Hub's state comes from the catalog;
//! nothing here runs unless the owner presses one of these controls.

use gpui::Context;
use sparrow_hub_client::{
    Durability, HubChecking, HubDraftError, HubError, HubRevision, HubSaveError, HubSavePress,
    HubSetup, HubState, HubStatus,
};

use super::{
    GuideSurface,
    source_flow::{FieldRequest, Presentation, SourceFlow},
};
use crate::{
    DraftField, DraftForm, DraftStatus, FieldEdit, SourceEvent,
    guide_view::{HubPanel, HubSection, ShareLine, SourceFocus},
};

const DRAFT_FAILED: &str = "Couldn’t open the Hub settings.";
const SAVE_FAILED: &str = "Couldn’t save the Hub settings.";
const REMOVE_FAILED: &str = "Couldn’t remove the Hub.";
const MISCONFIGURED: &str = "The Hub answered that it is not configured.";
const UNEXPECTED: &str = "The Hub gave an answer this version doesn’t understand.";
pub(super) const SHARE_OFF: &str = "Sends this device’s viewings to the Hub, including those already \
     recorded, and receives your other devices’. No viewing is sent or received while this is off.";
pub(super) const SHARE_ON: &str = "Turning this off stops sending and forgets viewings received here; \
     what was sent stays on the Hub.";
pub(super) const CLEAR_SHARED: &str = "Also forgets viewings received from your other devices. What is \
     on the Hub stays there, and comes back if sharing starts over. An upload already under way may \
     still arrive.";
const SHARE_FAILED: &str = "Couldn’t change watch history sharing.";
/// Turning sharing off took effect, but the disk may not keep it.
const SHARE_OFF_UNCERTAIN: &str = "Sharing is off, but it may come back on after a restart.";
/// No id for this device could be read or kept, so none is made up. Test
/// and Sport still reach the Hub, so it names only Watch History.
const DEVICE_UNKNOWN: &str =
    "No watch history is sent or received: this device’s Hub details couldn’t be read or saved.";

/// A change of sharing pressed in one sheet, as its answer finds it.
#[derive(Clone, Copy)]
struct SharePress {
    sheet: u64,
    /// The sheet's share press count after this press.
    press: u64,
    /// The sheet's Save and Remove press count at this press: one pressed
    /// since speaks for itself.
    hub_press: u64,
    on: bool,
}

/// A Remove pressed in one sheet, as its completion finds it.
#[derive(Clone, Copy)]
pub(super) struct HubRemoval {
    sheet: u64,
    /// The sheet's Hub press count after this Remove.
    press: u64,
}

/// The Hub form's native draft. The text stays in the host's editor; the
/// Guide knows only whether each field holds some.
pub(super) struct HubDraft {
    pub(super) session: u64,
    ready: bool,
    /// "Set up a Hub" was pressed. A saved Hub always shows its form.
    revealed: bool,
    has_address: bool,
    has_token: bool,
    /// The Hub shown when the first edit of what the draft holds began.
    /// What was typed is for that Hub, whatever the sheet shows since.
    typed_for: Option<HubRevision>,
    next_attempt: u64,
    pending: Option<HubSave>,
}

enum HubSave {
    /// Waiting for the host to hand over the draft, with the press the Hub
    /// recorded.
    Request(u64, HubSavePress),
    /// The Hub is being checked with it.
    Admitted(u64),
}

impl HubDraft {
    /// What the section shows. With no Hub saved, the form stays while it
    /// was revealed or while the viewer is using it: it holds typed text,
    /// one of its fields is edited (`editing`), or its Save waits. So a Hub
    /// removed meanwhile, here or elsewhere, does not fold it away.
    pub(super) fn section(draft: Option<&Self>, editing: bool, state: &HubState) -> HubSection {
        let in_use = |draft: &Self| {
            draft.revealed || editing || draft.holds_text() || draft.pending.is_some()
        };
        match state.setup() {
            HubSetup::Loading => HubSection::Loading,
            HubSetup::Off if draft.is_some_and(in_use) => HubSection::Form,
            HubSetup::Off => HubSection::Offer,
            HubSetup::Saved(_) => HubSection::Saved,
        }
    }

    const fn holds_text(&self) -> bool {
        self.has_address || self.has_token
    }

    /// An edit of one of the fields begins while the section shows
    /// `painted`. The first edit of an empty draft ties it to that Hub.
    pub(super) const fn edit_begins(&mut self, painted: HubRevision) {
        if !self.holds_text() {
            self.typed_for = Some(painted);
        }
    }

    /// The Hub a Save press is made on: the one the typed text was for, or
    /// with nothing typed the one painted.
    fn pressed_on(&self, painted: HubRevision) -> HubRevision {
        match self.typed_for {
            Some(typed_for) if self.holds_text() => typed_for,
            _ => painted,
        }
    }

    /// The session, when the draft takes an edit now.
    pub(super) fn editable_session(&self) -> Option<u64> {
        (self.ready && self.pending.is_none()).then_some(self.session)
    }

    /// What the section paints, noting the revision it shows.
    pub(super) fn panel(source: &SourceFlow, state: &HubState) -> HubPanel {
        source.hub_painted.set(state.revision());
        source.sharing_painted.set(state.sharing().is_some());
        let draft = source.hub.get();
        HubPanel {
            section: source.hub_section(state),
            status: status_line(state),
            failed: matches!(state.status(), HubStatus::Failed(_)),
            saved_origin: state
                .saved()
                .map(|saved| saved.address().origin().to_owned()),
            has_address: draft.is_some_and(|draft| draft.has_address),
            has_token: draft.is_some_and(|draft| draft.has_token),
            saving: draft.is_some_and(|draft| draft.pending.is_some()),
            remove_armed: source.armed(SourceFocus::HubRemove),
            sharing: state.sharing().is_some(),
            share_line: share_line(state),
            failure: source.hub_failure(),
        }
    }
}

/// The section's status line. It names the host, never the whole address.
fn status_line(state: &HubState) -> String {
    let host = state.saved().map_or("", |saved| saved.address().host());
    match state.status() {
        HubStatus::Removing => "Removing the Hub…".to_owned(),
        HubStatus::Loading => "Reading the Hub settings…".to_owned(),
        HubStatus::Checking(HubChecking::New) => "Checking the new Hub settings…".to_owned(),
        HubStatus::Off => "Not set up. Sparrow works fully without a Hub.".to_owned(),
        HubStatus::Checking(HubChecking::Saved) => format!("Checking {host}…"),
        HubStatus::Unchecked => format!("Set up for {host}. Not checked yet."),
        HubStatus::Connected => format!("Connected to {host}."),
        HubStatus::Failed(error) => failure_line(error).to_owned(),
    }
}

/// What the section says of a failure, on its status line and under Share
/// watch history alike.
const fn failure_line(error: HubError) -> &'static str {
    match error {
        // No retry is promised in words: the Hub is asked again on the
        // history backoff while sharing is on, on the Follows backoff while
        // Follows are read, and when the owner presses Test.
        HubError::Unreachable => "Can’t reach the Hub.",
        HubError::Refused => "The Hub refused this device’s token. Set it up again.",
        HubError::Misconfigured => MISCONFIGURED,
        HubError::Unexpected => UNEXPECTED,
    }
}

/// The line under Share watch history: what turning it on does, why
/// sending or reading stopped, or that nothing was sent yet. Why it
/// stopped is the share's own reason, never what the status line above already says
/// (see `HubSharingStatus::failed`).
///
/// It carries no age: nothing repaints the sheet as one grows, and an age
/// that is not kept current is a false statement.
fn share_line(state: &HubState) -> ShareLine {
    let line = |text: &str, failed| ShareLine {
        text: text.to_owned(),
        failed,
    };
    let Some(sharing) = state.sharing() else {
        return line(SHARE_OFF, false);
    };
    if sharing.device_unknown() {
        return line(DEVICE_UNKNOWN, true);
    }
    if let Some(error) = sharing.failed() {
        return line(failure_line(error), true);
    }
    // Something sent before a restart counts: the Hub's account of it is
    // kept.
    if sharing.sent_age().is_none() && !sharing.accounted() {
        return line(&format!("Nothing sent yet. {SHARE_ON}"), false);
    }
    line(SHARE_ON, false)
}

/// The line Clear gains while Watch History is shared with the Hub.
pub(super) fn clear_line(state: &HubState) -> Option<&'static str> {
    state.sharing().map(|_| CLEAR_SHARED)
}

/// What a Save that stored nothing says, and the field that needs a change.
fn save_failure(error: Option<HubSaveError>) -> (&'static str, Option<SourceFocus>) {
    let address = Some(SourceFocus::HubAddress);
    let token = Some(SourceFocus::HubToken);
    match error {
        Some(HubSaveError::Draft(HubDraftError::AddressRequired)) => {
            ("Enter the Hub’s address.", address)
        }
        Some(HubSaveError::Draft(
            HubDraftError::AddressInvalid | HubDraftError::AddressInsecure,
        )) => (
            "Use an https:// address, or http:// on this device only.",
            address,
        ),
        Some(HubSaveError::Draft(HubDraftError::TokenRequired)) => {
            ("Enter the device token.", token)
        }
        Some(HubSaveError::Draft(HubDraftError::TokenForNewAddress)) => {
            ("Enter the device token again for the new address.", token)
        }
        Some(HubSaveError::Draft(HubDraftError::TokenInvalid)) => {
            ("Enter the device token exactly as the Hub gave it.", token)
        }
        Some(HubSaveError::Check(HubError::Refused)) => ("The Hub refused this token.", token),
        Some(HubSaveError::Check(HubError::Misconfigured)) => (MISCONFIGURED, None),
        Some(HubSaveError::Check(HubError::Unreachable)) => {
            ("Couldn’t reach the Hub at that address.", address)
        }
        Some(HubSaveError::Check(HubError::Unexpected)) => (UNEXPECTED, None),
        Some(HubSaveError::Superseded) => (
            "Save or Remove was pressed again before this Save finished.",
            None,
        ),
        Some(HubSaveError::Changed) => (
            "The saved Hub changed. Enter its address and token.",
            address,
        ),
        Some(HubSaveError::Storage(_)) | None => (SAVE_FAILED, None),
    }
}

/// What became of the draft a new one replaces.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Replaced {
    /// It is still open on the host, which closes it now.
    Open,
    /// The host closed it, as it does with a draft whose Save it took.
    ClosedByHost,
}

impl GuideSurface {
    /// Opens a fresh Hub draft in the sheet in place of the one there, in
    /// one step: focus is reconciled with the section the new draft gives,
    /// never with a sheet that has no draft in between.
    pub(super) fn begin_hub_draft(&mut self, revealed: bool) {
        self.open_hub_draft(revealed, Replaced::Open);
    }

    fn open_hub_draft(&mut self, revealed: bool, replaced: Replaced) {
        if !self.sources_sheet_open() {
            return;
        }
        self.close_source_editor(|field| field.form() == DraftForm::Hub);
        if replaced == Replaced::Open
            && let Some(previous) = self
                .source
                .as_ref()
                .and_then(|source| source.hub.get())
                .map(|hub| hub.session)
        {
            self.host.close_draft(previous, DraftForm::Hub);
        }
        self.source_sequence += 1;
        let session = self.source_sequence;
        let begun = self.host.begin_hub_draft(session);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if !begun {
            source.report_open_failure(DraftForm::Hub, DRAFT_FAILED);
        }
        self.set_hub_draft(Some(HubDraft {
            session,
            ready: false,
            revealed,
            has_address: false,
            has_token: false,
            typed_for: None,
            next_attempt: 0,
            pending: None,
        }));
    }

    /// Replaces the Hub draft with an empty one, its form `revealed` or
    /// not, while the surface is shown; a hidden surface only closes it and
    /// gets a new one when shown again. What the host held is gone with it.
    pub(super) fn restart_hub_draft(&mut self, revealed: bool) {
        if self.activation.is_some() {
            self.begin_hub_draft(revealed);
        } else {
            self.close_hub_draft();
        }
    }

    /// Starts the Hub draft over after an edit of it ended without the
    /// Guide hearing how: the host may hold text the Guide does not know
    /// of. The new draft keeps whether the viewer opened the form, so a
    /// form shown only for its editor gives way once nothing keeps it.
    pub(super) fn restart_hub_draft_after_forced_end(&mut self) {
        let revealed = self
            .source
            .as_ref()
            .and_then(|source| source.hub.get())
            .is_some_and(|hub| hub.revealed);
        self.restart_hub_draft(revealed);
    }

    /// Closes the sheet's Hub draft and an editor open on one of its fields,
    /// with no draft replacing it.
    fn close_hub_draft(&mut self) {
        if self
            .source
            .as_ref()
            .is_none_or(|source| source.hub.get().is_none())
        {
            return;
        }
        self.close_source_editor(|field| field.form() == DraftForm::Hub);
        if let Some(previous) = self.set_hub_draft(None) {
            self.host.close_draft(previous.session, DraftForm::Hub);
        }
    }

    /// Asks again for a Hub draft the host turned away or closed while the
    /// surface was hidden.
    pub(super) fn renew_hub_draft(&mut self) {
        if self.activation.is_none() || !self.sources_sheet_open() {
            return;
        }
        let renew = match self.source.as_ref().and_then(|source| source.hub.get()) {
            None => Some(false),
            Some(hub) if !hub.ready && hub.pending.is_none() => Some(hub.revealed),
            Some(_) => None,
        };
        if let Some(revealed) = renew {
            self.begin_hub_draft(revealed);
        }
    }

    /// Takes the state the Hub last published. The update task runs this on
    /// every change, and a Save's or Remove's reply runs it first: the Hub
    /// publishes what a Save or Remove produced before it replies, so the
    /// reply is handled on that state whichever of the two wakes first.
    pub(super) fn take_published_hub_state(&mut self, cx: &mut Context<Self>) {
        let state = self.catalog.hub_state().borrow().clone();
        self.hub_state_changed(state, cx);
    }

    pub(super) fn hub_state_changed(&mut self, state: HubState, cx: &mut Context<Self>) {
        let followed = self.hub.permit();
        let received = self.hub.received().cloned();
        self.hub = state;
        self.follow_received(received.as_ref());
        self.reconcile_hub_focus();
        if self.hub.permit() != followed {
            self.follow_hub_on_home(cx);
        }
        cx.notify();
    }

    /// Hands focus on a control the Hub section no longer shows to the
    /// section's first control.
    pub(super) fn reconcile_hub_focus(&mut self) {
        let Some(source) = self.source.as_ref() else {
            return;
        };
        let section = source.hub_section(&self.hub);
        if !section.shows(source.focus) {
            self.focus_source(section.first().unwrap_or(SourceFocus::Ambient));
        }
    }

    /// "Set up a Hub" gives way to the form, and focus moves into it.
    pub(super) fn reveal_hub_form(&mut self) {
        if let Some(source) = self.source.as_mut()
            && let Some(hub) = source.hub.get_mut()
        {
            hub.revealed = true;
            source.focus = SourceFocus::HubAddress;
        }
    }

    /// Checks the saved Hub. The status line shows the outcome.
    /// Does nothing while this sheet's own Save waits: that Save checks the
    /// settings it saves.
    pub(super) fn test_hub(&mut self) {
        let Some(source) = self
            .source
            .as_mut()
            .filter(|source| source.hub.get().is_none_or(|hub| hub.pending.is_none()))
        else {
            return;
        };
        let tested = self.catalog.hub().map(|hub| hub.test());
        source.say(tested.is_none().then_some("Couldn’t test the Hub."));
    }

    /// Turns sharing Watch History with the Hub the section last painted
    /// the other way from how it painted it. The Hub's state shows the
    /// change once it is written; the sheet says only when it could not be
    /// made, or may not be kept. Asking for what already holds is no
    /// failure, so a second press before the repaint does no harm. Whether
    /// the press is taken at all is the Hub's to say: not while a Save or
    /// Remove waits, from any sheet.
    pub(super) fn share_history(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let on = !source.sharing_painted.get();
        let painted = source.hub_painted.get();
        let Some(hub) = self.catalog.hub() else {
            source.say(Some(SHARE_FAILED));
            return;
        };
        let Some(shared) = hub.share_history(painted, on) else {
            return;
        };
        source.say(None);
        source.share_presses += 1;
        let pressed = SharePress {
            sheet: source.sheet,
            press: source.share_presses,
            hub_press: source.hub_presses,
            on,
        };
        cx.spawn(async move |view, cx| {
            let shared = shared.await.and_then(Result::ok);
            let _ = view.update(cx, |view, cx| view.share_answered(pressed, shared, cx));
        })
        .detach();
    }

    /// What a change of sharing pressed as `pressed` came to: `None`, it
    /// was not made. Only the latest press in the sheet speaks, and not
    /// over a Save or Remove pressed since, so a failure an earlier press
    /// met never shows beside the state a later one made. The state the
    /// Hub published is taken in first, so the sentence and the control
    /// change together.
    fn share_answered(
        &mut self,
        pressed: SharePress,
        shared: Option<Durability>,
        cx: &mut Context<Self>,
    ) {
        self.take_published_hub_state(cx);
        let Some(source) = self.source.as_mut().filter(|source| {
            source.presentation == Presentation::Sheet
                && source.sheet == pressed.sheet
                && source.share_presses == pressed.press
                && source.hub_presses == pressed.hub_press
        }) else {
            return;
        };
        let line = match shared {
            None => SHARE_FAILED,
            Some(Durability::Uncertain) if !pressed.on => SHARE_OFF_UNCERTAIN,
            // On is on now; should a restart lose it, the switch shows
            // off, which is what the disk then holds.
            Some(Durability::Durable | Durability::Uncertain) => return,
        };
        source.say(Some(line));
        cx.notify();
    }

    /// Asks the host to hand over the Hub draft for Save and test. The Save
    /// is pressed now, on the Hub the typed text was for, or with nothing
    /// typed on the one the section last painted.
    pub(super) fn submit_hub_draft(&mut self) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let painted = source.hub_painted.get();
        let Some(hub) = source
            .hub
            .get_mut()
            .filter(|hub| hub.ready && hub.pending.is_none())
        else {
            return;
        };
        // Without a Hub that runs nothing could be saved, so no token is
        // asked for.
        let Some(press) = self
            .catalog
            .hub()
            .and_then(|client| client.begin_save(hub.pressed_on(painted)))
        else {
            source.report_failure(DraftForm::Hub, SAVE_FAILED);
            return;
        };
        hub.next_attempt += 1;
        let attempt = hub.next_attempt;
        source.hub_presses += 1;
        if self.host.submit_draft(hub.session, attempt, DraftForm::Hub) {
            hub.pending = Some(HubSave::Request(attempt, press));
            source.say(None);
        } else {
            source.report_failure(DraftForm::Hub, SAVE_FAILED);
        }
    }

    pub(super) fn hub_event(&mut self, session: u64, update: SourceEvent, cx: &mut Context<Self>) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let Some(hub) = source.hub.get_mut().filter(|hub| hub.session == session) else {
            return;
        };
        match update {
            SourceEvent::Draft(DraftStatus::Opened) => {
                hub.ready = true;
                source.draft_opened(DraftForm::Hub);
            }
            SourceEvent::Draft(DraftStatus::OpenRejected) => {
                source.report_open_failure(DraftForm::Hub, DRAFT_FAILED);
            }
            SourceEvent::Draft(DraftStatus::SaveRejected { attempt }) if matches!(hub.pending, Some(HubSave::Request(pending, _)) if pending == attempt) =>
            {
                hub.pending = None;
                source.report_failure(DraftForm::Hub, SAVE_FAILED);
                self.field_use_ended(None);
            }
            SourceEvent::Field {
                generation,
                field,
                edit,
                has_text,
            } if source
                .request
                .is_some_and(|request| request.matches(generation, field)) =>
            {
                let waiting = source.request.take().and_then(FieldRequest::waiting);
                match (edit, field) {
                    (FieldEdit::Committed | FieldEdit::Cleared, DraftField::HubAddress) => {
                        hub.has_address = has_text;
                        source.editor_touched(DraftForm::Hub);
                    }
                    (FieldEdit::Committed | FieldEdit::Cleared, DraftField::HubToken) => {
                        hub.has_token = has_text;
                        source.editor_touched(DraftForm::Hub);
                    }
                    (FieldEdit::Rejected, _) => source.say(Some("Couldn’t open the keyboard.")),
                    _ => source.editor_touched(DraftForm::Hub),
                }
                self.field_use_ended(waiting);
            }
            SourceEvent::HubSubmit {
                attempt,
                address,
                token,
            } => {
                let press = match hub.pending.take() {
                    Some(HubSave::Request(pending, press)) if pending == attempt => press,
                    other => {
                        hub.pending = other;
                        return;
                    }
                };
                hub.pending = Some(HubSave::Admitted(attempt));
                let Some(save) = self
                    .catalog
                    .hub()
                    .map(|hub| hub.save(press, address, token))
                else {
                    self.hub_saved(session, attempt, Err(None), cx);
                    return;
                };
                cx.spawn(async move |view, cx| {
                    let result = save.await.ok_or(None).and_then(|saved| saved.map_err(Some));
                    let _ =
                        view.update(cx, |view, cx| view.hub_saved(session, attempt, result, cx));
                })
                .detach();
            }
            _ => return,
        }
        cx.notify();
    }

    /// `Err(None)`: the Hub could not be asked.
    fn hub_saved(
        &mut self,
        session: u64,
        attempt: u64,
        result: Result<Durability, Option<HubSaveError>>,
        cx: &mut Context<Self>,
    ) {
        self.take_published_hub_state(cx);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let Some(hub) = source.hub.get_mut().filter(|hub| {
            hub.session == session
                && matches!(hub.pending, Some(HubSave::Admitted(admitted)) if admitted == attempt)
        }) else {
            return;
        };
        hub.pending = None;
        self.host
            .finish_save(session, attempt, DraftForm::Hub, result.is_ok());
        match result {
            Ok(durability) => {
                source.drop_waiting_focus(DraftForm::Hub);
                source.say(Some(match durability {
                    Durability::Durable => "Hub saved.",
                    // Not durable is still the settings in use.
                    Durability::Uncertain => "Hub saved, but it may not be kept after a restart.",
                }));
                // The host closed the saved draft. A hidden surface gets a new
                // one when it is shown again.
                if self.activation.is_some() {
                    self.open_hub_draft(false, Replaced::ClosedByHost);
                } else {
                    self.set_hub_draft(None);
                }
            }
            Err(error) => {
                let (feedback, field) = save_failure(error);
                source.report_failure(DraftForm::Hub, feedback);
                if error == Some(HubSaveError::Changed) {
                    // What was typed was for a Hub no longer saved: the host
                    // forgets it too, and a retry starts from empty fields.
                    self.restart_hub_draft(true);
                }
                if let Some(field) = field {
                    self.point_at(field);
                }
            }
        }
        // A form no longer in use may have given way while the Save ran.
        self.field_use_ended(None);
        cx.notify();
    }

    pub(super) fn remove_hub(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        source.hub_presses += 1;
        let asked = HubRemoval {
            sheet: source.sheet,
            press: source.hub_presses,
        };
        let Some(removal) = self.catalog.hub().map(|hub| hub.remove()) else {
            self.hub_removed(asked, None, cx);
            return;
        };
        cx.spawn(async move |view, cx| {
            let removed = removal.await.and_then(Result::ok);
            let _ = view.update(cx, |view, cx| view.hub_removed(asked, removed, cx));
        })
        .detach();
    }

    /// `None`: nothing was removed. A Save or Remove pressed in the sheet
    /// after this one reports for itself, and keeps its draft.
    pub(super) fn hub_removed(
        &mut self,
        asked: HubRemoval,
        removed: Option<Durability>,
        cx: &mut Context<Self>,
    ) {
        self.take_published_hub_state(cx);
        let Some(source) = self.source.as_mut().filter(|source| {
            source.presentation == Presentation::Sheet
                && source.sheet == asked.sheet
                && source.hub_presses == asked.press
        }) else {
            return;
        };
        source.say(Some(match removed {
            Some(Durability::Durable) => "Hub removed.",
            Some(Durability::Uncertain) => "Hub removed, but it may come back after a restart.",
            None => REMOVE_FAILED,
        }));
        if removed.is_some() {
            // What was typed belonged to the Hub just removed. A hidden
            // surface gets a new draft when it is shown again.
            self.restart_hub_draft(false);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
