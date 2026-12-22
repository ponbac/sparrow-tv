//! Focus and host effects for the Guide's Search page.

use std::{collections::HashSet, sync::Arc};

use chrono::{DateTime, Utc};
use sparrow_core::{CatalogGeneration, GuideSearchGroupId, GuideSearchRowId, GuideSearchScope};
use sparrow_tv_guide::{
    PageUpdate, VariantPreferences,
    guide_screen::ScreenKey,
    now_focus::Direction,
    search::{
        SearchCompletion, SearchDebounce, SearchLine, SearchRead, SearchState, SearchStatus,
        SearchTune,
    },
};

const PREFETCH_TAIL_LINES: usize = 12;

/// Names nothing that a viewer searched for, so it can become an element key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchFocus {
    Field,
    Clear,
    Recent(usize),
    ClearRecent,
    Scope(GuideSearchScope),
    Retry,
    /// Shows the listed hidden group in the Guide again.
    ShowGroup,
    Row(GuideSearchRowId),
    GroupMore(GuideSearchGroupId),
}

pub enum SearchEffect {
    None,
    Edit,
    Debounce(SearchDebounce),
    Read(SearchRead),
    ReconcileGeneration,
    ClearRecent,
    ShowGroup(String),
    /// The page closed.
    Close {
        tune: Option<SearchTune>,
        /// The term, once the viewer has used its results.
        remember: Option<String>,
    },
}

impl From<Option<SearchRead>> for SearchEffect {
    fn from(read: Option<SearchRead>) -> Self {
        read.map_or(Self::None, Self::Read)
    }
}

/// How the page is laid out, which decides where the arrows go.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchLayout {
    /// The field and groups beside the results.
    Columns,
    /// The field, then a row of groups, then the results.
    Stacked,
}

/// Owns surface focus and the editor's displayed text. SearchState owns the
/// normalized term, results, request identities and worker cancellation.
pub struct SearchFlow {
    state: SearchState,
    term: String,
    focus: SearchFocus,
    recent: Arc<[String]>,
    /// Enter the results as soon as they arrive.
    entering: bool,
    /// The viewer left the field for the results.
    engaged: bool,
    /// The term has had results.
    matched: bool,
    /// Where Right returns to in the results.
    last_result: Option<SearchFocus>,
}

impl SearchFlow {
    pub fn new(generation: Option<CatalogGeneration>) -> Self {
        Self {
            state: SearchState::new(generation),
            term: String::new(),
            focus: SearchFocus::Field,
            recent: Arc::default(),
            entering: false,
            engaged: false,
            matched: false,
            last_result: None,
        }
    }

    pub fn state(&self) -> &SearchState {
        &self.state
    }

    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }

    pub fn term(&self) -> &str {
        &self.term
    }

    pub fn focus(&self) -> SearchFocus {
        self.focus
    }

    /// Earlier searches, newest first. Offered while the field is empty.
    pub fn recent(&self) -> &[String] {
        if self.term.is_empty() {
            &self.recent
        } else {
            &[]
        }
    }

    pub fn set_recent(&mut self, recent: Arc<[String]>) {
        self.recent = recent;
        self.reconcile_focus();
    }

    pub fn open(&mut self, now: DateTime<Utc>) {
        self.state.open(now);
        self.focus = SearchFocus::Field;
    }

    /// Accepts text from the current editor. The host owns IME focus and
    /// rejects updates from superseded editor sessions.
    pub fn edit(&mut self, text: String) -> Option<SearchDebounce> {
        if !self.is_open() || self.term == text {
            return None;
        }
        self.term = text;
        self.focus = SearchFocus::Field;
        self.entering = false;
        self.engaged = false;
        self.last_result = None;
        let timer = self.state.set_term(&self.term);
        // An edit that means the same search keeps its results and reads nothing.
        self.matched = self.state.is_current() && self.state.status() == SearchStatus::Ready;
        timer
    }

    pub fn set_generation(
        &mut self,
        generation: Option<CatalogGeneration>,
    ) -> Option<SearchDebounce> {
        let timer = self.state.set_generation(generation);
        self.reconcile_focus();
        timer
    }

    pub fn set_preferences(
        &mut self,
        excluded: &HashSet<String>,
        preferences: Arc<VariantPreferences>,
    ) -> Option<SearchRead> {
        let read = self.state.set_preferences(excluded, preferences);
        self.reconcile_focus();
        read
    }

    pub fn set_clock(&mut self, now: DateTime<Utc>) -> Option<SearchRead> {
        self.state.set_clock(now)
    }

    pub fn finish_debounce(&mut self, ticket: SearchDebounce) -> Option<SearchRead> {
        self.state.finish_debounce(ticket)
    }

    /// Superseded completions cannot move focus.
    pub fn complete(&mut self, completion: SearchCompletion) -> (PageUpdate, SearchEffect) {
        let (update, next) = self.state.complete(completion);
        if update == PageUpdate::Superseded {
            return (update, SearchEffect::None);
        }
        self.matched |= self.state.status() == SearchStatus::Ready;
        if self.state.is_current() || next.is_none() {
            let entering = std::mem::take(&mut self.entering);
            if let Some(target) = self.first_result().filter(|_| entering) {
                self.focus = target;
            }
        }
        self.reconcile_focus();
        (update, next.into())
    }

    /// The results are visible down to `line`, so load what comes next.
    pub fn seen(&mut self, line: usize) -> Option<SearchRead> {
        (line + PREFETCH_TAIL_LINES >= self.state.lines().len())
            .then(|| self.state.request_more())
            .flatten()
    }

    pub fn key(&mut self, key: ScreenKey, layout: SearchLayout) -> SearchEffect {
        match key {
            _ if !self.is_open() => SearchEffect::None,
            ScreenKey::Activate => self.activate(self.focus),
            ScreenKey::Arrow(direction) => {
                let target = match layout {
                    SearchLayout::Columns => self.beside(direction),
                    SearchLayout::Stacked => self.stacked(direction),
                };
                self.move_focus(target);
                SearchEffect::None
            }
        }
    }

    /// Leaves the text editor for the results without playing one. It waits for
    /// results that are still on their way.
    pub fn leave_editor(&mut self, key: ScreenKey) {
        if key == ScreenKey::Arrow(Direction::Up) {
            return;
        }
        let target = self.first_result().or_else(|| self.first_recent());
        if target.is_none() && !self.term.is_empty() && !self.state.is_current() {
            self.entering = true;
            self.engaged = true;
        }
        self.move_focus(target);
    }

    /// Activates a typed renderer target. Stale choices have no effect.
    pub fn activate(&mut self, target: SearchFocus) -> SearchEffect {
        if !self.available(target) {
            return SearchEffect::None;
        }
        self.settle(target);
        match target {
            SearchFocus::Field => SearchEffect::Edit,
            SearchFocus::Clear => {
                self.edit(String::new());
                SearchEffect::Edit
            }
            SearchFocus::Recent(index) => {
                let term = self.recent[index].clone();
                let timer = self.edit(term);
                self.entering = true;
                self.engaged = true;
                timer.map_or(SearchEffect::None, SearchEffect::Debounce)
            }
            SearchFocus::ClearRecent => {
                self.focus = SearchFocus::Field;
                SearchEffect::ClearRecent
            }
            SearchFocus::Scope(scope) => self.list(scope),
            SearchFocus::GroupMore(id) => {
                let scope = GuideSearchScope::Group(id);
                self.focus = SearchFocus::Scope(scope);
                self.entering = true;
                self.list(scope)
            }
            SearchFocus::Retry if self.state.status() == SearchStatus::ReconcileGeneration => {
                SearchEffect::ReconcileGeneration
            }
            SearchFocus::Retry => {
                self.focus = SearchFocus::Field;
                self.state.retry().into()
            }
            SearchFocus::ShowGroup => {
                let Some(group) = self.listed_group() else {
                    return SearchEffect::None;
                };
                self.focus = SearchFocus::Scope(GuideSearchScope::Overview);
                SearchEffect::ShowGroup(group)
            }
            SearchFocus::Row(id) => {
                let Some(tune) = self.state.tune(id) else {
                    return SearchEffect::None;
                };
                self.close(Some(tune))
            }
        }
    }

    /// Returns from a hidden group to the overview, then closes the page. The
    /// host handles Back from an open IME before passing it here.
    pub fn back(&mut self) -> SearchEffect {
        if self.is_open() && self.state.scope() != GuideSearchScope::Overview {
            self.settle(SearchFocus::Scope(GuideSearchScope::Overview));
            return self.list(GuideSearchScope::Overview);
        }
        self.dismiss()
    }

    pub fn dismiss(&mut self) -> SearchEffect {
        if !self.is_open() {
            return SearchEffect::None;
        }
        self.close(None)
    }

    fn close(&mut self, tune: Option<SearchTune>) -> SearchEffect {
        let term = std::mem::take(&mut self.term);
        let remember = (self.engaged && self.matched).then_some(term);
        self.state.close();
        self.focus = SearchFocus::Field;
        self.entering = false;
        self.engaged = false;
        self.matched = false;
        self.last_result = None;
        SearchEffect::Close { tune, remember }
    }

    fn list(&mut self, scope: GuideSearchScope) -> SearchEffect {
        self.last_result = None;
        self.state.set_scope(scope).into()
    }

    /// The exact name of the hidden group that the page lists alone.
    pub fn listed_group(&self) -> Option<String> {
        match self.state.scope() {
            GuideSearchScope::Group(id) => Some(self.state.hidden_group(id)?.name().to_owned()),
            _ => None,
        }
    }

    /// The groups to choose between, from the viewer's own to each hidden one.
    pub fn scopes(&self) -> impl Iterator<Item = GuideSearchScope> + '_ {
        let ready = self.state.status() == SearchStatus::Ready;
        let hidden = self.state.hidden_groups();
        [
            Some(GuideSearchScope::Overview),
            (!hidden.is_empty()).then_some(GuideSearchScope::Hidden),
        ]
        .into_iter()
        .flatten()
        .chain(hidden.iter().map(|group| GuideSearchScope::Group(group.id)))
        .filter(move |_| ready)
    }

    /// The listed scope's own control, or the field while there is none.
    fn listed_scope(&self) -> SearchFocus {
        Some(SearchFocus::Scope(self.state.scope()))
            .filter(|scope| self.available(*scope))
            .unwrap_or(SearchFocus::Field)
    }

    /// Everything below the field while no term is entered.
    fn recents(&self) -> impl Iterator<Item = SearchFocus> + '_ {
        let count = self.recent().len();
        (0..count)
            .map(SearchFocus::Recent)
            .chain((count > 0).then_some(SearchFocus::ClearRecent))
    }

    fn results(&self) -> impl Iterator<Item = SearchFocus> + '_ {
        let current = self.state.is_current();
        [SearchFocus::Retry, SearchFocus::ShowGroup]
            .into_iter()
            .filter(|target| self.available(*target))
            .chain(
                self.state
                    .lines()
                    .iter()
                    .filter(move |_| current)
                    .filter_map(|line| self.target(*line)),
            )
    }

    /// What a line of the results activates.
    pub fn target(&self, line: SearchLine) -> Option<SearchFocus> {
        match line {
            SearchLine::Row(index) => Some(SearchFocus::Row(self.state.rows()[index].id())),
            SearchLine::GroupMore(id) => Some(SearchFocus::GroupMore(id)),
            _ => None,
        }
    }

    /// Where the focus sits in the result list.
    pub fn focus_line(&self) -> Option<usize> {
        let mut lines = self.state.lines().iter();
        lines.position(|line| self.target(*line) == Some(self.focus))
    }

    /// The first match, or the only thing to do instead.
    fn first_result(&self) -> Option<SearchFocus> {
        self.results()
            .find(|target| *target != SearchFocus::ShowGroup)
    }

    fn first_recent(&self) -> Option<SearchFocus> {
        self.recents().next()
    }

    fn enter_results(&self) -> Option<SearchFocus> {
        self.last_result
            .filter(|target| self.available(*target))
            .or_else(|| self.first_result())
    }

    fn beside(&self, direction: Direction) -> Option<SearchFocus> {
        use Direction::*;
        let rail = || {
            std::iter::once(SearchFocus::Field)
                .chain(self.scopes().map(SearchFocus::Scope))
                .chain(self.recents())
        };
        match (self.focus, direction) {
            (SearchFocus::Field, Right) if self.available(SearchFocus::Clear) => {
                Some(SearchFocus::Clear)
            }
            (SearchFocus::Clear, Left | Up) => Some(SearchFocus::Field),
            (SearchFocus::Clear, Down) => rail().nth(1),
            _ if self.in_results() => match direction {
                Left => Some(self.listed_scope()),
                Right => None,
                Up | Down => step(self.results(), self.focus, direction),
            },
            (_, Right) => self.enter_results(),
            (_, Left) => None,
            (_, Up | Down) => step(rail(), self.focus, direction),
        }
    }

    fn stacked(&self, direction: Direction) -> Option<SearchFocus> {
        use Direction::*;
        match (self.focus, direction) {
            (SearchFocus::Field, Right) => {
                Some(SearchFocus::Clear).filter(|clear| self.available(*clear))
            }
            (SearchFocus::Clear, Left | Up) => Some(SearchFocus::Field),
            (SearchFocus::Field | SearchFocus::Clear, Down) => Some(self.listed_scope())
                .filter(|scope| *scope != SearchFocus::Field)
                .or_else(|| self.first_recent())
                .or_else(|| self.first_result()),
            (SearchFocus::Recent(_) | SearchFocus::ClearRecent, Up | Down) => step(
                std::iter::once(SearchFocus::Field).chain(self.recents()),
                self.focus,
                direction,
            ),
            (SearchFocus::Scope(_), _) => {
                let scopes = self.scopes().map(SearchFocus::Scope);
                match direction {
                    Up => Some(SearchFocus::Field),
                    Down => self.enter_results(),
                    Left => step(scopes, self.focus, Up),
                    Right => step(scopes, self.focus, Down),
                }
            }
            (_, Up | Down) if self.in_results() => step(self.results(), self.focus, direction)
                .or_else(|| (direction == Up).then(|| self.listed_scope())),
            _ => None,
        }
    }

    fn in_results(&self) -> bool {
        matches!(
            self.focus,
            SearchFocus::Retry
                | SearchFocus::ShowGroup
                | SearchFocus::Row(_)
                | SearchFocus::GroupMore(_)
        )
    }

    fn available(&self, target: SearchFocus) -> bool {
        if !self.is_open() {
            return false;
        }
        match target {
            SearchFocus::Field => true,
            SearchFocus::Clear => !self.term.is_empty(),
            SearchFocus::Recent(index) => index < self.recent().len(),
            SearchFocus::ClearRecent => !self.recent().is_empty(),
            SearchFocus::Scope(target) => self.scopes().any(|scope| scope == target),
            SearchFocus::Retry => matches!(
                self.state.status(),
                SearchStatus::Failed | SearchStatus::ReconcileGeneration
            ),
            SearchFocus::ShowGroup => self.state.is_current() && self.listed_group().is_some(),
            SearchFocus::Row(id) => self.state.is_current() && self.state.row(id).is_some(),
            SearchFocus::GroupMore(id) => {
                self.state.is_current() && self.state.lines().contains(&SearchLine::GroupMore(id))
            }
        }
    }

    fn move_focus(&mut self, target: Option<SearchFocus>) {
        if let Some(target) = target.filter(|target| *target != self.focus) {
            self.settle(target);
        }
    }

    fn settle(&mut self, target: SearchFocus) {
        self.focus = target;
        self.entering = false;
        self.engaged |= !matches!(target, SearchFocus::Field | SearchFocus::Clear);
        if self.in_results() {
            self.last_result = Some(target);
        }
    }

    fn reconcile_focus(&mut self) {
        if !self.available(self.focus) {
            self.focus = match self.focus {
                // The group has no matches left.
                SearchFocus::Scope(_) => self.listed_scope(),
                _ => SearchFocus::Field,
            };
        }
    }
}

/// The neighbour of `from`, or none at either end.
fn step(
    mut targets: impl Iterator<Item = SearchFocus>,
    from: SearchFocus,
    direction: Direction,
) -> Option<SearchFocus> {
    let mut previous = None;
    while let Some(target) = targets.next() {
        if target == from {
            return if direction == Direction::Up {
                previous
            } else {
                targets.next()
            };
        }
        previous = Some(target);
    }
    None
}
