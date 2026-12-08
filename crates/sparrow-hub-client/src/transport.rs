//! HTTP to the Hub.
//!
//! The client shares nothing with the Source fetcher: that one follows a
//! provider's redirects and must never see the token, and this one must never
//! see a Source. It follows no redirect, so the token cannot be carried to
//! another origin, uses no proxy, asks for and decodes no compressed body, so
//! the body caps count the bytes on the wire, and speaks HTTP/1 only, whose
//! limits are the ones this crate reasons about.

use std::time::Duration;

use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{
        ACCEPT_ENCODING, ALLOW, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER,
    },
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sparrow_core::{EventText, Screened, SharedViewing, Sport, SportAnswer};
use sparrow_installed_catalog::{
    DeviceId, FollowsBatch, HubCursor, HubSettings, WatchRecord, WatchRecordId,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The check reads only the Hub's error envelope, and so does any request
/// answered with a 500.
const MAX_CHECK_BODY_BYTES: usize = 16 * 1024;
/// The route that tells which Sport each Event is. The Hub authenticates
/// before it looks at the method, so the check GETs it: that tests the
/// token and reads no data.
const ENRICH_ROUTE: &str = "/v1/events/enrich";
/// The most Events one enrich request carries: the Hub's limit.
const MAX_ENRICH_ITEMS: usize = 200;
/// The most bytes of one enrich request. The Hub refuses a body over
/// 256 KiB before it reads a field, and 200 Events at their longest, with
/// every quote escaped, would pass that.
const MAX_ENRICH_REQUEST_BYTES: usize = 220 * 1024;
/// An enrich answer: 200 results of at most about 100 bytes each, or an
/// error that names at most 20 issues.
const MAX_ENRICH_BODY_BYTES: usize = 64 * 1024;
/// The route that appends this device's Watch History, and reads the
/// owner's.
const HISTORY_ROUTE: &str = "/v1/history";
/// The most records one upload carries: the Hub's limit.
const MAX_UPLOAD_RECORDS: usize = 100;
/// The most bytes of one upload. The Hub refuses a body over 256 KiB
/// before it reads a field, and a hundred records at their longest would
/// pass that.
const MAX_UPLOAD_REQUEST_BYTES: usize = 220 * 1024;
/// An upload's answer echoes each record as stored: a hundred of at most
/// about 2.8 KB each.
const MAX_UPLOAD_BODY_BYTES: usize = 512 * 1024;
/// The most records one read asks for, well inside the Hub's 500.
const READ_PAGE: usize = 200;
/// A page of the owner's Watch History: 200 records of at most about
/// 2.8 KB each, as the Hub writes them, with every text at its limit in
/// bytes and each byte a `"` or a `\`, which JSON doubles (the Hub's texts
/// hold no control character), and the cursor beside them. 560 KB, with a
/// margin for the envelope and a later Hub's added fields.
const MAX_READ_BODY_BYTES: usize = 640 * 1024;
/// The route of the owner's Follows: a GET lists every one, tombstones
/// included, and a POST merges some.
const FOLLOWS_ROUTE: &str = "/v1/follows";
/// The most Follows one POST carries: the Hub's limit, and the device's
/// bound, so a device's whole list could go in one were it not for bytes.
pub(crate) const MAX_FOLLOWS_POST_ITEMS: usize = 500;
/// The most bytes of one POST of Follows. The Hub refuses a body over
/// 256 KiB, and 500 records at their longest (a 300-byte value of quotes,
/// each written as two, about 720 bytes on the wire) would pass that.
const MAX_FOLLOWS_REQUEST_BYTES: usize = 220 * 1024;
/// A POST of Follows is `{"follows":[`, its items joined by commas, `]}`.
const FOLLOWS_HEAD: &[u8] = br#"{"follows":["#;
const FOLLOWS_TAIL: &[u8] = b"]}";
/// The most bytes the items of one POST of Follows take.
pub(crate) const MAX_FOLLOWS_ITEM_BYTES: usize =
    MAX_FOLLOWS_REQUEST_BYTES - FOLLOWS_HEAD.len() - FOLLOWS_TAIL.len();
/// The Hub's whole list of Follows, read in one GET, and the reply to a
/// POST: about 8,000 rows of usual length, or 1,000 at the Hub's limits.
/// Nothing prunes the list, so a longer one is told apart from a failure:
/// see [`FollowsList::Over`].
const MAX_FOLLOWS_BODY_BYTES: usize = 1024 * 1024;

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

/// Why a request beside the checks, to enrich, upload or read, got no
/// answer that counts. Holds no text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RequestError {
    /// The Hub refused the token.
    Refused,
    /// No answer this version understands: unreachable, slow, failing or
    /// nonsense, as `error` names it. `wait`: the Hub said how long to wait
    /// before asking again.
    Failed {
        error: HubError,
        wait: Option<Duration>,
    },
}

const UNREACHABLE: RequestError = RequestError::Failed {
    error: HubError::Unreachable,
    wait: None,
};
const FAILED: RequestError = RequestError::Failed {
    error: HubError::Unexpected,
    wait: None,
};

/// How long a Hub that is not configured is left alone.
const MISCONFIGURED_WAIT: Duration = Duration::from_secs(60 * 60);

/// Why a check failed, and how long the Hub asked the device to wait
/// before asking again, when it said: as a request beside the checks
/// would take it, so a driver waits as long whichever failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CheckFailure {
    pub(crate) error: HubError,
    pub(crate) wait: Option<Duration>,
}

impl From<HubError> for CheckFailure {
    fn from(error: HubError) -> Self {
        Self {
            error,
            wait: (error == HubError::Misconfigured).then_some(MISCONFIGURED_WAIT),
        }
    }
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

/// The body of one enrich request, and how many Events it holds: the
/// first ones asked about, as many as fit.
pub(crate) struct EnrichBody {
    bytes: Vec<u8>,
    events: usize,
}

/// Its text is only what the outbound screen made: no plain string can
/// take a field.
#[derive(Serialize)]
struct WireEvent<'a> {
    key: String,
    title: &'a Screened,
    #[serde(skip_serializing_if = "Option::is_none")]
    home: Option<&'a Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    away: Option<&'a Screened>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a Screened>,
    group: &'a Screened,
}

impl EnrichBody {
    /// How many of the Events asked about the body holds: the first ones.
    pub(crate) const fn events(&self) -> usize {
        self.events
    }

    /// Packs `events` in order, by count and by bytes. Each Event's key is
    /// its index, so nothing of the device leaves with it. The first Event
    /// always fits, so a request for any Events holds at least one. `None`
    /// for no Events.
    pub(crate) fn pack(events: &[EventText]) -> Option<Self> {
        const HEAD: &[u8] = br#"{"events":["#;
        const TAIL: &[u8] = b"]}";
        let mut bytes = HEAD.to_vec();
        let mut packed = 0;
        for (index, event) in events.iter().take(MAX_ENRICH_ITEMS).enumerate() {
            let item = serde_json::to_vec(&WireEvent {
                key: index.to_string(),
                title: event.title(),
                home: event.sides().map(|(home, _)| home),
                away: event.sides().map(|(_, away)| away),
                label: event.label(),
                group: event.group(),
            })
            .ok()?;
            let comma = usize::from(packed > 0);
            if packed > 0
                && bytes.len() + comma + item.len() + TAIL.len() > MAX_ENRICH_REQUEST_BYTES
            {
                break;
            }
            if comma > 0 {
                bytes.push(b',');
            }
            bytes.extend_from_slice(&item);
            packed += 1;
        }
        if packed == 0 {
            return None;
        }
        bytes.extend_from_slice(TAIL);
        Some(Self {
            bytes,
            events: packed,
        })
    }
}

/// One upload: the first of the records still to send, packed by count and
/// by bytes, and the last of them, sent or not, which the Hub has accounted
/// for once it acknowledges the ones sent. A record this device refuses to
/// share is never sent, and is accounted for by being passed.
pub(crate) struct UploadBatch {
    /// `None` when every record of the batch was refused: nothing to send.
    body: Option<UploadBody>,
    through: WatchRecordId,
}

pub(crate) struct UploadBody {
    bytes: Vec<u8>,
    /// The ids sent, in order, which the answer must name.
    ids: Vec<String>,
}

/// One shared record on the wire: the device's id with the viewing.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireRecord<'a> {
    device_id: &'a str,
    #[serde(flatten)]
    viewing: &'a SharedViewing,
}

impl UploadBatch {
    /// Packs `pending`, in append order, by count and by bytes. The first
    /// record shared always fits. `None` when nothing is pending.
    pub(crate) fn pack<'a>(
        device: &DeviceId,
        pending: impl IntoIterator<Item = &'a WatchRecord>,
    ) -> Option<Self> {
        const HEAD: &[u8] = br#"{"records":["#;
        const TAIL: &[u8] = b"]}";
        let mut bytes = HEAD.to_vec();
        let mut ids: Vec<String> = Vec::new();
        let mut through = None;
        for record in pending {
            let Some(viewing) = record.shared() else {
                through = Some(record.id());
                continue;
            };
            if ids.len() == MAX_UPLOAD_RECORDS {
                break;
            }
            let item = serde_json::to_vec(&WireRecord {
                device_id: device.wire(),
                viewing: &viewing,
            })
            .ok()?;
            let comma = usize::from(!ids.is_empty());
            if !ids.is_empty()
                && bytes.len() + comma + item.len() + TAIL.len() > MAX_UPLOAD_REQUEST_BYTES
            {
                break;
            }
            if comma > 0 {
                bytes.push(b',');
            }
            bytes.extend_from_slice(&item);
            ids.push(viewing.id().to_owned());
            through = Some(record.id());
        }
        bytes.extend_from_slice(TAIL);
        Some(Self {
            body: (!ids.is_empty()).then_some(UploadBody { bytes, ids }),
            through: through?.clone(),
        })
    }

    /// Takes the body, if anything is to be sent, and the record the Hub
    /// has accounted for once it acknowledges it.
    pub(crate) fn into_parts(self) -> (Option<UploadBody>, WatchRecordId) {
        (self.body, self.through)
    }
}

/// The body of one POST of Follows: the items of a batch, in order.
pub(crate) fn follows_body(batch: &FollowsBatch) -> Vec<u8> {
    let mut bytes = FOLLOWS_HEAD.to_vec();
    for (at, item) in batch.items().iter().enumerate() {
        if at > 0 {
            bytes.push(b',');
        }
        bytes.extend_from_slice(item.as_bytes());
    }
    bytes.extend_from_slice(FOLLOWS_TAIL);
    bytes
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

    /// A request to `route` with the token, which is marked sensitive so
    /// no log or `Debug` of the request shows it.
    fn authorized(
        &self,
        settings: &HubSettings,
        route: reqwest::Url,
        request: impl FnOnce(&Client, reqwest::Url) -> RequestBuilder,
    ) -> Option<RequestBuilder> {
        let mut authorization = HeaderValue::from_str(&settings.token().authorization()).ok()?;
        authorization.set_sensitive(true);
        Some(
            request(&self.client, route)
                .header(AUTHORIZATION, authorization)
                .header(ACCEPT_ENCODING, "identity"),
        )
    }

    /// Asks the Hub whether it accepts the token. Only the Hub's own answer,
    /// a structured 405 that allows POST alone, counts as connected: an
    /// address that reaches anything else cannot pass.
    ///
    /// The status line and headers decide first. A body is read, under the
    /// cap, only where its error code changes what the viewer is told, so an
    /// answer that trickles a body is not understood at once rather than
    /// timing out as unreachable. A 429 or 503 is no answer this version
    /// understands, but the wait it states is kept.
    pub(crate) async fn check(&self, settings: &HubSettings) -> Result<(), CheckFailure> {
        let request = self
            .authorized(
                settings,
                settings.address().route(ENRICH_ROUTE),
                Client::get,
            )
            .ok_or(HubError::Unexpected)?;
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            let response = request.send().await.map_err(|_| HubError::Unreachable)?;
            let checked = match response.status() {
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                    return Err(CheckFailure {
                        error: HubError::Unexpected,
                        wait: retry_after(response.headers()),
                    });
                }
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
            };
            checked.map_err(CheckFailure::from)
        })
        .await
        .unwrap_or(Err(HubError::Unreachable.into()))
    }

    /// Asks the Hub which Sport each Event in `body` is. Each answer is
    /// keyed by the index of its Event among those packed: one for each on
    /// a 200, and `Rejected` for each a well-formed 400 names. Every wait
    /// has the request's ceiling, and the answer is read under its cap.
    pub(crate) async fn enrich(
        &self,
        settings: &HubSettings,
        body: EnrichBody,
    ) -> Result<Vec<(usize, SportAnswer)>, RequestError> {
        let events = body.events;
        let answered = self.post(
            settings,
            ENRICH_ROUTE,
            body.bytes,
            MAX_ENRICH_BODY_BYTES,
            Refusal::Read,
        );
        let (status, read) = answered.await?;
        if status == StatusCode::OK {
            answers(&read, events).ok_or(FAILED)
        } else {
            invalid(&read, events).ok_or(FAILED)
        }
    }

    /// Appends the records in `body` to the Hub's Watch History. `Ok` only
    /// when the Hub accounted for each record sent, by its id and in order,
    /// as inserted or as one it already held. Every other answer, a 400 or
    /// a 413 included, moves nothing: the batch was packed to the Hub's
    /// limits and screened, so either means a bug, never a record to skip,
    /// and a 400's body is not waited for.
    pub(crate) async fn upload(
        &self,
        settings: &HubSettings,
        body: UploadBody,
    ) -> Result<(), RequestError> {
        let UploadBody { bytes, ids } = body;
        let answered = self.post(
            settings,
            HISTORY_ROUTE,
            bytes,
            MAX_UPLOAD_BODY_BYTES,
            Refusal::Status,
        );
        let (status, read) = answered.await?;
        if status == StatusCode::OK && accounted(&read, &ids) {
            Ok(())
        } else {
            Err(FAILED)
        }
    }

    /// Reads the page of the owner's Watch History after `after`, or from
    /// the start. A page is taken as the Hub's contract states it: its
    /// records as they came, at most as many as were asked for, for the
    /// caller to parse one by one, and a cursor of the Hub's grammar.
    /// [`ReadAnswer::Unknown`] only for a 400 to a request that sent
    /// `after`, whose body, read under the check's cap, is the Hub's own
    /// error with code `invalid_request`: a 400 from anything between
    /// cannot make the device read from the start again.
    pub(crate) async fn read_history(
        &self,
        settings: &HubSettings,
        after: Option<&HubCursor>,
    ) -> Result<ReadAnswer, RequestError> {
        let mut route = settings.address().route(HISTORY_ROUTE);
        {
            let mut query = route.query_pairs_mut();
            if let Some(after) = after {
                query.append_pair("after", after.wire());
            }
            query.append_pair("limit", &READ_PAGE.to_string());
        }
        let request = self
            .authorized(settings, route, Client::get)
            .ok_or(FAILED)?;
        let refusal = if after.is_some() {
            Refusal::Envelope
        } else {
            Refusal::Status
        };
        let answered = self.send(request, HISTORY_ROUTE, MAX_READ_BODY_BYTES, refusal);
        let (status, read) = answered.await?;
        if status == StatusCode::OK {
            page(&read).map(ReadAnswer::Page).ok_or(FAILED)
        } else {
            let stated = serde_json::from_slice::<StatedError>(&read).ok();
            match stated {
                Some(stated) if stated.error.code == "invalid_request" => Ok(ReadAnswer::Unknown),
                _ => Err(FAILED),
            }
        }
    }

    /// Lists every Follow the Hub holds: each item's JSON text as it came,
    /// for the caller to read one by one, or that the list was longer than
    /// this device reads.
    pub(crate) async fn list_follows(
        &self,
        settings: &HubSettings,
    ) -> Result<FollowsList, RequestError> {
        let request = self
            .authorized(
                settings,
                settings.address().route(FOLLOWS_ROUTE),
                Client::get,
            )
            .ok_or(FAILED)?;
        let answered = self.send_body(
            request,
            FOLLOWS_ROUTE,
            MAX_FOLLOWS_BODY_BYTES,
            Refusal::Status,
        );
        match answered.await? {
            (StatusCode::OK, Body::Read(read)) => {
                follows(&read).map(FollowsList::Items).ok_or(FAILED)
            }
            (StatusCode::OK, Body::Over) => Ok(FollowsList::Over),
            _ => Err(FAILED),
        }
    }

    /// Merges the Follows in `body` (see [`follows_body`]): the item the Hub
    /// stored for each, in order, as JSON text. Every other answer, a 400
    /// or a 413 included, is a failure: the batch was packed to the Hub's
    /// limits from records valid by type, so either means a bug.
    pub(crate) async fn post_follows(
        &self,
        settings: &HubSettings,
        body: Vec<u8>,
    ) -> Result<Vec<Box<RawValue>>, RequestError> {
        let answered = self.post(
            settings,
            FOLLOWS_ROUTE,
            body,
            MAX_FOLLOWS_BODY_BYTES,
            Refusal::Status,
        );
        match answered.await? {
            (StatusCode::OK, read) => follows(&read).ok_or(FAILED),
            _ => Err(FAILED),
        }
    }

    /// POSTs `body` as JSON to `route`, as [`Self::send`] sends it.
    async fn post(
        &self,
        settings: &HubSettings,
        route: &str,
        body: Vec<u8>,
        cap: usize,
        refusal: Refusal,
    ) -> Result<(StatusCode, Vec<u8>), RequestError> {
        let request = self
            .authorized(settings, settings.address().route(route), Client::post)
            .ok_or(FAILED)?
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        self.send(request, route, cap, refusal).await
    }

    /// Sends `request` to `route`. A 200, and a 400 when `refusal` reads
    /// it, is read under `cap`, or the check's for [`Refusal::Envelope`],
    /// and handed back; every other answer is a [`RequestError`], decided by
    /// its status first, a 500 by its error envelope too. Every wait has the
    /// request's ceiling.
    async fn send(
        &self,
        request: RequestBuilder,
        route: &str,
        cap: usize,
        refusal: Refusal,
    ) -> Result<(StatusCode, Vec<u8>), RequestError> {
        match self.send_body(request, route, cap, refusal).await? {
            (status, Body::Read(read)) => Ok((status, read)),
            (_, Body::Over) => Err(FAILED),
        }
    }

    /// Sends `request` as [`Self::send`] does, telling a body longer than
    /// `cap` apart from one that could not be read.
    async fn send_body(
        &self,
        request: RequestBuilder,
        route: &str,
        cap: usize,
        refusal: Refusal,
    ) -> Result<(StatusCode, Body), RequestError> {
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            let response = request.send().await.map_err(|_| UNREACHABLE)?;
            match response.status() {
                StatusCode::UNAUTHORIZED => Err(RequestError::Refused),
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                    Err(RequestError::Failed {
                        error: HubError::Unreachable,
                        wait: retry_after(response.headers()),
                    })
                }
                StatusCode::INTERNAL_SERVER_ERROR => {
                    // Only the error envelope is read, under the check's cap.
                    let read = read_capped(response, MAX_CHECK_BODY_BYTES).await;
                    let misconfigured = read
                        .as_deref()
                        .and_then(error_envelope)
                        .is_some_and(|envelope| envelope.error.code == "misconfigured");
                    Err(if misconfigured {
                        RequestError::Failed {
                            error: HubError::Misconfigured,
                            wait: Some(MISCONFIGURED_WAIT),
                        }
                    } else {
                        FAILED
                    })
                }
                StatusCode::PAYLOAD_TOO_LARGE => {
                    // Requests are packed below the Hub's limits, so this
                    // is a bug, and never a reason to skip what was sent.
                    log::warn!("The Hub refused a request to {route} as too large.");
                    Err(FAILED)
                }
                StatusCode::BAD_REQUEST if refusal == Refusal::Status => Err(FAILED),
                StatusCode::BAD_REQUEST if refusal == Refusal::Envelope => {
                    let read = read_capped(response, MAX_CHECK_BODY_BYTES).await;
                    Ok((StatusCode::BAD_REQUEST, Body::Read(read.ok_or(FAILED)?)))
                }
                status @ (StatusCode::OK | StatusCode::BAD_REQUEST) => {
                    let body = read_within(response, cap).await.ok_or(FAILED)?;
                    Ok((status, body))
                }
                _ => Err(FAILED),
            }
        })
        .await
        .unwrap_or(Err(UNREACHABLE))
    }
}

/// What a request does with a 400: read the issues it names, read only
/// the Hub's error under the check's cap, or fail on its status alone.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Refusal {
    Read,
    Envelope,
    Status,
}

/// A body read under its cap, or that it was longer.
enum Body {
    Read(Vec<u8>),
    Over,
}

/// What a GET of the owner's Follows found. Its items hold Follow text, so
/// it has no `Debug`.
pub(crate) enum FollowsList {
    /// Each item's JSON text as it came, in the Hub's order.
    Items(Vec<Box<RawValue>>),
    /// The list is longer than this device reads: no failure of the Hub's,
    /// and nothing asking again soon would change.
    Over,
}

#[derive(Deserialize)]
struct WireFollows {
    follows: Vec<Box<RawValue>>,
}

/// A list of Follows, or a POST's reply, as the Hub's contract states it.
fn follows(body: &[u8]) -> Option<Vec<Box<RawValue>>> {
    serde_json::from_slice::<WireFollows>(body)
        .ok()
        .map(|wire| wire.follows)
}

/// What a read of the owner's Watch History found.
pub(crate) enum ReadAnswer {
    Page(HistoryPage),
    /// The Hub no longer knows the position the read was asked from.
    Unknown,
}

/// One page as the Hub gave it. It holds record text, so it has no
/// `Debug`.
pub(crate) struct HistoryPage {
    /// Each record's JSON text as it came, in the Hub's order, for the
    /// caller to read one by one: a record it cannot read is passed over
    /// alone.
    pub(crate) records: Vec<Box<RawValue>>,
    /// Where the next read starts.
    pub(crate) cursor: HubCursor,
    pub(crate) has_more: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePage {
    records: Vec<Box<RawValue>>,
    cursor: String,
    has_more: bool,
}

/// A page as [`HubClient::read_history`] takes it.
fn page(body: &[u8]) -> Option<HistoryPage> {
    let wire: WirePage = serde_json::from_slice(body).ok()?;
    (wire.records.len() <= READ_PAGE).then_some(())?;
    Some(HistoryPage {
        records: wire.records,
        cursor: HubCursor::parse(&wire.cursor)?,
        has_more: wire.has_more,
    })
}

/// The Hub's own error, as its contract states every one: a code and a
/// message.
#[derive(Deserialize)]
struct StatedError {
    error: Stated,
}

#[derive(Deserialize)]
struct Stated {
    code: String,
    #[expect(dead_code, reason = "required by the contract, never shown")]
    message: String,
}

#[derive(Deserialize)]
struct WireAppended {
    results: Vec<WireAppend>,
}

#[derive(Deserialize)]
struct WireAppend {
    status: String,
    record: WireStored,
}

#[derive(Deserialize)]
struct WireStored {
    id: String,
}

/// Whether the answer accounts for each of `ids`, in order, as inserted
/// or as already held, and for nothing else.
fn accounted(body: &[u8], ids: &[String]) -> bool {
    let Ok(answer) = serde_json::from_slice::<WireAppended>(body) else {
        return false;
    };
    answer.results.len() == ids.len()
        && answer.results.iter().zip(ids).all(|(result, id)| {
            matches!(result.status.as_str(), "inserted" | "duplicate") && result.record.id == *id
        })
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

/// A 400 `invalid_request` as the Hub's contract states it in full: the
/// error's message, and each issue's path and message. Only this shape
/// rejects an Event for good.
#[derive(Deserialize)]
struct InvalidEnvelope {
    error: InvalidBody,
}

#[derive(Deserialize)]
struct InvalidBody {
    code: String,
    #[expect(dead_code, reason = "required by the contract, never shown")]
    message: String,
    issues: Vec<Issue>,
}

#[derive(Deserialize)]
struct Issue {
    path: String,
    #[expect(dead_code, reason = "required by the contract, never shown")]
    message: String,
}

/// The body, read as a stream that stops at `cap` bytes. `None` when it
/// is longer or the stream fails.
async fn read_capped(response: Response, cap: usize) -> Option<Vec<u8>> {
    match read_within(response, cap).await? {
        Body::Read(body) => Some(body),
        Body::Over => None,
    }
}

/// The body, read as a stream that stops at `cap` bytes, or that it is
/// longer, as its length says or as it grows. `None` when the stream fails
/// first.
async fn read_within(mut response: Response, cap: usize) -> Option<Body> {
    // A stated length over the cap is over whether or not that many bytes
    // would arrive: a body cut short of it is not told apart from a whole
    // one, since either is more than this device reads.
    if response
        .content_length()
        .is_some_and(|length| length > cap as u64)
    {
        return Some(Body::Over);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > cap - body.len() {
            return Some(Body::Over);
        }
        body.extend_from_slice(&chunk);
    }
    Some(Body::Read(body))
}

fn error_envelope(body: &[u8]) -> Option<ErrorEnvelope> {
    serde_json::from_slice(body).ok()
}

/// The `error.code` of the Hub's error envelope. A body that is not the
/// envelope has none.
async fn error_code(response: Response) -> Result<Option<String>, HubError> {
    let body = read_capped(response, MAX_CHECK_BODY_BYTES)
        .await
        .ok_or(HubError::Unexpected)?;
    Ok(error_envelope(&body).map(|envelope| envelope.error.code))
}

/// A `Retry-After` given in seconds, taken at a day at most. A date is not
/// read: the device's clock may be wrong.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds: u64 = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds).min(LONGEST_RETRY))
}

#[derive(Deserialize)]
struct WireAnswers {
    results: Vec<WireResult>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum WireResult {
    Ready {
        key: String,
        sport: String,
        confidence: f64,
    },
    Unknown {
        key: String,
    },
    Pending {
        key: String,
        #[serde(rename = "retryAfterSeconds")]
        retry_after_seconds: f64,
    },
    Rejected {
        key: String,
    },
}

/// The longest wait a `pending` answer is taken at.
pub(crate) const LONGEST_RETRY: Duration = Duration::from_secs(24 * 60 * 60);

/// One answer for each of the `events` asked about, keyed by its index.
/// `None` unless every key is one of theirs and answered once, with states,
/// confidences and waits as the Hub sends them.
fn answers(body: &[u8], events: usize) -> Option<Vec<(usize, SportAnswer)>> {
    let wire: WireAnswers = serde_json::from_slice(body).ok()?;
    let mut answers = vec![None; events];
    for result in wire.results {
        let (key, answer) = match result {
            WireResult::Ready {
                key,
                sport,
                confidence,
            } => {
                if !(0. ..=1.).contains(&confidence) {
                    return None;
                }
                (key, SportAnswer::Ready(Sport::from_wire(&sport)))
            }
            WireResult::Unknown { key } => (key, SportAnswer::Unknown),
            WireResult::Pending {
                key,
                retry_after_seconds,
            } => {
                if !(retry_after_seconds.is_finite() && retry_after_seconds >= 0.) {
                    return None;
                }
                let retry_after =
                    Duration::from_secs_f64(retry_after_seconds.min(LONGEST_RETRY.as_secs_f64()));
                (key, SportAnswer::Pending { retry_after })
            }
            WireResult::Rejected { key } => (key, SportAnswer::Rejected),
        };
        let slot = answers.get_mut(index(&key)?)?;
        if slot.replace(answer).is_some() {
            return None;
        }
    }
    answers
        .into_iter()
        .enumerate()
        .map(|(index, answer)| Some((index, answer?)))
        .collect()
}

/// The most issues a 400 lists (`hub/src/http.ts`, `issuesOf`).
const MAX_ISSUES: usize = 20;

/// The fields of one enrich item, as an issue's path may name them.
const ITEM_FIELDS: [&str; 6] = ["key", "title", "home", "away", "label", "group"];

/// An index key as this client writes them: digits, no sign or leading zero.
fn index(key: &str) -> Option<usize> {
    let canonical =
        key == "0" || (!key.starts_with('0') && key.bytes().all(|b| b.is_ascii_digit()));
    canonical.then(|| key.parse().ok()).flatten()
}

/// `Rejected` for each Event a 400 `invalid_request` names. `None`, a
/// failure that rejects nothing, unless the body is the contract's
/// envelope in full, holds one to [`MAX_ISSUES`] issues, and every issue's
/// whole path is one the contract can give: one of the `events` asked
/// about by its index, alone or with one of its fields
/// (`events.<index>`, `events.<index>.title`).
fn invalid(body: &[u8], events: usize) -> Option<Vec<(usize, SportAnswer)>> {
    let envelope: InvalidEnvelope = serde_json::from_slice(body).ok()?;
    let issues = &envelope.error.issues;
    if envelope.error.code != "invalid_request" || !(1..=MAX_ISSUES).contains(&issues.len()) {
        return None;
    }
    let mut indices = issues
        .iter()
        .map(|issue| {
            let mut path = issue.path.split('.');
            let (Some("events"), Some(at), field, None) =
                (path.next(), path.next(), path.next(), path.next())
            else {
                return None;
            };
            let field_known = field.is_none_or(|field| ITEM_FIELDS.contains(&field));
            index(at).filter(|&index| index < events && field_known)
        })
        .collect::<Option<Vec<usize>>>()?;
    indices.sort_unstable();
    indices.dedup();
    Some(
        indices
            .into_iter()
            .map(|index| (index, SportAnswer::Rejected))
            .collect(),
    )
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
                client
                    .check(&fake.settings())
                    .await
                    .map_err(|failed| failed.error),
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

    /// A failed check keeps the wait a request beside the checks would
    /// take: an hour for a Hub that is not configured, and what a 429 or
    /// 503 states, as an error this version does not understand.
    #[tokio::test]
    async fn a_failed_check_keeps_the_wait_the_hub_gave() {
        let client = HubClient::new().unwrap();
        let cases = [
            (
                answer(
                    "500 Internal Server Error",
                    "",
                    r#"{"error":{"code":"misconfigured"}}"#,
                ),
                HubError::Misconfigured,
                Some(MISCONFIGURED_WAIT),
            ),
            (
                answer("503 Service Unavailable", "Retry-After: 120\r\n", ""),
                HubError::Unexpected,
                Some(Duration::from_secs(120)),
            ),
            (
                answer("429 Too Many Requests", "Retry-After: 172800\r\n", ""),
                HubError::Unexpected,
                Some(LONGEST_RETRY),
            ),
            (
                answer("503 Service Unavailable", "", ""),
                HubError::Unexpected,
                None,
            ),
            (
                answer("418 I'm a teapot", "", ""),
                HubError::Unexpected,
                None,
            ),
        ];
        for (reply, error, wait) in cases {
            let fake = Fake::start(vec![reply]).await;
            assert_eq!(
                client.check(&fake.settings()).await,
                Err(CheckFailure { error, wait }),
                "{error:?} {wait:?}"
            );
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
            assert_eq!(checked.await, Ok(Err(expected.into())), "{head}");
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
            Err(HubError::Unexpected.into())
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
        assert_eq!(check.await.unwrap(), Err(HubError::Unreachable.into()));
        assert_eq!(fake.requests().len(), 1, "the request was sent");
        tokio::time::resume();

        // A closed port, too: bound and never listened on, it refuses
        // every connection, and no other test's server can take it while
        // it is held, as one could a port bound and dropped.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = format!("http://{}", closed.local_addr().unwrap());
        let settings = HubSettings::from_draft(None, &address, TOKEN).unwrap();
        assert_eq!(
            client.check(&settings).await,
            Err(HubError::Unreachable.into())
        );
    }

    fn viewing(name: &str, text: &str) -> WatchRecord {
        use sparrow_installed_catalog::{SubjectText, WatchRecordId, WatchedChannel};
        let started = chrono::DateTime::parse_from_rfc3339("2026-12-05T19:40:00Z")
            .unwrap()
            .to_utc();
        let channel = WatchedChannel::new(
            name,
            text,
            Some(SubjectText {
                title: text,
                sides: Some((text, text)),
                label: Some(text),
                starts_at: started,
            }),
        )
        .unwrap();
        let ended = started + chrono::Duration::seconds(60);
        WatchRecord::new(WatchRecordId::random(), started, ended, 60, channel)
    }

    #[test]
    fn an_upload_is_packed_by_count_and_by_bytes_and_passes_what_it_refuses() {
        let device = DeviceId::random();
        let packed = |pending: &[WatchRecord]| {
            let (body, through) = UploadBatch::pack(&device, pending).unwrap().into_parts();
            let position = pending.iter().position(|record| *record.id() == through);
            (body, position.unwrap())
        };
        let small: Vec<WatchRecord> = (0..150).map(|_| viewing("Alpha FC", "XYZ SE")).collect();
        let (body, through) = packed(&small);
        let body = body.unwrap();
        assert_eq!((body.ids.len(), through), (100, 99));
        let parsed: serde_json::Value = serde_json::from_slice(&body.bytes).unwrap();
        assert_eq!(parsed["records"].as_array().unwrap().len(), 100);

        // Quotes double in JSON: each record is near 3 KiB, so bytes bind
        // before the count does.
        let quoted = "\"".repeat(150);
        let heavy: Vec<WatchRecord> = (0..100)
            .map(|_| viewing(&"\"".repeat(300), &quoted))
            .collect();
        let (body, through) = packed(&heavy);
        let body = body.unwrap();
        let each = body.bytes.len() / body.ids.len();
        assert!(each > 2 * 1024, "{each}");
        assert!(body.ids.len() < 100 && through + 1 == body.ids.len());
        assert!(body.bytes.len() <= MAX_UPLOAD_REQUEST_BYTES);
        assert!(
            body.bytes.len() + each > MAX_UPLOAD_REQUEST_BYTES,
            "the next did not fit"
        );
        assert_eq!(
            packed(&heavy[..1]).0.unwrap().ids.len(),
            1,
            "the first fits"
        );

        let located = || viewing("Orbit Play?access_token=example", "XYZ SE");
        let mixed = [
            located(),
            small[0].clone(),
            located(),
            small[1].clone(),
            located(),
        ];
        let (body, through) = packed(&mixed);
        assert_eq!(
            body.unwrap().ids,
            [small[0].id().as_str(), small[1].id().as_str()]
        );
        assert_eq!(through, 4, "refused viewings passed, the last one too");
        let (body, through) = packed(&[located(), located()]);
        assert!(
            body.is_none() && through == 1,
            "nothing to send, both passed"
        );
        assert!(UploadBatch::pack(&device, &[]).is_none());
    }

    #[tokio::test]
    async fn an_upload_the_hub_never_answers_is_unreachable() {
        let fake = Fake::start(vec![Reply::Never]).await;
        let client = HubClient::new().unwrap();
        let settings = fake.settings();
        let device = DeviceId::random();
        let (body, _) = UploadBatch::pack(&device, &[viewing("Alpha FC", "XYZ SE")])
            .unwrap()
            .into_parts();
        let uploading = client.clone();
        let upload = tokio::spawn(async move { uploading.upload(&settings, body.unwrap()).await });
        fake.received(1).await;
        tokio::time::pause();
        assert_eq!(upload.await.unwrap(), Err(UNREACHABLE));
    }

    #[test]
    fn a_request_is_packed_by_count_and_by_bytes() {
        let packed = |body: &EnrichBody| {
            let parsed: serde_json::Value = serde_json::from_slice(&body.bytes).unwrap();
            parsed["events"].as_array().unwrap().len()
        };
        let small = EventText::screen("Alpha FC", None, None, "").unwrap();
        let body = EnrichBody::pack(&vec![small; 250]).unwrap();
        assert_eq!((body.events, packed(&body)), (200, 200));

        // The longest Events the Hub takes, each quote of which the body
        // escapes: 200 of them would pass the Hub's limit.
        let quotes = |bytes: usize| "\"".repeat(bytes);
        let (side, other) = (quotes(150), quotes(150));
        let longest = EventText::screen(
            &quotes(300),
            Some((&side, &other)),
            Some(&quotes(150)),
            &quotes(150),
        )
        .unwrap();
        let body = EnrichBody::pack(&vec![longest.clone(); 200]).unwrap();
        assert!(body.bytes.len() <= MAX_ENRICH_REQUEST_BYTES);
        assert!((1..200).contains(&body.events), "{}", body.events);
        assert_eq!(packed(&body), body.events);
        let one = EnrichBody::pack(&[longest]).unwrap();
        assert_eq!(one.events, 1);
        assert!(EnrichBody::pack(&[]).is_none());
    }

    /// An upload has no use for a 400's body: it fails on the status, and
    /// a body that never ends is not waited for.
    #[tokio::test]
    async fn an_upload_refused_with_a_400_fails_without_reading_its_body() {
        let refused = "HTTP/1.1 400 Bad Request\r\nContent-Length: 4096\r\n\r\n{";
        let fake = Fake::start(vec![Reply::Stalled(refused.as_bytes().to_vec())]).await;
        let device = DeviceId::random();
        let (body, _) = UploadBatch::pack(&device, &[viewing("Alpha FC", "XYZ SE")])
            .unwrap()
            .into_parts();
        let client = HubClient::new().unwrap();
        let settings = fake.settings();
        let uploaded = client.upload(&settings, body.unwrap());
        // Well inside the request's own ceiling of 15 s.
        let uploaded = tokio::time::timeout(Duration::from_secs(5), uploaded).await;
        assert_eq!(uploaded, Ok(Err(FAILED)));
    }

    /// Real time runs until the fake has the request; paused time then runs
    /// the request's timeout as soon as nothing else can run.
    #[tokio::test]
    async fn an_enrich_request_is_judged_by_its_status_and_ends_at_its_ceiling() {
        let client = HubClient::new().unwrap();
        let events = [EventText::screen("Alpha FC", None, None, "").unwrap()];
        let refused = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 64\r\n\r\n{";
        let fake = Fake::start(vec![Reply::Stalled(refused.as_bytes().to_vec())]).await;
        let body = EnrichBody::pack(&events).unwrap();
        let settings = fake.settings();
        let enriched = tokio::time::timeout(Duration::from_secs(5), client.enrich(&settings, body));
        assert_eq!(enriched.await, Ok(Err(RequestError::Refused)));

        // A wait the Hub states is believed.
        let busy = |status: &str, after: &str| {
            Reply::Now(
                format!("HTTP/1.1 {status}\r\nRetry-After: {after}\r\nContent-Length: 0\r\n\r\n")
                    .into_bytes(),
            )
        };
        let misconfigured = r#"{"error":{"code":"misconfigured","message":"no"}}"#;
        let fake = Fake::start(vec![
            busy("429 Too Many Requests", "120"),
            busy("503 Service Unavailable", "30"),
            busy("503 Service Unavailable", "Wed, 21 Oct 2015 07:28:00 GMT"),
            answer("500 Internal Server Error", "", misconfigured),
            answer("500 Internal Server Error", "", "{}"),
        ])
        .await;
        let settings = fake.settings();
        for (error, wait) in [
            (HubError::Unreachable, Some(120)),
            (HubError::Unreachable, Some(30)),
            (HubError::Unreachable, None),
            (HubError::Misconfigured, Some(3_600)),
            (HubError::Unexpected, None),
        ] {
            let body = EnrichBody::pack(&events).unwrap();
            assert_eq!(
                client.enrich(&settings, body).await,
                Err(RequestError::Failed {
                    error,
                    wait: wait.map(Duration::from_secs)
                })
            );
        }

        let fake = Fake::start(vec![Reply::Never]).await;
        let settings = fake.settings();
        let body = EnrichBody::pack(&events).unwrap();
        let enriching = client.clone();
        let enrich = tokio::spawn(async move { enriching.enrich(&settings, body).await });
        fake.received(1).await;
        tokio::time::pause();
        assert_eq!(enrich.await.unwrap(), Err(UNREACHABLE));
        tokio::time::resume();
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
            Err(HubError::Unreachable.into())
        );
    }

    /// What a read's answer is taken as: a page only as the contract states
    /// it, and "the position is unknown" only from the Hub's own 400 to a
    /// request that sent one.
    #[tokio::test]
    async fn a_read_is_a_page_or_the_hubs_own_refusal_of_its_position() {
        let record = r#"{"id":"x","later":true}"#;
        let page = |body: &str| answer("200 OK", "", body);
        let bad = |body: &str| answer("400 Bad Request", "", body);
        let stated = r#"{"error":{"code":"invalid_request","message":"after is not a cursor"}}"#;
        let after = HubCursor::parse("c1").unwrap();
        let too_many = format!(
            r#"{{"records":[{}],"cursor":"c2","hasMore":false}}"#,
            vec![record; READ_PAGE + 1].join(",")
        );
        let cases: [(Reply, Option<&HubCursor>, &str); 10] = [
            (
                page(&format!(
                    r#"{{"records":[{record}],"cursor":"c2","hasMore":true,"x":1}}"#
                )),
                None,
                "page",
            ),
            (
                page(r#"{"records":[],"cursor":"c.2","hasMore":false}"#),
                None,
                "failed",
            ),
            (page(r#"{"records":[],"cursor":"c2"}"#), None, "failed"),
            (page(&too_many), None, "failed"),
            (bad(stated), Some(&after), "unknown"),
            (bad(stated), None, "failed"),
            (
                bad(r#"{"error":{"code":"invalid_json","message":"x"}}"#),
                Some(&after),
                "failed",
            ),
            (
                bad(r#"{"error":{"code":"invalid_request"}}"#),
                Some(&after),
                "failed",
            ),
            (
                bad(&format!("{stated}{}", " ".repeat(MAX_CHECK_BODY_BYTES))),
                Some(&after),
                "failed",
            ),
            (
                answer(
                    "401 Unauthorized",
                    "",
                    r#"{"error":{"code":"unauthorized"}}"#,
                ),
                Some(&after),
                "refused",
            ),
        ];
        let client = HubClient::new().unwrap();
        for (index, (reply, after, expected)) in cases.into_iter().enumerate() {
            let fake = Fake::start(vec![reply]).await;
            let read = client.read_history(&fake.settings(), after).await;
            let found = match read {
                Ok(ReadAnswer::Page(page)) => {
                    assert_eq!(page.records.len(), 1);
                    assert_eq!(page.cursor.wire(), "c2");
                    assert!(page.has_more);
                    "page"
                }
                Ok(ReadAnswer::Unknown) => "unknown",
                Err(RequestError::Refused) => "refused",
                Err(_) => "failed",
            };
            assert_eq!(found, expected, "case {index}");
        }
    }

    #[tokio::test]
    async fn a_read_asks_for_its_page_with_the_token_and_reads_it_under_its_cap() {
        let empty = r#"{"records":[],"cursor":"c2","hasMore":false}"#;
        let oversized = format!("{empty}{}", " ".repeat(MAX_READ_BODY_BYTES));
        let fake = Fake::start(vec![
            answer("200 OK", "", empty),
            answer("200 OK", "", &oversized),
            Reply::Now(
                format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{oversized}\r\n0\r\n\r\n",
                    oversized.len()
                )
                .into_bytes(),
            ),
        ])
        .await;
        let client = HubClient::new().unwrap();
        let after = HubCursor::parse("aB-_9").unwrap();
        assert!(matches!(
            client.read_history(&fake.settings(), Some(&after)).await,
            Ok(ReadAnswer::Page(_))
        ));
        for _ in 0..2 {
            assert!(matches!(
                client.read_history(&fake.settings(), None).await,
                Err(RequestError::Failed { .. })
            ));
        }
        let request = &fake.requests()[0];
        let target = request.split(' ').nth(1).unwrap();
        assert_eq!(
            target, "/v1/history?after=aB-_9&limit=200",
            "the cursor as it came"
        );
        let head = request.to_ascii_lowercase();
        assert!(head.starts_with("get "), "{head}");
        assert!(head.contains(&format!(
            "\r\nauthorization: bearer {}\r\n",
            TOKEN.to_ascii_lowercase()
        )));
        assert!(fake.requests()[1].starts_with("GET /v1/history?limit=200 "));
    }

    #[tokio::test]
    async fn a_read_the_hub_never_answers_is_unreachable() {
        let fake = Fake::start(vec![Reply::Never]).await;
        let client = HubClient::new().unwrap();
        let settings = fake.settings();
        let read =
            tokio::spawn(async move { client.read_history(&settings, None).await.map(|_| ()) });
        fake.received(1).await;
        tokio::time::pause();
        assert_eq!(read.await.unwrap(), Err(UNREACHABLE));
    }
}
