#![forbid(unsafe_code)]

//! The Android TV and handheld Guide. GPUI has no Android accessibility tree.

use sparrow_guide_session::{catalog, search_flow};
mod channel_icons;
mod guide_fonts;
mod guide_surface;
mod guide_view;
mod host;

pub use catalog::Catalog;
use catalog::Phase;
pub use guide_fonts::register as register_fonts;
pub use guide_surface::GuideSurface;
pub use guide_view::FormFactor;
pub use host::{
    ClipboardTarget, DraftStatus, Edit, FieldEdit, GuideHost, HostEvent, HostKey, Insets,
    PlaybackHost, SourceEvent, TextEditorHost, UpdatePhase, UpdateSnapshot,
};
