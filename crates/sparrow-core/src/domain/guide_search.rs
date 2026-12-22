use std::{collections::HashSet, sync::Arc};

use chrono::{DateTime, Utc};

use super::{CatalogGeneration, ChannelSummary, GuideProgramme, SearchTerm, SharedText};

/// Which matches a Guide search lists. Its counts always cover the whole catalog.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GuideSearchScope {
    /// Every match in the viewer's own groups, then the best few of each hidden group.
    #[default]
    Overview,
    /// Every match in every hidden group.
    Hidden,
    /// Every match in one hidden group.
    Group(GuideSearchGroupId),
}

/// Identifies a Channel Group within one catalog generation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GuideSearchGroupId(pub(crate) u32);

/// Identifies a result within one catalog generation. The same match keeps its
/// identity while the list grows, and when a later Programme starts.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GuideSearchRowId {
    Channel(u32),
    Programme(u32),
}

/// One search of the Guide. `now` separates what is on from what is later, and
/// Programmes that ended by then never match.
#[derive(Clone, Debug)]
pub struct GuideSearchRequest {
    pub generation: CatalogGeneration,
    pub term: SearchTerm,
    pub excluded: Arc<HashSet<String>>,
    pub scope: GuideSearchScope,
    pub now: DateTime<Utc>,
    /// The number of rows to return. A larger limit extends the same list.
    pub limit: usize,
}

/// Why a row is listed, in list order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum GuideSearchSection {
    /// The Channel's own name matches.
    Channels,
    /// A matching Programme is on.
    OnNow,
    /// A matching Programme has not started.
    Later,
    /// Only the name of the Channel's group matches.
    GroupChannels,
}

/// One Quality Variant behind a row, with the Programme it shows there: the
/// match itself, or for a Channel match what is on now or else next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideSearchCopy {
    pub channel: ChannelSummary,
    pub programme: Option<GuideProgramme>,
}

/// One match, folded over the Quality Variants that share it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideSearchRow {
    pub id: GuideSearchRowId,
    pub section: GuideSearchSection,
    pub group: GuideSearchGroupId,
    pub hidden: bool,
    /// Never empty, and in catalog order.
    pub copies: Vec<GuideSearchCopy>,
}

/// A hidden Channel Group and how many rows it holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideSearchGroup {
    pub id: GuideSearchGroupId,
    pub(crate) name: SharedText,
    pub count: usize,
}

impl GuideSearchGroup {
    /// The exact source group name.
    pub fn name(&self) -> &str {
        self.name.as_str()
    }
}

#[derive(Clone, Debug)]
pub struct GuideSearchResults {
    pub generation: CatalogGeneration,
    /// How many rows the viewer's own groups hold.
    pub own: usize,
    /// The hidden groups with matches, best first.
    pub hidden: Vec<GuideSearchGroup>,
    /// How many rows the requested scope lists in full.
    pub total: usize,
    pub rows: Vec<GuideSearchRow>,
    /// When a match next starts or ends, which makes these results out of date.
    pub changes_at: Option<DateTime<Utc>>,
}

impl GuideSearchResults {
    pub fn hidden_count(&self) -> usize {
        self.hidden.iter().map(|group| group.count).sum()
    }
}
