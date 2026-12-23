//! A TV that speaks the Cast protocol and does what the test tells it to.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{Instant, interval, timeout},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::aws_lc_rs::default_provider,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

use crate::channel::{self, CastMessage, Writer};

pub struct Tv {
    pub address: SocketAddr,
    acts: mpsc::UnboundedSender<Act>,
    heard: mpsc::UnboundedReceiver<Value>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Nature {
    #[default]
    Awake,
    /// Refuses to launch anything at first.
    Asleep,
    /// On a network that keeps its guests apart.
    Isolated,
    /// Understands none of the media.
    Picky,
    /// Plays someone else's media, and takes long to load anything new.
    Occupied,
}

pub enum Act {
    /// Someone uses the TV's own remote.
    Remote(&'static str),
    /// Another app replaces the player.
    OpenAnotherApp,
    /// Another phone loads its own media into the same player.
    PlaySomethingElse,
    /// Stops answering loads.
    SlowDown,
    /// Plays the load that is still waiting.
    CatchUp,
    DropConnection,
}

#[derive(Default)]
struct Player {
    nature: Nature,
    asleep: bool,
    /// The load that an occupied TV hasn't answered.
    loading: Option<u64>,
    running: bool,
    /// The media channel appears a moment after the app does.
    listening: bool,
    session: i64,
    content: String,
    state: &'static str,
    since: Option<Instant>,
}

impl Tv {
    pub async fn turn_on(nature: Nature) -> Self {
        let certified = rcgen::generate_simple_self_signed(["tv".into()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der());
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certified.cert.der().clone()],
                PrivateKeyDer::Pkcs8(key),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (acts, mut inbox) = mpsc::unbounded_channel();
        let (log, heard) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut player = Player {
                state: if nature == Nature::Occupied {
                    "PLAYING"
                } else {
                    "IDLE"
                },
                asleep: nature == Nature::Asleep,
                nature,
                running: nature == Nature::Occupied,
                ..Player::default()
            };
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(stream) = acceptor.accept(stream).await else {
                    continue;
                };
                player.serve(stream, &mut inbox, &log).await;
                log.send(json!({"type": "CLOSED"})).ok();
            }
        });
        Self {
            address,
            acts,
            heard,
        }
    }

    pub fn act(&self, act: Act) {
        self.acts.send(act).unwrap();
    }

    /// Waits for a message of this kind and returns it.
    pub async fn hears(&mut self, kind: &str) -> Value {
        let heard = async {
            loop {
                let message = self.heard.recv().await.expect("the TV is on");
                if message["type"] == kind {
                    return message;
                }
            }
        };
        timeout(super::PATIENCE, heard)
            .await
            .unwrap_or_else(|_| panic!("the TV never heard {kind}"))
    }

    /// Whether a message of these kinds comes before the next `end`.
    pub async fn heard_before(&mut self, kinds: &[&str], end: &str) -> bool {
        let heard = async {
            loop {
                let message = self.heard.recv().await.expect("the TV is on");
                if kinds.iter().any(|kind| message["type"] == *kind) {
                    return true;
                }
                if message["type"] == end {
                    return false;
                }
            }
        };
        timeout(super::PATIENCE, heard).await.expect(end)
    }
}

impl Player {
    async fn serve(
        &mut self,
        stream: tokio_rustls::server::TlsStream<TcpStream>,
        acts: &mut mpsc::UnboundedReceiver<Act>,
        log: &mpsc::UnboundedSender<Value>,
    ) {
        let (mut reader, mut writer) = channel::split(stream);
        let mut tick = interval(Duration::from_millis(100));
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                act = acts.recv() => match act {
                    None | Some(Act::DropConnection) => return,
                    Some(Act::Remote(state)) => {
                        self.state = state;
                        self.media_status(&mut writer, 0).await;
                    }
                    Some(Act::CatchUp) => {
                        self.session += 1;
                        self.since = Some(Instant::now());
                        self.state = "PLAYING";
                        self.content = "the answer names the request".into();
                        let request = self.loading.take().unwrap();
                        self.media_status(&mut writer, request).await;
                    }
                    Some(Act::SlowDown) => self.nature = Nature::Occupied,
                    Some(Act::PlaySomethingElse) => {
                        if !self.running {
                            self.running = true;
                            self.listening = true;
                            self.nature = Nature::Occupied;
                            self.receiver_status(&mut writer, 0).await;
                        }
                        self.state = "PLAYING";
                        if let Some(request) = self.loading.take() {
                            let body = json!({"type": "LOAD_CANCELLED", "requestId": request});
                            send(&mut writer, "player", "media", &body).await;
                        }
                        self.session += 1;
                        self.content = "https://example.com/another".into();
                        self.media_status(&mut writer, 0).await;
                    }
                    Some(Act::OpenAnotherApp) => {
                        self.running = false;
                        self.receiver_status(&mut writer, 0).await;
                    }
                },
                message = reader.receive() => {
                    let Ok(message) = message else {
                        return;
                    };
                    let body: Value =
                        serde_json::from_str(message.payload.as_deref().unwrap()).unwrap();
                    if self.answer(&mut writer, &message, &body).await {
                        log.send(body).ok();
                    }
                }
            }
        }
    }

    /// Returns whether the message is one that tests wait for.
    async fn answer(&mut self, writer: &mut Writer, message: &CastMessage, body: &Value) -> bool {
        let request = body["requestId"].as_u64().unwrap_or(0);
        match (message.destination.as_str(), body["type"].as_str().unwrap()) {
            ("receiver-0", "GET_STATUS") => {
                self.listening = self.running;
                self.receiver_status(writer, request).await;
                return false;
            }
            ("receiver-0", "LAUNCH") if std::mem::take(&mut self.asleep) => {
                let refusal = json!({"type": "LAUNCH_ERROR", "requestId": request});
                send(writer, "receiver-0", "receiver", &refusal).await;
            }
            ("receiver-0", "LAUNCH") => {
                // Its next status tells.
                self.listening = self.running;
                self.running = true;
            }
            ("receiver-0", "STOP") => {
                self.running = false;
                self.receiver_status(writer, request).await;
            }
            ("player", "LOAD") => {
                assert!(
                    self.listening,
                    "a player that is still starting loses messages"
                );
                if self.nature == Nature::Occupied {
                    self.loading = Some(request);
                    return true;
                }
                self.session += 1;
                self.since = None;
                self.state = "IDLE";
                self.content = body["media"]["contentId"].as_str().unwrap().into();
                let mut refusal = json!({"type": "LOAD_FAILED", "requestId": request});
                match self.nature {
                    Nature::Awake | Nature::Asleep if download(&self.content).await > 0 => {
                        self.since = Some(Instant::now());
                        self.state = "PLAYING";
                        self.media_status(writer, request).await;
                        return true;
                    }
                    Nature::Picky => refusal["detailedErrorCode"] = 104.into(),
                    _ => {}
                }
                send(writer, "player", "media", &refusal).await;
            }
            ("player", "PAUSE") => {
                self.state = "PAUSED";
                self.media_status(writer, request).await;
            }
            ("player", "STOP") => {
                self.state = "IDLE";
                self.media_status(writer, request).await;
            }
            ("player", "GET_STATUS") => {
                self.media_status(writer, request).await;
                return false;
            }
            (_, "PING" | "CONNECT") => return false,
            _ => {}
        }
        true
    }

    async fn receiver_status(&self, writer: &mut Writer, request: u64) {
        let applications = if self.running {
            let namespaces = if self.listening {
                json!([{"name": "urn:x-cast:com.google.cast.media"}])
            } else {
                json!([])
            };
            json!([{
                "appId": "CC1AD845",
                "sessionId": "session",
                "transportId": "player",
                "namespaces": namespaces,
            }])
        } else {
            json!([{"appId": "another", "sessionId": "other", "transportId": "other"}])
        };
        let status = json!({
            "type": "RECEIVER_STATUS",
            "requestId": request,
            "status": {
                "applications": applications,
                "volume": {"level": 0.4, "muted": false, "controlType": "attenuation"},
            },
        });
        send(writer, "receiver-0", "receiver", &status).await;
    }

    async fn media_status(&self, writer: &mut Writer, request: u64) {
        let position = self.since.map_or(0., |since| since.elapsed().as_secs_f64());
        let mut status = json!({
            "mediaSessionId": self.session,
            "playerState": self.state,
            "currentTime": position,
            "media": {"contentId": self.content},
        });
        if self.state == "IDLE" {
            status["idleReason"] = "CANCELLED".into();
        }
        let body = json!({"type": "MEDIA_STATUS", "requestId": request, "status": [status]});
        send(writer, "player", "media", &body).await;
    }
}

async fn send(writer: &mut Writer, source: &str, namespace: &str, body: &Value) {
    let namespace = format!("urn:x-cast:com.google.cast.{namespace}");
    writer
        .send(&CastMessage::new(source, "*", &namespace, body))
        .await
        .ok();
}

/// Follows a playlist to its media and returns how many segments it lists.
pub async fn download(master: &str) -> usize {
    let base = master.strip_suffix("master.m3u8").unwrap();
    assert!(text(master).await.contains("CODECS=\"avc1."));
    let playlist = text(&format!("{base}live.m3u8")).await;
    let mut segments = 0;
    for name in playlist.lines().filter(|line| !line.starts_with('#')) {
        let segment = get(&format!("{base}{name}")).await;
        assert_eq!(segment.len() % 188, 0);
        assert_eq!(segment[0], 0x47);
        segments += 1;
    }
    segments
}

pub async fn text(url: &str) -> String {
    String::from_utf8(get(url).await).unwrap()
}

async fn get(url: &str) -> Vec<u8> {
    let (host, path) = url
        .strip_prefix("http://")
        .and_then(|url| url.split_once('/'))
        .unwrap();
    let mut stream = TcpStream::connect(host).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    assert!(response.starts_with(b"HTTP/1.1 200"), "{path}");
    let body = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    response.split_off(body + 4)
}
