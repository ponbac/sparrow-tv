//! Moves playback to a TV on the network and back.
//!
//! [`Caster`] stands in front of this device's own player. The playback owner
//! sees the TV as the host [`CAST_HOST`] and moves the Channel to it the way it
//! moves one between windows.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use sparrow_installed_playback::{
    PlaybackManager, ScreenWake, ScreenWakeError,
    android::{
        AndroidPlaybackControls, AndroidPlaybackError, AndroidPlaybackStatus,
        AndroidPlaybackViewport,
    },
    tv::{
        CAST_HOST, CastDevice, CastLink, CastProblem, CastState, CastVolume, Casting,
        TvPlaybackCommand, TvPlaybackPhase, TvPlaybackRunner, TvPlaybackSnapshot, TvPresentation,
        TvPresentationFuture, TvPresentationKey, TvPresentationStop, TvRecoveryFrame,
    },
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
};

use crate::{
    broadcast::{Links, Stage, Titles},
    discovery::{Finder, Found, Sighting},
    receiver::{Ending, Link, PlayerPhase, Receiver, ReceiverState, VolumeChange},
    relay::Relay,
};

/// Stands in for the local network where there isn't one, as in an emulator.
#[cfg(any(test, feature = "fixture"))]
#[derive(Clone, Copy, Debug)]
pub struct Rehearsal {
    pub receiver: std::net::SocketAddr,
    /// Where the receiver finds this device, if it isn't where it connects
    /// from. The relay listens on this port.
    pub relay: Option<std::net::SocketAddr>,
}

pub struct Caster {
    local: Arc<dyn TvPresentation>,
    screen: Arc<dyn ScreenWake>,
    stage: Arc<Stage>,
    commands: mpsc::UnboundedSender<Command>,
    inbox: Mutex<Option<mpsc::UnboundedReceiver<Command>>>,
    state: watch::Sender<CastState>,
}

pub(crate) enum Command {
    Search(bool),
    Connect(Arc<str>),
    Disconnect,
    Volume(f64),
    /// The receiver never asked this relay for anything.
    Isolated(Weak<Relay>),
}

impl Caster {
    pub fn new(local: Arc<dyn TvPresentation>, screen: Arc<dyn ScreenWake>) -> Self {
        let (commands, inbox) = mpsc::unbounded_channel();
        Self {
            local,
            screen,
            stage: Arc::new(Stage::new(commands.clone())),
            commands,
            inbox: Mutex::new(Some(inbox)),
            state: watch::Sender::default(),
        }
    }

    /// Finds only this TV, without searching the network.
    #[cfg(any(test, feature = "fixture"))]
    #[must_use]
    pub fn rehearsing(self, rehearsal: Rehearsal) -> Self {
        let mut stage = Stage::new(self.commands.clone());
        stage.rehearsal = Some(rehearsal);
        Self {
            stage: Arc::new(stage),
            ..self
        }
    }

    /// Starts taking requests. Call it once, inside the Tokio runtime. Like the
    /// playback owner, it then runs for as long as the process does.
    pub fn attach(
        &self,
        playback: &Arc<PlaybackManager>,
        runner: &TvPlaybackRunner,
        titles: Titles,
    ) {
        let Some(inbox) = self
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        self.stage
            .links
            .set(Links {
                playback: Arc::downgrade(playback),
                commands: runner.commands().downgrade(),
                snapshot: runner.subscribe(),
                titles,
                runtime: Handle::current(),
            })
            .ok();
        let controller = Controller {
            runner: runner.clone(),
            snapshot: runner.subscribe(),
            stage: Arc::clone(&self.stage),
            state: self.state.clone(),
            finder: None,
            found: HashMap::new(),
            connection: None,
        };
        tokio::spawn(controller.run(inbox));
    }
}

impl Casting for Caster {
    fn state(&self) -> watch::Receiver<CastState> {
        self.state.subscribe()
    }

    fn search(&self, active: bool) {
        self.commands.send(Command::Search(active)).ok();
    }

    fn connect(&self, device: &str) {
        self.commands.send(Command::Connect(device.into())).ok();
    }

    fn disconnect(&self) {
        self.commands.send(Command::Disconnect).ok();
    }

    fn set_volume(&self, level: f64) {
        self.commands.send(Command::Volume(level)).ok();
    }
}

/// Playing on the TV is no reason to keep this screen on.
impl ScreenWake for Caster {
    fn set_active(&self, active: bool) -> Result<(), ScreenWakeError> {
        self.screen.set_active(active && !self.stage.is_open())
    }
}

impl TvPresentation for Caster {
    fn start(
        &self,
        key: TvPresentationKey,
        viewport: AndroidPlaybackViewport,
        controls: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        if key.host != CAST_HOST {
            return self.local.start(key, viewport, controls);
        }
        Box::pin(Arc::clone(&self.stage).start(key, controls))
    }

    fn stop(&self, key: TvPresentationKey, stop: TvPresentationStop) -> TvPresentationFuture<()> {
        if key.host != CAST_HOST {
            return self.local.stop(key, stop);
        }
        let stage = Arc::clone(&self.stage);
        Box::pin(async move {
            stage.stop(&key, stop).await;
            Ok(())
        })
    }

    fn capture_frame(&self, key: TvPresentationKey) -> TvPresentationFuture<Arc<TvRecoveryFrame>> {
        if key.host != CAST_HOST {
            return self.local.capture_frame(key);
        }
        Box::pin(async { Err(AndroidPlaybackError) })
    }

    fn flies_captured_frame(&self) -> bool {
        self.local.flies_captured_frame()
    }

    fn status(&self, key: TvPresentationKey) -> TvPresentationFuture<AndroidPlaybackStatus> {
        if key.host != CAST_HOST {
            return self.local.status(key);
        }
        let status = self.stage.status(&key);
        Box::pin(std::future::ready(status))
    }

    fn set_controls(
        &self,
        key: TvPresentationKey,
        controls: AndroidPlaybackControls,
    ) -> TvPresentationFuture<()> {
        if key.host != CAST_HOST {
            return self.local.set_controls(key, controls);
        }
        let stage = Arc::clone(&self.stage);
        Box::pin(async move {
            stage.set_controls(controls).await;
            Ok(())
        })
    }

    fn set_viewport(
        &self,
        key: TvPresentationKey,
        viewport: Option<AndroidPlaybackViewport>,
    ) -> TvPresentationFuture<()> {
        if key.host != CAST_HOST {
            return self.local.set_viewport(key, viewport);
        }
        Box::pin(async { Ok(()) })
    }
}

struct Controller {
    runner: TvPlaybackRunner,
    snapshot: watch::Receiver<TvPlaybackSnapshot>,
    stage: Arc<Stage>,
    state: watch::Sender<CastState>,
    finder: Option<Finder>,
    found: HashMap<Arc<str>, Found>,
    connection: Option<Connection>,
}

struct Connection {
    device: CastDevice,
    receiver: Receiver,
    state: watch::Receiver<ReceiverState>,
    /// Playback was paused when the TV was picked, and has been since. Picking
    /// a TV means wanting to watch on it. A later pause means the opposite.
    resumes: bool,
    /// The TV has confirmed a pause since it last played.
    tv_paused: bool,
}

enum Event {
    Command(Option<Command>),
    Sighting(Option<Sighting>),
    Receiver,
    Playback,
}

impl Controller {
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Command>) {
        loop {
            let event = tokio::select! {
                command = inbox.recv() => Event::Command(command),
                sighting = next_sighting(self.finder.as_ref()) => Event::Sighting(sighting),
                () = receiver_changed(self.connection.as_mut()) => Event::Receiver,
                Ok(()) = self.snapshot.changed() => Event::Playback,
            };
            match event {
                Event::Command(None) => return,
                Event::Command(Some(command)) => self.command(command).await,
                Event::Sighting(sighting) => self.sighting(sighting),
                Event::Receiver => self.receiver_changed().await,
                Event::Playback => self.playback_changed().await,
            }
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Search(true) if self.finder.is_none() => self.search(),
            Command::Search(true) => {}
            Command::Search(false) => {
                self.finder = None;
                self.state.send_modify(|state| state.searching = false);
            }
            Command::Connect(id) => {
                let Some(found) = self.found.get(&id).cloned() else {
                    return;
                };
                self.disconnect(None).await;
                let receiver = Receiver::connect(found.address);
                self.state.send_modify(|state| {
                    state.link = CastLink::Connecting(found.device.clone());
                    state.problem = None;
                });
                self.connection = Some(Connection {
                    device: found.device,
                    state: receiver.state(),
                    receiver,
                    resumes: self.halted(),
                    tv_paused: false,
                });
            }
            Command::Disconnect => self.disconnect(None).await,
            Command::Isolated(relay) => {
                // The viewer may have moved on to another Channel or TV.
                if self.stage.presents(&relay) {
                    self.disconnect(Some(CastProblem::Isolated)).await;
                }
            }
            Command::Volume(level) => {
                if let Some(connection) = &self.connection {
                    // Android asks again before the TV has answered.
                    self.state.send_modify(|state| {
                        if let Some(volume) = &mut state.volume {
                            volume.level = level.clamp(0., 1.);
                        }
                    });
                    connection
                        .receiver
                        .set_volume(VolumeChange::Level(level))
                        .await;
                }
            }
        }
    }

    fn search(&mut self) {
        self.found.clear();
        #[cfg(any(test, feature = "fixture"))]
        if let Some(rehearsal) = self.stage.rehearsal {
            self.found_rehearsal(rehearsal);
            return;
        }
        self.finder = Finder::new().ok();
        let searching = self.finder.is_some();
        self.publish_devices();
        self.state.send_modify(|state| {
            state.searching = searching;
            state.problem = (!searching).then_some(CastProblem::SearchFailed);
        });
    }

    #[cfg(any(test, feature = "fixture"))]
    fn found_rehearsal(&mut self, rehearsal: Rehearsal) {
        let device = CastDevice {
            id: "rehearsal".into(),
            name: "Living room TV".into(),
        };
        let found = Found {
            device: device.clone(),
            address: rehearsal.receiver,
            service: String::new(),
        };
        self.found.insert(device.id, found);
        self.publish_devices();
        self.state.send_modify(|state| state.searching = true);
    }

    fn sighting(&mut self, sighting: Option<Sighting>) {
        match sighting {
            Some(Sighting::Found(found)) => {
                self.found.insert(found.device.id.clone(), found);
            }
            Some(Sighting::Gone(service)) => {
                self.found.retain(|_, found| found.service != service);
            }
            None => {
                self.finder = None;
                self.state.send_modify(|state| {
                    state.searching = false;
                    state.problem = Some(CastProblem::SearchFailed);
                });
            }
        }
        self.publish_devices();
    }

    fn publish_devices(&self) {
        let mut devices: Vec<_> = self
            .found
            .values()
            .map(|found| found.device.clone())
            .collect();
        devices.sort_by_cached_key(|device| (device.name.to_lowercase(), device.id.clone()));
        self.state.send_if_modified(|state| {
            let changed = state.devices != devices;
            state.devices = devices;
            changed
        });
    }

    async fn receiver_changed(&mut self) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        let current = connection.state.borrow_and_update().clone();
        let device = connection.device.clone();
        let link = match current.link {
            Link::Connecting => CastLink::Connecting(device),
            Link::Reconnecting => CastLink::Reconnecting(device),
            Link::Connected(address) => {
                if !self.stage.is_open() {
                    self.stage.open(connection.receiver.clone(), address);
                    if !self.take_playback().await {
                        self.disconnect(Some(CastProblem::Lost)).await;
                        return;
                    }
                    self.playback_changed().await;
                    if self.connection.is_none() {
                        return;
                    }
                } else if self.stage.move_to(address)
                    && !matches!(
                        self.snapshot.borrow().phase,
                        TvPlaybackPhase::Paused(_)
                            | TvPlaybackPhase::Pausing
                            | TvPlaybackPhase::Idle
                            | TvPlaybackPhase::Failed { .. }
                    )
                {
                    self.send(TvPlaybackCommand::Restart).await;
                }
                CastLink::Connected(device)
            }
            Link::Ended(ending) => {
                let problem = match ending {
                    Ending::Unreachable => Some(CastProblem::Unreachable),
                    Ending::TakenOver => Some(CastProblem::TakenOver),
                    Ending::Lost => Some(CastProblem::Lost),
                    Ending::Closed => None,
                };
                self.disconnect(problem).await;
                return;
            }
        };
        let volume = CastVolume {
            level: current.volume.level,
            fixed: current.volume.fixed,
        };
        self.state.send_if_modified(|state| {
            let changed = state.link != link || state.volume != Some(volume);
            state.link = link;
            state.volume = Some(volume);
            changed
        });
        self.follow_remote(current.player.phase).await;
    }

    /// Someone pressed play on the TV's own remote after pausing here.
    async fn follow_remote(&mut self, phase: PlayerPhase) {
        let paused = self.paused();
        let Some(connection) = &mut self.connection else {
            return;
        };
        match phase {
            PlayerPhase::Paused => connection.tv_paused = true,
            PlayerPhase::Playing if paused && connection.tv_paused => {
                connection.tv_paused = false;
                self.send(TvPlaybackCommand::Resume).await;
            }
            _ => connection.tv_paused = false,
        }
    }

    async fn take_playback(&self) -> bool {
        // The TV shows one full picture, whatever this device's layout is.
        let picture = |fullscreen| AndroidPlaybackViewport::parse(0, 0, 1280, 720, fullscreen).ok();
        self.runner
            .set_viewports(CAST_HOST, picture(false), picture(true));
        if self.runner.host_visibility(CAST_HOST, true).await.is_err() {
            return false;
        }
        let resumes = self.connection.as_ref().is_some_and(|tv| tv.resumes);
        let failed = matches!(self.snapshot.borrow().phase, TvPlaybackPhase::Failed { .. });
        if failed || resumes && self.paused() {
            self.send(TvPlaybackCommand::Resume).await;
        }
        true
    }

    async fn playback_changed(&mut self) {
        if !self.halted()
            && let Some(connection) = &mut self.connection
        {
            connection.resumes = false;
        }
        let phase = self.snapshot.borrow().phase;
        match phase {
            // Without a Channel there is nothing to cast.
            TvPlaybackPhase::Idle => self.disconnect(None).await,
            TvPlaybackPhase::Paused(_) => self.stage.pause().await,
            _ => {}
        }
    }

    fn halted(&self) -> bool {
        self.paused() || matches!(self.snapshot.borrow().phase, TvPlaybackPhase::Pausing)
    }

    fn paused(&self) -> bool {
        matches!(self.snapshot.borrow().phase, TvPlaybackPhase::Paused(_))
    }

    async fn disconnect(&mut self, problem: Option<CastProblem>) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        if self.stage.is_open() {
            self.runner.host_visibility(CAST_HOST, false).await.ok();
            if self.stage.close() {
                let unmute = VolumeChange::Muted(false);
                connection.receiver.set_volume(unmute).await;
            }
        }
        connection.receiver.end().await;
        self.state.send_modify(|state| {
            state.link = CastLink::Off;
            state.volume = None;
            state.problem = problem;
        });
    }

    async fn send(&self, command: TvPlaybackCommand) {
        self.runner.commands().send(command).await.ok();
    }
}

async fn next_sighting(finder: Option<&Finder>) -> Option<Sighting> {
    match finder {
        Some(finder) => finder.next().await,
        None => std::future::pending().await,
    }
}

async fn receiver_changed(connection: Option<&mut Connection>) {
    match connection {
        Some(connection) => {
            if connection.state.changed().await.is_err() {
                std::future::pending().await
            }
        }
        None => std::future::pending().await,
    }
}
