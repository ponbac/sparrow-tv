//! HTTP to the Hub.
//!
//! The client shares nothing with the Source fetcher: that one follows a
//! provider's redirects and must never see the token, and this one must never
//! see a Source. It follows no redirect, so the token cannot be carried to
//! another origin, uses no proxy, asks for and decodes no compressed body, so
//! the body cap counts the bytes on the wire, and speaks HTTP/1 only, whose
//! limits are the ones this crate reasons about.

use std::time::Duration;

use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT_ENCODING, ALLOW, AUTHORIZATION, HeaderMap, HeaderValue},
    redirect::Policy,
};
use serde::Deserialize;
use sparrow_installed_catalog::HubSettings;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The check reads only the Hub's error envelope.
const MAX_CHECK_BODY_BYTES: usize = 16 * 1024;
/// The Hub authenticates before it looks at the method, so a GET of a route
/// that only takes POST tests the token and reads no data.
const CHECK_ROUTE: &str = "/v1/events/enrich";

/// Why a check found no working connection. Holds no address, token or body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubError {
    #[error("the Hub could not be reached")]
    Unreachable,
    #[error("the Hub refused the device token")]
    Refused,
    #[error("the Hub answered that it is not configured")]
    Misconfigured,
    #[error("the Hub gave an answer this version does not understand")]
    Unexpected,
}

#[derive(Clone)]
pub(crate) struct HubClient {
    client: Client,
}

/// rustls with the webpki roots, offering HTTP/1.1 alone: with a prebuilt
/// configuration, `http1_only` leaves the ALPN list as it finds it.
fn tls_config() -> Option<rustls::ClientConfig> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(tls)
}

impl HubClient {
    pub(crate) fn new() -> Option<Self> {
        Self::build(Client::builder())
    }

    /// A client whose host lookups `resolver` answers.
    #[cfg(test)]
    pub(crate) fn resolving_with(resolver: std::sync::Arc<dyn reqwest::dns::Resolve>) -> Self {
        Self::build(Client::builder().dns_resolver(resolver)).expect("client builds")
    }

    /// The TLS setup repeats the updater's (`sparrow-updater`'s transport).
    fn build(builder: reqwest::ClientBuilder) -> Option<Self> {
        let client = builder
            .tls_backend_preconfigured(tls_config()?)
            .connect_timeout(CONNECT_TIMEOUT)
            .referer(false)
            .redirect(Policy::none())
            .no_proxy()
            // Feature unification elsewhere in the workspace enables HTTP/2.
            .http1_only()
            // Other workspace crates enable decompression features on reqwest.
            .no_brotli()
            .no_deflate()
            .no_gzip()
            .no_zstd()
            .build()
            .ok()?;
        Some(Self { client })
    }

    /// Asks the Hub whether it accepts the token. Only the Hub's own answer,
    /// a structured 405 that allows POST alone, counts as connected: an
    /// address that reaches anything else cannot pass.
    ///
    /// The status line and headers decide first. A body is read, under the
    /// cap, only where its error code changes what the viewer is told, so an
    /// answer that trickles a body is not understood at once rather than
    /// timing out as unreachable.
    pub(crate) async fn check(&self, settings: &HubSettings) -> Result<(), HubError> {
        let mut authorization = HeaderValue::from_str(&settings.token().authorization())
            .map_err(|_| HubError::Unexpected)?;
        authorization.set_sensitive(true);
        let request = self
            .client
            .get(settings.address().route(CHECK_ROUTE))
            .header(AUTHORIZATION, authorization)
            .header(ACCEPT_ENCODING, "identity");
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            let response = request.send().await.map_err(|_| HubError::Unreachable)?;
            match response.status() {
                StatusCode::UNAUTHORIZED => Err(HubError::Refused),
                StatusCode::METHOD_NOT_ALLOWED if allows_only_post(response.headers()) => {
                    match error_code(response).await?.as_deref() {
                        Some("method_not_allowed") => Ok(()),
                        _ => Err(HubError::Unexpected),
                    }
                }
                StatusCode::INTERNAL_SERVER_ERROR => match error_code(response).await?.as_deref() {
                    Some("misconfigured") => Err(HubError::Misconfigured),
                    _ => Err(HubError::Unexpected),
                },
                _ => Err(HubError::Unexpected),
            }
        })
        .await
        .unwrap_or(Err(HubError::Unreachable))
    }
}

/// Whether the `Allow` values, across every `Allow` field, are exactly POST.
fn allows_only_post(headers: &HeaderMap) -> bool {
    let mut methods = headers
        .get_all(ALLOW)
        .iter()
        .flat_map(|allow| allow.as_bytes().split(|&byte| byte == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|method| !method.is_empty())
        .peekable();
    methods.peek().is_some() && methods.all(|method| method == b"POST")
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: String,
}

/// The `error.code` of the Hub's error envelope, read as a stream that stops
/// at the cap. A body that is not the envelope has none.
async fn error_code(mut response: Response) -> Result<Option<String>, HubError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_CHECK_BODY_BYTES as u64)
    {
        return Err(HubError::Unexpected);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| HubError::Unexpected)? {
        if chunk.len() > MAX_CHECK_BODY_BYTES - body.len() {
            return Err(HubError::Unexpected);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice::<ErrorEnvelope>(&body)
        .ok()
        .map(|envelope| envelope.error.code))
}

#[cfg(test)]
mod tests {
    use sparrow_installed_catalog::HubSettings;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;
    use crate::tests::{Fake, Reply, TOKEN, settings};

    #[test]
    fn tls_offers_http_1_1_alone() {
        let tls = tls_config().expect("the TLS configuration builds");
        assert_eq!(tls.alpn_protocols, [b"http/1.1".to_vec()]);
    }

    fn answer(status: &str, headers: &str, body: &str) -> Reply {
        Reply::Now(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            )
            .into_bytes(),
        )
    }

    const ALLOWED: &str = r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#;

    #[tokio::test]
    async fn only_the_hubs_own_answer_counts_as_connected() {
        let cases = [
            (answer("405 Method Not Allowed", "Allow: POST\r\n", ALLOWED), Ok(())),
            (answer("200 OK", "", r#"{"results":[]}"#), Err(HubError::Unexpected)),
            (answer("405 Method Not Allowed", "Allow: POST\r\n", "no"), Err(HubError::Unexpected)),
            (answer("405 Method Not Allowed", "", ALLOWED), Err(HubError::Unexpected)),
            (
                answer("405 Method Not Allowed", "Allow: GET, POST\r\n", ALLOWED),
                Err(HubError::Unexpected),
            ),
            (
                answer("401 Unauthorized", "", r#"{"error":{"code":"unauthorized"}}"#),
                Err(HubError::Refused),
            ),
            (answer("401 Unauthorized", "", "denied"), Err(HubError::Refused)),
            (
                answer("405 Method Not Allowed", "Allow: POST\r\nAllow: GET\r\n", ALLOWED),
                Err(HubError::Unexpected),
            ),
            (
                answer("405 Method Not Allowed", "Allow: POST,\r\nAllow:  POST\r\n", ALLOWED),
                Ok(()),
            ),
            (
                answer("500 Internal Server Error", "", r#"{"error":{"code":"misconfigured"}}"#),
                Err(HubError::Misconfigured),
            ),
            (
                answer("500 Internal Server Error", "", r#"{"error":{"code":"internal"}}"#),
                Err(HubError::Unexpected),
            ),
            (
                answer(
                    "405 Method Not Allowed",
                    "Allow: POST\r\n",
                    &format!("{ALLOWED}{}", " ".repeat(MAX_CHECK_BODY_BYTES)),
                ),
                Err(HubError::Unexpected),
            ),
            (
                Reply::Now(
                    format!(
                        "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{ALLOWED}{}\r\n0\r\n\r\n",
                        ALLOWED.len() + MAX_CHECK_BODY_BYTES,
                        " ".repeat(MAX_CHECK_BODY_BYTES)
                    )
                    .into_bytes(),
                ),
                Err(HubError::Unexpected),
            ),
            (
                Reply::Now(
                    format!(
                        "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST\r\nContent-Length: {}\r\n\r\n{}",
                        ALLOWED.len() + 10,
                        ALLOWED
                    )
                    .into_bytes(),
                ),
                Err(HubError::Unexpected),
            ),
        ];
        let client = HubClient::new().unwrap();
        for (index, (reply, expected)) in cases.into_iter().enumerate() {
            let fake = Fake::start(vec![reply]).await;
            assert_eq!(
                client.check(&fake.settings()).await,
                expected,
                "case {index}"
            );
            let requests = fake.requests();
            assert_eq!(requests.len(), 1, "case {index}");
            let head = requests[0].to_ascii_lowercase();
            assert!(
                head.starts_with("get /v1/events/enrich http/1.1\r\n"),
                "{head}"
            );
            assert!(head.contains(&format!(
                "\r\nauthorization: bearer {}\r\n",
                TOKEN.to_ascii_lowercase()
            )));
            assert!(head.contains("\r\naccept-encoding: identity\r\n"), "{head}");
            assert!(!head.contains("content-length"), "no body");
        }
    }

    /// A captive portal that trickles its page is not held for the
    /// request's timeout and reported unreachable: its status decides.
    #[tokio::test]
    async fn an_answer_is_judged_before_its_body() {
        let client = HubClient::new().unwrap();
        for head in [
            // Under the body cap, so only the status can end it early.
            "HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\n<html>",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n<html>\r\n",
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 64\r\n\r\n{",
        ] {
            let fake = Fake::start(vec![Reply::Stalled(head.as_bytes().to_vec())]).await;
            let expected = if head.contains("401") {
                HubError::Refused
            } else {
                HubError::Unexpected
            };
            let settings = fake.settings();
            let checked = tokio::time::timeout(Duration::from_secs(5), client.check(&settings));
            assert_eq!(checked.await, Ok(Err(expected)), "{head}");
        }
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_and_the_token_goes_nowhere_else() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = elsewhere.local_addr().unwrap();
        let fake = Fake::start(vec![answer(
            "307 Temporary Redirect",
            &format!("Location: http://{target}/v1/events/enrich\r\n"),
            "",
        )])
        .await;
        let client = HubClient::new().unwrap();
        assert_eq!(
            client.check(&fake.settings()).await,
            Err(HubError::Unexpected)
        );
        assert_eq!(fake.requests().len(), 1);
        // Nothing connected to the redirect's target.
        let accepted = tokio::time::timeout(Duration::ZERO, elsewhere.accept()).await;
        assert!(accepted.is_err());
    }

    /// Real time runs until the fake has the request; paused time then runs
    /// the request's timeout as soon as nothing else can run.
    #[tokio::test]
    async fn a_hub_that_never_answers_is_unreachable() {
        let fake = Fake::start(vec![Reply::Never]).await;
        let client = HubClient::new().unwrap();
        let settings = fake.settings();
        let checking = client.clone();
        let check = tokio::spawn(async move { checking.check(&settings).await });
        fake.received(1).await;
        tokio::time::pause();
        assert_eq!(check.await.unwrap(), Err(HubError::Unreachable));
        assert_eq!(fake.requests().len(), 1, "the request was sent");
        tokio::time::resume();

        // A closed port, too: bound and never listened on, it refuses
        // every connection, and no other test's server can take it while
        // it is held, as one could a port bound and dropped.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = format!("http://{}", closed.local_addr().unwrap());
        let settings = HubSettings::from_draft(None, &address, TOKEN).unwrap();
        assert_eq!(client.check(&settings).await, Err(HubError::Unreachable));
    }

    #[tokio::test]
    async fn a_connection_closed_before_any_answer_is_unreachable() {
        // A Hub that closes the connection after the request gave no answer.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 1024]).await;
            let _ = stream.shutdown().await;
        });
        let client = HubClient::new().unwrap();
        assert_eq!(
            client.check(&settings(&address)).await,
            Err(HubError::Unreachable)
        );
    }
}
