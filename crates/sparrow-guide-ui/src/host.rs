use std::{sync::Arc, time::Duration};

use gpui::{App, Div, KeyDownEvent, RenderImage, Window};
use sparrow_core::ChannelDirection;
use sparrow_installed_catalog::{InstalledCatalog, SavedSourceLocations};
use sparrow_installed_playback::{tv::TvPlaybackRunner, watch_history::ViewingSignals};
use sparrow_tv_guide::{guide_screen::ScreenKey, now_focus::Direction, setup::SetupField};

use crate::FormFactor;

/// One guide window's native text editor and its private drafts: the Source
/// Configuration and the Hub settings, each in its own session so that saving
/// one never drops the other's unsaved text.
/// Results come back as HostEvents after the request returns.
pub trait TextEditorHost {
    fn open_query(&self, generation: u64, rect: [i32; 4], initial: &str) -> bool;
    fn close_editor(&self, generation: u64);
    fn begin_draft(&self, session: u64, seed: Option<SavedSourceLocations>) -> bool;
    /// Opens an empty Hub draft. A saved token is never put back into one.
    fn begin_hub_draft(&self, session: u64) -> bool;
    fn close_draft(&self, session: u64, form: DraftForm);
    fn edit_field(&self, session: u64, generation: u64, field: DraftField, rect: [i32; 4]) -> bool;
    fn clear_field(&self, session: u64, generation: u64, field: SetupField) -> bool;
    fn submit_draft(&self, session: u64, attempt: u64, form: DraftForm) -> bool;
    fn finish_save(&self, session: u64, attempt: u64, form: DraftForm, saved: bool);

    /// Drops the open editor as Cancelled, as a press outside it does.
    fn cancel_editor(&self);

    /// Repositions the active query editor in place without disturbing text, caret, or IME state.
    fn reposition_editor(&self, _generation: u64, _rect: [i32; 4]) {}

    fn editor_key(&self, _event: &KeyDownEvent, _cx: &mut App) -> EditorKey {
        EditorKey::Ignored
    }

    fn editor_overlay(&self, _window: &Window) -> Option<Div> {
        None
    }
}

/// A desktop query's terminal keys carry the final edit in the same input event
/// so the Guide can apply it before acting on the key.
pub enum EditorKey {
    Ignored,
    Handled,
    QueryCancelled(u64),
    QueryCommitted {
        generation: u64,
        text: String,
        key: ScreenKey,
    },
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
    /// Hides the pointer cursor until the pointer moves again.
    fn hide_cursor(&self) {}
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum UpdatePhase {
    #[default]
    Disabled,
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
    },
    Downloading {
        version: String,
        percent: Option<u8>,
    },
    ReadyToRestart {
        version: String,
    },
    ReadyToInstall {
        version: String,
    },
    PermissionRequired {
        version: String,
        can_open_settings: bool,
    },
    Installing {
        version: String,
    },
    Failed {
        version: Option<String>,
        message: &'static str,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UpdateSnapshot {
    pub revision: u64,
    pub current_version: Option<String>,
    pub phase: UpdatePhase,
}

impl UpdateSnapshot {
    pub fn enabled(&self) -> bool {
        !matches!(self.phase, UpdatePhase::Disabled)
    }

    pub fn shows_indicator(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Available { .. }
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::ReadyToRestart { .. }
                | UpdatePhase::ReadyToInstall { .. }
                | UpdatePhase::PermissionRequired { .. }
                | UpdatePhase::Installing { .. }
        )
    }

    pub fn toolbar_pill_label(&self) -> Option<String> {
        match &self.phase {
            UpdatePhase::Available { version } => Some(format!("Update {version}")),
            UpdatePhase::Downloading {
                percent: Some(pct), ..
            } => Some(format!("Updating {pct}%")),
            UpdatePhase::Downloading { version, .. } => Some(format!("Updating {version}")),
            UpdatePhase::ReadyToRestart { version } => Some(format!("Restart {version}")),
            UpdatePhase::ReadyToInstall { version }
            | UpdatePhase::PermissionRequired { version, .. } => Some(format!("Install {version}")),
            UpdatePhase::Installing { .. } => Some("Installing…".to_owned()),
            _ => None,
        }
    }

    pub fn action_label(&self) -> Option<String> {
        match &self.phase {
            UpdatePhase::Disabled => None,
            UpdatePhase::Idle
            | UpdatePhase::UpToDate
            | UpdatePhase::Failed { version: None, .. } => Some("Check for updates".to_owned()),
            UpdatePhase::Checking => Some("Checking…".to_owned()),
            UpdatePhase::Available { version }
            | UpdatePhase::Failed {
                version: Some(version),
                ..
            } => Some(format!("Update to {version}")),
            UpdatePhase::Downloading { .. } => Some("Cancel download".to_owned()),
            UpdatePhase::ReadyToRestart { .. } => Some("Restart to update".to_owned()),
            UpdatePhase::ReadyToInstall { version } => Some(format!("Install {version}")),
            UpdatePhase::PermissionRequired {
                can_open_settings: true,
                ..
            } => Some("Allow installs".to_owned()),
            UpdatePhase::PermissionRequired {
                can_open_settings: false,
                ..
            } => Some("Check permission".to_owned()),
            UpdatePhase::Installing { .. } => Some("Installing…".to_owned()),
        }
    }

    pub fn status_summary(&self) -> String {
        match &self.phase {
            UpdatePhase::Disabled => "Updates are unavailable in this build.".to_owned(),
            UpdatePhase::Idle => "Check GitHub Releases for newer versions.".to_owned(),
            UpdatePhase::Checking => "Checking GitHub Releases…".to_owned(),
            UpdatePhase::UpToDate => "Up to date.".to_owned(),
            UpdatePhase::Available { version } => format!("Version {version} is available."),
            UpdatePhase::Downloading {
                version,
                percent: Some(pct),
            } => format!("Downloading {version} ({pct}%)…"),
            UpdatePhase::Downloading { version, .. } => format!("Downloading {version}…"),
            UpdatePhase::ReadyToRestart { version } => {
                format!("Version {version} is installed. Restart to finish.")
            }
            UpdatePhase::ReadyToInstall { version } => {
                format!("Version {version} is verified and ready to install.")
            }
            UpdatePhase::PermissionRequired {
                can_open_settings: true,
                ..
            } => "Allow Sparrow to install apps, then return here.".to_owned(),
            UpdatePhase::PermissionRequired {
                can_open_settings: false,
                ..
            } => "Enable Unknown sources for Sparrow in Settings → Apps → Security & restrictions."
                .to_owned(),
            UpdatePhase::Installing { version } => {
                format!("Installing {version}…")
            }
            UpdatePhase::Failed { message, .. } => (*message).to_owned(),
        }
    }
}

/// Safe-area edges and the IME's bottom occlusion, in logical pixels.
/// The effective bottom occlusion is the greater of `bottom` and `ime`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    pub ime: f32,
}

/// Playback integration shared by the catalog worker and guide windows.
/// The runner supplies commands and snapshots. These hooks cover presentation
/// outside GPUI. Embedded playback can deliver LivePicture events instead.
pub trait PlaybackHost: Send + Sync {
    /// Starts the runner. Its viewing signals, when the host attached a
    /// Watch History recorder with [`TvPlaybackRunner::spawn_recording`],
    /// go to the recorder the Guide starts.
    fn start(
        &self,
        catalog: &InstalledCatalog,
    ) -> Option<(TvPlaybackRunner, Option<ViewingSignals>)>;
    /// An embedded picture can move with GPUI while the renderer keeps an endpoint size.
    fn embedded_picture(&self) -> bool {
        false
    }
    fn host_active(&self, _id: u64, _active: bool) {}
    fn host_destroyed(&self, _id: u64) {}
    fn set_picture_bounds(
        &self,
        _id: u64,
        _docked: Option<[i32; 4]>,
        _fullscreen: Option<[i32; 4]>,
    ) {
    }
    fn set_ambient_sampling(&self, _id: u64, _epoch: u64) {}
    /// Asks a native-surface host for a still of the current picture, so a
    /// flight can move the still instead. The box under a live `SurfaceView`
    /// never animates: GPUI cannot move it in step with its own frames.
    fn capture_flight_still(&self, _id: u64, _request: u64, _size: [u32; 2]) -> bool {
        false
    }
    fn picture_reveal_duration(&self) -> Duration {
        Duration::ZERO
    }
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
    /// A remote key came back up. `canceled` when it did not end as a
    /// press: Android says so, or the Activity stopped with the key down.
    KeyUp {
        key: HostKey,
        canceled: bool,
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
    PictureBottom(i32),
    Ambient {
        epoch: u64,
        colors: [u32; 3],
    },
    FlightStill(u64, Option<image::RgbaImage>),
    /// Latest decoded picture for an embedded host. Clear it when the session
    /// changes or video is unavailable.
    LivePicture(Option<Arc<RenderImage>>),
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
    /// The remote's menu key. On Home it opens the focused Event's sheet on
    /// its Follow rows.
    Menu,
}

pub enum Edit {
    Changed(String),
    Committed(String),
    Cancelled,
    Rejected,
}

pub enum ClipboardTarget {
    /// The Sources sheet's Copy diagnostics. `sheet` names the sheet, not a
    /// draft: the clipboard belongs to no draft.
    Source {
        sheet: u64,
        attempt: u64,
    },
    Playback {
        attempt: u64,
    },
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

/// A native draft. Each has its own session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DraftForm {
    Sources,
    Hub,
}

/// A field of a native draft. Setup offers only the Source fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DraftField {
    M3u,
    Epg,
    HubAddress,
    HubToken,
}

impl DraftField {
    pub const fn form(self) -> DraftForm {
        match self {
            Self::M3u | Self::Epg => DraftForm::Sources,
            Self::HubAddress | Self::HubToken => DraftForm::Hub,
        }
    }

    /// Whether every editor hides what is typed. The Hub address is shown so
    /// the owner can check it.
    pub const fn secret(self) -> bool {
        matches!(self, Self::HubToken)
    }
}

impl From<SetupField> for DraftField {
    fn from(field: SetupField) -> Self {
        match field {
            SetupField::M3u => Self::M3u,
            SetupField::Epg => Self::Epg,
        }
    }
}

/// Holds draft text, so it implements no `Debug`.
pub enum SourceEvent {
    Copied {
        attempt: u64,
        copied: bool,
    },
    Draft(DraftStatus),
    Field {
        generation: u64,
        field: DraftField,
        edit: FieldEdit,
        has_text: bool,
    },
    Submit {
        attempt: u64,
        m3u: String,
        epg: Option<String>,
    },
    /// The Hub draft's two fields, as typed.
    HubSubmit {
        attempt: u64,
        address: String,
        token: String,
    },
}
