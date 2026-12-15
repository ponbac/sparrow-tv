#![forbid(unsafe_code)]

//! Renderer-independent state shared by installed Guide clients.
pub mod catalog;
pub mod channel_icons;
pub mod layout;
pub mod playback;
pub mod search_flow;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::tv::TvPlaybackRunner;
mod diagnostics;
mod source_diagnostics;
pub use diagnostics::{GuideDiagnostics, WorkflowDiagnostics, control_name, step_name};
pub use source_diagnostics::safe_source_diagnostics;
use std::time::Duration;
/// The kind of device a Guide window runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormFactor {
    Television,
    Handheld,
    Desktop,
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
            } => "Allow Zippa to install apps, then return here.".to_owned(),
            UpdatePhase::PermissionRequired {
                can_open_settings: false,
                ..
            } => "Enable Unknown sources for Zippa in Settings → Apps → Security & restrictions."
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
    fn start(&self, catalog: &InstalledCatalog) -> Option<TvPlaybackRunner>;
    /// An embedded picture can move with GPUI while the renderer keeps an endpoint size.
    fn embedded_picture(&self) -> bool {
        false
    }
    /// Opaque renderers must leave the controls clear of the native picture.
    fn picture_above_guide(&self) -> bool {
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
