//! Generation-bound Guide Search. The host owns the debounce timer and worker.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use sparrow_bounded_blocking::BlockingTaskCancellation;
use sparrow_core::{
    CatalogAccess, CatalogGeneration, ChannelId, ChannelSummary, CoreError, GuideProgramme,
    GuideSearchGroup, GuideSearchGroupId, GuideSearchRequest, GuideSearchResults, GuideSearchRow,
    GuideSearchRowId, GuideSearchScope, GuideSearchSection, InputReason, SearchTerm,
};

use crate::{PageUpdate, VariantPreferences};

pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(25);
const PAGE_SIZE: usize = 60;
const MAX_FIELD_BYTES: usize = 256;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchStatus {
    Idle,
    Invalid,
    Unavailable,
    Loading,
    Ready,
    Empty,
    Failed,
    ReconcileGeneration,
}

/// Return this ticket when the host's debounce timer elapses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SearchDebounce(u64);

/// A single bounded read for the host's serial Search worker.
pub struct SearchRead {
    id: u64,
    request: GuideSearchRequest,
    cancelled: BlockingTaskCancellation,
}

pub struct SearchCompletion {
    id: u64,
    result: Result<GuideSearchResults, CoreError>,
}

impl SearchRead {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.is_cancelled()
    }

    /// The worker can use the same cancellation while waiting for its read permit.
    pub fn cancellation(&self) -> BlockingTaskCancellation {
        self.cancelled.clone()
    }

    /// Performs the query. The caller must run it off the render thread.
    pub fn run(self, catalog: &CatalogAccess) -> SearchCompletion {
        SearchCompletion {
            id: self.id,
            result: catalog.guide_search(&self.request, || self.cancelled.is_cancelled()),
        }
    }

    /// Returns a failed read if the worker could not take the request.
    pub fn unavailable(&self) -> SearchCompletion {
        SearchCompletion {
            id: self.id,
            result: Err(CoreError::Cancelled),
        }
    }
}

/// A search tune leaves the durable Quality Variant preference alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchTune {
    pub generation: CatalogGeneration,
    pub channel: ChannelId,
}

/// One match and the Quality Variant that it plays.
pub struct SearchRow {
    row: GuideSearchRow,
    selected: usize,
}

impl SearchRow {
    fn new(mut row: GuideSearchRow, preferences: &VariantPreferences) -> Self {
        row.copies
            .sort_by_key(|copy| copy.channel.variant().map(|variant| variant.quality()));
        let mut row = Self { row, selected: 0 };
        row.select(preferences);
        row
    }

    fn select(&mut self, preferences: &VariantPreferences) {
        let copies = &self.row.copies;
        self.selected = preferences
            .preferred(copies, |copy| &copy.channel)
            .and_then(|preferred| copies.iter().position(|copy| std::ptr::eq(copy, preferred)))
            .unwrap_or_default();
    }

    pub fn id(&self) -> GuideSearchRowId {
        self.row.id
    }

    pub fn is_hidden(&self) -> bool {
        self.row.hidden
    }

    /// The Channel this row plays.
    pub fn channel(&self) -> &ChannelSummary {
        &self.row.copies[self.selected].channel
    }

    pub fn variants(&self) -> impl Iterator<Item = &ChannelSummary> {
        self.row.copies.iter().map(|copy| &copy.channel)
    }

    pub fn channel_title(&self) -> &str {
        channel_title(self.channel())
    }

    /// Whether the Programme is the match, rather than its Channel.
    pub fn matches_programme(&self) -> bool {
        matches!(self.row.id, GuideSearchRowId::Programme(_))
    }

    /// The Programme on the Channel this row plays. A Quality Variant without
    /// guide data borrows it from another one.
    pub fn programme(&self) -> Option<&GuideProgramme> {
        let copies = &self.row.copies;
        copies[self.selected]
            .programme
            .as_ref()
            .or_else(|| copies.iter().find_map(|copy| copy.programme.as_ref()))
    }
}

fn channel_title(channel: &ChannelSummary) -> &str {
    channel
        .variant()
        .map_or_else(|| channel.name(), |variant| variant.base_name())
}

/// The result list from top to bottom.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchLine {
    /// The viewer's own groups hold no match.
    NothingInOwnGroups,
    Section(GuideSearchSection),
    /// Everything below comes from hidden groups.
    Fold,
    Group(GuideSearchGroupId),
    Row(usize),
    /// Opens the rest of a hidden group's matches.
    GroupMore(GuideSearchGroupId),
}

struct Accepted {
    results: GuideSearchResults,
    rows: Vec<SearchRow>,
    lines: Vec<SearchLine>,
    /// These answer the present term, scope and groups, not earlier ones.
    current: bool,
}

impl Accepted {
    fn new(
        mut results: GuideSearchResults,
        scope: GuideSearchScope,
        preferences: &VariantPreferences,
    ) -> Self {
        let lines = lines(&results, scope);
        let rows = std::mem::take(&mut results.rows)
            .into_iter()
            .map(|row| SearchRow::new(row, preferences))
            .collect();
        Self {
            results,
            rows,
            lines,
            current: true,
        }
    }
}

fn lines(results: &GuideSearchResults, scope: GuideSearchScope) -> Vec<SearchLine> {
    let mut lines = Vec::with_capacity(results.rows.len() + results.hidden.len() * 2 + 4);
    let overview = scope == GuideSearchScope::Overview;
    let by_group =
        |row: &GuideSearchRow| row.hidden && !matches!(scope, GuideSearchScope::Group(_));
    if overview && results.own == 0 && results.hidden_count() > 0 {
        lines.push(SearchLine::NothingInOwnGroups);
    }
    let mut start = 0;
    for run in results.rows.chunk_by(|a, b| {
        a.hidden == b.hidden
            && if by_group(a) {
                a.group == b.group
            } else {
                a.section == b.section
            }
    }) {
        let first = &run[0];
        if by_group(first) {
            if overview && start == results.own && start > 0 {
                lines.push(SearchLine::Fold);
            }
            lines.push(SearchLine::Group(first.group));
        } else {
            lines.push(SearchLine::Section(first.section));
        }
        lines.extend((start..start + run.len()).map(SearchLine::Row));
        start += run.len();
        let listed_in_full = start < results.rows.len() || start == results.total;
        if overview
            && first.hidden
            && listed_in_full
            && results
                .hidden
                .iter()
                .any(|group| group.id == first.group && group.count > run.len())
        {
            lines.push(SearchLine::GroupMore(first.group));
        }
    }
    lines
}

#[derive(Default, Eq, PartialEq)]
enum Input {
    #[default]
    Empty,
    Valid(SearchTerm),
    Invalid,
}

impl Input {
    fn from_field(field: &str) -> Self {
        if field.len() > MAX_FIELD_BYTES {
            return Self::Invalid;
        }
        match SearchTerm::parse(field) {
            Ok(term) => Self::Valid(term),
            Err(CoreError::InvalidInput {
                reason: InputReason::Required,
                ..
            }) => Self::Empty,
            Err(_) => Self::Invalid,
        }
    }
}

#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    Debouncing(SearchDebounce),
    Reading {
        id: u64,
        cancelled: BlockingTaskCancellation,
    },
    Failed,
    ReconcileGeneration,
}

/// Owns Search for one viewer. The search field itself belongs to the host,
/// which passes committed edits and retains its editor focus.
pub struct SearchState {
    open: bool,
    generation: Option<CatalogGeneration>,
    now: DateTime<Utc>,
    input: Input,
    scope: GuideSearchScope,
    limit: usize,
    pending: Pending,
    accepted: Option<Accepted>,
    excluded: Arc<HashSet<String>>,
    preferences: Arc<VariantPreferences>,
}

impl SearchState {
    pub fn new(generation: Option<CatalogGeneration>) -> Self {
        Self {
            open: false,
            generation,
            now: DateTime::UNIX_EPOCH,
            input: Input::Empty,
            scope: GuideSearchScope::Overview,
            limit: PAGE_SIZE,
            pending: Pending::Idle,
            accepted: None,
            excluded: Arc::default(),
            preferences: Arc::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, now: DateTime<Utc>) {
        self.open = true;
        self.now = now;
    }

    /// Closes Search and forgets its term.
    pub fn close(&mut self) {
        self.open = false;
        self.set_term("");
    }

    pub fn set_term(&mut self, field: &str) -> Option<SearchDebounce> {
        let input = Input::from_field(field);
        if self.input == input {
            return None;
        }
        self.input = input;
        self.scope = GuideSearchScope::Overview;
        self.supersede();
        if !matches!(self.input, Input::Valid(_)) {
            self.accepted = None;
        }
        self.debounce()
    }

    /// Apply the current status after a publication or stale result.
    pub fn set_generation(
        &mut self,
        generation: Option<CatalogGeneration>,
    ) -> Option<SearchDebounce> {
        if self.generation == generation && !matches!(self.pending, Pending::ReconcileGeneration) {
            return None;
        }
        self.generation = generation;
        self.scope = GuideSearchScope::Overview;
        self.supersede();
        self.accepted = None;
        self.debounce()
    }

    /// Searches again when the hidden groups changed. The viewer sees the
    /// earlier rows meanwhile but cannot act on them.
    pub fn set_preferences(
        &mut self,
        excluded: &HashSet<String>,
        preferences: Arc<VariantPreferences>,
    ) -> Option<SearchRead> {
        if self.preferences != preferences {
            self.preferences = preferences;
            for row in self.accepted.iter_mut().flat_map(|a| &mut a.rows) {
                row.select(&self.preferences);
            }
        }
        if *self.excluded == *excluded {
            return None;
        }
        self.excluded = Arc::new(excluded.clone());
        self.scope = GuideSearchScope::Overview;
        self.read_again()
    }

    pub fn set_scope(&mut self, scope: GuideSearchScope) -> Option<SearchRead> {
        if self.scope == scope {
            return None;
        }
        self.scope = scope;
        self.read_again()
    }

    pub fn scope(&self) -> GuideSearchScope {
        self.scope
    }

    /// Searches again once a listed match has started or ended.
    pub fn set_clock(&mut self, now: DateTime<Utc>) -> Option<SearchRead> {
        self.now = now;
        self.refresh()
    }

    fn refresh(&mut self) -> Option<SearchRead> {
        let changes_at = self.accepted.as_ref()?.results.changes_at?;
        (self.is_current() && matches!(self.pending, Pending::Idle) && changes_at <= self.now)
            .then(|| self.request())
            .flatten()
    }

    pub fn status(&self) -> SearchStatus {
        if !self.open {
            return SearchStatus::Idle;
        }
        if self.input == Input::Invalid {
            return SearchStatus::Invalid;
        }
        if self.generation.is_none() {
            return SearchStatus::Unavailable;
        }
        if self.input == Input::Empty {
            return SearchStatus::Idle;
        }
        match self.pending {
            Pending::Failed => SearchStatus::Failed,
            Pending::ReconcileGeneration => SearchStatus::ReconcileGeneration,
            _ if self.found() > 0 => SearchStatus::Ready,
            _ if self.is_current() => SearchStatus::Empty,
            _ => SearchStatus::Loading,
        }
    }

    /// Whether the rows answer the present term, scope and groups. Rows from
    /// before a change stay visible until their replacement arrives.
    pub fn is_current(&self) -> bool {
        self.accepted.as_ref().is_some_and(|a| a.current)
    }

    pub fn rows(&self) -> &[SearchRow] {
        self.accepted.as_ref().map_or(&[], |a| &a.rows)
    }

    pub fn row(&self, id: GuideSearchRowId) -> Option<&SearchRow> {
        self.rows().iter().find(|row| row.id() == id)
    }

    pub fn lines(&self) -> &[SearchLine] {
        self.accepted.as_ref().map_or(&[], |a| &a.lines)
    }

    /// How many matches the viewer's own groups hold.
    pub fn own_count(&self) -> usize {
        self.accepted.as_ref().map_or(0, |a| a.results.own)
    }

    pub fn hidden_count(&self) -> usize {
        self.accepted
            .as_ref()
            .map_or(0, |a| a.results.hidden_count())
    }

    /// The hidden groups with matches, best first.
    pub fn hidden_groups(&self) -> &[GuideSearchGroup] {
        self.accepted.as_ref().map_or(&[], |a| &a.results.hidden)
    }

    pub fn hidden_group(&self, id: GuideSearchGroupId) -> Option<&GuideSearchGroup> {
        self.hidden_groups().iter().find(|group| group.id == id)
    }

    fn found(&self) -> usize {
        self.own_count() + self.hidden_count()
    }

    pub fn has_more(&self) -> bool {
        self.accepted
            .as_ref()
            .is_some_and(|a| a.current && a.rows.len() < a.results.total)
    }

    pub fn finish_debounce(&mut self, ticket: SearchDebounce) -> Option<SearchRead> {
        if !matches!(self.pending, Pending::Debouncing(current) if ticket == current) {
            return None;
        }
        self.request()
    }

    /// Extends the list once its end comes near.
    pub fn request_more(&mut self) -> Option<SearchRead> {
        if !self.has_more() || !matches!(self.pending, Pending::Idle) {
            return None;
        }
        self.limit = self.rows().len() + PAGE_SIZE;
        self.request()
    }

    pub fn retry(&mut self) -> Option<SearchRead> {
        if matches!(self.pending, Pending::Failed) {
            self.request()
        } else {
            None
        }
    }

    /// Applies a read, and returns the one to make next when these results are
    /// already out of date or their hidden group has no matches left. A failed
    /// read waits for the next clock tick instead.
    pub fn complete(&mut self, outcome: SearchCompletion) -> (PageUpdate, Option<SearchRead>) {
        let update = self.apply(outcome);
        let next = match update {
            PageUpdate::Applied if self.scope_is_gone() => {
                self.set_scope(GuideSearchScope::Overview)
            }
            PageUpdate::Applied => self.refresh(),
            _ => None,
        };
        (update, next)
    }

    fn scope_is_gone(&self) -> bool {
        match self.scope {
            GuideSearchScope::Overview => false,
            GuideSearchScope::Hidden => self.hidden_groups().is_empty(),
            GuideSearchScope::Group(id) => self.hidden_group(id).is_none(),
        }
    }

    fn apply(&mut self, outcome: SearchCompletion) -> PageUpdate {
        if !matches!(self.pending, Pending::Reading { id, .. } if id == outcome.id) {
            return PageUpdate::Superseded;
        }
        self.pending = Pending::Idle;
        match outcome.result {
            Ok(results) => {
                self.accepted = Some(Accepted::new(results, self.scope, &self.preferences));
                PageUpdate::Applied
            }
            Err(CoreError::StaleCursor { .. }) => {
                self.accepted = None;
                self.pending = Pending::ReconcileGeneration;
                PageUpdate::ReconcileGeneration
            }
            // The list still answers the term, so only its refresh or growth is
            // missing, and that is asked for again.
            Err(_) if self.is_current() => PageUpdate::Failed,
            Err(_) => {
                self.accepted = None;
                self.pending = Pending::Failed;
                PageUpdate::Failed
            }
        }
    }

    /// Resolves a listed match to the Channel it plays.
    pub fn tune(&self, id: GuideSearchRowId) -> Option<SearchTune> {
        if !self.is_current() {
            return None;
        }
        Some(SearchTune {
            generation: self.generation?,
            channel: self.row(id)?.channel().id().clone(),
        })
    }

    /// Stops the read in progress and keeps its rows only for display.
    fn supersede(&mut self) {
        if let Pending::Reading { cancelled, .. } = &self.pending {
            cancelled.cancel();
        }
        self.pending = Pending::Idle;
        self.limit = PAGE_SIZE;
        if let Some(accepted) = &mut self.accepted {
            accepted.current = false;
        }
    }

    fn debounce(&mut self) -> Option<SearchDebounce> {
        if !self.can_read() {
            return None;
        }
        let ticket = SearchDebounce(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        self.pending = Pending::Debouncing(ticket);
        Some(ticket)
    }

    fn read_again(&mut self) -> Option<SearchRead> {
        self.supersede();
        self.can_read().then(|| self.request()).flatten()
    }

    fn can_read(&self) -> bool {
        self.open && self.generation.is_some() && matches!(self.input, Input::Valid(_))
    }

    fn request(&mut self) -> Option<SearchRead> {
        let Input::Valid(term) = &self.input else {
            return None;
        };
        let request = GuideSearchRequest {
            generation: self.generation?,
            term: term.clone(),
            excluded: Arc::clone(&self.excluded),
            scope: self.scope,
            now: self.now,
            limit: self.limit,
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancelled = BlockingTaskCancellation::new();
        self.pending = Pending::Reading {
            id,
            cancelled: cancelled.clone(),
        };
        Some(SearchRead {
            id,
            request,
            cancelled,
        })
    }
}

impl Drop for SearchState {
    fn drop(&mut self) {
        self.supersede();
    }
}
