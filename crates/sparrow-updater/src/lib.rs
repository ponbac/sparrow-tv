#![forbid(unsafe_code)]

//! GitHub Releases update discovery and SHA-256 verified downloads for installed Zippa apps.
//!
//! Trust rests on HTTPS to GitHub plus the release's `SHA256SUMS` and
//! `SHA256SUMS.android`; Android adds the platform's signing-key and
//! `versionCode` checks. There is no offline signature. Revisit this if the
//! repository becomes private, if Desktop needs offline signatures (such as
//! minisign), or if Android distribution moves to a store that restricts
//! `REQUEST_INSTALL_PACKAGES`.

mod checksums;
mod session;
mod transport;

pub use checksums::{
    AndroidApk, ChecksumError, ParsedRelease, ProductVersion, ReleaseAssetKind, SplitAbi,
    VersionError, parse_checksums, sha256_reader,
};
pub use session::{InstallCallbackAction, InstallCallbackOutcome, InstallSessionTracker};
pub use transport::{AvailableRelease, DownloadProgress, UpdateClient, UpdateError};
