//! One session with Google's default media receiver.
//!
//! An actor owns the channel, so a lost connection, a slow launch and another
//! phone taking over all end up in one published [`ReceiverState`].

use std::{
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, MissedTickBehavior, interval, sleep, sleep_until},
};

use crate::channel::{self, CastMessage};

/// Google hosts this app for everyone. It needs no registration.
const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
const SENDER: &str = "sender-0";
const PLATFORM: &str = "receiver-0";
const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA: &str = "urn:x-cast:com.google.cast.media";

const PING_INTERVAL: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_secs(15);
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// A sleeping TV needs a while to wake before it launches anything.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
/// A TV that is waking up can refuse at first.
const LAUNCH_AGAIN: Duration = Duration::from_secs(2);
const RECONNECT_FOR: Duration = Duration::from_secs(30);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Drop it to leave the receiver running, or call [`Self::end`] to close it.
#[derive(Clone)]
pub struct Receiver {
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<ReceiverState>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReceiverState {
    pub link: Link,
    pub volume: Volume,
    pub player: Player,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Link {
    #[default]
    Connecting,
    /// The receiver is ready, and reaches this device at the given address.
    Connected(IpAddr),
    Reconnecting,
    Ended(Ending),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ending {
    /// Nothing answered, or it refused to start the player.
    Unreachable,
    /// Someone closed the player on the TV or cast something else.
    TakenOver,
    /// The connection dropped and didn't come back.
    Lost,
    /// This device ended it.
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Volume {
    pub level: f64,
    /// Some amplifiers keep the volume to themselves.
    pub fixed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Player {
    /// The load this describes. Zero before the first.
    pub load: u64,
    pub phase: PlayerPhase,
    /// Seconds of the Channel the receiver has played.
    pub position: f64,
    /// When the position last changed, or when loading began.
    pub moved: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PlayerPhase {
    /// The receiver hasn't been asked yet.
    #[default]
    Waiting,
    Loading,
    Playing,
    Paused,
    /// Someone stopped it with the TV's own remote.
    Stopped,
    Failed(Refusal),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Network,
    Media,
    /// Older receivers don't say.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Load {
    /// Chosen by the caller, larger than any before it.
    pub id: u64,
    pub url: String,
    pub title: String,
}

enum Command {
    Load(Load),
    Pause,
    Stop,
    Volume(VolumeChange),
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VolumeChange {
    Level(f64),
    Muted(bool),
}

impl Receiver {
    pub fn connect(address: SocketAddr) -> Self {
        let (commands, inbox) = mpsc::channel(16);
        let (publish, state) = watch::channel(ReceiverState::default());
        tokio::spawn(run(address, inbox, publish));
        Self { commands, state }
    }

    pub fn state(&self) -> watch::Receiver<ReceiverState> {
        self.state.clone()
    }

    pub async fn load(&self, load: Load) {
        self.commands.send(Command::Load(load)).await.ok();
    }

    /// Freezes the picture on the TV.
    pub async fn pause(&self) {
        self.commands.send(Command::Pause).await.ok();
    }

    /// Clears the picture and keeps the player open.
    pub async fn stop(&self) {
        self.commands.send(Command::Stop).await.ok();
    }

    pub async fn set_volume(&self, change: VolumeChange) {
        self.commands.send(Command::Volume(change)).await.ok();
    }

    /// Closes the player on the TV.
    pub async fn end(&self) {
        self.commands.send(Command::End).await.ok();
    }
}

/// What this device wants and the receiver hasn't been told. Requests wait here
/// while the TV is starting or out of reach.
#[derive(Default)]
struct Orders {
    load: Option<Load>,
    /// For the Channel that was loaded last.
    halt: Option<Halt>,
    level: Option<f64>,
    muted: Option<bool>,
}

#[derive(Clone, Copy)]
enum Halt {
    Pause,
    Stop,
}

/// How far the player on the TV has come.
enum Launch {
    /// The TV hasn't told yet what runs on it.
    Unasked,
    Due(Instant),
    /// Asked for, and not seen yet.
    Asked,
    /// Runs, and offers its media channel a moment later without always
    /// announcing that. Messages sent before then disappear.
    Starting(App),
    /// Ran before the connection dropped.
    Expected(App),
    /// Runs again after the connection dropped. This request asks whether
    /// someone else has used it since.
    Checking(App, u64),
    Ready(App),
}

struct Session {
    orders: Orders,
    /// A player that ran before this device launched its own, by its session.
    /// Launching joins it, and it isn't this device's to close or to mute until
    /// it plays this device's media.
    theirs: Option<String>,
    launch: Launch,
    /// This device ended a launch that can't be called off, so the player has
    /// to be closed once it is there.
    unwanted: bool,
    writer: channel::Writer,
    publish: watch::Sender<ReceiverState>,
    local: IpAddr,
    request: u64,
    media: Media,
}

#[derive(Clone)]
struct App {
    session: String,
    transport: String,
}

#[derive(Clone, Default)]
struct Media {
    load: Option<Load>,
    request: Option<u64>,
    /// Set once the receiver has confirmed the load. Anyone on the network can
    /// load something else into the same player.
    session: Option<i64>,
    /// The Channel before, which plays on until the receiver hears of this one.
    previous: Option<i64>,
}

/// Why a connection stopped being served.
enum Exit {
    Broken,
    Ended(Ending),
}

async fn run(
    address: SocketAddr,
    mut inbox: mpsc::Receiver<Command>,
    publish: watch::Sender<ReceiverState>,
) {
    let mut orders = Orders::default();
    let mut resume: Option<(App, Option<String>, Media)> = None;
    let mut reached = false;
    let mut deadline = Instant::now() + LAUNCH_TIMEOUT;
    let ending = loop {
        let connect = channel::connect(address);
        match orders.collect(connect, &mut inbox, &publish).await {
            None => break Ending::Closed,
            Some(Err(_)) if !reached => break Ending::Unreachable,
            Some(Err(_)) => {}
            Some(Ok((reader, writer, local))) => {
                reached = true;
                let (launch, theirs, media) = match resume.clone() {
                    Some((app, theirs, media)) => {
                        // An answer can't follow to another connection.
                        let request = None;
                        (Launch::Expected(app), theirs, Media { request, ..media })
                    }
                    None => (Launch::Unasked, None, Media::default()),
                };
                let mut session = Session {
                    orders: std::mem::take(&mut orders),
                    theirs,
                    launch,
                    unwanted: false,
                    writer,
                    publish: publish.clone(),
                    local: local.ip(),
                    request: u64::from(std::process::id()) << 8,
                    media,
                };
                let exit = session.serve(reader, &mut inbox, deadline).await;
                match exit {
                    Exit::Ended(ending) => break ending,
                    Exit::Broken if session.unwanted => break Ending::Closed,
                    Exit::Broken => {}
                }
                orders = session.orders;
                if let Launch::Ready(app) = session.launch {
                    deadline = Instant::now() + RECONNECT_FOR;
                    resume = Some((app, session.theirs, session.media));
                }
            }
        }
        if Instant::now() >= deadline {
            break if resume.is_some() {
                Ending::Lost
            } else {
                Ending::Unreachable
            };
        }
        if resume.is_some() {
            publish.send_modify(|state| state.link = Link::Reconnecting);
        }
        let retry = sleep(RECONNECT_DELAY);
        if orders.collect(retry, &mut inbox, &publish).await.is_none() {
            break Ending::Closed;
        }
    };
    publish.send_modify(|state| state.link = Link::Ended(ending));
}

impl Orders {
    /// Takes requests until the work is done. Returns nothing if this device
    /// ends the session first.
    async fn collect<T>(
        &mut self,
        work: impl Future<Output = T>,
        inbox: &mut mpsc::Receiver<Command>,
        publish: &watch::Sender<ReceiverState>,
    ) -> Option<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                result = &mut work => return Some(result),
                command = inbox.recv() => match command {
                    None | Some(Command::End) => return None,
                    Some(command) => self.take(command, publish),
                }
            }
        }
    }

    fn take(&mut self, command: Command, publish: &watch::Sender<ReceiverState>) {
        match command {
            Command::Load(load) => {
                publish.send_modify(|state| {
                    state.player = Player {
                        load: load.id,
                        moved: Some(Instant::now()),
                        ..Player::default()
                    };
                });
                self.load = Some(load);
                self.halt = None;
            }
            Command::Pause => {
                // Resuming live TV takes a new load.
                self.load = None;
                self.halt = Some(Halt::Pause);
            }
            Command::Stop => {
                self.load = None;
                self.halt = Some(Halt::Stop);
            }
            Command::Volume(VolumeChange::Level(level)) => self.level = Some(level.clamp(0., 1.)),
            Command::Volume(VolumeChange::Muted(muted)) => self.muted = Some(muted),
            Command::End => {}
        }
    }
}

impl Session {
    async fn serve(
        &mut self,
        mut reader: channel::Reader,
        inbox: &mut mpsc::Receiver<Command>,
        deadline: Instant,
    ) -> Exit {
        let opened = async {
            self.connect_to(PLATFORM).await?;
            if let Launch::Expected(app) = &self.launch {
                let transport = app.transport.clone();
                self.connect_to(&transport).await?;
            }
            io::Result::Ok(())
        };
        if opened.await.is_err() {
            return Exit::Broken;
        }

        let mut ping = interval(PING_INTERVAL);
        let mut poll = interval(STATUS_INTERVAL);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut heard = Instant::now();
        loop {
            let unclear = matches!(
                self.launch,
                Launch::Asked | Launch::Expected(_) | Launch::Checking(..)
            );
            if self.unwanted && !unclear {
                self.close_player().await.ok();
                return Exit::Ended(Ending::Closed);
            }
            let launch_at = match self.launch {
                Launch::Due(at) => Some(at),
                _ => None,
            };
            let result = tokio::select! {
                message = reader.receive() => match message {
                    Ok(message) => {
                        heard = Instant::now();
                        match self.receive(message).await {
                            Ok(None) => self.carry_out().await,
                            Ok(Some(ending)) => return Exit::Ended(ending),
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                },
                command = inbox.recv(), if !self.unwanted => match command {
                    None => return Exit::Ended(Ending::Closed),
                    Some(Command::End) => {
                        self.unwanted = true;
                        Ok(())
                    }
                    Some(command) => {
                        self.orders.take(command, &self.publish);
                        self.carry_out().await
                    }
                },
                _ = ping.tick() => {
                    self.send(PLATFORM, HEARTBEAT, json!({"type": "PING"})).await
                }
                _ = poll.tick() => self.poll().await,
                () = sleep_until(launch_at.unwrap_or(deadline)), if launch_at.is_some() => {
                    self.launch = Launch::Asked;
                    let launch = json!({"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER});
                    self.request(PLATFORM, RECEIVER, launch).await.map(drop)
                }
                () = sleep_until(heard + SILENCE) => return Exit::Broken,
                () = sleep_until(deadline), if !matches!(self.launch, Launch::Ready(_)) => {
                    return Exit::Broken;
                }
            };
            if result.is_err() {
                return Exit::Broken;
            }
        }
    }

    /// Sends whatever the receiver is ready for. An order that fails to go out
    /// stays for the next connection.
    async fn carry_out(&mut self) -> io::Result<()> {
        // Until then, the TV may be playing for someone else.
        let Launch::Ready(app) = &self.launch else {
            return Ok(());
        };
        let transport = app.transport.clone();
        if !self.is_theirs() {
            if let Some(level) = self.orders.level {
                self.set_volume(json!({"level": level})).await?;
                self.orders.level = None;
            }
            if let Some(muted) = self.orders.muted {
                self.set_volume(json!({"muted": muted})).await?;
                self.orders.muted = None;
            }
        }
        if let Some(load) = self.orders.load.clone() {
            self.load(&transport, load).await?;
            self.orders.load = None;
        }
        // Before its first status, a Channel can't be addressed.
        if self.media.session.is_some()
            && let Some(halt) = self.orders.halt
        {
            let kind = match halt {
                Halt::Pause => "PAUSE",
                Halt::Stop => "STOP",
            };
            self.media_command(kind).await?;
            self.orders.halt = None;
        }
        Ok(())
    }

    async fn connect_to(&mut self, destination: &str) -> io::Result<()> {
        self.send(destination, CONNECTION, json!({"type": "CONNECT"}))
            .await
    }

    fn app(&self) -> Option<&App> {
        match &self.launch {
            Launch::Unasked | Launch::Due(_) | Launch::Asked => None,
            Launch::Starting(app)
            | Launch::Expected(app)
            | Launch::Checking(app, _)
            | Launch::Ready(app) => Some(app),
        }
    }

    fn is_theirs(&self) -> bool {
        self.app()
            .is_some_and(|app| self.theirs.as_ref() == Some(&app.session))
    }

    async fn set_volume(&mut self, volume: Value) -> io::Result<()> {
        let body = json!({"type": "SET_VOLUME", "volume": volume});
        self.request(PLATFORM, RECEIVER, body).await.map(drop)
    }

    async fn close_player(&mut self) -> io::Result<()> {
        if let Some(app) = self.app()
            && !self.is_theirs()
        {
            let session = app.session.clone();
            self.request(
                PLATFORM,
                RECEIVER,
                json!({"type": "STOP", "sessionId": session}),
            )
            .await?;
        }
        Ok(())
    }

    async fn load(&mut self, transport: &str, load: Load) -> io::Result<()> {
        let request = self
            .request(
                transport,
                MEDIA,
                json!({
                    "type": "LOAD",
                    "autoplay": true,
                    "media": {
                        "contentId": &load.url,
                        "contentType": "application/x-mpegurl",
                        "streamType": "LIVE",
                        "hlsSegmentFormat": "ts",
                        "hlsVideoSegmentFormat": "mpeg2_ts",
                        "metadata": {"metadataType": 0, "title": &load.title},
                    },
                }),
            )
            .await?;
        self.media = Media {
            load: Some(load),
            request: Some(request),
            session: None,
            previous: self.media.session.or(self.media.previous),
        };
        self.set_phase(PlayerPhase::Loading);
        Ok(())
    }

    async fn media_command(&mut self, kind: &str) -> io::Result<()> {
        if let (Launch::Ready(app), Some(session)) = (&self.launch, self.media.session) {
            let transport = app.transport.clone();
            self.request(
                &transport,
                MEDIA,
                json!({"type": kind, "mediaSessionId": session}),
            )
            .await?;
        }
        Ok(())
    }

    async fn poll(&mut self) -> io::Result<()> {
        if !matches!(self.launch, Launch::Ready(_)) {
            return self
                .request(PLATFORM, RECEIVER, json!({"type": "GET_STATUS"}))
                .await
                .map(drop);
        }
        // The receiver reports the position only when asked.
        self.media_command("GET_STATUS").await
    }

    async fn receive(&mut self, message: CastMessage) -> io::Result<Option<Ending>> {
        let Some(body) = message
            .payload
            .as_deref()
            .and_then(|payload| serde_json::from_str::<Value>(payload).ok())
        else {
            return Ok(None);
        };
        let kind = body["type"].as_str().unwrap_or_default();
        match (message.namespace.as_str(), kind) {
            (HEARTBEAT, "PING") => {
                self.send(&message.source, HEARTBEAT, json!({"type": "PONG"}))
                    .await?;
            }
            (CONNECTION, "CLOSE") => {
                let ours = self
                    .app()
                    .is_some_and(|app| app.transport == message.source);
                if ours {
                    return Ok(self.player_gone());
                }
            }
            (RECEIVER, "RECEIVER_STATUS") => {
                return self.receiver_status(&body["status"]).await;
            }
            (RECEIVER, "LAUNCH_ERROR") => return Ok(self.player_gone()),
            (MEDIA, _) => return Ok(self.media_message(kind, &body)),
            _ => {}
        }
        Ok(None)
    }

    /// Losing a player that worked ends the session. One that didn't start yet
    /// gets another chance, for example while the last one is still closing.
    fn player_gone(&mut self) -> Option<Ending> {
        if matches!(
            self.launch,
            Launch::Expected(_) | Launch::Checking(..) | Launch::Ready(_)
        ) {
            return Some(Ending::TakenOver);
        }
        self.launch = Launch::Due(Instant::now() + LAUNCH_AGAIN);
        None
    }

    async fn receiver_status(&mut self, status: &Value) -> io::Result<Option<Ending>> {
        if let Some(volume) = status.get("volume") {
            self.publish.send_if_modified(|state| {
                let next = Volume {
                    level: volume["level"].as_f64().unwrap_or(state.volume.level),
                    fixed: volume["controlType"] == "fixed",
                };
                let changed = next != state.volume;
                state.volume = next;
                changed
            });
        }
        let player = status["applications"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|app| app["appId"] == DEFAULT_MEDIA_RECEIVER);
        let app = player.and_then(|app| {
            Some(App {
                session: app["sessionId"].as_str()?.into(),
                transport: app["transportId"].as_str()?.into(),
            })
        });

        if matches!(self.launch, Launch::Unasked | Launch::Due(_)) {
            self.theirs = app.map(|app| app.session);
            if matches!(self.launch, Launch::Unasked) {
                self.launch = Launch::Due(Instant::now());
            }
            return Ok(None);
        }
        let gone = self
            .app()
            .is_some_and(|known| app.as_ref().is_none_or(|app| app.session != known.session));
        if gone {
            self.theirs = app.map(|app| app.session);
            return Ok(self.player_gone());
        }
        let Some(app) = app else {
            return Ok(None);
        };
        if self.app().is_none() {
            self.connect_to(&app.transport).await?;
            self.launch = Launch::Starting(app.clone());
        }
        let offers_media = player.is_some_and(|app| {
            app["namespaces"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name["name"] == MEDIA))
        });
        match self.launch {
            Launch::Expected(_) if offers_media => {
                let question = json!({"type": "GET_STATUS"});
                let request = self.request(&app.transport, MEDIA, question).await?;
                self.launch = Launch::Checking(app, request);
            }
            Launch::Starting(_) if offers_media => self.player_ready(app),
            _ => {}
        }
        Ok(None)
    }

    fn player_ready(&mut self, app: App) {
        self.launch = Launch::Ready(app);
        // Without an answer, the receiver may never have heard this.
        if self.media.session.is_none() && self.orders.halt.is_none() {
            self.orders.load = self.orders.load.take().or(self.media.load.clone());
        }
        let local = self.local;
        self.publish
            .send_modify(|state| state.link = Link::Connected(local));
    }

    /// Takes the player up again, unless someone else has.
    fn checked(&mut self, app: App, body: &Value) -> Option<Ending> {
        // Without a list, even an empty one, it could be anyone's.
        let Some(list) = body["status"].as_array() else {
            return Some(Ending::Lost);
        };
        if let Some(status) = list.first() {
            let Some(media) = status["mediaSessionId"].as_i64() else {
                return Some(Ending::Lost);
            };
            if let Some(ending) = self.media_status(status, false) {
                return Some(ending);
            }
            if status["playerState"] != "IDLE"
                && ![self.media.session, self.media.previous].contains(&Some(media))
            {
                return Some(Ending::TakenOver);
            }
        }
        self.player_ready(app);
        None
    }

    fn media_message(&mut self, kind: &str, body: &Value) -> Option<Ending> {
        // Before this device joins a player, none of this is about it.
        self.app()?;
        if let Launch::Checking(app, request) = &self.launch
            && body["requestId"].as_u64() == Some(*request)
        {
            let app = app.clone();
            return self.checked(app, body);
        }
        let answers_load =
            self.media.request.is_some() && body["requestId"].as_u64() == self.media.request;
        match kind {
            "INVALID_REQUEST" if answers_load => {
                self.set_phase(PlayerPhase::Failed(Refusal::Media));
            }
            // Only another load does this, and it isn't from here: this device
            // doesn't wait for the answer to a load it has replaced itself.
            "LOAD_CANCELLED" if answers_load => return Some(Ending::TakenOver),
            "LOAD_FAILED" if answers_load => {
                self.set_phase(PlayerPhase::Failed(Refusal::read(body)));
            }
            // A failure during playback names its cause here and then goes idle.
            "ERROR" if self.media.session.is_some() && body["detailedErrorCode"].is_u64() => {
                self.set_phase(PlayerPhase::Failed(Refusal::read(body)));
            }
            "MEDIA_STATUS" => {
                let status = body["status"].as_array().and_then(|list| list.first())?;
                return self.media_status(status, answers_load);
            }
            _ => {}
        }
        None
    }

    fn media_status(&mut self, status: &Value, answers_load: bool) -> Option<Ending> {
        let session = Some(status["mediaSessionId"].as_i64()?);
        if self.media.session != session {
            let ours = self.media.load.as_ref().map(|load| load.url.as_str());
            let content = status["media"]["contentId"].as_str();
            if !answers_load && (content.is_none() || content != ours) {
                // Until this load arrives, the Channel before it plays on, and
                // so does whatever ran in a player that was there already.
                let replaced = content.is_some()
                    && status["playerState"] != "IDLE"
                    && session != self.media.previous
                    && !self.is_theirs();
                return replaced.then_some(Ending::TakenOver);
            }
            self.media.session = session;
            self.theirs = None;
        }
        if let Some(position) = status["currentTime"].as_f64() {
            let load = self.media.load.as_ref().map(|load| load.id);
            self.publish.send_if_modified(|state| {
                // The next Channel can be waiting for its turn already.
                let changed = Some(state.player.load) == load && state.player.position != position;
                if changed {
                    state.player.position = position;
                    state.player.moved = Some(Instant::now());
                }
                changed
            });
        }
        match (
            status["playerState"].as_str().unwrap_or_default(),
            status["idleReason"].as_str(),
        ) {
            ("PLAYING", _) => self.set_phase(PlayerPhase::Playing),
            ("PAUSED", _) => self.set_phase(PlayerPhase::Paused),
            ("IDLE", Some("ERROR")) => self.set_phase(PlayerPhase::Failed(Refusal::read(status))),
            ("IDLE", Some("CANCELLED" | "FINISHED")) => self.set_phase(PlayerPhase::Stopped),
            _ => {}
        }
        None
    }

    fn set_phase(&self, phase: PlayerPhase) {
        let load = self.media.load.as_ref().map(|load| load.id);
        self.publish.send_if_modified(|state| {
            let settled = matches!(state.player.phase, PlayerPhase::Failed(_));
            let changed =
                Some(state.player.load) == load && state.player.phase != phase && !settled;
            if changed {
                state.player.phase = phase;
            }
            changed
        });
    }

    async fn request(
        &mut self,
        destination: &str,
        namespace: &str,
        mut body: Value,
    ) -> io::Result<u64> {
        self.request += 1;
        body["requestId"] = self.request.into();
        self.send(destination, namespace, body).await?;
        Ok(self.request)
    }

    async fn send(&mut self, destination: &str, namespace: &str, body: Value) -> io::Result<()> {
        self.writer
            .send(&CastMessage::new(SENDER, destination, namespace, &body))
            .await
    }
}

impl Refusal {
    /// Reads Google's `detailedErrorCode`.
    fn read(body: &Value) -> Self {
        match body["detailedErrorCode"].as_u64() {
            Some(103 | 300..400) => Self::Network,
            Some(100..300 | 400..600) => Self::Media,
            _ => Self::Unknown,
        }
    }
}
