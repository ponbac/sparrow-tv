//! What is typed into the Hub form, and the Hub it was typed for.

use super::hub_flow::HubField;
use sparrow_hub_client::HubRevision;
use sparrow_installed_catalog::HubAddress;

/// The form's text, as typed. A typed token belongs to the Hub the address
/// field named when it was typed, and goes when the field names another, so it
/// can never be sent to that one. It holds the token, so it has no `Debug`.
#[derive(Default)]
pub(super) struct HubDraft {
    address: String,
    token: String,
    /// The Hub the token was typed for. With none named yet, the token goes
    /// with the first address that names one.
    token_for: Option<HubAddress>,
    /// The Hub shown when the first edit of the empty form began. What was
    /// typed is for that Hub, whatever the sheet shows since.
    typed_for: Option<HubRevision>,
}

impl HubDraft {
    pub(super) const fn holds_text(&self) -> bool {
        !self.address.is_empty() || !self.token.is_empty()
    }

    pub(super) const fn text(&self, field: HubField) -> &str {
        match field {
            HubField::Address => self.address.as_str(),
            HubField::Token => self.token.as_str(),
        }
    }

    pub(super) const fn edit_begins(&mut self, shown: HubRevision) {
        if !self.holds_text() {
            self.typed_for = Some(shown);
        }
    }

    /// Takes a field's text, with the Hub saved now. Returns whether this
    /// dropped a token typed for another Hub.
    pub(super) fn set(
        &mut self,
        field: HubField,
        text: String,
        saved: Option<&HubAddress>,
    ) -> bool {
        match field {
            HubField::Address => self.address = text,
            HubField::Token => {
                self.token = text;
                self.token_for = None;
            }
        }
        let named = HubAddress::in_draft(saved, &self.address).ok();
        if self.token_for.is_none() {
            self.token_for = named;
            return false;
        }
        self.token_for != named && self.drop_token()
    }

    /// Returns whether there was a token.
    pub(super) fn drop_token(&mut self) -> bool {
        self.token_for = None;
        !std::mem::take(&mut self.token).is_empty()
    }

    /// The Hub a Save is pressed on: the one the typed text was for, or with
    /// nothing typed the one shown.
    pub(super) fn pressed_on(&self, shown: HubRevision) -> HubRevision {
        self.typed_for
            .filter(|_| self.holds_text())
            .unwrap_or(shown)
    }
}
