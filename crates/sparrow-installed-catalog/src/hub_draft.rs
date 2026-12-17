//! What is typed into the Hub fields, and the Hub a typed token is for.

use crate::hub_settings::{HubAddress, HubDraftError};

/// The address and the token as typed, from which
/// [`HubSettings::from_draft`](crate::HubSettings::from_draft) makes the
/// settings to send.
///
/// A typed token carries its destination: the Hub in effect when its edit
/// began, kept through later edits of it. Nothing else sends a token, and a
/// token for another Hub than the one about to hear it is refused there, so
/// no order of edits, or of Saves elsewhere, can misdirect it. It holds the
/// token, so it has no `Debug`.
#[derive(Clone, Default)]
pub struct HubDraft {
    address: String,
    token: Option<TypedToken>,
}

#[derive(Clone)]
struct TypedToken {
    text: String,
    destination: Destination,
}

/// The Hub a token is for. `None`: no Hub was in effect when its edit began.
/// Only an address typed later can name it, never a saved Hub.
type Destination = Option<HubAddress>;

/// An edit of the token, from [`HubDraft::begin_token`]. Typed text becomes a
/// token only with one, so its destination is settled before it is typed.
pub struct TokenEdit(Destination);

impl HubDraft {
    /// Both fields filled in at once, over the Hub saved now.
    pub fn filled(saved: Option<&HubAddress>, address: &str, token: &str) -> Self {
        let mut draft = Self::default();
        draft.set_address(address.to_owned(), saved);
        let edit = draft.begin_token(saved);
        draft.set_token(edit, token.to_owned());
        draft
    }

    pub const fn is_empty(&self) -> bool {
        self.address.is_empty() && self.token.is_none()
    }

    pub const fn address(&self) -> &str {
        self.address.as_str()
    }

    /// The typed token, for the editor that changes it. What is sent is read
    /// with [`Self::token_for`] only.
    pub fn token(&self) -> &str {
        self.token.as_ref().map_or("", |token| token.text.as_str())
    }

    /// The typed token, when `address` is the Hub it is for. `None`: none is
    /// typed.
    pub(crate) fn token_for(&self, address: &HubAddress) -> Result<Option<&str>, HubDraftError> {
        match &self.token {
            None => Ok(None),
            Some(token) if token.destination.as_ref() == Some(address) => Ok(Some(&token.text)),
            Some(_) => Err(HubDraftError::TokenForNewAddress),
        }
    }

    /// Takes the address field's text, with the Hub saved now. Returns whether
    /// this dropped a token that was typed for another Hub.
    pub fn set_address(&mut self, text: String, saved: Option<&HubAddress>) -> bool {
        let before = std::mem::replace(&mut self.address, text);
        let Some(token) = &mut self.token else {
            return false;
        };
        let named = HubAddress::in_draft(saved, &self.address).ok();
        let kept = match &token.destination {
            Some(destination) => Some(destination) == named.as_ref(),
            None if HubAddress::is_blank(&self.address) => HubAddress::is_blank(&before),
            None => {
                token.destination = named;
                true
            }
        };
        if !kept {
            self.token = None;
        }
        !kept
    }

    /// Begins an edit of the token, with the Hub saved now. One that is
    /// already typed keeps its destination.
    pub fn begin_token(&self, saved: Option<&HubAddress>) -> TokenEdit {
        TokenEdit(match &self.token {
            Some(token) => token.destination.clone(),
            None => HubAddress::in_draft(saved, &self.address).ok(),
        })
    }

    pub fn set_token(&mut self, edit: TokenEdit, text: String) {
        let TokenEdit(destination) = edit;
        self.token = (!text.is_empty()).then_some(TypedToken { text, destination });
    }

    /// Returns whether there was a token.
    pub fn drop_token(&mut self) -> bool {
        self.token.take().is_some()
    }
}
