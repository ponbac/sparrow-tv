//! Serves the current minute of a Channel to one receiver on the local network.
//!
//! The provider's address holds the viewer's credentials and may allow a single
//! connection, so the receiver never sees it. It gets an address on this device
//! with an unguessable path that is good for one Channel.

use std::{
    collections::VecDeque,
    convert::Infallible,
    fmt::Write as _,
    io::Read as _,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode,
    header::{
        ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
        CACHE_CONTROL, CONTENT_TYPE, HeaderValue,
    },
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{net::TcpListener, sync::watch, task::JoinSet};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::segment::Segment;

/// The receiver starts three segments behind the newest one.
const FIRST_SEGMENTS: usize = 3;
const FIRST_SECONDS: f64 = 5.;
/// Channels with rare key frames make long segments. Two of those will do.
const LONG_START_SECONDS: f64 = 12.;
const LISTED_SECONDS: f64 = 30.;
/// A receiver can still be downloading what just left the playlist.
const EXPIRED: usize = 3;
/// A receiver uses a few. The rest of the network gets no more than this.
const MAX_CONNECTIONS: usize = 32;
const MAX_WINDOW_BYTES: usize = 128 * 1024 * 1024;

pub struct Relay {
    shared: Arc<Shared>,
    address: SocketAddr,
    _server: DropGuard,
}

struct Shared {
    token: String,
    window: Mutex<Window>,
    progress: watch::Sender<Progress>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    /// Enough of the Channel is here for a receiver to start.
    pub ready: bool,
    /// Requests the receiver has made. Zero after a load means that the
    /// network keeps the two devices apart.
    pub requests: u64,
}

#[derive(Default)]
struct Window {
    codecs: String,
    segments: VecDeque<Segment>,
    /// The number of the first segment still held.
    first: u64,
    /// Discontinuities that have left the window.
    past_discontinuities: u64,
    target: u64,
}

impl Relay {
    /// Listens on the address the receiver can reach this device by.
    pub async fn bind(address: IpAddr) -> std::io::Result<Self> {
        Self::listen(SocketAddr::new(address, 0)).await
    }

    /// Listens everywhere on the port of an address that leads here some other way.
    #[cfg(any(test, feature = "fixture"))]
    pub async fn rehearse(address: SocketAddr) -> std::io::Result<Self> {
        let everywhere = SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), address.port());
        let mut attempts = 0;
        loop {
            match Self::listen(everywhere).await {
                Ok(relay) => return Ok(Self { address, ..relay }),
                // The relay before this one may still be closing.
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && attempts < 20 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn listen(address: SocketAddr) -> std::io::Result<Self> {
        let mut secret = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut secret)?;
        let token = secret.iter().fold(String::new(), |mut token, byte| {
            write!(token, "{byte:02x}").ok();
            token
        });
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            token,
            window: Mutex::default(),
            progress: watch::Sender::default(),
        });
        let stopped = CancellationToken::new();
        tokio::spawn(serve(listener, Arc::clone(&shared), stopped.clone()));
        Ok(Self {
            shared,
            address,
            _server: stopped.drop_guard(),
        })
    }

    pub fn url(&self) -> String {
        format!("http://{}/{}/master.m3u8", self.address, self.shared.token)
    }

    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.shared.progress.subscribe()
    }

    pub fn push(&self, segment: Segment, codecs: &str) {
        let ready = {
            let mut window = self.shared.window();
            if window.codecs.is_empty() {
                codecs.clone_into(&mut window.codecs);
            }
            window.push(segment);
            window.ready()
        };
        self.shared.progress.send_if_modified(|progress| {
            let changed = progress.ready != ready;
            progress.ready |= ready;
            changed
        });
    }
}

impl Window {
    fn push(&mut self, segment: Segment) {
        self.target = self.target.max(segment.seconds.ceil() as u64);
        self.segments.push_back(segment);
        while self.segments.len() > self.listed() + EXPIRED
            || self.segments.len() > FIRST_SEGMENTS && self.bytes() > MAX_WINDOW_BYTES
        {
            if let Some(oldest) = self.segments.pop_front() {
                self.first += 1;
                self.past_discontinuities += u64::from(oldest.discontinuity);
            }
        }
    }

    fn bytes(&self) -> usize {
        self.segments.iter().map(|segment| segment.data.len()).sum()
    }

    /// How many of the newest segments the playlist names.
    fn listed(&self) -> usize {
        let mut seconds = 0.;
        self.segments
            .iter()
            .rev()
            .enumerate()
            .take_while(|(newer, segment)| {
                let within = seconds < LISTED_SECONDS || *newer < FIRST_SEGMENTS;
                seconds += segment.seconds;
                within
            })
            .count()
    }

    fn ready(&self) -> bool {
        let seconds = self.seconds();
        let count = self.segments.len();
        count >= FIRST_SEGMENTS && seconds >= FIRST_SECONDS
            || count >= 2 && seconds >= LONG_START_SECONDS
    }

    fn seconds(&self) -> f64 {
        self.segments.iter().map(|segment| segment.seconds).sum()
    }

    fn master(&self) -> String {
        // The receiver needs the exact codecs and only a rough bandwidth.
        let bandwidth = (self.bytes() as f64 * 8. / self.seconds().max(1.)) as u64;
        format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH={},CODECS=\"{}\"\nlive.m3u8\n",
            bandwidth.max(1),
            self.codecs
        )
    }

    fn playlist(&self) -> String {
        let hidden = self.segments.len() - self.listed();
        let passed = self
            .segments
            .iter()
            .take(hidden)
            .filter(|segment| segment.discontinuity)
            .count() as u64;
        let mut playlist = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
            self.target,
            self.first + hidden as u64,
            self.past_discontinuities + passed,
        );
        for (index, segment) in self.segments.iter().enumerate().skip(hidden) {
            if segment.discontinuity {
                playlist.push_str("#EXT-X-DISCONTINUITY\n");
            }
            let number = self.first + index as u64;
            writeln!(playlist, "#EXTINF:{:.3},\n{number}.ts", segment.seconds).ok();
        }
        playlist
    }

    fn segment(&self, name: &str) -> Option<Bytes> {
        let number: u64 = name.strip_suffix(".ts")?.parse().ok()?;
        let index = usize::try_from(number.checked_sub(self.first)?).ok()?;
        Some(self.segments.get(index)?.data.clone())
    }
}

impl Shared {
    fn window(&self) -> std::sync::MutexGuard<'_, Window> {
        self.window.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn respond(&self, method: &Method, path: &str) -> Response<Full<Bytes>> {
        let file = path
            .strip_prefix('/')
            .and_then(|path| path.strip_prefix(self.token.as_str()))
            .and_then(|path| path.strip_prefix('/'));
        let (status, kind, body) = match file {
            _ if method == Method::OPTIONS => (StatusCode::NO_CONTENT, "text/plain", Bytes::new()),
            Some(file) if method == Method::GET || method == Method::HEAD => {
                self.progress.send_modify(|progress| progress.requests += 1);
                let window = self.window();
                let playlist = "application/vnd.apple.mpegurl";
                match file {
                    "master.m3u8" => (StatusCode::OK, playlist, window.master().into()),
                    "live.m3u8" => (StatusCode::OK, playlist, window.playlist().into()),
                    name => window.segment(name).map_or(
                        (StatusCode::NOT_FOUND, "text/plain", Bytes::new()),
                        |data| (StatusCode::OK, "video/mp2t", data),
                    ),
                }
            }
            _ => (StatusCode::NOT_FOUND, "text/plain", Bytes::new()),
        };
        let mut response = Response::new(Full::new(body));
        *response.status_mut() = status;
        // Google's player page loads the stream from its own origin, and
        // reports a refused request as a network failure.
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        headers.insert(ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("*"));
        headers.insert(
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, HEAD, OPTIONS"),
        );
        response
    }
}

async fn serve(listener: TcpListener, shared: Arc<Shared>, stopped: CancellationToken) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = stopped.cancelled() => return,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((stream, _)) = accepted else {
                    // Running out of file descriptors would spin here.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                stream.set_nodelay(true).ok();
                let shared = Arc::clone(&shared);
                connections.spawn(async move {
                    let service = service_fn(move |request: Request<hyper::body::Incoming>| {
                        let response = shared.respond(request.method(), request.uri().path());
                        async move { Ok::<_, Infallible>(response) }
                    });
                    hyper::server::conn::http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(60))
                        .serve_connection(TokioIo::new(stream), service)
                        .await
                        .ok();
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(seconds: f64, discontinuity: bool) -> Segment {
        Segment {
            data: Bytes::from_static(b"ts"),
            seconds,
            discontinuity,
        }
    }

    #[test]
    fn numbers_stay_with_their_segments_as_the_window_slides() {
        let mut window = Window::default();
        for number in 0..40 {
            window.push(Segment {
                data: vec![number].into(),
                ..segment(2., number == 5 || number == 30)
            });
        }

        let playlist = window.playlist();
        assert!(playlist.contains("#EXT-X-MEDIA-SEQUENCE:25\n"));
        assert!(playlist.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1\n"));
        assert!(playlist.contains("#EXT-X-DISCONTINUITY\n#EXTINF:2.000,\n30.ts\n"));
        assert!(playlist.ends_with("39.ts\n"));
        assert_eq!(playlist.matches("#EXTINF").count(), 15);

        // Just expired, and long gone.
        assert_eq!(window.segment("22.ts").unwrap()[..], [22]);
        assert!(window.segment("21.ts").is_none());
        assert!(window.segment("40.ts").is_none());
    }

    #[test]
    fn a_receiver_waits_for_three_segments_or_two_long_ones() {
        let mut window = Window::default();
        for _ in 0..2 {
            window.push(segment(4., false));
            assert!(!window.ready());
        }
        window.push(segment(4., false));
        assert!(window.ready());

        let mut long = Window::default();
        for _ in 0..20 {
            long.push(segment(10., false));
            assert_eq!(long.ready(), long.segments.len() > 1);
        }
        assert_eq!(long.playlist().matches("#EXTINF").count(), 3);
        assert_eq!(long.segments.len(), 6);
    }

    #[tokio::test]
    async fn only_the_token_opens_the_stream() {
        let relay = Relay::bind([127, 0, 0, 1].into()).await.unwrap();
        for _ in 0..3 {
            relay.push(segment(2., false), "avc1.640028,mp4a.40.2");
        }
        let progress = relay.progress();
        let get = |path: &str| relay.shared.respond(&Method::GET, path);

        assert_eq!(get("/master.m3u8").status(), StatusCode::NOT_FOUND);
        assert_eq!(get("/00/master.m3u8").status(), StatusCode::NOT_FOUND);
        assert_eq!(progress.borrow().requests, 0);

        let open = get(relay
            .url()
            .split_once(&relay.address.to_string())
            .unwrap()
            .1);
        assert_eq!(open.status(), StatusCode::OK);
        assert_eq!(open.headers()[ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(
            *progress.borrow(),
            Progress {
                ready: true,
                requests: 1
            }
        );
    }
}
