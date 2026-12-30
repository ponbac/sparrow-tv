#![forbid(unsafe_code)]

//! Renderer-independent state shared by installed Guide clients.
pub mod catalog;
pub mod channel_icons;
pub mod fonts;
pub mod icons;
pub mod layout;
pub mod playback;
pub mod search_flow;
use sparrow_installed_catalog::InstalledCatalog;
use sparrow_installed_playback::tv::{Casting, TvPlaybackRunner};
use sparrow_language::{Language, Text, say, text};
mod diagnostics;
mod source_diagnostics;
pub mod viewing;
pub use diagnostics::{GuideDiagnostics, WorkflowDiagnostics, control_name, step_name};
pub use source_diagnostics::safe_source_diagnostics;
const INSTALLING: Text = text("Installing…", "Installerar…");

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
        message: Text,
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

    pub fn toolbar_pill_label(&self, language: Language) -> Option<String> {
        match &self.phase {
            UpdatePhase::Available { version } => {
                Some(say!(language, "Update {version}", "Uppdatera"))
            }
            UpdatePhase::Downloading {
                percent: Some(pct), ..
            } => Some(say!(language, "Updating {pct}%", "Hämtar {pct} %")),
            UpdatePhase::Downloading { version, .. } => {
                Some(say!(language, "Updating {version}", "Hämtar…"))
            }
            UpdatePhase::ReadyToRestart { version } => {
                Some(say!(language, "Restart {version}", "Starta om"))
            }
            UpdatePhase::ReadyToInstall { version }
            | UpdatePhase::PermissionRequired { version, .. } => {
                Some(say!(language, "Install {version}", "Installera"))
            }
            UpdatePhase::Installing { .. } => Some(INSTALLING.get(language).to_owned()),
            _ => None,
        }
    }

    pub fn action_label(&self, language: Language) -> String {
        let label = match &self.phase {
            UpdatePhase::Disabled => text("Unavailable", "Inte tillgängligt"),
            UpdatePhase::Idle
            | UpdatePhase::UpToDate
            | UpdatePhase::Failed { version: None, .. } => text("Check for updates", "Sök nu"),
            UpdatePhase::Checking => text("Checking…", "Söker…"),
            UpdatePhase::Available { version }
            | UpdatePhase::Failed {
                version: Some(version),
                ..
            } => {
                return say!(language, "Update to {version}", "Hämta {version}");
            }
            UpdatePhase::Downloading { .. } => text("Cancel download", "Avbryt hämtningen"),
            UpdatePhase::ReadyToRestart { .. } => text("Restart to update", "Starta om"),
            UpdatePhase::ReadyToInstall { version } => {
                return say!(language, "Install {version}", "Installera {version}");
            }
            UpdatePhase::PermissionRequired {
                can_open_settings: true,
                ..
            } => text("Allow installs", "Tillåt installation"),
            UpdatePhase::PermissionRequired {
                can_open_settings: false,
                ..
            } => text("Check permission", "Kontrollera behörigheten"),
            UpdatePhase::Installing { .. } => INSTALLING,
        };
        label.get(language).to_owned()
    }

    pub fn status_summary(&self, language: Language) -> String {
        let summary = match &self.phase {
            UpdatePhase::Disabled => text(
                "Updates are unavailable in this build.",
                "Den här versionen kan inte uppdateras.",
            ),
            UpdatePhase::Idle => text(
                "Check GitHub Releases for newer versions.",
                "Sök efter nyare versioner på GitHub Releases.",
            ),
            UpdatePhase::Checking => text("Checking GitHub Releases…", "Söker på GitHub Releases…"),
            UpdatePhase::UpToDate => text("Up to date.", "Du har den senaste versionen."),
            UpdatePhase::Available { version } => {
                return say!(
                    language,
                    "Version {version} is available.",
                    "Version {version} finns att hämta."
                );
            }
            UpdatePhase::Downloading {
                version,
                percent: Some(pct),
            } => {
                return say!(
                    language,
                    "Downloading {version} ({pct}%)…",
                    "Hämtar {version} ({pct} %)…"
                );
            }
            UpdatePhase::Downloading { version, .. } => {
                return say!(language, "Downloading {version}…", "Hämtar {version}…");
            }
            UpdatePhase::ReadyToRestart { version } => {
                return say!(
                    language,
                    "Version {version} is installed. Restart to finish.",
                    "Version {version} är installerad. Starta om för att slutföra."
                );
            }
            UpdatePhase::ReadyToInstall { version } => {
                return say!(
                    language,
                    "Version {version} is verified and ready to install.",
                    "Version {version} är kontrollerad och klar att installera."
                );
            }
            UpdatePhase::PermissionRequired {
                can_open_settings: true,
                ..
            } => text(
                "Allow Zippa to install apps, then return here.",
                "Tillåt Zippa att installera appar och kom sedan tillbaka hit.",
            ),
            UpdatePhase::PermissionRequired {
                can_open_settings: false,
                ..
            } => text(
                "Enable Unknown sources for Zippa in Settings → Apps → Security & restrictions.",
                "Tillåt okända källor för Zippa i Inställningar → Appar → Säkerhet och begränsningar.",
            ),
            UpdatePhase::Installing { version } => {
                return say!(language, "Installing {version}…", "Installerar {version}…");
            }
            UpdatePhase::Failed { message, .. } => *message,
        };
        summary.get(language).to_owned()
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
pub trait PlaybackHost: Send + Sync {
    fn start(&self, catalog: &InstalledCatalog) -> Option<TvPlaybackRunner>;
    /// Plays on other TVs, once [`Self::start`] has run.
    fn casting(&self) -> Option<std::sync::Arc<dyn Casting>> {
        None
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
}
