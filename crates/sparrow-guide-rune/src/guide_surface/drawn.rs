//! What a press is about.

use rune::ScrollPos;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// What a part of the view was built from, for the presses on it. One frame can
/// take a newer state, build from it and only then run a key, all before it
/// shows, so a press is about what the frame before drew.
pub(crate) struct Drawn<T> {
    built: RefCell<Option<T>>,
    shown: Option<T>,
}

/// The part of a scrolled column that is in view: its offset and height, in
/// logical pixels. A key acts only on a control the viewer sees, so one that
/// was scrolled away comes back first.
#[derive(Clone, Default)]
pub(crate) struct Viewport(Rc<Cell<(f32, f32)>>);

impl Viewport {
    /// Follows Rune's scroll. Returns whether the offset changed.
    pub(super) fn scrolled(&self, at: ScrollPos) -> bool {
        let offset = at.offset[1];
        self.0.replace((offset, at.viewport[1])).0 != offset
    }

    /// Whether all from `top` to `bottom` is in view. Rune moves an offset to a
    /// whole device pixel, which can cut a pixel off a control it just revealed.
    pub(super) fn holds(&self, [top, bottom]: [f32; 2]) -> bool {
        let (offset, height) = self.0.get();
        top > offset - 1. && bottom < offset + height + 1.
    }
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
