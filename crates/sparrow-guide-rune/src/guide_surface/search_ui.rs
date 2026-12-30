use super::{Deadline, Guide, Message};
use crate::guide_view::search_panel;

use rune::{Key, KeyEvent, TextEdit, Tx};
use sparrow_guide_session::search_flow::{SearchEffect, SearchFlow, SearchFocus, SearchLayout};
use sparrow_installed_catalog::ChosenFrom;
use sparrow_tv_guide::{
    PageUpdate,
    guide_screen::{ScreenFocus, ScreenKey, ToolbarFocus},
    home::HomeTab,
    now_focus::Direction,
    search::{SEARCH_DEBOUNCE, SearchCompletion, SearchDebounce, SearchRead},
};

pub(crate) struct Search {
    pub flow: SearchFlow,
    pub tab: Option<HomeTab>,
    pub editor: TextEdit,
    pub visible: std::ops::Range<usize>,
    pub(super) dwell: Deadline<SearchDebounce>,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            flow: SearchFlow::new(None),
            tab: None,
            editor: TextEdit::new(""),
            visible: Default::default(),
            dwell: None,
        }
    }

    /// Where the focus sits in the results, unless the viewer scrolled it away.
    pub(super) fn focus_line_in_view(&self) -> Option<usize> {
        self.flow
            .focus_line()
            .filter(|line| self.visible.contains(line))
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
        if !self.search.flow.is_open() {
            if !self
                .screen
                .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search))
            {
                return;
            }
            self.search.flow.set_recent(self.catalog.recent_searches());
            self.search.flow.open(self.now.to_utc());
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
        if self.search.flow.is_open() && self.typed(&self.search.editor) != self.search.flow.term()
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
        tx.scroll_to_instant("search-results", 0., 0.);
        self.sync(tx.clock());
    }

    pub(crate) fn dismiss_search(&mut self, tx: &mut Tx) {
        self.search_input(SearchFlow::dismiss, tx);
    }

    /// A press on the page. It hides the focus that keys move.
    pub(crate) fn search_press(&mut self, target: SearchFocus, tx: &mut Tx) {
        self.layout.focus_visible = false;
        if target != SearchFocus::Field {
            tx.blur();
        }
        self.search_action(target, tx);
    }

    pub(crate) fn search_action(&mut self, target: SearchFocus, tx: &mut Tx) {
        self.search.tab = None;
        self.search_input(|flow| flow.activate(target), tx);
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
        if control || !self.search.flow.is_open() {
            return false;
        }
        let key = match event.key {
            Key::Escape if !tx.key_repeat() => {
                if editing && self.search.editor.is_composing() {
                    return false;
                }
                self.search_input(SearchFlow::back, tx);
                return true;
            }
            Key::Enter if !tx.key_repeat() => ScreenKey::Activate,
            Key::Down => ScreenKey::Arrow(Direction::Down),
            Key::Up => ScreenKey::Arrow(Direction::Up),
            Key::Left if !editing => ScreenKey::Arrow(Direction::Left),
            Key::Right if !editing => ScreenKey::Arrow(Direction::Right),
            _ => return false,
        };
        self.layout.focus_visible = true;
        if let Some(tab) = self.search.tab {
            match key {
                ScreenKey::Activate => self.visit_tab(tab, tx),
                ScreenKey::Arrow(Direction::Down) => self.search_action(SearchFocus::Field, tx),
                ScreenKey::Arrow(direction) => {
                    let mut tabs = self.screen.tabs();
                    let next = match direction {
                        Direction::Left => tabs.take_while(|t| *t != tab).last(),
                        Direction::Right => tabs.find(|t| *t == tab).and_then(|_| tabs.next()),
                        _ => None,
                    };
                    self.search.tab = next.or(Some(tab));
                }
            }
            return true;
        }
        if key == ScreenKey::Arrow(Direction::Up) && self.search.flow.focus() == SearchFocus::Field
        {
            if editing && self.search.editor.finish_composition() {
                self.search_changed(tx);
            }
            tx.blur();
            self.search.tab = Some(HomeTab::Search);
            return true;
        }
        let layout = if search_panel::stacked(self.layout) {
            SearchLayout::Stacked
        } else {
            SearchLayout::Columns
        };
        if editing {
            if self.search.editor.finish_composition() {
                self.search_changed(tx);
            }
            tx.blur();
            self.search.flow.leave_editor(key);
            self.search_input(|_| SearchEffect::None, tx);
        } else {
            self.search_input(|flow| flow.key(key, layout), tx);
        }
        true
    }

    /// Runs one input on the flow, then follows it with the editor and the lists.
    fn search_input(&mut self, input: impl FnOnce(&mut SearchFlow) -> SearchEffect, tx: &mut Tx) {
        let listed = self.search.flow.state().scope();
        let effect = input(&mut self.search.flow);
        tx.instant();
        if !self.search.flow.is_open() {
            self.search.tab = None;
            self.search.dwell = None;
            // The old editor could undo back to the last search.
            self.search.editor = TextEdit::new("");
        }
        if !self.search.flow.is_open() || self.search.flow.focus() != SearchFocus::Field {
            tx.blur();
        }
        if self.typed(&self.search.editor) != self.search.flow.term() {
            self.search.editor = TextEdit::new(self.search.flow.term());
        }
        match effect {
            SearchEffect::Edit => tx.focus_when_shown("search-input", false),
            SearchEffect::ClearRecent => self.await_searches(self.catalog.clear_searches()),
            SearchEffect::ShowGroup(name) => {
                if self.home_open() {
                    self.show_home(false, tx);
                }
                let action = self.screen.show_group(&name);
                self.group_action(action, tx);
            }
            SearchEffect::Close { tune, remember } => {
                if let Some(term) = remember {
                    self.await_searches(self.catalog.remember_search(term));
                }
                if let Some(tune) = tune
                    && Some(tune.generation) == self.screen.generation()
                {
                    self.close_interests(tx);
                    self.tune_channel(tune.channel, ChosenFrom::Search);
                    self.show_watch();
                }
            }
            other => self.search_effect(other, tx.clock()),
        }
        let flow = &self.search.flow;
        if listed != flow.state().scope() {
            tx.scroll_to_instant("search-results", 0., 0.);
        }
        tx.scroll_into_view(search_panel::focus_key(flow.focus()));
        self.sync(tx.clock());
    }

    fn await_searches(&self, save: Option<tokio::sync::oneshot::Receiver<bool>>) {
        if let Some(saved) = save {
            self.deliver(async move {
                saved.await.ok();
                Some(Message::SearchesSaved)
            });
        }
    }

    pub(super) fn searches_saved(&mut self) {
        self.search.flow.set_recent(self.catalog.recent_searches());
    }

    /// The list shows these lines, so load what follows them.
    pub(crate) fn search_seen(&mut self, lines: std::ops::Range<usize>) {
        self.search.visible = lines;
        self.load_more_results();
        self.reconcile_icons();
    }

    fn load_more_results(&mut self) {
        if let Some(read) = self.search.flow.seen(self.search.visible.end) {
            self.query_search(read);
        }
    }

    pub(super) fn sync_search(&mut self, clock: f64) {
        let timer = self.search.flow.set_generation(self.screen.generation());
        self.search.schedule(timer, clock);
        let read = self.search.flow.set_preferences(
            self.screen.exclusions(),
            std::sync::Arc::clone(self.screen.variant_preferences()),
        );
        self.search_effect(read.into(), clock);
    }

    pub(super) fn sync_search_clock(&mut self) {
        if let Some(read) = self.search.flow.set_clock(self.now.to_utc()) {
            self.query_search(read);
        }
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
        let same_list = self.search.flow.state().is_current();
        let (update, effect) = self.search.flow.complete(completion);
        if update == PageUpdate::ReconcileGeneration {
            self.catalog.reconcile_status();
        }
        self.search_effect(effect, clock);
        if same_list && update == PageUpdate::Applied {
            // Its end can come into view while another read is still running.
            self.load_more_results();
        }
        update
    }
}
