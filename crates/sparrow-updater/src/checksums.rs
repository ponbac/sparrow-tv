use std::{
    fmt::{self, Display, Formatter},
    io::{self, Read},
};

use sha2::{Digest, Sha256};
use thiserror::Error;

const MAX_VERSION_COMPONENT: u16 = 999;
const ASSET_PREFIX: &str = "Sparrow_";
const APPIMAGE_SUFFIX: &str = "_x86_64.AppImage";
const APK_SUFFIX: &str = "_universal.apk";
const ARM64_V8A_APK_SUFFIX: &str = "_arm64-v8a.apk";
const ARMEABI_V7A_APK_SUFFIX: &str = "_armeabi-v7a.apk";

/// Stable Zippa product version matching `app/package.json` and the release contract.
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
        let suffix = match kind {
            ReleaseAssetKind::LinuxAppImage => APPIMAGE_SUFFIX,
            ReleaseAssetKind::AndroidApk(AndroidApk::Universal) => APK_SUFFIX,
            ReleaseAssetKind::AndroidApk(AndroidApk::Split(SplitAbi::Arm64V8a)) => {
                ARM64_V8A_APK_SUFFIX
            }
            ReleaseAssetKind::AndroidApk(AndroidApk::Split(SplitAbi::ArmeabiV7a)) => {
                ARMEABI_V7A_APK_SUFFIX
            }
        };
        format!("{ASSET_PREFIX}{self}{suffix}")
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
    AndroidApk(AndroidApk),
}

/// The APKs of one release share an application ID, version code, and signing key,
/// so any of them installs over any other.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AndroidApk {
    Universal,
    Split(SplitAbi),
}

/// An ABI with its own APK. Others, such as x86_64 emulators, use the universal APK.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplitAbi {
    Arm64V8a,
    ArmeabiV7a,
}

/// The digests in `SHA256SUMS`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedRelease {
    pub version: ProductVersion,
    pub appimage_sha256: [u8; 32],
    pub apk_sha256: [u8; 32],
}

/// The digests in `SHA256SUMS.android`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedSplits {
    pub version: ProductVersion,
    pub arm64_v8a_sha256: [u8; 32],
    pub armeabi_v7a_sha256: [u8; 32],
}

impl ParsedSplits {
    pub fn sha256(&self, abi: SplitAbi) -> [u8; 32] {
        match abi {
            SplitAbi::Arm64V8a => self.arm64_v8a_sha256,
            SplitAbi::ArmeabiV7a => self.armeabi_v7a_sha256,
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

/// Parses a Zippa `SHA256SUMS` manifest matching `app/scripts/release-contract-domain.ts`.
///
/// Its two entries are frozen: installed apps up to 0.11.30 reject any other manifest.
pub fn parse_checksums(input: &str) -> Result<ParsedRelease, ChecksumError> {
    let (version, [appimage_sha256, apk_sha256]) =
        parse_pair(input, [APPIMAGE_SUFFIX, APK_SUFFIX])?;
    Ok(ParsedRelease {
        version,
        appimage_sha256,
        apk_sha256,
    })
}

/// Parses the `SHA256SUMS.android` manifest, which lists only the per-ABI APKs.
pub fn parse_split_checksums(input: &str) -> Result<ParsedSplits, ChecksumError> {
    let (version, [arm64_v8a_sha256, armeabi_v7a_sha256]) =
        parse_pair(input, [ARM64_V8A_APK_SUFFIX, ARMEABI_V7A_APK_SUFFIX])?;
    Ok(ParsedSplits {
        version,
        arm64_v8a_sha256,
        armeabi_v7a_sha256,
    })
}

/// Requires a trailing `\n`, strictly one entry per suffix in either order,
/// 64-character lowercase hexadecimal SHA-256 digests, and identical SemVer versions.
fn parse_pair(
    input: &str,
    suffixes: [&str; 2],
) -> Result<(ProductVersion, [[u8; 32]; 2]), ChecksumError> {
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

    let mut entries: [Option<(ProductVersion, [u8; 32])>; 2] = [None; 2];
    for line in lines {
        let Some((digest_hex, name)) = line.split_once("  ") else {
            return Err(ChecksumError::InvalidEntry);
        };
        if name.contains(' ') || name.is_empty() {
            return Err(ChecksumError::InvalidEntry);
        }
        let digest = parse_sha256_hex(digest_hex)?;
        let (entry, version_text) = entries
            .iter_mut()
            .zip(suffixes)
            .find_map(|(entry, suffix)| {
                let version = name.strip_prefix(ASSET_PREFIX)?.strip_suffix(suffix)?;
                Some((entry, version))
            })
            .ok_or(ChecksumError::InvalidArtifacts)?;
        if entry.is_some() {
            return Err(ChecksumError::InvalidArtifacts);
        }
        let version =
            ProductVersion::parse(version_text).map_err(|_| ChecksumError::InvalidEntry)?;
        *entry = Some((version, digest));
    }

    let [Some((version, first)), Some((other_version, second))] = entries else {
        return Err(ChecksumError::InvalidArtifacts);
    };
    if version != other_version {
        return Err(ChecksumError::VersionMismatch);
    }
    Ok((version, [first, second]))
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

    #[test]
    fn split_checksums_name_exactly_the_two_split_apks() {
        let arm64 = format!("{APP_HASH}  Sparrow_0.12.0_arm64-v8a.apk\n");
        let armv7 = format!("{APK_HASH}  Sparrow_0.12.0_armeabi-v7a.apk\n");
        let parsed = parse_split_checksums(&format!("{arm64}{armv7}")).unwrap();
        assert_eq!(parsed.version, ProductVersion::parse("0.12.0").unwrap());
        assert_eq!(parsed.sha256(SplitAbi::Arm64V8a), [0xaa; 32]);
        assert_eq!(parsed.sha256(SplitAbi::ArmeabiV7a), [0xbb; 32]);
        assert_eq!(
            parse_split_checksums(&format!("{armv7}{arm64}")),
            Ok(parsed)
        );

        let universal = format!("{APK_HASH}  Sparrow_0.12.0_universal.apk\n");
        let x86_64 = format!("{APK_HASH}  Sparrow_0.12.0_x86_64.apk\n");
        let other_version = format!("{APK_HASH}  Sparrow_0.12.1_armeabi-v7a.apk\n");
        for (manifest, expected) in [
            (arm64.clone(), ChecksumError::InvalidStructure),
            (
                format!("{arm64}{armv7}{universal}"),
                ChecksumError::InvalidStructure,
            ),
            (format!("{arm64}{arm64}"), ChecksumError::InvalidArtifacts),
            (
                format!("{arm64}{universal}"),
                ChecksumError::InvalidArtifacts,
            ),
            (format!("{arm64}{x86_64}"), ChecksumError::InvalidArtifacts),
            (
                format!("{arm64}{other_version}"),
                ChecksumError::VersionMismatch,
            ),
        ] {
            assert_eq!(
                parse_split_checksums(&manifest),
                Err(expected),
                "{manifest}"
            );
        }
    }
}
