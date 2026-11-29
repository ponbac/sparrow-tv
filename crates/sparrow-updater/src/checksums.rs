use std::{
    fmt::{self, Display, Formatter},
    io::{self, Read},
};

use sha2::{Digest, Sha256};
use thiserror::Error;

const MAX_VERSION_COMPONENT: u16 = 999;
const APPIMAGE_PREFIX: &str = "Sparrow_";
const APPIMAGE_SUFFIX: &str = "_x86_64.AppImage";
const APK_PREFIX: &str = "Sparrow_";
const APK_SUFFIX: &str = "_universal.apk";

/// Stable Sparrow product version matching `app/package.json` and the release contract.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ProductVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl ProductVersion {
    /// Parses a strict `MAJOR.MINOR.PATCH` version with components in `0..=999`,
    /// no leading zeros, and strictly greater than `0.0.0`.
    pub fn parse(input: &str) -> Result<Self, VersionError> {
        let mut parts = input.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(VersionError::InvalidFormat);
        };
        let major = parse_component(major)?;
        let minor = parse_component(minor)?;
        let patch = parse_component(patch)?;
        if major == 0 && minor == 0 && patch == 0 {
            return Err(VersionError::ZeroVersion);
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    pub const fn android_version_code(self) -> u32 {
        (self.major as u32) * 1_000_000 + (self.minor as u32) * 1_000 + (self.patch as u32)
    }

    pub fn tag(self) -> String {
        format!("v{self}")
    }

    pub fn asset_name(self, kind: ReleaseAssetKind) -> String {
        match kind {
            ReleaseAssetKind::LinuxAppImage => format!("{APPIMAGE_PREFIX}{self}{APPIMAGE_SUFFIX}"),
            ReleaseAssetKind::AndroidApk => format!("{APK_PREFIX}{self}{APK_SUFFIX}"),
        }
    }
}

impl Display for ProductVersion {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_component(input: &str) -> Result<u16, VersionError> {
    if input.is_empty() || input.len() > 3 || !input.bytes().all(|b| b.is_ascii_digit()) {
        return Err(VersionError::InvalidFormat);
    }
    if input.len() > 1 && input.starts_with('0') {
        return Err(VersionError::InvalidFormat);
    }
    let value = input
        .parse::<u16>()
        .map_err(|_| VersionError::InvalidFormat)?;
    if value > MAX_VERSION_COMPONENT {
        return Err(VersionError::InvalidFormat);
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum VersionError {
    #[error("invalid product version")]
    InvalidFormat,
    #[error("product version must be greater than 0.0.0")]
    ZeroVersion,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseAssetKind {
    LinuxAppImage,
    AndroidApk,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedRelease {
    pub version: ProductVersion,
    pub appimage_name: String,
    pub appimage_sha256: [u8; 32],
    pub apk_name: String,
    pub apk_sha256: [u8; 32],
}

impl ParsedRelease {
    pub fn asset(&self, kind: ReleaseAssetKind) -> (&str, [u8; 32]) {
        match kind {
            ReleaseAssetKind::LinuxAppImage => (&self.appimage_name, self.appimage_sha256),
            ReleaseAssetKind::AndroidApk => (&self.apk_name, self.apk_sha256),
        }
    }
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum ChecksumError {
    #[error("release checksums must end with a newline and contain two entries")]
    InvalidStructure,
    #[error("release checksum entry is invalid")]
    InvalidEntry,
    #[error("release checksums contain duplicate or missing artifacts")]
    InvalidArtifacts,
    #[error("release artifacts do not share one version")]
    VersionMismatch,
}

/// Parses a Sparrow `SHA256SUMS` manifest matching `app/scripts/release-contract-domain.ts`.
///
/// Requires a trailing `\n`, strictly two entries (`AppImage` and `APK`) in either order,
/// 64-character lowercase hexadecimal SHA-256 digests, and identical SemVer versions.
pub fn parse_checksums(input: &str) -> Result<ParsedRelease, ChecksumError> {
    let Some(body) = input.strip_suffix('\n') else {
        return Err(ChecksumError::InvalidStructure);
    };
    if body.contains('\r') {
        return Err(ChecksumError::InvalidStructure);
    }
    let lines: Vec<&str> = body.split('\n').collect();
    if lines.len() != 2 {
        return Err(ChecksumError::InvalidStructure);
    }

    let mut appimage: Option<(ProductVersion, String, [u8; 32])> = None;
    let mut apk: Option<(ProductVersion, String, [u8; 32])> = None;

    for line in lines {
        let Some((digest_hex, name)) = line.split_once("  ") else {
            return Err(ChecksumError::InvalidEntry);
        };
        if name.contains(' ') || name.is_empty() {
            return Err(ChecksumError::InvalidEntry);
        }
        let digest = parse_sha256_hex(digest_hex)?;

        if let Some(version_text) = name
            .strip_prefix(APPIMAGE_PREFIX)
            .and_then(|rest| rest.strip_suffix(APPIMAGE_SUFFIX))
        {
            if appimage.is_some() {
                return Err(ChecksumError::InvalidArtifacts);
            }
            let version =
                ProductVersion::parse(version_text).map_err(|_| ChecksumError::InvalidEntry)?;
            appimage = Some((version, name.to_owned(), digest));
        } else if let Some(version_text) = name
            .strip_prefix(APK_PREFIX)
            .and_then(|rest| rest.strip_suffix(APK_SUFFIX))
        {
            if apk.is_some() {
                return Err(ChecksumError::InvalidArtifacts);
            }
            let version =
                ProductVersion::parse(version_text).map_err(|_| ChecksumError::InvalidEntry)?;
            apk = Some((version, name.to_owned(), digest));
        } else {
            return Err(ChecksumError::InvalidArtifacts);
        }
    }

    let (
        Some((appimage_ver, appimage_name, appimage_sha256)),
        Some((apk_ver, apk_name, apk_sha256)),
    ) = (appimage, apk)
    else {
        return Err(ChecksumError::InvalidArtifacts);
    };

    if appimage_ver != apk_ver {
        return Err(ChecksumError::VersionMismatch);
    }

    Ok(ParsedRelease {
        version: appimage_ver,
        appimage_name,
        appimage_sha256,
        apk_name,
        apk_sha256,
    })
}

/// Computes the SHA-256 digest of `reader` using a fixed-size stack buffer.
pub fn sha256_reader(reader: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

pub fn parse_sha256_hex(input: &str) -> Result<[u8; 32], ChecksumError> {
    if input.len() != 64 {
        return Err(ChecksumError::InvalidEntry);
    }
    let bytes = input.as_bytes();
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(pairs) {
        let high = decode_lower_hex(pair[0])?;
        let low = decode_lower_hex(pair[1])?;
        *slot = (high << 4) | low;
    }
    Ok(out)
}

fn decode_lower_hex(byte: u8) -> Result<u8, ChecksumError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(ChecksumError::InvalidEntry),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const APK_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn parses_strict_product_versions() {
        assert_eq!(
            ProductVersion::parse("0.11.4"),
            Ok(ProductVersion {
                major: 0,
                minor: 11,
                patch: 4
            })
        );
        assert_eq!(
            ProductVersion::parse("12.345.678")
                .unwrap()
                .android_version_code(),
            12_345_678
        );
        assert!(ProductVersion::parse("0.0.0").is_err());
        assert!(ProductVersion::parse("01.0.0").is_err());
        assert!(ProductVersion::parse("1.02.0").is_err());
        assert!(ProductVersion::parse("1.0.1000").is_err());
        assert!(ProductVersion::parse("v1.0.0").is_err());
        assert!(ProductVersion::parse("1.0.0-rc1").is_err());
    }

    #[test]
    fn parses_checksums_in_either_order() {
        let normal = format!(
            "{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.0_universal.apk\n"
        );
        let reversed = format!(
            "{APK_HASH}  Sparrow_0.12.0_universal.apk\n{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n"
        );
        let a = parse_checksums(&normal).unwrap();
        let b = parse_checksums(&reversed).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.version, ProductVersion::parse("0.12.0").unwrap());
        assert_eq!(a.appimage_sha256, [0xaa; 32]);
        assert_eq!(a.apk_sha256, [0xbb; 32]);
    }

    #[test]
    fn rejects_invalid_checksum_manifests() {
        // Missing trailing newline
        assert_eq!(
            parse_checksums(&format!(
                "{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.0_universal.apk"
            )),
            Err(ChecksumError::InvalidStructure)
        );
        // Version mismatch
        assert_eq!(
            parse_checksums(&format!(
                "{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.1_universal.apk\n"
            )),
            Err(ChecksumError::VersionMismatch)
        );
        // Uppercase hex rejected
        let upper = APP_HASH.to_uppercase();
        assert_eq!(
            parse_checksums(&format!(
                "{upper}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.0_universal.apk\n"
            )),
            Err(ChecksumError::InvalidEntry)
        );
        // Duplicate artifact kind rejected
        assert_eq!(
            parse_checksums(&format!(
                "{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.0_x86_64.AppImage\n"
            )),
            Err(ChecksumError::InvalidArtifacts)
        );
        // Extra third line rejected
        assert_eq!(
            parse_checksums(&format!(
                "{APP_HASH}  Sparrow_0.12.0_x86_64.AppImage\n{APK_HASH}  Sparrow_0.12.0_universal.apk\n{APP_HASH}  extra\n"
            )),
            Err(ChecksumError::InvalidStructure)
        );
    }
}
