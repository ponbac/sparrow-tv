//! GitHub Releases update discovery and SHA-256 verified downloads for installed Sparrow apps.

mod checksums;
mod session;
mod transport;

pub use checksums::{
    ChecksumError, ParsedRelease, ProductVersion, ReleaseAssetKind, VersionError, parse_checksums,
    sha256_reader,
};
pub use session::{InstallCallbackAction, InstallCallbackOutcome, InstallSessionTracker};
pub use transport::{AvailableRelease, DownloadProgress, UpdateClient, UpdateError};
