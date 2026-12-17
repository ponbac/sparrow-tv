//! The remote's OK on an Event card of a television's Home: a tap tunes as the
//! key comes up, and a hold opens the card's sheet on its Follow rows. The
//! Shield keeps the menu key for itself, so the hold is the remote's one way
//! there from a card with one listing. Everywhere else, and on every other
//! device, the key acts as it goes down.

use rune::{Key, KeyEvent, Tx};
use sparrow_core::{CatalogGeneration, EventKey};
use sparrow_tv_guide::home::HomeFocus;

use super::{Guide, input::chorded};

/// The card OK went down on and has not come up from. The press acts only if
/// this is still what is focused.
#[derive(PartialEq)]
pub(super) struct CentrePress {
    event: EventKey,
    generation: Option<CatalogGeneration>,
}

impl Guide {
    /// The focused card, if OK on it waits to see whether it is held. Not its
    /// "+N" chip: OK there already opens the sheet with the Follow rows.
    pub(super) fn centre_card(&self) -> Option<CentrePress> {
        if !self.keys_on_home() || !matches!(self.home.focus(), HomeFocus::Card { .. }) {
            return None;
        }
        Some(CentrePress {
            event: self.home.follow_card()?.key().clone(),
            generation: self.home.generation(),
        })
    }

    /// Hears every key come up. OK's release does what its press put off, unless
    /// a modifier is held by then: the press would not have counted with one.
    ///
    /// Rune's Android host does not say that Android canceled a release, so the
    /// Activity keeps those to itself.
    pub(super) fn centre_released(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if event.key != Key::Enter {
            return false;
        }
        let Some(pressed) = self.centre_press.take() else {
            return false;
        };
        if !chorded(event) && self.centre_card() == Some(pressed) {
            self.key(event, tx);
        }
        true
    }

    /// Another window has the keys from now on. What still comes of a press that
    /// began here, if anything, does nothing.
    pub(super) fn keys_left(&mut self) {
        self.disarm_confirmation();
        self.centre_press = None;
    }
}
