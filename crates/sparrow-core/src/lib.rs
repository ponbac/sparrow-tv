#![forbid(unsafe_code)]

//! The Channel Catalog shared by every client: parsing, matching, Channel
//! identity, refresh, search and redaction live here once, so hosted and
//! installed clients cannot drift apart. Adapters supply provider I/O,
//! persistence and presentation through the ports in this crate, and parsing,
//! matching and publication stay private to it.

mod catalog;
mod core;
pub mod diagnostics;
mod domain;
mod events;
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
    CarriedEvent, CatalogGeneration, CatalogStatus, ChannelDetails, ChannelDirection,
    ChannelFamily, ChannelGroupFilter, ChannelGroupView, ChannelIcon, ChannelId, ChannelProfile,
    ChannelQuality, ChannelQuery, ChannelSummary, ChannelVariant, CoreError, CoreEvent,
    EpgFailureKind, EventCarrier, EventKey, EventQuery, EventSides, EventSummary, EventText,
    Follow, FollowEditError, FollowGroup, FollowStamp, FollowState, FollowSubject, FollowTarget,
    FollowText, Follows, GuideProgramme, GuideWindowChannel, GuideWindowQuery, HubAcknowledged,
    HubBackoff, HubCounts, HubFollow, HubFollowKind, HubMark, HubMerge, InputField, InputReason,
    LifecycleSignal, M3uFailureKind, Offer, Page, PageCursor, PageLimit, PageRequest,
    ProgrammeSearchHit, ProgrammeSummary, ReceivedSubject, ReceivedViewing,
    RedactedSourceConfiguration, RefreshOutcome, RefreshReport, RefreshSkipReason, RefreshTrigger,
    ReplyMismatch, ResolvedPlaybackSource, Revision, SafeFailure, ScheduleQuery, Screened,
    SearchRequest, SearchResults, SearchTerm, SharedViewing, SnapshotOperation,
    SnapshotRecoveryDiagnostic, SnapshotRecoveryReason, SourceAccessError, SourceAccessFailure,
    SourceConfiguration, SourceConfigurationInput, SourceKind, SourceReadError, SourceState, Sport,
    SportAnswer, SportId, SportsFailure, SportsOutcome, StoreError, SubjectText, ViewingFields,
    WATCH_HISTORY_GROUP_BYTES, WATCH_HISTORY_NAME_BYTES, WatchedChannelKey, WatchedFamily,
    WatchedFamilyQuery, follow_text, watch_history_group, watch_history_name, watch_history_text,
};
pub use ports::{
    CatalogCacheMapping, Clock, CoreAdapters, PrepareActivationOutcome, PrivateSourceValidators,
    PrivateValidatorError, RetryPolicyStore, SnapshotCandidate, SnapshotCandidates,
    SnapshotMetadata, SnapshotRevalidation, SnapshotScan, SnapshotSource, SnapshotStage,
    SnapshotStageRequest, SnapshotStore, SourceAccess, SourceByteStream, SourceKey, SourceRequest,
    SourceResponse, SourceRetryState, SystemClock, ValidatedStage,
};
