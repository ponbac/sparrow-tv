//! What a press is about.

use std::cell::RefCell;

/// What a part of the view was built from, for the presses on it. One frame can
/// take a newer state, build from it and only then run a key, all before it
/// shows, so a press is about what the frame before drew.
pub(crate) struct Drawn<T> {
    built: RefCell<Option<T>>,
    shown: Option<T>,
}

impl<T> Default for Drawn<T> {
    fn default() -> Self {
        Self {
            built: RefCell::new(None),
            shown: None,
        }
    }
}

impl<T: Clone> Drawn<T> {
    /// Notes what the view is built from.
    pub(crate) fn built(&self, from: T) {
        *self.built.borrow_mut() = Some(from);
    }

    /// A new frame begins, so what the one before built was shown.
    pub(super) fn frame_begins(&mut self) {
        self.shown.clone_from(&self.built.borrow());
    }

    /// What the viewer sees.
    pub(super) const fn shown(&self) -> Option<&T> {
        self.shown.as_ref()
    }
}
