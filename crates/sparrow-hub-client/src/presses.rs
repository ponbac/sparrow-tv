/// A press of Save or Remove, or the newest one when a check was asked
/// for. Only [`Presses`] makes one, and it can only say whether one is
/// still the newest: nothing reads a count out of it.
#[derive(Debug)]
pub(crate) struct Press(u64);

/// A Save press whose draft the host has yet to hand over. Only
/// [`Presses`] makes one.
#[derive(Debug)]
pub(crate) struct Awaited(u64);

/// Counts the Save and Remove presses of a run, and knows whether the
/// newest is a Save whose draft has not come.
#[derive(Default)]
pub(crate) struct Presses {
    newest: u64,
    awaiting_draft: bool,
}

impl Presses {
    /// A Save or Remove press: the newest from now on. A Save press
    /// waiting for its draft is superseded.
    pub(crate) fn press(&mut self) -> Press {
        self.newest += 1;
        self.awaiting_draft = false;
        Press(self.newest)
    }

    /// A Save press, whose draft is awaited until [`Self::draft_ended`].
    pub(crate) fn press_for_draft(&mut self) -> (Press, Awaited) {
        let press = self.press();
        self.awaiting_draft = true;
        (press, Awaited(self.newest))
    }

    /// The draft of `awaited` came, or never will.
    pub(crate) fn draft_ended(&mut self, awaited: &Awaited) {
        if awaited.0 == self.newest {
            self.awaiting_draft = false;
        }
    }

    /// The newest press is a Save whose draft has not come.
    pub(crate) const fn awaiting_draft(&self) -> bool {
        self.awaiting_draft
    }

    /// The newest press, for a check asked for now.
    pub(crate) const fn ask(&self) -> Press {
        Press(self.newest)
    }

    pub(crate) const fn is_newest(&self, press: &Press) -> bool {
        press.0 == self.newest
    }

    /// Nothing was pressed in this run.
    pub(crate) const fn none_pressed(&self) -> bool {
        self.newest == 0
    }
}
