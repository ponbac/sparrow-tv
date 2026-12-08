//! The television remote's centre button on a Home Event card: a tap
//! tunes on its release, and a hold opens the card's sheet on its Follow
//! rows. The Shield keeps the menu key for itself, so the hold is the
//! remote's one way there from a card with one listing. Everywhere else,
//! and on every other form factor, the button acts on its press.

use gpui::{Context, Window};
use sparrow_core::{CatalogGeneration, EventKey};
use sparrow_tv_guide::{guide_screen::ScreenKey, home::HomeFocus};

use super::GuideSurface;
use crate::{FormFactor, HostEvent, HostKey};

/// The centre button down on a Home Event card, until its release, its
/// first repeat, or any other remote key. It is a key, not a device: a
/// keyboard's Enter held with the remote's OK can end the other's press.
#[derive(Default)]
pub(super) struct CentrePress(Option<PressedCard>);

/// What the press went down on. It holds while all three still match, as
/// the pointer's press does: focus moving, a sheet opening or the catalog
/// replacing the card each leave nothing to tune.
#[derive(PartialEq)]
struct PressedCard {
    focus: HomeFocus,
    event: EventKey,
    generation: Option<CatalogGeneration>,
}

impl GuideSurface {
    /// Takes the remote's keys before `host_event` does. Returns whether
    /// the event is spent: the press waits, or its hold or release acted.
    pub(super) fn centre_key(
        &mut self,
        event: &HostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match *event {
            HostEvent::Key {
                key: HostKey::Activate,
                held: false,
            } => {
                // A press still waiting lost its release.
                self.centre_press.0 = self.pressed_card();
                self.centre_press.0.is_some()
            }
            // Android's first repeat comes about half a second in.
            HostEvent::Key {
                key: HostKey::Activate,
                held: true,
            } => {
                let Some(pressed) = self.centre_press.0.take() else {
                    return false;
                };
                if self.holds(&pressed) {
                    self.open_follow_sheet(cx);
                }
                true
            }
            HostEvent::KeyUp {
                key: HostKey::Activate,
                canceled,
            } => {
                if let Some(pressed) = self.centre_press.0.take()
                    && !canceled
                    && self.holds(&pressed)
                {
                    self.press(ScreenKey::Activate, false, window, cx);
                }
                true
            }
            HostEvent::Key { .. } | HostEvent::Back => {
                self.centre_press.0 = None;
                false
            }
            _ => false,
        }
    }

    fn holds(&self, pressed: &PressedCard) -> bool {
        self.pressed_card().as_ref() == Some(pressed)
    }

    /// The Event card a centre press on a television's Home waits on, on
    /// Home's own screen with nothing over it. The card itself, not its
    /// "+N" chip: OK on the chip already opens the sheet that holds the
    /// Follow rows. A phone's keyboard Enter acts at once, as it always
    /// has; a desktop sends no remote keys and has `I` and the secondary
    /// click.
    fn pressed_card(&self) -> Option<PressedCard> {
        if self.host.form_factor() != FormFactor::Television
            || self.activation.is_none()
            || !self.keys_on_home()
        {
            return None;
        }
        let focus @ HomeFocus::Card { .. } = self.home.focus() else {
            return None;
        };
        Some(PressedCard {
            focus,
            event: self.home.follow_card()?.key().clone(),
            generation: self.home.generation(),
        })
    }
}
