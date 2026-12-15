#![forbid(unsafe_code)]

//! The installed Guide for Desktop, Android TV and Android handhelds, drawn
//! with GPUI. GPUI has no Android accessibility tree, so the Android packages
//! ship without TalkBack support; that is accepted.

use sparrow_guide_session::{catalog, search_flow};
mod channel_icons;
mod guide_fonts;
mod guide_surface;
mod guide_view;
mod host;

pub use catalog::{
    Catalog, FixtureSeed, HttpsProbe, Phase, ScheduleIntent, Snapshot as CatalogDiagnostics,
};
pub use guide_fonts::register as register_fonts;
pub use guide_surface::{GuideDiagnostics, GuideSurface, WorkflowDiagnostics};
pub use guide_view::{ACCENT as GUIDE_ACCENT, FormFactor, TEXT as GUIDE_TEXT};
pub use host::{
    ClipboardTarget, DraftStatus, Edit, EditorKey, FieldEdit, GuideHost, HostEvent, HostKey,
    Insets, PlaybackHost, SourceEvent, TextEditorHost, UpdatePhase, UpdateSnapshot,
};
