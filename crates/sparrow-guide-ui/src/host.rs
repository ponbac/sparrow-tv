pub use sparrow_guide_session::{Insets, PlaybackHost, UpdatePhase, UpdateSnapshot};

use gpui::{App, Window};
use sparrow_core::ChannelDirection;
use sparrow_installed_catalog::SavedSourceLocations;

use sparrow_tv_guide::{now_focus::Direction, setup::SetupField};

use crate::FormFactor;

/// One guide window's native text editor and private Source Configuration draft.
/// Results come back as HostEvents after the request returns.
pub trait TextEditorHost {
    fn open_query(&self, generation: u64, rect: [i32; 4], initial: &str) -> bool;
    fn close_editor(&self, generation: u64);
    fn begin_draft(&self, session: u64, seed: Option<SavedSourceLocations>) -> bool;
    fn close_draft(&self, session: u64);
    fn edit_field(&self, session: u64, generation: u64, field: SetupField, rect: [i32; 4]) -> bool;
    fn clear_field(&self, session: u64, generation: u64, field: SetupField) -> bool;
    fn submit_draft(&self, session: u64, attempt: u64) -> bool;
    fn finish_save(&self, session: u64, attempt: u64, saved: bool);

    /// Drops the open editor as Cancelled, as a press outside it does.
    fn cancel_editor(&self);

    /// Repositions the active query editor in place without disturbing text, caret, or IME state.
    fn reposition_editor(&self, _generation: u64, _rect: [i32; 4]) {}
}

/// Window integration for the shared guide.
pub trait GuideHost: TextEditorHost {
    fn id(&self) -> u64;
    /// Selects the Guide's layout profile and input model.
    fn form_factor(&self) -> FormFactor;
    fn initial_insets(&self) -> Insets {
        Insets::default()
    }
    fn set_immersive(&self, _immersive: bool) {}
    fn supports_picture_in_picture(&self) -> bool {
        false
    }
    /// Returns whether the host accepted a request to enter picture-in-picture.
    fn enter_picture_in_picture(&self) -> bool {
        false
    }
    fn guide_painted(&self) {}
    fn finish(&self, window: &mut Window);
    fn copy_diagnostics(&self, target: ClipboardTarget, text: &str, cx: &mut App) -> bool;

    fn initial_update(&self) -> UpdateSnapshot {
        UpdateSnapshot::default()
    }
    fn check_for_update(&self, _manual: bool) {}
    fn start_update(&self) {}
    fn finish_update(&self) {}
    fn cancel_update(&self) {}
    /// Whether the active window is in a non-playback Guide state eligible to launch an OS install dialog.
    fn set_update_prompt_eligible(&self, _eligible: bool) {}
}

pub enum HostEvent {
    Presented,
    Insets(Insets),
    PictureInPicture(bool),
    Back,
    Key {
        key: HostKey,
        held: bool,
    },
    Edited {
        generation: u64,
        edit: Edit,
    },
    Source {
        session: u64,
        update: SourceEvent,
    },
    PlaybackDiagnosticsCopied {
        attempt: u64,
        copied: bool,
    },
    PicturePlaced,
    Ambient {
        epoch: u64,
        colors: [u32; 3],
    },
    FlightStill(u64, Option<image::RgbaImage>),
    Update(UpdateSnapshot),
    /// Sent when an Activity resumes so the surface re-publishes its current prompt eligibility.
    RefreshUpdateEligibility,
}

#[derive(Clone, Copy)]
pub enum HostKey {
    Other,
    Arrow(Direction),
    Activate,
    Channel(ChannelDirection),
    TogglePause,
    Stop,
    Resume,
    Pause,
}

pub enum Edit {
    Changed(String),
    Committed(String),
    Cancelled,
    Rejected,
}

pub enum ClipboardTarget {
    Source { session: u64, attempt: u64 },
    Playback { attempt: u64 },
}

pub enum DraftStatus {
    Opened,
    OpenRejected,
    SaveRejected { attempt: u64 },
}

#[derive(Clone, Copy)]
pub enum FieldEdit {
    Committed,
    Cancelled,
    Rejected,
    Cleared,
}

pub enum SourceEvent {
    Copied {
        attempt: u64,
        copied: bool,
    },
    Draft(DraftStatus),
    Field {
        generation: u64,
        field: SetupField,
        edit: FieldEdit,
        has_text: bool,
    },
    Submit {
        attempt: u64,
        m3u: String,
        epg: Option<String>,
    },
}
