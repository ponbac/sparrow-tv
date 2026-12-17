//! The optional Hub in the Sources sheet: its form, Save and test, Test
//! connection and Remove Hub. The Hub's state comes from the catalog, and
//! nothing here runs unless the viewer presses one of these controls.

use super::{
    Guide, Message,
    drawn::Drawn,
    follows_list::FollowsSection,
    source_flow::{EditField, SourceFocus, SourceResult},
};
use sparrow_hub_client::{
    Durability, HubChecking, HubDraftError, HubError, HubRemoveError, HubRevision, HubSaveError,
    HubSetup, HubShareError, HubState, HubStatus, SavedHub,
};
use sparrow_installed_catalog::{FollowsState, HubDraft, TokenEdit};

const TOKEN_FOR_NEW_ADDRESS: &str = "Enter the device token again for the new address.";
const TOKEN_FORGOTTEN: &str = "Enter the device token again.";
const NOTHING_PASTED: &str =
    "Nothing was pasted. Copy the address or the token alone, without a line break.";
const REMOVED_NOTHING: &str = "Another Hub was saved meanwhile. Nothing was removed.";
const SAVE_FAILED: &str = "Couldn’t save the Hub settings.";
const MISCONFIGURED: &str = "The Hub answered that it is not configured.";
const UNEXPECTED: &str = "The Hub gave an answer this version doesn’t understand.";
/// Over Save and test: what saving starts by itself. Sharing Watch History is
/// its own choice, further up.
pub(crate) const SAVE_SYNCS: &str = "Once saved, your Follows are kept in step with this Hub.";
pub(super) const SHARE_OFF: &str = "Sends this device’s viewings to the Hub, including those already \
     recorded, and receives your other devices’. No viewing is sent or received while this is off.";
pub(super) const SHARE_ON: &str = "Turning this off stops sending and forgets viewings received here; \
     what was sent stays on the Hub.";
/// Before [`SHARE_ON`]: whether an upload was confirmed.
pub(super) const CONFIRMED: &str = "Upload confirmed.";
pub(super) const UNCONFIRMED: &str = "No confirmed upload yet.";
pub(super) const CLEAR_SHARED: &str = "Also forgets viewings received from your other devices. What is \
     on the Hub stays there, and comes back if sharing starts over. An upload already under way may \
     still arrive.";
pub(super) const SHARE_FAILED: &str = "Couldn’t change watch history sharing.";
pub(super) const SHARE_CHANGED: &str = "The saved Hub changed. Sharing was not turned on or off.";
/// Turning sharing off took effect, but the disk may not keep it.
pub(super) const SHARE_OFF_UNCERTAIN: &str =
    "Sharing is off, but it may come back on after a restart.";
/// No id for this device could be read or kept, so none is made up. Test and
/// Sport still reach the Hub, so it names only Watch History.
pub(super) const DEVICE_UNKNOWN: &str =
    "No watch history is sent or received: this device’s Hub details couldn’t be read or saved.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HubField {
    Address,
    Token,
}

/// What the Hub section shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HubSection {
    /// The saved settings are being read.
    Loading,
    /// No Hub: one button reveals the form.
    Offer,
    /// The form for a first Hub.
    Form,
    /// A saved Hub: Test and Remove, then the form that changes it.
    Saved,
}

impl HubSection {
    pub(crate) const fn has_form(self) -> bool {
        matches!(self, Self::Form | Self::Saved)
    }

    /// Whether the sheet shows `focus` with this section. It always shows the
    /// controls of the other sections.
    pub(crate) const fn shows(self, focus: SourceFocus) -> bool {
        match focus {
            SourceFocus::HubSetUp => matches!(self, Self::Offer),
            SourceFocus::HubTest | SourceFocus::HubRemove | SourceFocus::HubShare => {
                matches!(self, Self::Saved)
            }
            SourceFocus::HubAddress | SourceFocus::HubToken | SourceFocus::HubSave => {
                self.has_form()
            }
            _ => true,
        }
    }

    const fn first(self) -> Option<SourceFocus> {
        match self {
            Self::Loading => None,
            Self::Offer => Some(SourceFocus::HubSetUp),
            Self::Form => Some(SourceFocus::HubAddress),
            Self::Saved => Some(SourceFocus::HubTest),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum HubPress {
    Save,
    Remove,
    /// Share watch history, on or off.
    Share,
}

/// A press that waits for its answer.
#[derive(Clone, Copy)]
struct Pending {
    press: u64,
    kind: HubPress,
    /// The settings shown at the press, which a failure is about.
    shown: HubRevision,
    /// A typed token went meanwhile. The answer comes first: one that clears
    /// the form or has its own words leaves nothing to say about it.
    forgot: bool,
}

/// The saved settings the sheet drew, and whether it drew sharing as on.
#[derive(Clone, Copy)]
pub(super) struct HubDrawn {
    revision: HubRevision,
    sharing: bool,
}

/// What the sheet holds about the Hub. It goes with the sheet, and it holds a
/// typed token, so it has no `Debug`.
#[derive(Default)]
pub(crate) struct HubForm {
    /// "Set up a Hub" was pressed. A saved Hub always shows its form.
    revealed: bool,
    draft: HubDraft,
    /// The open edit of the token, which knows the Hub that token is for.
    token_edit: Option<TokenEdit>,
    /// The newest press still waiting for its answer. An answer to an older
    /// press has nothing left to say here.
    pending: Option<Pending>,
    pub(super) drawn: Drawn<HubDrawn>,
    /// Why the last Save failed, or what the form asks for. The section shows
    /// it with the fields.
    pub(crate) failure: Option<&'static str>,
}

impl HubForm {
    pub(super) fn text(&self, field: HubField) -> &str {
        match field {
            HubField::Address => self.draft.address(),
            HubField::Token => self.draft.token(),
        }
    }

    pub(super) fn edit_begins(&mut self, field: HubField, shown: &HubState) {
        self.token_edit = match field {
            HubField::Address => None,
            HubField::Token => {
                let saved = shown.saved().map(SavedHub::address);
                Some(self.draft.begin_token(saved))
            }
        };
        self.failure = None;
    }

    /// Keeps what was typed, as it was typed. The failure line stays: a press
    /// on Save ends the edit, and the button must not move under it.
    pub(super) fn commit(&mut self, field: HubField, text: String, saved: Option<&SavedHub>) {
        match field {
            HubField::Address => {
                if self.draft.set_address(text, saved.map(SavedHub::address)) {
                    self.failure = Some(TOKEN_FOR_NEW_ADDRESS);
                }
            }
            HubField::Token => {
                if let Some(edit) = self.token_edit.take() {
                    self.draft.set_token(edit, text);
                }
            }
        }
    }

    /// Notes that the sheet is built from `state`.
    pub(crate) fn built(&self, state: &HubState) {
        self.drawn.built(HubDrawn {
            revision: state.revision(),
            sharing: state.sharing().is_some(),
        });
    }

    pub(crate) const fn saving(&self) -> bool {
        matches!(
            self.pending,
            Some(Pending {
                kind: HubPress::Save,
                ..
            })
        )
    }

    /// The press that waits for its answer.
    #[cfg(test)]
    pub(super) fn waiting(&self) -> Option<u64> {
        self.pending.map(|pending| pending.press)
    }
}

/// The section's status line. It names the host, never the whole address.
pub(crate) fn status_line(state: &HubState) -> String {
    let host = state.saved().map_or("", |saved| saved.address().host());
    match state.status() {
        HubStatus::Removing => "Removing the Hub…".to_owned(),
        HubStatus::Loading => "Reading the Hub settings…".to_owned(),
        HubStatus::Checking(HubChecking::New) => "Checking the new Hub settings…".to_owned(),
        HubStatus::Off => "Not set up. Zippa works fully without a Hub.".to_owned(),
        HubStatus::Checking(HubChecking::Saved) => format!("Checking {host}…"),
        HubStatus::Unchecked => format!("Set up for {host}. Not checked yet."),
        HubStatus::Connected => format!("Connected to {host}."),
        HubStatus::Failed(error) => failure_line(error).to_owned(),
    }
}

/// What the section says of a failure, on its status line and under Share watch
/// history alike.
const fn failure_line(error: HubError) -> &'static str {
    match error {
        // No retry is promised: when the Hub is asked again depends on sharing
        // and on Follows, each with its own wait, or on a press on Test.
        HubError::Unreachable => "Can’t reach the Hub.",
        HubError::Refused => "The Hub refused this device’s token. Set it up again.",
        HubError::Misconfigured => MISCONFIGURED,
        HubError::Unexpected => UNEXPECTED,
    }
}

/// The line under Share watch history, and whether it reports a failure: what
/// turning it on does, why sending or receiving stopped, or whether the Hub
/// confirmed an upload. Why it stopped is the share's own reason, never what the
/// status line above already says (see `HubSharingStatus::failed`).
///
/// It never says that nothing was sent: the Hub may hold a batch whose answer
/// this device did not live to read. With an account kept from an earlier run it
/// says neither, since viewings that were passed over, not sent, move that
/// account too.
///
/// It carries no age: nothing redraws the sheet as one grows, and an age that
/// is not kept current is a false statement.
pub(crate) fn share_line(state: &HubState) -> (String, bool) {
    let Some(sharing) = state.sharing() else {
        return (SHARE_OFF.to_owned(), false);
    };
    if sharing.device_unknown() {
        return (DEVICE_UNKNOWN.to_owned(), true);
    }
    if let Some(error) = sharing.failed() {
        return (failure_line(error).to_owned(), true);
    }
    let line = if sharing.sent_age().is_some() {
        format!("{CONFIRMED} {SHARE_ON}")
    } else if sharing.accounted() {
        SHARE_ON.to_owned()
    } else {
        format!("{UNCONFIRMED} {SHARE_ON}")
    };
    (line, false)
}

/// The line Clear watch history gains while it is shared with the Hub.
pub(crate) fn clear_line(state: &HubState) -> Option<&'static str> {
    state.sharing().map(|_| CLEAR_SHARED)
}

/// Everything the sheet draws of `state`. The Hub publishes after every request
/// for Watch History or Follows, and most of those change no word here.
fn drawn(
    state: &HubState,
    follows: &FollowsState,
) -> (HubRevision, HubStatus, (String, bool), FollowsSection) {
    (
        state.revision(),
        state.status(),
        share_line(state),
        FollowsSection::of(follows, state),
    )
}

/// What a Save that stored nothing says, and the field that needs a change.
/// `None`: the Hub could not be asked.
const fn save_failure(error: Option<HubSaveError>) -> (&'static str, Option<SourceFocus>) {
    const ADDRESS: Option<SourceFocus> = Some(SourceFocus::HubAddress);
    const TOKEN: Option<SourceFocus> = Some(SourceFocus::HubToken);
    let Some(error) = error else {
        return (SAVE_FAILED, None);
    };
    match error {
        HubSaveError::Draft(error) => match error {
            HubDraftError::AddressRequired => ("Enter the Hub’s address.", ADDRESS),
            HubDraftError::AddressInvalid | HubDraftError::AddressInsecure => (
                "Use an https:// address, or http:// on this device only.",
                ADDRESS,
            ),
            HubDraftError::TokenRequired => ("Enter the device token.", TOKEN),
            HubDraftError::TokenForNewAddress => (TOKEN_FOR_NEW_ADDRESS, TOKEN),
            HubDraftError::TokenInvalid => {
                ("Enter the device token exactly as the Hub gave it.", TOKEN)
            }
        },
        HubSaveError::Check(error) => match error {
            HubError::Refused => ("The Hub refused this token.", TOKEN),
            HubError::Misconfigured => (MISCONFIGURED, None),
            HubError::Unreachable => ("Couldn’t reach the Hub at that address.", ADDRESS),
            HubError::Unexpected => (UNEXPECTED, None),
        },
        HubSaveError::Superseded => (
            "Save or Remove was pressed again before this Save finished.",
            None,
        ),
        HubSaveError::Changed => (
            "The saved Hub changed. Enter its address and token.",
            ADDRESS,
        ),
        HubSaveError::Storage(_) => (SAVE_FAILED, None),
    }
}

impl Guide {
    /// With no Hub saved, the form stays while the viewer opened it or uses it:
    /// it holds typed text, one of its fields is edited, or its Save waits. A
    /// Hub removed meanwhile, here or in another window, does not fold it away.
    pub(crate) fn hub_section(&self) -> HubSection {
        match self.hub.setup() {
            HubSetup::Loading => HubSection::Loading,
            HubSetup::Saved(_) => HubSection::Saved,
            HubSetup::Off => {
                let editing = self.source.editing_hub();
                let in_use = self.source.sheet.as_ref().is_some_and(|sheet| {
                    editing
                        || sheet.hub.revealed
                        || !sheet.hub.draft.is_empty()
                        || sheet.hub.saving()
                });
                if in_use {
                    HubSection::Form
                } else {
                    HubSection::Offer
                }
            }
        }
    }

    /// Takes the state the Hub last published, and reports whether the sheet
    /// shows it. A press can come before that is drawn (see [`HubForm`]).
    ///
    /// Home follows the Hub's permit: a new one starts Sport over, none stops
    /// it.
    pub(super) fn take_hub_state(&mut self) -> bool {
        let revision = self.hub.revision();
        let shown = drawn(&self.hub, &self.follows);
        let followed = self.hub.permit();
        let received = self.hub.received().cloned();
        self.hub = self.catalog.hub_state().borrow().clone();
        self.follow_received(received.as_ref());
        let permit = self.hub.permit();
        if permit != followed {
            if permit.is_some() {
                self.home.start_sports();
            } else {
                self.home.stop_sports();
            }
        }
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        if self.hub.revision() != revision {
            // All of these spoke of the Hub that was saved before.
            if sheet.armed(SourceFocus::HubRemove) {
                sheet.disarm();
            }
            sheet.hub.failure = None;
            (sheet.waiting)
                .take_if(|field| matches!(field, SourceFocus::HubAddress | SourceFocus::HubToken));
            self.forget_token();
        }
        // The list of Follows is drawn in the sheet's place.
        self.open_list().is_none() && shown != drawn(&self.hub, &self.follows)
    }

    /// Refuses text for a Hub field with a line break or another control
    /// character anywhere, its ends included. Rune joins the lines of what it
    /// puts in a field, also with what the field holds, so a token could become
    /// part of a host name.
    pub(crate) fn refuse_hub_text(&mut self, text: &str) -> bool {
        let refused =
            text.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
        if let Some(sheet) = &mut self.source.sheet {
            sheet.hub.failure = refused.then_some(NOTHING_PASTED);
        }
        refused
    }

    /// Drops a typed token, closes its editor and asks for it again: when the app
    /// leaves the front, and when another Hub is saved or the saved one is
    /// removed. The viewer typed it for what the sheet showed, and would else
    /// replace it for the Hub shown now while it still belongs to the one before.
    /// Escape, a new address and a form that starts again drop one as well.
    /// Returns whether anything changed.
    fn forget_token(&mut self) -> bool {
        let editor = (self.source).close_editor(|field| field == EditField::Hub(HubField::Token));
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        let closed = editor.is_some();
        let typing = editor.is_some_and(|(_, edit)| !edit.text.is_empty());
        let form = &mut sheet.hub;
        form.token_edit = None;
        let forgotten = form.draft.drop_token() || typing;
        if forgotten {
            // The form asks for it, also where no Hub is saved now.
            form.revealed = true;
            match &mut form.pending {
                Some(pending) if pending.kind != HubPress::Share => pending.forgot = true,
                _ => form.failure = Some(TOKEN_FORGOTTEN),
            }
        }
        closed || forgotten
    }

    /// The app left the front: it was paused or stopped, went into
    /// Picture-in-Picture, or is no longer active. A token that was typed but
    /// not saved goes, and an open Hub editor closes, so coming back raises no
    /// keyboard on it. An address stays.
    pub(super) fn leave_front(&mut self) {
        let editor = (self.source).close_editor(|field| field == EditField::Hub(HubField::Address));
        let closed = editor.is_some();
        if let (Some((_, edit)), Some(sheet)) = (editor, &mut self.source.sheet) {
            let address = edit.text.clone();
            (sheet.hub).commit(HubField::Address, address, self.hub.saved());
        }
        if self.forget_token() || closed {
            // Rune did not see this, and an editor still drawn keeps its
            // keyboard.
            self.sender.send(Message::Redraw);
        }
        self.reconcile_hub_focus();
    }

    /// Hands focus on a control the section no longer shows to its first one.
    pub(super) fn reconcile_hub_focus(&mut self) {
        let section = self.hub_section();
        if let Some(sheet) = &mut self.source.sheet
            && !section.shows(sheet.focus)
        {
            sheet.focus = section.first().unwrap_or(SourceFocus::Ambient);
            sheet.disarm();
        }
    }

    /// "Set up a Hub" gives way to the form, and focus moves into it.
    pub(super) fn reveal_hub_form(&mut self) {
        if let Some(sheet) = &mut self.source.sheet {
            sheet.hub.revealed = true;
            sheet.focus = SourceFocus::HubAddress;
        }
    }

    /// Checks the saved Hub, and the status line tells how it went. A waiting
    /// Save checks the settings it saves, so Test leaves it alone. A press on a
    /// Hub that was replaced since it was drawn checks nothing.
    pub(super) fn test_hub(&mut self) {
        let shown = self.hub.revision();
        let Some(sheet) = (self.source.sheet.as_mut()).filter(|s| {
            !s.hub.saving()
                && s.hub
                    .drawn
                    .shown()
                    .is_some_and(|drawn| drawn.revision == shown)
        }) else {
            return;
        };
        sheet.hub.failure = None;
        sheet.feedback = match self.catalog.hub() {
            Some(hub) => {
                hub.test();
                None
            }
            None => Some("Couldn’t test the Hub."),
        };
    }

    /// Turns sharing Watch History with the Hub the sheet drew the other way
    /// from how it drew it, whatever state came since: the Hub refuses a press
    /// on settings replaced meanwhile. The Hub's state shows the change once it
    /// is written, and the sheet says only when it could not be made or may not
    /// be kept.
    ///
    /// A waiting Save or Remove speaks for itself, so this leaves it alone, as
    /// Test leaves a Save. The Hub refuses one from another sheet in the same
    /// way. Asking for what already holds is no failure, so a second press
    /// before the state arrives does no harm.
    pub(super) fn share_history(&mut self, press: u64) {
        let Some(sheet) = (self.source.sheet.as_mut())
            .filter(|s| s.hub.pending.is_none_or(|p| p.kind == HubPress::Share))
        else {
            return;
        };
        let Some(hub) = self.catalog.hub() else {
            sheet.feedback = Some(SHARE_FAILED);
            return;
        };
        let Some(drawn) = sheet.hub.drawn.shown().copied() else {
            return;
        };
        let on = !drawn.sharing;
        let Some(shared) = hub.share_history(drawn.revision, on) else {
            return;
        };
        sheet.hub.failure = None;
        sheet.feedback = None;
        sheet.hub.pending = Some(Pending {
            press,
            kind: HubPress::Share,
            shown: drawn.revision,
            forgot: false,
        });
        self.source_task(async move {
            let shared = shared.await.ok_or(None);
            let shared = shared.and_then(|shared| shared.map_err(Some));
            SourceResult::HubShared { press, on, shared }
        });
    }

    /// On `Err` sharing stands as it was. A change that went well says nothing,
    /// and leaves what the sheet says since the press. Returns whether anything
    /// drawn changed.
    pub(super) fn hub_shared(
        &mut self,
        press: u64,
        on: bool,
        shared: Result<Durability, Option<HubShareError>>,
    ) -> bool {
        let shown = (drawn(&self.hub, &self.follows), self.home.revision());
        let Some(no_other) = self.hub_answered(press) else {
            return false;
        };
        self.reconcile_hub_focus();
        let line = match shared {
            Err(Some(HubShareError::Changed)) => Some(SHARE_CHANGED),
            Err(Some(HubShareError::Storage(_)) | None) => no_other.then_some(SHARE_FAILED),
            Ok(Durability::Uncertain) if !on => Some(SHARE_OFF_UNCERTAIN),
            // On is on now. Should a restart lose it, the control shows Off,
            // which is what the disk then holds.
            Ok(Durability::Durable | Durability::Uncertain) => None,
        };
        if let Some(sheet) = &mut self.source.sheet
            && line.is_some()
        {
            sheet.feedback = line;
        }
        line.is_some() || shown != (drawn(&self.hub, &self.follows), self.home.revision())
    }

    pub(super) fn save_hub(&mut self, press: u64) {
        let Some(sheet) = &mut self.source.sheet else {
            return;
        };
        sheet.feedback = None;
        let shown = self.hub.revision();
        let save = self.catalog.hub().and_then(|hub| {
            let save = hub.begin_save(shown)?;
            Some(hub.save(save, sheet.hub.draft.clone()))
        });
        sheet.hub.failure = save.is_none().then_some(SAVE_FAILED);
        if let Some(save) = save {
            sheet.hub.pending = Some(Pending {
                press,
                kind: HubPress::Save,
                shown,
                forgot: false,
            });
            self.source_task(async move {
                let saved = save.await.ok_or(None);
                SourceResult::HubSaved(press, saved.and_then(|saved| saved.map_err(Some)))
            });
        }
    }

    pub(super) fn hub_saved(
        &mut self,
        press: u64,
        result: Result<Durability, Option<HubSaveError>>,
    ) -> bool {
        let Some(no_other) = self.hub_answered(press) else {
            return false;
        };
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        match result {
            Ok(durability) => {
                sheet.hub = HubForm::default();
                sheet.feedback = Some(match durability {
                    Durability::Durable => "Hub saved.",
                    // Not durable is still the settings in use.
                    Durability::Uncertain => "Hub saved, but it may not be kept after a restart.",
                });
            }
            // It would read as about the Hub saved since.
            Err(error)
                if !no_other
                    && !matches!(
                        error,
                        Some(HubSaveError::Superseded | HubSaveError::Changed)
                    ) => {}
            Err(error) => {
                let (failure, field) = save_failure(error);
                if error == Some(HubDraftError::TokenForNewAddress.into()) {
                    // Another edit would keep what the token is for.
                    sheet.hub.draft.drop_token();
                }
                if error == Some(HubSaveError::Changed) {
                    // What was typed was for a Hub no longer saved.
                    sheet.hub = HubForm {
                        revealed: true,
                        ..HubForm::default()
                    };
                }
                sheet.hub.failure = Some(failure);
                if let Some(field) = field {
                    self.point_at(field);
                }
            }
        }
        self.reconcile_hub_focus();
        true
    }

    pub(super) fn remove_hub(&mut self, press: u64) {
        let Some(sheet) = &mut self.source.sheet else {
            return;
        };
        sheet.hub.failure = None;
        // A new revision ends the confirmation, so this is the one confirmed.
        let shown = self.hub.revision();
        let Some(removal) = self.catalog.hub().map(|hub| hub.remove(shown)) else {
            sheet.feedback = Some("Couldn’t remove the Hub.");
            return;
        };
        sheet.hub.pending = Some(Pending {
            press,
            kind: HubPress::Remove,
            shown,
            forgot: false,
        });
        self.source_task(async move {
            let removed = removal.await.ok_or(None);
            SourceResult::HubRemoved(press, removed.and_then(|removed| removed.map_err(Some)))
        });
    }

    pub(super) fn hub_removed(
        &mut self,
        press: u64,
        removed: Result<Durability, Option<HubRemoveError>>,
    ) -> bool {
        let Some(no_other) = self.hub_answered(press) else {
            return false;
        };
        let Some(sheet) = &mut self.source.sheet else {
            return false;
        };
        let says = match removed {
            Ok(Durability::Durable) => Some("Hub removed."),
            Ok(Durability::Uncertain) => Some("Hub removed, but it may come back after a restart."),
            Err(Some(HubRemoveError::Changed)) => Some(REMOVED_NOTHING),
            Err(Some(HubRemoveError::Storage(_)) | None) => {
                no_other.then_some("Couldn’t remove the Hub.")
            }
        };
        // The press cleared the line, so what it says now came since.
        if says.is_some() {
            sheet.feedback = says;
        }
        if removed.is_ok() {
            // What was typed belonged to the Hub just removed.
            sheet.hub = HubForm::default();
            (self.source).close_editor(|field| matches!(field, EditField::Hub(_)));
        }
        self.reconcile_hub_focus();
        true
    }

    /// Whether the sheet shows no other Hub than at `press`, so that a failure
    /// of it reads as what it is. `None`: the sheet does not wait for that
    /// press. The Hub publishes what a Save or Remove produced before it
    /// answers, so its answer is handled on that state, whichever of the two
    /// reached the inbox first.
    fn hub_answered(&mut self, press: u64) -> Option<bool> {
        let sheet = self.source.sheet.as_mut()?;
        let pending = sheet.hub.pending.take_if(|p| p.press == press)?;
        self.take_hub_state();
        if pending.forgot
            && let Some(sheet) = &mut self.source.sheet
        {
            sheet.hub.failure = Some(TOKEN_FORGOTTEN);
        }
        Some(self.hub.revision() == pending.shown || self.hub.saved().is_none())
    }
}
