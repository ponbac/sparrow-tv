#![forbid(unsafe_code)]

//! The Channel Catalog shared by every client: parsing, matching, Channel
//! identity, refresh, search and redaction live here once, so hosted and
//! installed clients cannot drift apart. Adapters supply provider I/O,
//! persistence and presentation through the ports in this crate, and parsing,
//! matching and publication stay private to it.

mod catalog;
mod core;
mod domain;
mod identity;
mod m3u;
mod ports;
mod xmltv;

pub(crate) enum ParseFailure {
    Failed(SafeFailure),
    Cancelled,
}

impl From<SafeFailure> for ParseFailure {
    fn from(failure: SafeFailure) -> Self {
        Self::Failed(failure)
    }
}

pub use core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, BootstrapDiagnostics, CacheFlushOutcome,
    CatalogAccess, CoreEventStream, CoreScheduleIntent, PlaybackActivityLease, SparrowCore,
};
pub use domain::{
    CatalogGeneration, CatalogStatus, ChannelDetails, ChannelDirection, ChannelFamily,
    ChannelGroupFilter, ChannelGroupView, ChannelIcon, ChannelId, ChannelQuality, ChannelQuery,
    ChannelSummary, ChannelVariant, CoreError, CoreEvent, EpgFailureKind, ExcludedGroups,
    GuideProgramme, GuideSearchCopy, GuideSearchGroup, GuideSearchGroupId, GuideSearchRequest,
    GuideSearchResults, GuideSearchRow, GuideSearchRowId, GuideSearchScope, GuideSearchSection,
    GuideWindowChannel, GuideWindowQuery, InputField, InputReason, Interest, LifecycleSignal,
    M3uFailureKind, Page, PageCursor, PageLimit, PageRequest, ProgrammeSearchHit, ProgrammeSummary,
    RedactedSourceConfiguration, RefreshOutcome, RefreshReport, RefreshSkipReason, RefreshTrigger,
    ResolvedPlaybackSource, SafeFailure, ScheduleQuery, SearchRequest, SearchResults, SearchTerm,
    SnapshotOperation, SnapshotRecoveryDiagnostic, SnapshotRecoveryReason, SourceAccessError,
    SourceAccessFailure, SourceConfiguration, SourceConfigurationInput, SourceKind,
    SourceReadError, SourceState, Sport, SportsEvent, SportsSide, SportsTeam, SportsWay,
    StoreError,
};
pub use ports::{
    CatalogCacheMapping, CatalogCacheValidation, Clock, CoreAdapters, PrepareActivationOutcome,
    PrivateSourceValidators, PrivateValidatorError, RetryPolicyStore, SnapshotCandidate,
    SnapshotCandidates, SnapshotMetadata, SnapshotRevalidation, SnapshotScan, SnapshotSource,
    SnapshotStage, SnapshotStageRequest, SnapshotStore, SourceAccess, SourceByteStream, SourceKey,
    SourceRequest, SourceResponse, SourceRetryState, SystemClock, ValidatedStage,
};
