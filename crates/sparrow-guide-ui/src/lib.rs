//! The installed Guide for Desktop, Android TV and Android handhelds, drawn
//! with GPUI. GPUI has no Android accessibility tree, so the Android packages
//! ship without TalkBack support; that is accepted.

mod catalog;
mod channel_icons;
mod guide_fonts;
mod guide_surface;
mod guide_view;
mod host;
mod search_flow;

pub use catalog::{
    Catalog, FixtureSeed, HttpsProbe, Phase, ScheduleIntent, Snapshot as CatalogDiagnostics,
};
pub use guide_fonts::register as register_fonts;
pub use guide_surface::{
    FollowsDiagnostics, GuideDiagnostics, GuideSurface, HubDiagnostics, WorkflowDiagnostics,
};
pub use guide_view::FormFactor;
pub use host::{
    ClipboardTarget, DraftField, DraftForm, DraftStatus, Edit, EditorKey, FieldEdit, GuideHost,
    HostEvent, HostKey, Insets, PlaybackHost, SourceEvent, TextEditorHost, UpdatePhase,
    UpdateSnapshot,
};
/// The counts in [`HubDiagnostics::follows_counts`].
pub use sparrow_hub_client::FollowsCounts;
