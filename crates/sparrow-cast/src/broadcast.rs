//! Plays Playback Sessions on the connected receiver.
//!
//! A broadcast can outlive the provider connection that feeds it. When that
//! connection drops, the TV keeps playing what it has while the next one
//! continues the same playlist.

use std::{
    cell::Cell,
    io,
    net::IpAddr,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sparrow_installed_playback::{
    PlaybackManager,
    android::{
        AndroidPlaybackAudio, AndroidPlaybackControls, AndroidPlaybackError,
        AndroidPlaybackIdentity, AndroidPlaybackPhase, AndroidPlaybackStatus,
    },
    tv::{
        TvPlaybackCommand, TvPlaybackSnapshot, TvPresentationEvent, TvPresentationKey,
        TvPresentationStop, TvTuneTarget,
    },
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep},
};
use tokio_util::sync::{CancellationToken, DropGuard};

#[cfg(any(test, feature = "fixture"))]
use crate::caster::Rehearsal;
use crate::{
    caster::Command,
    receiver::{Link, Load, Player, PlayerPhase, Receiver, ReceiverState, Refusal, VolumeChange},
    relay::{Progress, Relay},
    segment::Segmenter,
};

/// Reads wait until this is full, which takes a while on a slow Channel.
const READ_BYTES: usize = 16 * 1024;
/// A source that sends faster than it plays would push out segments the
/// receiver hasn't fetched yet.
const MAX_AHEAD: f64 = 20.;
/// The receiver reports its position in steps of a few seconds.
const STUCK: Duration = Duration::from_secs(10);
/// A receiver asks for the playlist at once if it can reach this device.
const FIRST_REQUEST: Duration = Duration::from_secs(12);

pub type Titles = Arc<dyn Fn(&TvTuneTarget) -> Option<String> + Send + Sync>;

thread_local! {
    // Android Clippy flags the const initializer in the expanded thread_local macro.
    #[cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// Lets a host's fatal panic hook allow the unwind from a damaged stream.
/// Call this on the panicking thread.
pub fn is_contained_panic() -> bool {
    CONTAINED.try_with(Cell::get).unwrap_or(false)
}

/// What broadcasts need from the rest of the app.
pub(crate) struct Links {
    pub playback: Weak<PlaybackManager>,
    pub commands: mpsc::WeakSender<TvPlaybackCommand>,
    pub snapshot: watch::Receiver<TvPlaybackSnapshot>,
    pub titles: Titles,
    pub runtime: Handle,
}

pub(crate) struct Stage {
    pub links: OnceLock<Links>,
    controller: mpsc::UnboundedSender<Command>,
    #[cfg(any(test, feature = "fixture"))]
    pub rehearsal: Option<Rehearsal>,
    set: Mutex<Option<Set>>,
}

struct Set {
    receiver: Receiver,
    /// How the receiver reaches this device.
    address: IpAddr,
    broadcast: Option<Broadcast>,
    loads: u64,
    muted: bool,
}

struct Broadcast {
    /// The provider connection that fed it last.
    identity: AndroidPlaybackIdentity,
    relay: Arc<Relay>,
    load: u64,
    feed: Option<Feed>,
    /// Gone once the broadcast is retired.
    loader: Option<DropGuard>,
}

struct Feed {
    fed: Arc<AtomicBool>,
    _stop: DropGuard,
}

impl Stage {
    pub fn new(controller: mpsc::UnboundedSender<Command>) -> Self {
        Self {
            links: OnceLock::new(),
            controller,
            #[cfg(any(test, feature = "fixture"))]
            rehearsal: None,
            set: Mutex::default(),
        }
    }

    pub fn open(&self, receiver: Receiver, address: IpAddr) {
        *self.set() = Some(Set {
            receiver,
            address,
            broadcast: None,
            loads: 0,
            muted: false,
        });
    }

    /// Returns whether this device muted the TV.
    pub fn close(&self) -> bool {
        self.set().take().is_some_and(|set| set.muted)
    }

    pub fn is_open(&self) -> bool {
        self.set().is_some()
    }

    /// Whether the receiver is still meant to play from this relay.
    pub fn presents(&self, relay: &Weak<Relay>) -> bool {
        self.set()
            .as_ref()
            .and_then(|set| set.broadcast.as_ref())
            .is_some_and(|broadcast| {
                broadcast.loader.is_some() && Arc::as_ptr(&broadcast.relay) == relay.as_ptr()
            })
    }

    /// The receiver now reaches this device elsewhere, so the running
    /// broadcast has to be replaced.
    pub fn move_to(&self, address: IpAddr) -> bool {
        let mut set = self.set();
        let Some(set) = set.as_mut().filter(|set| set.address != address) else {
            return false;
        };
        set.address = address;
        if let Some(broadcast) = &mut set.broadcast {
            broadcast.retire();
        }
        true
    }

    /// Playback paused on purpose, not to reconnect. Asking twice is fine.
    pub async fn pause(&self) {
        let receiver = {
            let mut set = self.set();
            let Some(set) = set.as_mut() else {
                return;
            };
            if set
                .broadcast
                .as_mut()
                .is_none_or(|broadcast| !broadcast.retire())
            {
                return;
            }
            set.receiver.clone()
        };
        receiver.pause().await;
    }

    pub async fn start(
        self: Arc<Self>,
        key: TvPresentationKey,
        controls: AndroidPlaybackControls,
    ) -> Result<(), AndroidPlaybackError> {
        let links = self.links.get().ok_or(AndroidPlaybackError)?;
        let running = {
            let mut set = self.set();
            let set = set.as_mut().ok_or(AndroidPlaybackError)?;
            let mute = set.mute(controls.muted());
            let state = set.receiver.state();
            let player = state.borrow().player;
            if let Some(broadcast) = &mut set.broadcast
                && broadcast.continues(&key, &player)
            {
                broadcast.identity = key.identity.clone();
                broadcast.feed = Some(self.feed(links, key.clone(), broadcast, state, true));
            } else {
                set.broadcast = None;
            }
            let continues = set.broadcast.is_some();
            (set.address, set.receiver.clone(), mute, continues)
        };
        let (address, receiver, mute, continues) = running;
        if let Some(change) = mute {
            receiver.set_volume(change).await;
        }
        if continues {
            return Ok(());
        }

        let relay = self.relay(address).await;
        let relay = Arc::new(relay.map_err(|_| AndroidPlaybackError)?);
        {
            let mut set = self.set();
            let set = set.as_mut().ok_or(AndroidPlaybackError)?;
            set.loads += 1;
            let title = links
                .snapshot
                .borrow()
                .selected
                .as_ref()
                .and_then(|target| (links.titles)(target))
                .unwrap_or_default();
            let load = Load {
                id: set.loads,
                url: relay.url(),
                title,
            };
            let stopped = CancellationToken::new();
            links
                .runtime
                .spawn(stopped.clone().run_until_cancelled_owned(present(
                    receiver.clone(),
                    Arc::clone(&relay),
                    load,
                    self.controller.clone(),
                )));
            let mut broadcast = Broadcast {
                identity: key.identity.clone(),
                relay,
                load: set.loads,
                feed: None,
                loader: Some(stopped.drop_guard()),
            };
            broadcast.feed = Some(self.feed(links, key, &broadcast, receiver.state(), false));
            set.broadcast = Some(broadcast);
        }
        Ok(())
    }

    async fn relay(&self, address: IpAddr) -> io::Result<Relay> {
        #[cfg(any(test, feature = "fixture"))]
        if let Some(relay) = self.rehearsal.and_then(|rehearsal| rehearsal.relay) {
            return Relay::rehearse(relay).await;
        }
        Relay::bind(address).await
    }

    fn feed(
        &self,
        links: &Links,
        key: TvPresentationKey,
        broadcast: &Broadcast,
        state: watch::Receiver<ReceiverState>,
        continues: bool,
    ) -> Feed {
        let stopped = CancellationToken::new();
        let fed = Arc::new(AtomicBool::new(false));
        let (report, outcome) = oneshot::channel();
        let source = Source {
            playback: links.playback.clone(),
            identity: key.identity.clone(),
            relay: Arc::clone(&broadcast.relay),
            fed: Arc::clone(&fed),
            stopped: stopped.clone(),
            continues,
        };
        links.runtime.spawn_blocking(move || {
            report.send(source.run()).ok();
        });
        let watcher = watch_player(state, Arc::clone(&broadcast.relay), broadcast.load, outcome);
        let commands = links.commands.clone();
        let cancelled = stopped.clone();
        links.runtime.spawn(async move {
            if let Some(Some(event)) = cancelled.run_until_cancelled(watcher).await
                && let Some(commands) = commands.upgrade()
            {
                commands
                    .send(TvPlaybackCommand::PresentationEvent { key, event })
                    .await
                    .ok();
            }
        });
        Feed {
            fed,
            _stop: stopped.drop_guard(),
        }
    }

    pub async fn stop(&self, key: &TvPresentationKey, stop: TvPresentationStop) {
        let receiver = {
            let mut set = self.set();
            let Some(set) = set.as_mut() else {
                return;
            };
            let Some(broadcast) = set
                .broadcast
                .as_mut()
                .filter(|broadcast| broadcast.identity == key.identity)
            else {
                return;
            };
            broadcast.feed = None;
            if stop == TvPresentationStop::RetainPicture {
                return;
            }
            set.broadcast = None;
            set.receiver.clone()
        };
        receiver.stop().await;
    }

    pub fn status(
        &self,
        key: &TvPresentationKey,
    ) -> Result<AndroidPlaybackStatus, AndroidPlaybackError> {
        let set = self.set();
        let set = set.as_ref().ok_or(AndroidPlaybackError)?;
        let broadcast = set
            .broadcast
            .as_ref()
            .filter(|broadcast| broadcast.identity == key.identity)
            .ok_or(AndroidPlaybackError)?;
        let feed = broadcast.feed.as_ref().ok_or(AndroidPlaybackError)?;
        let state = set.receiver.state();
        let state = state.borrow();
        let played = state.player.load == broadcast.load
            && state.player.position > 0.
            && feed.fed.load(Ordering::Relaxed);
        let phase = if matches!(state.link, Link::Reconnecting) {
            // Hold the owner's timers. The receiver decides when to give up.
            AndroidPlaybackPhase::Paused
        } else if played {
            AndroidPlaybackPhase::Playing
        } else {
            AndroidPlaybackPhase::Starting
        };
        // The receiver doesn't count frames. Milliseconds move the same way.
        let progress = if played {
            (state.player.position * 1_000.) as u64
        } else {
            0
        };
        Ok(AndroidPlaybackStatus::from_sample(
            phase,
            progress,
            0,
            0,
            set.muted,
            AndroidPlaybackAudio::Pending,
        ))
    }

    /// Only a change of mind about muting reaches the TV. Its volume is its own.
    pub async fn set_controls(&self, controls: AndroidPlaybackControls) {
        let change = {
            let mut set = self.set();
            set.as_mut()
                .and_then(|set| Some((set.receiver.clone(), set.mute(controls.muted())?)))
        };
        if let Some((receiver, change)) = change {
            receiver.set_volume(change).await;
        }
    }

    fn set(&self) -> MutexGuard<'_, Option<Set>> {
        self.set.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Set {
    fn mute(&mut self, muted: bool) -> Option<VolumeChange> {
        (std::mem::replace(&mut self.muted, muted) != muted).then_some(VolumeChange::Muted(muted))
    }
}

impl Broadcast {
    /// Only a new broadcast plays on from here, as after a pause: live TV
    /// resumes in the present. This one stays until then. The receiver drops
    /// its frozen picture when the playlist disappears, and the playback owner
    /// takes a missing broadcast for a broken player. Returns whether it was
    /// in use.
    fn retire(&mut self) -> bool {
        self.loader.take().is_some()
    }

    /// Whether the receiver can go on with the same playlist. A player that is
    /// stuck needs a new one.
    fn continues(&self, key: &TvPresentationKey, player: &Player) -> bool {
        let moving = matches!(
            player.phase,
            PlayerPhase::Waiting | PlayerPhase::Loading | PlayerPhase::Playing
        ) && player.moved.is_some_and(|moved| moved.elapsed() < STUCK);
        self.identity.session_id() == key.identity.session_id()
            && self.loader.is_some()
            && (!self.relay.progress().borrow().ready || player.load == self.load && moving)
    }
}

/// Hands the broadcast to the receiver once there is enough of it.
async fn present(
    receiver: Receiver,
    relay: Arc<Relay>,
    load: Load,
    controller: mpsc::UnboundedSender<Command>,
) {
    let mut progress = relay.progress();
    if progress.wait_for(|progress| progress.ready).await.is_err() {
        return;
    }
    let id = load.id;
    receiver.load(load).await;
    if isolated(receiver.state(), progress, id).await {
        controller
            .send(Command::Isolated(Arc::downgrade(&relay)))
            .ok();
    }
}

/// Whether the receiver took the load and then couldn't reach the relay. A
/// receiver that is out of reach itself gets its time again once it is back.
async fn isolated(
    mut state: watch::Receiver<ReceiverState>,
    mut progress: watch::Receiver<Progress>,
    load: u64,
) -> bool {
    loop {
        let asked = state.wait_for(|state| {
            state.player.load == load
                && state.player.phase != PlayerPhase::Waiting
                && matches!(state.link, Link::Connected(_))
        });
        if asked.await.is_err() {
            return false;
        }
        let interrupted = state.wait_for(|state| {
            matches!(state.player.phase, PlayerPhase::Failed(_))
                || !matches!(state.link, Link::Connected(_))
        });
        tokio::select! {
            biased;
            _ = progress.wait_for(|progress| progress.requests > 0) => return false,
            state = interrupted => match state {
                Ok(state) if matches!(state.link, Link::Connected(_)) => {
                    return state.player.phase != PlayerPhase::Failed(Refusal::Media);
                }
                Ok(_) => {}
                Err(_) => return false,
            },
            () = sleep(FIRST_REQUEST) => return true,
        }
    }
}

/// Follows one feed until something the playback owner should know about.
async fn watch_player(
    mut state: watch::Receiver<ReceiverState>,
    relay: Arc<Relay>,
    load: u64,
    mut outcome: oneshot::Receiver<TvPresentationEvent>,
) -> Option<TvPresentationEvent> {
    loop {
        let player = state.borrow_and_update().player;
        if player.load == load {
            match player.phase {
                PlayerPhase::Failed(refusal) => {
                    let reached = relay.progress().borrow().requests > 0;
                    return match refusal {
                        // The loader reports a receiver that can't get here.
                        Refusal::Network | Refusal::Unknown if !reached => None,
                        Refusal::Media | Refusal::Unknown if player.position == 0. => {
                            Some(TvPresentationEvent::UnsupportedMedia)
                        }
                        _ => Some(TvPresentationEvent::StreamInterrupted),
                    };
                }
                // Some receivers report a pause of their own before they start.
                PlayerPhase::Paused | PlayerPhase::Stopped if player.position > 0. => {
                    return Some(TvPresentationEvent::PausedElsewhere);
                }
                PlayerPhase::Waiting
                | PlayerPhase::Loading
                | PlayerPhase::Playing
                | PlayerPhase::Paused
                | PlayerPhase::Stopped => {}
            }
        }
        tokio::select! {
            event = &mut outcome => return event.ok(),
            changed = state.changed() => changed.ok()?,
        }
    }
}

/// Copies one provider connection into the relay on its own thread, because
/// decoding audio would hold up the async workers.
struct Source {
    playback: Weak<PlaybackManager>,
    identity: AndroidPlaybackIdentity,
    relay: Arc<Relay>,
    fed: Arc<AtomicBool>,
    stopped: CancellationToken,
    continues: bool,
}

impl Source {
    fn run(self) -> TvPresentationEvent {
        let runtime = Handle::current();
        let mut segmenter = Segmenter::new();
        let mut buffer = vec![0; READ_BYTES];
        let mut joins = self.continues;
        let started = Instant::now();
        let mut seconds = 0.;
        loop {
            let ahead = seconds - started.elapsed().as_secs_f64();
            if ahead > MAX_AHEAD {
                let pause = Duration::from_secs_f64(ahead - MAX_AHEAD);
                runtime.block_on(self.stopped.run_until_cancelled(sleep(pause)));
            }
            let read = runtime.block_on(self.stopped.run_until_cancelled(self.read(&mut buffer)));
            let Some(Ok(read @ 1..)) = read else {
                // Live TV doesn't end, so an end is a lost connection too.
                return TvPresentationEvent::StreamInterrupted;
            };
            let Some(Ok(segments)) = contained(|| segmenter.push(&buffer[..read])) else {
                // After playing for a while, it is damage that will pass.
                return if self.continues || self.fed.load(Ordering::Relaxed) {
                    TvPresentationEvent::StreamInterrupted
                } else {
                    TvPresentationEvent::UnsupportedMedia
                };
            };
            for mut segment in segments {
                segment.discontinuity |= std::mem::take(&mut joins);
                seconds += segment.seconds;
                self.relay
                    .push(segment, segmenter.codecs().unwrap_or_default());
                self.fed.store(true, Ordering::Relaxed);
            }
        }
    }

    async fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let playback = self.playback.upgrade().ok_or(io::ErrorKind::NotConnected)?;
        playback
            .read_native_into(
                self.identity.session_id(),
                self.identity.stream_handle(),
                buffer,
            )
            .await
            .map_err(io::Error::other)
    }
}

/// The audio decoders are young, and a broadcast glitch must not end the app.
fn contained<T>(work: impl FnOnce() -> T) -> Option<T> {
    CONTAINED.with(|contained| {
        contained.set(true);
        let result = catch_unwind(AssertUnwindSafe(work));
        contained.set(false);
        result.ok()
    })
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_reconnection_gives_the_receiver_its_time_again() {
        const CONNECTED: Link = Link::Connected(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let state = watch::Sender::new(ReceiverState::default());
        state.send_modify(|state| {
            state.link = CONNECTED;
            state.player.phase = PlayerPhase::Loading;
        });
        let progress = watch::Sender::new(Progress::default());
        let verdict = tokio::spawn(isolated(state.subscribe(), progress.subscribe(), 0));
        sleep(Duration::from_secs(5)).await;
        state.send_modify(|state| state.link = Link::Reconnecting);
        sleep(Duration::from_secs(6)).await;
        state.send_modify(|state| state.link = CONNECTED);
        let back = Instant::now();
        assert!(verdict.await.unwrap());
        assert!(back.elapsed() >= FIRST_REQUEST);
    }
}
