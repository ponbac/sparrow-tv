use super::{Deadline, Guide, Message};

use rune::{Key, KeyEvent, TextEdit, Tx};
use sparrow_guide_session::search_flow::{SearchEffect, SearchFlow, SearchFocus};
use sparrow_tv_guide::{
    PageUpdate,
    guide_screen::{ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::Direction,
    search::{SEARCH_DEBOUNCE, SearchCompletion, SearchDebounce, SearchRead, SearchView},
};

pub(crate) struct Search {
    pub flow: SearchFlow,
    pub editor: TextEdit,
    pub visible: std::ops::Range<usize>,
    pub(super) dwell: Deadline<SearchDebounce>,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            flow: SearchFlow::new(None),
            editor: TextEdit::new(""),
            visible: Default::default(),
            dwell: None,
        }
    }

    fn schedule(&mut self, timer: Option<SearchDebounce>, clock: f64) {
        if let Some(ticket) = timer {
            self.dwell = Some((ticket, clock + SEARCH_DEBOUNCE.as_secs_f64()));
        }
    }
}

impl Guide {
    pub(crate) fn open_search(&mut self, tx: &mut Tx) {
        if self.fullscreen() {
            self.toggle_fullscreen();
        }
        if self.search.flow.state().view() == SearchView::Closed {
            if !self
                .screen
                .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search))
            {
                return;
            }
            let timer = self.search.flow.open_inline();
            self.search.schedule(timer, tx.clock());
        }
        self.hover = None;
        self.search_action(SearchFocus::Field, tx);
    }

    /// Android keyboards compose every word, so the text typed so far includes it.
    fn typed(&self, edit: &TextEdit) -> String {
        let mut text = edit.text.clone();
        if self.form != sparrow_guide_session::FormFactor::Desktop
            && let Some((word, _)) = edit.preedit()
        {
            let (start, end) = (edit.anchor.min(edit.focus), edit.anchor.max(edit.focus));
            text.replace_range(start..end, word);
        }
        text
    }

    /// Rune reports committed text only, not a word being composed or deleted while composing.
    pub(super) fn poll_composition(&mut self, tx: &mut Tx) {
        if !tx.text_focused() {
            return;
        }
        if self.search.flow.state().view() != SearchView::Closed
            && self.typed(&self.search.editor) != self.search.flow.term()
        {
            self.search_changed(tx);
        }
        let filter = self.typed(&self.band.filter);
        if self
            .screen
            .group_chooser()
            .is_some_and(|c| c.filter() != filter)
        {
            self.filter_changed(tx);
        }
    }

    pub(crate) fn filter_changed(&mut self, tx: &mut Tx) {
        let filter = self.typed(&self.band.filter);
        self.choose(
            sparrow_tv_guide::group_chooser::GroupChooserIntent::Filter(filter),
            tx,
        );
    }

    pub(crate) fn search_changed(&mut self, tx: &mut Tx) {
        let timer = self.search.flow.edit(self.typed(&self.search.editor));
        self.search.schedule(timer, tx.clock());
        tx.scroll_to_instant("search-desk-list", 0., 0.);
        tx.scroll_to_instant("search-results", 0., 0.);
        self.sync(tx.clock());
    }

    pub(crate) fn dismiss_search(&mut self, tx: &mut Tx) {
        let effect = self.search.flow.back();
        self.search_input(effect, tx);
    }

    pub(crate) fn search_action(&mut self, target: SearchFocus, tx: &mut Tx) {
        let effect = self.search.flow.activate(target);
        self.search_input(effect, tx);
    }

    pub(crate) fn search_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let editing = tx.text_focused();
        let control = event.mods.ctrl || event.mods.cmd;
        if event.mods.alt || event.mods.logo {
            return false;
        }
        if matches!(event.key, Key::Command('f' | 'k')) {
            self.open_search(tx);
            let editor = &mut self.search.editor;
            editor.set_selection(0, editor.text.len());
            return true;
        }
        if !editing && !control && matches!(&event.key, Key::Text(text) if text == "/") {
            self.open_search(tx);
            return true;
        }
        if control || self.search.flow.state().view() == SearchView::Closed {
            return false;
        }
        let key = match event.key {
            Key::Escape if !tx.key_repeat() => {
                if editing && self.search.editor.is_composing() {
                    return false;
                }
                self.dismiss_search(tx);
                return true;
            }
            Key::Enter if !tx.key_repeat() => ScreenKey::Activate,
            Key::Down => ScreenKey::Arrow(Direction::Down),
            Key::Up => ScreenKey::Arrow(Direction::Up),
            Key::Left if !editing => ScreenKey::Arrow(Direction::Left),
            Key::Right if !editing => ScreenKey::Arrow(Direction::Right),
            _ => return false,
        };
        let effect = if editing {
            if self.search.editor.finish_composition() {
                self.search_changed(tx);
            }
            tx.blur();
            self.search.flow.leave_editor(key)
        } else {
            self.search.flow.key(key)
        };
        self.search_input(effect, tx);
        true
    }

    fn search_input(&mut self, effect: SearchEffect, tx: &mut Tx) {
        tx.instant();
        tx.scroll_into_view(format!("search-{:?}", self.search.flow.focus()));
        if self.search.flow.state().view() == SearchView::Closed {
            tx.blur();
            self.search.dwell = None;
            self.search.editor = TextEdit::new(self.search.flow.term());
        }
        match effect {
            SearchEffect::Edit => tx.focus_when_shown("search-input", false),
            SearchEffect::GuideKey(key) => {
                self.press(key, tx);
                return;
            }
            SearchEffect::Tune(tune) => {
                if Some(tune.generation) == self.screen.generation() {
                    self.tune_channel(tune.channel, false);
                    self.show_watch();
                }
            }
            other => self.search_effect(other, tx.clock()),
        }
        self.sync(tx.clock());
    }

    pub(super) fn sync_search(&mut self, clock: f64) {
        let timer = self.search.flow.set_generation(self.screen.generation());
        self.search.schedule(timer, clock);
        let effect = self.search.flow.set_preferences(
            self.screen.exclusions().clone(),
            std::sync::Arc::clone(self.screen.variant_preferences()),
        );
        self.search_effect(effect, clock);
    }

    fn search_effect(&mut self, effect: SearchEffect, clock: f64) {
        match effect {
            SearchEffect::Debounce(timer) => self.search.schedule(Some(timer), clock),
            SearchEffect::Read(read) => self.query_search(read),
            SearchEffect::ReconcileGeneration => self.catalog.reconcile_status(),
            _ => {}
        }
    }

    pub(super) fn query_search(&self, read: SearchRead) {
        let unavailable = read.unavailable();
        let Some(query) = self.catalog.search(read) else {
            self.sender.send(Message::Search(unavailable));
            return;
        };
        self.deliver(async move { Some(Message::Search(query.await.unwrap_or(unavailable))) });
    }

    pub(super) fn finish_search(&mut self, completion: SearchCompletion, clock: f64) -> PageUpdate {
        let (update, effect) = self.search.flow.complete(completion);
        if update == PageUpdate::ReconcileGeneration {
            self.catalog.reconcile_status();
        }
        self.search_effect(effect, clock);
        update
    }
}
