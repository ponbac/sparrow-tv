#[cfg(any(test, feature = "loopback-update"))]
use std::net::IpAddr;
use std::{
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, LOCATION},
    redirect::Policy,
};
use sha2::{Digest, Sha256};
use sparrow_language::{Text, text};
use tempfile::NamedTempFile;
use thiserror::Error;
use url::{Host, Url};

use crate::checksums::{
    AndroidApk, ChecksumError, ProductVersion, ReleaseAssetKind, SplitAbi, parse_checksums,
    parse_split_checksums,
};

// Discovery reads the `latest/download/SHA256SUMS` permalink, a release asset,
// rather than the Releases REST API: anonymous API calls are rate limited, and
// the asset needs nothing a release does not already publish.
const PRODUCTION_RELEASES_BASE: &str = "https://github.com/ponbac/sparrow-tv/releases";

const SPLIT_CHECKSUMS_NAME: &str = "SHA256SUMS.android";

const ALLOWED_GITHUB_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

const MAX_REDIRECTS: usize = 5;
const MAX_CHECKSUMS_BYTES: usize = 4 * 1024;
const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_MIN_BYTES: u64 = 256 * 1024;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AvailableRelease {
    pub version: ProductVersion,
    pub kind: ReleaseAssetKind,
    pub sha256: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

impl DownloadProgress {
    pub fn percent(self) -> Option<u8> {
        self.total
            .filter(|&total| total > 0)
            .map(|total| ((self.downloaded.saturating_mul(100)) / total).min(100) as u8)
    }
}

/// Errors intentionally omit URLs, hostnames, paths, and raw transport internals.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum UpdateError {
    #[error("invalid update origin")]
    InvalidOrigin,
    #[error("update request failed")]
    Network,
    #[error("update redirect rejected")]
    RedirectRejected,
    #[error("update file not found")]
    NotFound,
    #[error("update response rejected")]
    ResponseRejected,
    #[error("update response exceeded byte limit")]
    BodyTooLarge,
    #[error("release checksums are invalid")]
    InvalidChecksums(#[from] ChecksumError),
    #[error("downloaded update failed integrity verification")]
    ChecksumMismatch,
    #[error("could not store downloaded update")]
    Storage,
}

impl UpdateError {
    pub const fn user_message(self) -> Text {
        match self {
            Self::Network => text(
                "Couldn’t reach GitHub Releases.",
                "Kunde inte nå GitHub Releases.",
            ),
            Self::RedirectRejected | Self::NotFound | Self::ResponseRejected => text(
                "Release response was rejected.",
                "Svaret från GitHub Releases godkändes inte.",
            ),
            Self::BodyTooLarge => text(
                "Update file exceeded size limit.",
                "Uppdateringen är för stor.",
            ),
            Self::InvalidChecksums(_) => text(
                "Release checksums were invalid.",
                "Uppdateringens kontrollsummor är ogiltiga.",
            ),
            Self::ChecksumMismatch => text(
                "Downloaded update failed checksum verification.",
                "Den hämtade uppdateringen har fel kontrollsumma.",
            ),
            Self::Storage => text(
                "Couldn’t write the downloaded update.",
                "Kunde inte spara den hämtade uppdateringen.",
            ),
            Self::InvalidOrigin => text(
                "Update source is invalid.",
                "Uppdateringens källa är ogiltig.",
            ),
        }
    }
}

#[derive(Clone, Debug)]
enum ReleaseOrigin {
    GitHubProduction,
    #[cfg(any(test, feature = "loopback-update"))]
    Loopback(Url),
}

impl ReleaseOrigin {
    fn base_url(&self) -> Url {
        match self {
            Self::GitHubProduction => {
                Url::parse(PRODUCTION_RELEASES_BASE).expect("static GitHub releases URL is valid")
            }
            #[cfg(any(test, feature = "loopback-update"))]
            Self::Loopback(url) => url.clone(),
        }
    }

    fn checksums_url(&self) -> Result<Url, UpdateError> {
        let mut base = self.base_url();
        let trimmed = base.path().trim_end_matches('/').to_owned();
        base.set_path(&format!("{trimmed}/latest/download/SHA256SUMS"));
        base.set_query(None);
        base.set_fragment(None);
        self.validate_url(&base)?;
        Ok(base)
    }

    fn asset_url(&self, version: ProductVersion, asset_name: &str) -> Result<Url, UpdateError> {
        let mut base = self.base_url();
        let trimmed = base.path().trim_end_matches('/').to_owned();
        base.set_path(&format!(
            "{trimmed}/download/{}/{asset_name}",
            version.tag()
        ));
        base.set_query(None);
        base.set_fragment(None);
        self.validate_url(&base)?;
        Ok(base)
    }

    fn validate_url(&self, url: &Url) -> Result<(), UpdateError> {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(UpdateError::RedirectRejected);
        }
        match self {
            Self::GitHubProduction => {
                if url.scheme() != "https" || url.port().is_some_and(|p| p != 443) {
                    return Err(UpdateError::RedirectRejected);
                }
                let Some(Host::Domain(domain)) = url.host() else {
                    return Err(UpdateError::RedirectRejected);
                };
                if ALLOWED_GITHUB_HOSTS
                    .iter()
                    .any(|allowed| domain.eq_ignore_ascii_case(allowed))
                {
                    Ok(())
                } else {
                    Err(UpdateError::RedirectRejected)
                }
            }
            #[cfg(any(test, feature = "loopback-update"))]
            Self::Loopback(_) => {
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(UpdateError::RedirectRejected);
                }
                if is_loopback_host(url) {
                    Ok(())
                } else {
                    Err(UpdateError::RedirectRejected)
                }
            }
        }
    }
}

#[cfg(any(test, feature = "loopback-update"))]
fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        _ => false,
    }
}

/// Anonymous HTTPS client for checking and downloading official Zippa releases.
#[derive(Clone)]
pub struct UpdateClient {
    client: Client,
    origin: ReleaseOrigin,
    max_binary_bytes: u64,
}

impl UpdateClient {
    pub fn new_production() -> Result<Self, UpdateError> {
        Self::with_origin(ReleaseOrigin::GitHubProduction)
    }

    #[cfg(any(test, feature = "loopback-update"))]
    pub fn new_loopback(base_url: &str) -> Result<Self, UpdateError> {
        let url = Url::parse(base_url).map_err(|_| UpdateError::InvalidOrigin)?;
        if !matches!(url.scheme(), "http" | "https")
            || !is_loopback_host(&url)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(UpdateError::InvalidOrigin);
        }
        Self::with_origin(ReleaseOrigin::Loopback(url))
    }

    #[cfg(test)]
    fn with_max_binary_bytes(mut self, max_binary_bytes: u64) -> Self {
        self.max_binary_bytes = max_binary_bytes;
        self
    }

    fn with_origin(origin: ReleaseOrigin) -> Result<Self, UpdateError> {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| UpdateError::Network)?
        .with_root_certificates(roots)
        .with_no_client_auth();

        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .connect_timeout(CONNECT_TIMEOUT)
            .referer(false)
            .redirect(Policy::none())
            .no_proxy()
            // Other workspace crates enable decompression features on reqwest.
            .no_brotli()
            .no_deflate()
            .no_gzip()
            .no_zstd()
            .build()
            .map_err(|_| UpdateError::Network)?;

        Ok(Self {
            client,
            origin,
            max_binary_bytes: MAX_BINARY_BYTES,
        })
    }

    /// Fetches `SHA256SUMS` for the latest release and returns `Some(release)` when
    /// the published version is strictly newer than `current`.
    ///
    /// The returned kind is the universal APK when `kind` asks for a split APK that
    /// the release does not publish.
    pub async fn check_latest(
        &self,
        current: ProductVersion,
        kind: ReleaseAssetKind,
    ) -> Result<Option<AvailableRelease>, UpdateError> {
        let body = self.fetch_checksums(self.origin.checksums_url()?).await?;
        let parsed = parse_checksums(&body)?;
        if parsed.version <= current {
            return Ok(None);
        }

        let universal = (
            ReleaseAssetKind::AndroidApk(AndroidApk::Universal),
            parsed.apk_sha256,
        );
        let (kind, sha256) = match kind {
            ReleaseAssetKind::LinuxAppImage => (kind, parsed.appimage_sha256),
            ReleaseAssetKind::AndroidApk(AndroidApk::Universal) => universal,
            ReleaseAssetKind::AndroidApk(AndroidApk::Split(abi)) => {
                match self.fetch_split_sha256(parsed.version, abi).await {
                    Ok(sha256) => (kind, sha256),
                    Err(UpdateError::NotFound) => universal,
                    Err(error) => return Err(error),
                }
            }
        };
        Ok(Some(AvailableRelease {
            version: parsed.version,
            kind,
            sha256,
        }))
    }

    async fn fetch_split_sha256(
        &self,
        version: ProductVersion,
        abi: SplitAbi,
    ) -> Result<[u8; 32], UpdateError> {
        let url = self.origin.asset_url(version, SPLIT_CHECKSUMS_NAME)?;
        let splits = parse_split_checksums(&self.fetch_checksums(url).await?)?;
        if splits.version != version {
            return Err(ChecksumError::VersionMismatch.into());
        }
        Ok(splits.sha256(abi))
    }

    async fn fetch_checksums(&self, url: Url) -> Result<String, UpdateError> {
        tokio::time::timeout(CHECK_TIMEOUT, async {
            let response = self.send_following_redirects(url, "text/plain").await?;
            read_small_text(response, MAX_CHECKSUMS_BYTES).await
        })
        .await
        .map_err(|_| UpdateError::Network)?
    }

    /// Streams `release` into a temporary file inside `dest_dir`, verifies its SHA-256
    /// digest, fsyncs the file on a blocking worker, and returns the temporary file handle.
    ///
    /// Dropping the future cancels the download and automatically removes the partial file.
    pub async fn download_verified<F>(
        &self,
        release: &AvailableRelease,
        dest_dir: &Path,
        mut on_progress: F,
    ) -> Result<NamedTempFile, UpdateError>
    where
        F: FnMut(DownloadProgress),
    {
        let asset_name = release.version.asset_name(release.kind);
        let url = self.origin.asset_url(release.version, &asset_name)?;

        let mut response = tokio::time::timeout(
            CHUNK_TIMEOUT,
            self.send_following_redirects(url, "application/octet-stream"),
        )
        .await
        .map_err(|_| UpdateError::Network)??;

        reject_non_identity_encoding(&response)?;
        let total = response.content_length();
        if total.is_some_and(|len| len > self.max_binary_bytes) {
            return Err(UpdateError::BodyTooLarge);
        }

        let mut temp = tempfile::Builder::new()
            .prefix(".sparrow-update-")
            .suffix(".tmp")
            .tempfile_in(dest_dir)
            .map_err(|_| UpdateError::Storage)?;

        let mut hasher = Sha256::new();
        let mut downloaded: u64 = 0;
        let mut last_reported_bytes: u64 = 0;
        let mut last_reported_at: Option<Instant> = None;

        on_progress(DownloadProgress { downloaded, total });

        while let Some(chunk) = tokio::time::timeout(CHUNK_TIMEOUT, response.chunk())
            .await
            .map_err(|_| UpdateError::Network)?
            .map_err(|_| UpdateError::Network)?
        {
            let chunk_len = chunk.len() as u64;
            if chunk_len > self.max_binary_bytes.saturating_sub(downloaded) {
                return Err(UpdateError::BodyTooLarge);
            }
            temp.as_file_mut()
                .write_all(&chunk)
                .map_err(|_| UpdateError::Storage)?;
            hasher.update(&chunk);
            downloaded += chunk_len;

            let now = Instant::now();
            let enough_bytes = downloaded.saturating_sub(last_reported_bytes) >= PROGRESS_MIN_BYTES;
            let enough_time = last_reported_at
                .is_none_or(|prev| now.duration_since(prev) >= PROGRESS_MIN_INTERVAL);
            if enough_bytes || enough_time {
                last_reported_bytes = downloaded;
                last_reported_at = Some(now);
                on_progress(DownloadProgress { downloaded, total });
            }
        }

        if let Some(expected_len) = total
            && downloaded != expected_len
        {
            return Err(UpdateError::Network);
        }

        if downloaded != last_reported_bytes {
            on_progress(DownloadProgress { downloaded, total });
        }

        let digest: [u8; 32] = hasher.finalize().into();
        if digest != release.sha256 {
            return Err(UpdateError::ChecksumMismatch);
        }

        tokio::task::spawn_blocking(move || {
            temp.as_file()
                .sync_all()
                .map_err(|_| UpdateError::Storage)?;
            Ok(temp)
        })
        .await
        .map_err(|_| UpdateError::Storage)?
    }

    async fn send_following_redirects(
        &self,
        mut url: Url,
        accept: &'static str,
    ) -> Result<Response, UpdateError> {
        let mut remaining_redirects = MAX_REDIRECTS;
        loop {
            self.origin.validate_url(&url)?;
            let response = self
                .client
                .get(url.clone())
                .header(ACCEPT, accept)
                .header(ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(|_| UpdateError::Network)?;

            if response.status().is_success() {
                return Ok(response);
            }
            if response.status() == StatusCode::NOT_FOUND {
                return Err(UpdateError::NotFound);
            }

            if !matches!(
                response.status(),
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                return Err(UpdateError::ResponseRejected);
            }

            remaining_redirects = remaining_redirects
                .checked_sub(1)
                .ok_or(UpdateError::RedirectRejected)?;

            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(UpdateError::RedirectRejected)?;
            let next = url
                .join(location)
                .map_err(|_| UpdateError::RedirectRejected)?;
            self.origin.validate_url(&next)?;
            url = next;
        }
    }
}

fn reject_non_identity_encoding(response: &Response) -> Result<(), UpdateError> {
    if response
        .headers()
        .get_all(CONTENT_ENCODING)
        .iter()
        .any(|encoding| !encoding.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(UpdateError::ResponseRejected);
    }
    Ok(())
}

async fn read_small_text(mut response: Response, limit: usize) -> Result<String, UpdateError> {
    reject_non_identity_encoding(&response)?;
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(UpdateError::BodyTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UpdateError::Network)? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(UpdateError::BodyTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| UpdateError::ResponseRejected)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use sha2::{Digest, Sha256};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    async fn spawn_http_server<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(String) -> Vec<u8> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut req_bytes = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while req_bytes.len() < 8192 {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        req_bytes.extend_from_slice(&chunk[..n]);
                        if req_bytes.windows(2).any(|w| w == b"\r\n") {
                            break;
                        }
                    }
                    let req = String::from_utf8_lossy(&req_bytes);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let response = handler(path);
                    stream.write_all(&response).await.ok();
                });
            }
        });
        (format!("http://{addr}/releases"), task)
    }

    fn http_response(status: &str, extra_headers: &str, body: &[u8]) -> Vec<u8> {
        let mut resp = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n",
            body.len()
        )
        .into_bytes();
        resp.extend_from_slice(body);
        resp
    }

    #[test]
    fn production_origin_allows_only_github_https_hosts() {
        let origin = ReleaseOrigin::GitHubProduction;
        assert!(
            origin
                .validate_url(&Url::parse("https://github.com/ponbac/sparrow-tv").unwrap())
                .is_ok()
        );
        assert!(
            origin
                .validate_url(&Url::parse("https://objects.githubusercontent.com/a/b").unwrap())
                .is_ok()
        );
        assert!(
            origin
                .validate_url(
                    &Url::parse("https://release-assets.githubusercontent.com/a/b").unwrap()
                )
                .is_ok()
        );
        assert_eq!(
            origin.validate_url(&Url::parse("http://github.com/ponbac/sparrow-tv").unwrap()),
            Err(UpdateError::RedirectRejected)
        );
        assert_eq!(
            origin.validate_url(&Url::parse("https://evil.example.com/payload").unwrap()),
            Err(UpdateError::RedirectRejected)
        );
        assert_eq!(
            origin.validate_url(&Url::parse("https://user:pass@github.com/a").unwrap()),
            Err(UpdateError::RedirectRejected)
        );
        assert_eq!(
            origin.validate_url(&Url::parse("https://github.com:8443/a").unwrap()),
            Err(UpdateError::RedirectRejected)
        );
    }

    #[test]
    fn loopback_origin_rejects_non_loopback_hosts() {
        assert!(UpdateClient::new_loopback("http://127.0.0.1:8080/releases").is_ok());
        assert!(UpdateClient::new_loopback("http://[::1]:8080/releases").is_ok());
        assert_eq!(
            UpdateClient::new_loopback("https://example.com/releases").err(),
            Some(UpdateError::InvalidOrigin)
        );
        assert_eq!(
            UpdateClient::new_loopback("http://localhost:8080/releases").err(),
            Some(UpdateError::InvalidOrigin)
        );
    }

    #[tokio::test]
    async fn check_and_download_succeeds_across_redirect() {
        let appimage_bytes = b"\x7fELF\x02\x01\x01\x00AI\x02sparrow-test-appimage".to_vec();
        let apk_bytes = b"PK\x03\x04sparrow-test-apk".to_vec();
        let manifest = format!(
            "{}  Sparrow_0.12.0_x86_64.AppImage\n{}  Sparrow_0.12.0_universal.apk\n",
            sha256_hex(&appimage_bytes),
            sha256_hex(&apk_bytes)
        );

        let manifest_clone = manifest.clone();
        let appimage_clone = appimage_bytes.clone();
        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => http_response(
                "302 Found",
                "Location: /releases/download/v0.12.0/SHA256SUMS\r\n",
                b"",
            ),
            "/releases/download/v0.12.0/SHA256SUMS" => {
                http_response("200 OK", "", manifest_clone.as_bytes())
            }
            "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => {
                http_response("302 Found", "Location: /cdn/appimage\r\n", b"")
            }
            "/cdn/appimage" => http_response("200 OK", "", &appimage_clone),
            _ => http_response("404 Not Found", "", b""),
        })
        .await;

        let client = UpdateClient::new_loopback(&base).unwrap();
        let current = ProductVersion::parse("0.11.4").unwrap();
        let release = client
            .check_latest(current, ReleaseAssetKind::LinuxAppImage)
            .await
            .unwrap()
            .expect("newer release should be found");
        assert_eq!(release.version, ProductVersion::parse("0.12.0").unwrap());

        // Equal or newer current version reports up-to-date.
        assert!(
            client
                .check_latest(
                    ProductVersion::parse("0.12.0").unwrap(),
                    ReleaseAssetKind::LinuxAppImage
                )
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            client
                .check_latest(
                    ProductVersion::parse("0.13.0").unwrap(),
                    ReleaseAssetKind::LinuxAppImage
                )
                .await
                .unwrap()
                .is_none()
        );

        let dest = tempfile::tempdir().unwrap();
        let mut updates = Vec::new();
        let temp = client
            .download_verified(&release, dest.path(), |progress| updates.push(progress))
            .await
            .unwrap();
        assert_eq!(std::fs::read(temp.path()).unwrap(), appimage_bytes);
        assert_eq!(
            updates.last().unwrap().downloaded,
            appimage_bytes.len() as u64
        );

        server.abort();
    }

    #[tokio::test]
    async fn download_rejects_hash_mismatch_and_cleans_up_temp_file() {
        let expected_bytes = b"expected-binary";
        let corrupted_bytes = b"corrupted-binary";
        let manifest = format!(
            "{}  Sparrow_0.12.0_x86_64.AppImage\n{}  Sparrow_0.12.0_universal.apk\n",
            sha256_hex(expected_bytes),
            sha256_hex(b"apk")
        );

        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => {
                http_response("200 OK", "", manifest.as_bytes())
            }
            "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => {
                http_response("200 OK", "", corrupted_bytes)
            }
            _ => http_response("404 Not Found", "", b""),
        })
        .await;

        let client = UpdateClient::new_loopback(&base).unwrap();
        let release = client
            .check_latest(
                ProductVersion::parse("0.11.4").unwrap(),
                ReleaseAssetKind::LinuxAppImage,
            )
            .await
            .unwrap()
            .unwrap();

        let dest = tempfile::tempdir().unwrap();
        let err = client
            .download_verified(&release, dest.path(), |_| {})
            .await
            .unwrap_err();
        assert_eq!(err, UpdateError::ChecksumMismatch);
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);

        server.abort();
    }

    #[tokio::test]
    async fn rejects_off_host_redirects_excessive_redirects_and_oversized_bodies() {
        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => http_response(
                "302 Found",
                "Location: https://evil.example.com/SHA256SUMS\r\n",
                b"",
            ),
            _ => http_response("404 Not Found", "", b""),
        })
        .await;

        let client = UpdateClient::new_loopback(&base).unwrap();
        assert_eq!(
            client
                .check_latest(
                    ProductVersion::parse("0.11.4").unwrap(),
                    ReleaseAssetKind::LinuxAppImage
                )
                .await
                .unwrap_err(),
            UpdateError::RedirectRejected
        );
        server.abort();

        let (base, server) = spawn_http_server(move |_| {
            http_response(
                "302 Found",
                "Location: /releases/latest/download/SHA256SUMS\r\n",
                b"",
            )
        })
        .await;
        let client = UpdateClient::new_loopback(&base).unwrap();
        assert_eq!(
            client
                .check_latest(
                    ProductVersion::parse("0.11.4").unwrap(),
                    ReleaseAssetKind::LinuxAppImage
                )
                .await
                .unwrap_err(),
            UpdateError::RedirectRejected
        );
        server.abort();

        let oversized = vec![b'a'; 128];
        let manifest = format!(
            "{}  Sparrow_0.12.0_x86_64.AppImage\n{}  Sparrow_0.12.0_universal.apk\n",
            sha256_hex(&oversized),
            sha256_hex(b"apk")
        );
        let manifest_for_stream = manifest.clone();
        let oversized_for_stream = oversized.clone();
        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => {
                http_response("200 OK", "", manifest_for_stream.as_bytes())
            }
            // Omit Content-Length (Connection: close streaming) so the byte cap triggers
            // mid-stream AFTER temp file creation and exercises partial-file cleanup.
            "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => {
                let mut resp = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
                resp.extend_from_slice(&oversized_for_stream);
                resp
            }
            _ => http_response("404 Not Found", "", b""),
        })
        .await;
        let client = UpdateClient::new_loopback(&base)
            .unwrap()
            .with_max_binary_bytes(64);
        let release = client
            .check_latest(
                ProductVersion::parse("0.11.4").unwrap(),
                ReleaseAssetKind::LinuxAppImage,
            )
            .await
            .unwrap()
            .unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(
            client
                .download_verified(&release, dest.path(), |_| {})
                .await
                .unwrap_err(),
            UpdateError::BodyTooLarge
        );
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
        server.abort();

        // Truncated body (fewer bytes than advertised Content-Length) fails and removes temp file.
        let manifest_trunc = manifest.clone();
        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => {
                http_response("200 OK", "", manifest_trunc.as_bytes())
            }
            "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => {
                let mut resp =
                    b"HTTP/1.1 200 OK\r\nContent-Length: 128\r\nConnection: close\r\n\r\n".to_vec();
                resp.extend_from_slice(&[b'a'; 16]);
                resp
            }
            _ => http_response("404 Not Found", "", b""),
        })
        .await;
        let client = UpdateClient::new_loopback(&base).unwrap();
        let release = client
            .check_latest(
                ProductVersion::parse("0.11.4").unwrap(),
                ReleaseAssetKind::LinuxAppImage,
            )
            .await
            .unwrap()
            .unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(
            client
                .download_verified(&release, dest.path(), |_| {})
                .await
                .unwrap_err(),
            UpdateError::Network
        );
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
        server.abort();

        // Non-identity Content-Encoding is rejected before creating any temp file.
        let (base, server) = spawn_http_server(move |path| match path.as_str() {
            "/releases/latest/download/SHA256SUMS" => {
                http_response("200 OK", "", manifest.as_bytes())
            }
            "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => {
                http_response("200 OK", "Content-Encoding: gzip\r\n", &oversized)
            }
            _ => http_response("404 Not Found", "", b""),
        })
        .await;
        let client = UpdateClient::new_loopback(&base).unwrap();
        let release = client
            .check_latest(
                ProductVersion::parse("0.11.4").unwrap(),
                ReleaseAssetKind::LinuxAppImage,
            )
            .await
            .unwrap()
            .unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(
            client
                .download_verified(&release, dest.path(), |_| {})
                .await
                .unwrap_err(),
            UpdateError::ResponseRejected
        );
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
        server.abort();
    }

    #[tokio::test]
    async fn arm_devices_get_their_split_apk_or_the_universal_one_when_it_is_not_published() {
        const LATEST: &str = "/releases/latest/download/SHA256SUMS";
        const SPLITS: &str = "/releases/download/v0.12.0/SHA256SUMS.android";
        let arm64 = ReleaseAssetKind::AndroidApk(AndroidApk::Split(SplitAbi::Arm64V8a));
        let armv7 = ReleaseAssetKind::AndroidApk(AndroidApk::Split(SplitAbi::ArmeabiV7a));
        let universal = ReleaseAssetKind::AndroidApk(AndroidApk::Universal);
        let appimage = ReleaseAssetKind::LinuxAppImage;
        let split_manifest = |version: &str| {
            let body = format!(
                "{}  Sparrow_{version}_arm64-v8a.apk\n{}  Sparrow_{version}_armeabi-v7a.apk\n",
                sha256_hex(b"arm64-v8a"),
                sha256_hex(b"armeabi-v7a")
            );
            http_response("200 OK", "", body.as_bytes())
        };
        let published = split_manifest("0.12.0");
        let missing = http_response("404 Not Found", "", b"");

        for (current, wanted, splits, expected, requests) in [
            ("0.11.4", arm64, &published, Ok(Some(arm64)), 2),
            ("0.11.4", armv7, &published, Ok(Some(armv7)), 2),
            ("0.11.4", arm64, &missing, Ok(Some(universal)), 2),
            (
                "0.11.4",
                arm64,
                &http_response("500 Internal Server Error", "", b""),
                Err(UpdateError::ResponseRejected),
                2,
            ),
            (
                "0.11.4",
                arm64,
                &http_response("200 OK", "", b"not checksums\n"),
                Err(UpdateError::InvalidChecksums(
                    ChecksumError::InvalidStructure,
                )),
                2,
            ),
            (
                "0.11.4",
                arm64,
                &split_manifest("0.12.1"),
                Err(UpdateError::InvalidChecksums(
                    ChecksumError::VersionMismatch,
                )),
                2,
            ),
            ("0.12.0", arm64, &published, Ok(None), 1),
            ("0.11.4", universal, &published, Ok(Some(universal)), 1),
            ("0.11.4", appimage, &published, Ok(Some(appimage)), 1),
        ] {
            let splits = splits.clone();
            let requested = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&requested);
            let (base, server) = spawn_http_server(move |path| {
                log.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    LATEST => {
                        let manifest = format!(
                            "{}  Sparrow_0.12.0_x86_64.AppImage\n{}  Sparrow_0.12.0_universal.apk\n",
                            sha256_hex(b"x86_64"),
                            sha256_hex(b"universal")
                        );
                        return http_response("200 OK", "", manifest.as_bytes());
                    }
                    SPLITS => return splits.clone(),
                    "/releases/download/v0.12.0/Sparrow_0.12.0_x86_64.AppImage" => "x86_64",
                    "/releases/download/v0.12.0/Sparrow_0.12.0_universal.apk" => "universal",
                    "/releases/download/v0.12.0/Sparrow_0.12.0_arm64-v8a.apk" => "arm64-v8a",
                    "/releases/download/v0.12.0/Sparrow_0.12.0_armeabi-v7a.apk" => "armeabi-v7a",
                    _ => return http_response("404 Not Found", "", b""),
                };
                http_response("200 OK", "", body.as_bytes())
            })
            .await;

            let client = UpdateClient::new_loopback(&base).unwrap();
            let current = ProductVersion::parse(current).unwrap();
            let release = client.check_latest(current, wanted).await;
            assert_eq!(*requested.lock().unwrap(), [LATEST, SPLITS][..requests]);
            assert_eq!(
                release.clone().map(|release| release.map(|r| r.kind)),
                expected
            );

            // The resolved name and digest belong to the same file.
            if let Ok(Some(release)) = release {
                let dest = tempfile::tempdir().unwrap();
                client
                    .download_verified(&release, dest.path(), |_| {})
                    .await
                    .unwrap();
            }
            server.abort();
        }
    }
}
