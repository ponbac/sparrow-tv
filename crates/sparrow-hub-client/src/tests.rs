//! A fake Hub on loopback, and the owner's ordering of checks and changes.

use std::{
    collections::VecDeque,
    future::Future,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use sparrow_core::HubFollow;
use sparrow_installed_catalog::{
    AcknowledgedFollows, Durability, FollowsBatch, FollowsError, HubDraft, HubDraftError,
    HubReceived, HubSettings, HubSettingsUnavailable, HubSync, InstalledCatalog, PreparedFollows,
    PublishedFollows, ReceivedFile, StoredHub, WatchHistoryState,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::{Builder, Handle, Runtime},
    sync::{oneshot, watch},
};

mod enrich;
mod follows;
mod read;
mod upload;

use crate::{
    Hub, HubActivity, HubCheck, HubChecking, HubClient, HubError, HubRemoveError, HubRevision,
    HubSaveError, HubState, HubStatus, SavedHub,
    worker::{Pending, Still, Store},
};

pub(crate) const TOKEN: &str = "tok-3f9a!~private";
/// A bound on work that runs on real threads. It only bounds a hang, so
/// it is long enough that a loaded machine cannot fail the 150-append
/// fixtures with it.
const DEADLINE: Duration = Duration::from_secs(60);

pub(crate) fn settings(address: &str) -> HubSettings {
    HubSettings::from_draft(None, &HubDraft::filled(None, address, TOKEN)).expect("valid settings")
}

pub(crate) enum Reply {
    Now(Vec<u8>),
    /// Sent once the test releases it.
    Held(Vec<u8>, oneshot::Receiver<()>),
    /// Sent, and then the connection stays open with nothing more.
    Stalled(Vec<u8>),
    Never,
    /// A 200 whose body is the request's: what a Hub that held none of the
    /// Follows posted stores.
    Echo,
    /// [`Reply::Echo`], sent once the test releases it.
    HeldEcho(oneshot::Receiver<()>),
}

/// The length of a request whose head has arrived: its head and the body
/// its `Content-Length` declares.
fn request_length(received: &[u8]) -> Option<usize> {
    let head = received.windows(4).position(|end| end == b"\r\n\r\n")? + 4;
    let body = String::from_utf8_lossy(&received[..head])
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    Some(head + body)
}

/// Replies for the requests whose request line starts with a prefix, in
/// turn.
type Routes = Arc<Mutex<Vec<(&'static str, VecDeque<Reply>)>>>;

/// A Hub on loopback that answers each request with the next reply of the
/// first route its request line starts with, and records every request,
/// head and body, also of the requests that come after their replies ran
/// out, which it then closes unanswered.
pub(crate) struct Fake {
    address: String,
    requests: watch::Receiver<Vec<String>>,
}

impl Fake {
    /// Answers every request with the next of `replies`, in the order the
    /// requests arrive.
    pub(crate) async fn start(replies: Vec<Reply>) -> Self {
        Self::routed(vec![("", replies)]).await
    }

    /// Answers each request from its route, so requests that race one
    /// another each get their own reply.
    pub(crate) async fn routed(routes: Vec<(&'static str, Vec<Reply>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (record, requests) = watch::channel(Vec::new());
        let routes: Routes = Arc::new(Mutex::new(
            routes
                .into_iter()
                .map(|(prefix, replies)| (prefix, VecDeque::from(replies)))
                .collect(),
        ));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = Arc::clone(&routes);
                let record = record.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0; 4096];
                    let mut wanted = None;
                    while wanted.is_none_or(|wanted| request.len() < wanted) {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&chunk[..read]),
                        }
                        wanted = wanted.or_else(|| request_length(&request));
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    let reply = routes
                        .lock()
                        .unwrap()
                        .iter_mut()
                        .find(|(prefix, _)| request.starts_with(prefix))
                        .and_then(|(_, replies)| replies.pop_front());
                    record.send_modify(|requests| requests.push(request.clone()));
                    let bytes = match reply {
                        None => return,
                        Some(Reply::Now(bytes)) => bytes,
                        Some(Reply::Echo) => echoed(&request),
                        Some(Reply::HeldEcho(release)) => {
                            let _ = release.await;
                            echoed(&request)
                        }
                        Some(Reply::Held(bytes, release)) => {
                            let _ = release.await;
                            bytes
                        }
                        Some(Reply::Stalled(bytes)) => {
                            let _ = stream.write_all(&bytes).await;
                            std::future::pending().await
                        }
                        Some(Reply::Never) => std::future::pending().await,
                    };
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { address, requests }
    }

    pub(crate) fn address(&self) -> &str {
        &self.address
    }

    /// The address as the sheet shows it: host and port.
    pub(crate) fn host(&self) -> &str {
        self.address.trim_start_matches("http://")
    }

    pub(crate) fn settings(&self) -> HubSettings {
        settings(&self.address)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.borrow().clone()
    }

    /// Waits until the fake has received `count` requests.
    pub(crate) async fn received(&self, count: usize) {
        self.received_with("", count).await;
    }

    /// Waits until the fake has received `count` requests whose request
    /// line starts with `prefix`.
    pub(crate) async fn received_with(&self, prefix: &str, count: usize) {
        tokio::time::timeout(DEADLINE, self.arrived_with(prefix, count))
            .await
            .expect("the request arrives");
    }

    /// As [`Self::received_with`], with no deadline of its own: for a
    /// paused clock, whose deadline would pass at once.
    pub(crate) async fn arrived_with(&self, prefix: &str, count: usize) {
        let mut requests = self.requests.clone();
        requests
            .wait_for(|requests| {
                (requests.iter())
                    .filter(|request| request.starts_with(prefix))
                    .count()
                    >= count
            })
            .await
            .unwrap();
    }
}

/// A 200 whose body is `request`'s.
fn echoed(request: &str) -> Vec<u8> {
    let body = request.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    answer("200 OK", body)
}

fn answer(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAllow: POST\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn connected() -> Vec<u8> {
    answer(
        "405 Method Not Allowed",
        r#"{"error":{"code":"method_not_allowed","message":"use POST"}}"#,
    )
}

fn refused() -> Vec<u8> {
    answer("401 Unauthorized", r#"{"error":{"code":"unauthorized"}}"#)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    Load,
    Save,
    Remove,
    LoadSync,
    SaveSync,
    LoadReceived,
    SaveReceived,
    RemoveReceived,
    ForgetReceived,
    PrepareFollows,
    AcknowledgeFollows,
}

/// Where a test stands between a pass packing a batch and dispatching it,
/// and what the history driver has done.
#[derive(Default)]
pub(crate) struct DispatchProbe {
    /// Run once, on the pass's thread, once the next batch is packed.
    packed: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How many batches went on to their request.
    dispatched: AtomicUsize,
    driven: watch::Sender<Driven>,
    /// What the Follows driver has done.
    follows_driven: watch::Sender<Driven>,
    /// How many POSTs of Follows a round handed over.
    pub(crate) follows_posted: AtomicUsize,
    /// Run once, on the round's thread, just before it hands its next
    /// request over.
    pub(crate) follows_handing: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Awaited once, by the next request a round handed over, as it
    /// starts on the Hub's runtime.
    pub(crate) follows_starting: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
    /// Run once, on the worker's thread, once a check has answered and
    /// before it is done.
    pub(crate) check_answered: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// What the history driver has done: how many requests it set going, and
/// how many ends of them it took in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Driven {
    pub(crate) asked: usize,
    pub(crate) ended: usize,
}

impl DispatchProbe {
    pub(crate) fn asked(&self) {
        self.driven.send_modify(|driven| driven.asked += 1);
    }

    pub(crate) fn ended(&self) {
        self.driven.send_modify(|driven| driven.ended += 1);
    }

    pub(crate) fn driven(&self) -> watch::Receiver<Driven> {
        self.driven.subscribe()
    }

    pub(crate) fn follows_asked(&self) {
        self.follows_driven.send_modify(|driven| driven.asked += 1);
    }

    pub(crate) fn follows_ended(&self) {
        self.follows_driven.send_modify(|driven| driven.ended += 1);
    }

    pub(crate) fn follows_driven(&self) -> watch::Receiver<Driven> {
        self.follows_driven.subscribe()
    }

    pub(crate) fn packed(&self) {
        let packed = self.packed.lock().unwrap().take();
        if let Some(packed) = packed {
            packed();
        }
    }

    pub(crate) fn follows_handing(&self) {
        let handing = self.follows_handing.lock().unwrap().take();
        if let Some(handing) = handing {
            handing();
        }
    }

    pub(crate) fn check_answered(&self) {
        let answered = self.check_answered.lock().unwrap().take();
        if let Some(answered) = answered {
            answered();
        }
    }

    pub(crate) async fn follows_starting(&self) {
        let starting = self.follows_starting.lock().unwrap().take();
        if let Some(starting) = starting {
            starting.await;
        }
    }

    pub(crate) fn follows_posted(&self) {
        self.follows_posted.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn dispatched(&self) {
        self.dispatched.fetch_add(1, Ordering::SeqCst);
    }
}

/// Store operations held until the test releases them, and whose start
/// each signals.
type Holds = Arc<Mutex<Vec<(Op, oneshot::Sender<()>, oneshot::Receiver<()>)>>>;

/// The catalog's store, whose next load, save or remove a test can hold
/// before it touches the disk.
struct HeldStore {
    catalog: Arc<InstalledCatalog>,
    holds: Holds,
    fails: Arc<Mutex<Vec<Op>>>,
    /// Writes that succeed with their durability uncertain.
    uncertain: Arc<Mutex<Vec<Op>>>,
    /// How many writes of Follows a round began have finished.
    follows_written: Arc<watch::Sender<usize>>,
    /// Runs in the round's own step, as the next write of Follows returns.
    on_follows_written: OnWritten,
    /// Declared after `catalog`, so it signals once the catalog is let go.
    _dropped: DropSignal,
}

/// Signals when it drops.
struct DropSignal(Option<oneshot::Sender<()>>);

impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(signal) = self.0.take() {
            let _ = signal.send(());
        }
    }
}

/// Takes the next `op` from `ops`: whether there was one.
fn take(ops: &Mutex<Vec<Op>>, op: Op) -> bool {
    let mut ops = ops.lock().unwrap();
    let index = ops.iter().position(|listed| *listed == op);
    index.map(|index| ops.remove(index)).is_some()
}

impl HeldStore {
    fn fails(&self, op: Op) -> bool {
        take(&self.fails, op)
    }

    /// What a write that succeeded reports, with `op`'s durability made
    /// uncertain when the test asked for it.
    fn durability(&self, op: Op) -> impl FnOnce(Durability) -> Durability + Send + use<> {
        let uncertain = take(&self.uncertain, op);
        move |durability| {
            if uncertain {
                Durability::Uncertain
            } else {
                durability
            }
        }
    }

    fn hold(&self, op: Op) -> impl Future<Output = ()> + Send + 'static {
        let mut holds = self.holds.lock().unwrap();
        let held = holds
            .iter()
            .position(|(held, ..)| *held == op)
            .map(|index| holds.remove(index));
        async move {
            if let Some((_, entered, release)) = held {
                let _ = entered.send(());
                let _ = release.await;
            }
        }
    }
}

impl Store for HeldStore {
    fn load(&self) -> Pending<Result<Option<StoredHub>, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::Load), Arc::clone(&self.catalog));
        let fails = self.fails(Op::Load);
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.load_hub_settings().await
        })
    }

    fn save(&self, stored: StoredHub) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::Save), Arc::clone(&self.catalog));
        let (fails, durability) = (self.fails(Op::Save), self.durability(Op::Save));
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.save_hub_settings(stored).await.map(durability)
        })
    }

    fn remove(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::Remove), Arc::clone(&self.catalog));
        let fails = self.fails(Op::Remove);
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.remove_hub_settings().await
        })
    }

    fn load_sync(&self) -> Pending<Result<Option<HubSync>, HubSettingsUnavailable>> {
        let catalog = Arc::clone(&self.catalog);
        let fails = self.fails(Op::LoadSync);
        Box::pin(async move {
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.load_hub_sync().await
        })
    }

    fn save_sync(&self, sync: HubSync) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::SaveSync), Arc::clone(&self.catalog));
        let (fails, durability) = (self.fails(Op::SaveSync), self.durability(Op::SaveSync));
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.save_hub_sync(sync).await.map(durability)
        })
    }

    fn load_received(&self) -> Pending<Result<ReceivedFile, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::LoadReceived), Arc::clone(&self.catalog));
        let fails = self.fails(Op::LoadReceived);
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.load_hub_received().await
        })
    }

    fn save_received(
        &self,
        received: HubReceived,
    ) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::SaveReceived), Arc::clone(&self.catalog));
        let (fails, durability) = (
            self.fails(Op::SaveReceived),
            self.durability(Op::SaveReceived),
        );
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.save_hub_received(received).await.map(durability)
        })
    }

    fn remove_received(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::RemoveReceived), Arc::clone(&self.catalog));
        let (fails, durability) = (
            self.fails(Op::RemoveReceived),
            self.durability(Op::RemoveReceived),
        );
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.remove_hub_received().await.map(durability)
        })
    }

    fn forget_received_viewings(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let (hold, catalog) = (self.hold(Op::ForgetReceived), Arc::clone(&self.catalog));
        let (fails, durability) = (
            self.fails(Op::ForgetReceived),
            self.durability(Op::ForgetReceived),
        );
        Box::pin(async move {
            hold.await;
            if fails {
                return Err(HubSettingsUnavailable);
            }
            catalog.forget_hub_received_viewings().await.map(durability)
        })
    }

    fn history(&self) -> watch::Receiver<WatchHistoryState> {
        self.catalog.subscribe_watch_history()
    }

    fn follows(&self) -> watch::Receiver<PublishedFollows> {
        self.catalog.subscribe_follows()
    }

    fn prepare_follows(
        &self,
        list: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<PreparedFollows, FollowsError>> {
        let (hold, catalog) = (self.hold(Op::PrepareFollows), Arc::clone(&self.catalog));
        let fails = self.fails(Op::PrepareFollows);
        // A directory that could not be synced: written, published, and
        // nothing to post.
        let uncertain = take(&self.uncertain, Op::PrepareFollows);
        self.begun(async move {
            hold.await;
            if fails {
                return Err(FollowsError::Unavailable);
            }
            match catalog.prepare_hub_follows(list, still).await {
                Ok(PreparedFollows::Durable(send)) if uncertain => {
                    Ok(PreparedFollows::Uncertain(send.counts()))
                }
                prepared => prepared,
            }
        })
    }

    fn acknowledge_follows(
        &self,
        sent: FollowsBatch,
        stored: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<AcknowledgedFollows, FollowsError>> {
        let (hold, catalog) = (self.hold(Op::AcknowledgeFollows), Arc::clone(&self.catalog));
        let fails = self.fails(Op::AcknowledgeFollows);
        self.begun(async move {
            hold.await;
            if fails {
                return Err(FollowsError::Unavailable);
            }
            catalog.acknowledge_hub_follows(sent, stored, still).await
        })
    }
}

impl HeldStore {
    /// A write of Follows the round has begun, held or not: it runs on
    /// when the round is dropped, as the catalog's write does once it
    /// holds the store's lock, so only its `still` keeps an ended round's
    /// answer out. Counted once it finished.
    fn begun<T: Send + 'static>(
        &self,
        write: impl Future<Output = Result<T, FollowsError>> + Send + 'static,
    ) -> Pending<Result<T, FollowsError>> {
        let written = Arc::clone(&self.follows_written);
        let write = tokio::spawn(async move {
            let result = write.await;
            written.send_modify(|written| *written += 1);
            result
        });
        let then = self.on_follows_written.lock().unwrap().take();
        Box::pin(async move {
            let result = write.await.unwrap_or(Err(FollowsError::Unavailable));
            if let Some(then) = then {
                then();
            }
            result
        })
    }
}

type OnWritten = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// A store operation held before it touches the disk.
struct Held {
    entered: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
}

/// A catalog opened as the Guide opens it, on a runtime with its four
/// blocking threads, and the Hub's published state.
struct World {
    runtime: Runtime,
    data: TempDir,
    catalog: Option<Arc<InstalledCatalog>>,
    holds: Holds,
    fails: Arc<Mutex<Vec<Op>>>,
    uncertain: Arc<Mutex<Vec<Op>>>,
    follows_written: Arc<watch::Sender<usize>>,
    on_follows_written: OnWritten,
    state: watch::Receiver<HubState>,
    publish: watch::Sender<HubState>,
    /// Resolve once the worker of each Hub started by [`World::start`]
    /// has let the catalog go.
    stopped: Mutex<Vec<oneshot::Receiver<()>>>,
}

impl World {
    fn new() -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let data = TempDir::new().unwrap();
        let catalog = runtime.block_on(async {
            InstalledCatalog::prepare(data.path())
                .unwrap()
                .finish_open()
                .await
                .unwrap()
        });
        let (publish, state) = watch::channel(HubState::LOADING);
        Self {
            runtime,
            data,
            catalog: Some(catalog),
            holds: Arc::default(),
            fails: Arc::default(),
            uncertain: Arc::default(),
            follows_written: Arc::default(),
            on_follows_written: Arc::default(),
            state,
            publish,
            stopped: Mutex::default(),
        }
    }

    fn catalog(&self) -> Arc<InstalledCatalog> {
        Arc::clone(self.catalog.as_ref().unwrap())
    }

    fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.runtime.block_on(async {
            tokio::time::timeout(DEADLINE, future)
                .await
                .expect("finishes in time")
        })
    }

    fn fake(&self, replies: Vec<Reply>) -> Fake {
        self.runtime.block_on(Fake::start(replies))
    }

    fn store(&self, settings: HubSettings) {
        let _ = self
            .block_on(self.catalog().save_hub_settings(StoredHub::new(settings)))
            .unwrap();
    }

    /// The settings record on disk.
    fn stored(&self) -> Option<StoredHub> {
        self.block_on(self.catalog().load_hub_settings()).unwrap()
    }

    fn stored_host(&self) -> Option<String> {
        self.stored()
            .map(|stored| stored.settings().address().host().to_owned())
    }

    /// Holds the next `op` of the store until [`Self::release`].
    fn hold(&self, op: Op) -> Held {
        let (entered, entered_rx) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        self.holds.lock().unwrap().push((op, entered, release_rx));
        Held {
            entered: entered_rx,
            release,
        }
    }

    /// Fails the next `op` of the store.
    fn fail(&self, op: Op) {
        self.fails.lock().unwrap().push(op);
    }

    /// Makes the next `op` of the store, a write, succeed with its
    /// durability uncertain.
    fn uncertain(&self, op: Op) {
        self.uncertain.lock().unwrap().push(op);
    }

    /// Waits until the held operation has begun.
    fn entered(&self, held: &mut Held) {
        self.block_on(&mut held.entered).unwrap();
    }

    /// Starts a Hub without waiting for it to read its settings. Its
    /// worker runs on the catalog's runtime, as in the Guide.
    fn start(&self, client: HubClient) -> Hub {
        let (signal, stopped) = oneshot::channel();
        let hub = self.start_with(self.runtime.handle(), client, DropSignal(Some(signal)));
        self.stopped.lock().unwrap().push(stopped);
        hub
    }

    /// Starts a Hub whose worker runs on `runtime`, which the test drives,
    /// and so ends the worker of a Hub it stopped.
    fn start_on(&self, runtime: &Handle, client: HubClient) -> Hub {
        self.start_with(runtime, client, DropSignal(None))
    }

    /// Stops `hub` and starts the next run's.
    fn restart(&self, hub: Hub) -> Hub {
        drop(hub);
        self.hub()
    }

    /// Starts a Hub on the catalog's runtime, and what resolves once its
    /// worker has let the catalog go.
    fn start_watched(&self) -> (Hub, oneshot::Receiver<()>) {
        let (signal, dropped) = oneshot::channel();
        let hub = self.start_with(
            self.runtime.handle(),
            HubClient::new().unwrap(),
            DropSignal(Some(signal)),
        );
        (hub, dropped)
    }

    /// Every Hub starts here, once the worker of each one started before
    /// it by [`Self::start`] has ended: a worker publishes its last
    /// state as it ends, on the channel the next Hub publishes on too. A
    /// window of the host counts as active, as the history driver would say
    /// in the Guide.
    fn start_with(&self, runtime: &Handle, client: HubClient, dropped: DropSignal) -> Hub {
        let stopped = std::mem::take(&mut *self.stopped.lock().unwrap());
        for stopped in stopped {
            let _ = self.block_on(stopped);
        }
        let store = HeldStore {
            catalog: self.catalog(),
            holds: Arc::clone(&self.holds),
            fails: Arc::clone(&self.fails),
            uncertain: Arc::clone(&self.uncertain),
            follows_written: Arc::clone(&self.follows_written),
            on_follows_written: Arc::clone(&self.on_follows_written),
            _dropped: dropped,
        };
        let hub = Hub::with(store, self.publish.clone(), runtime, client).unwrap();
        hub.hosts_active(true);
        hub
    }

    /// A Hub that has read its settings.
    fn hub(&self) -> Hub {
        self.hub_with(HubClient::new().unwrap())
    }

    fn hub_with(&self, client: HubClient) -> Hub {
        let hub = self.start(client);
        self.settle(&hub);
        hub
    }

    /// Waits until everything queued so far has run.
    fn settle(&self, hub: &Hub) {
        self.block_on(hub.settled());
    }

    /// Both fields filled in on a sheet showing the current state.
    fn draft(&self, address: &str, token: &str) -> HubDraft {
        let state = self.state.borrow();
        HubDraft::filled(state.saved().map(SavedHub::address), address, token)
    }

    /// A Save pressed on a sheet showing the current state.
    fn save(&self, hub: &Hub, address: &str, token: &str) -> Result<Durability, HubSaveError> {
        let press = hub.begin_save(self.revision()).unwrap();
        self.block_on(hub.save(press, self.draft(address, token)))
            .expect("the Hub runs")
    }

    fn remove(&self, hub: &Hub) {
        let removed = self
            .block_on(hub.remove(self.revision()))
            .expect("the Hub runs");
        assert_eq!(removed, Ok(Durability::Durable));
    }

    fn status(&self) -> HubStatus {
        self.state.borrow().status()
    }

    /// Waits until the published status satisfies `until`.
    fn wait_for(&self, until: impl Fn(HubStatus) -> bool) -> HubState {
        let mut state = self.state.clone();
        self.block_on(async move {
            state
                .wait_for(|state| until(state.status()))
                .await
                .unwrap()
                .clone()
        })
    }

    /// Waits for the owner to publish `activity`. A request can reach the
    /// fake inside the locked step that starts it, before that step
    /// publishes, so a state read the moment it arrives may be older.
    fn wait_for_activity(&self, activity: HubActivity) {
        let mut state = self.state.clone();
        self.block_on(async move {
            state
                .wait_for(|state| state.activity() == activity)
                .await
                .map(|_| ())
        })
        .unwrap();
    }

    fn revision(&self) -> HubRevision {
        self.state.borrow().revision()
    }

    fn private_file(&self) -> std::path::PathBuf {
        Path::new(self.data.path())
            .join("private-v1")
            .join("hub-v1.json")
    }
}

#[test]
fn start_up_reads_the_settings_and_checks_once_only_when_asked() {
    let world = World::new();
    let hub = world.hub();
    assert_eq!(world.status(), HubStatus::Off);
    let loaded = world.revision();
    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Off, "nothing to check");
    drop(hub);

    let fake = world.fake(vec![Reply::Now(connected()), Reply::Now(refused())]);
    world.store(fake.settings());
    let hub = world.hub();
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Unchecked);
    let saved = state.saved().expect("a saved Hub");
    assert_eq!(saved.address().host(), fake.host());
    assert!(saved.contact_age().is_none());
    assert!(fake.requests().is_empty(), "start-up asks nothing");

    hub.check_at_start_up();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Connected);
    assert!(world.state.borrow().contact_age().is_some());
    hub.check_at_start_up();
    world.settle(&hub);
    assert_eq!(
        fake.requests().len(),
        1,
        "a checked Hub is not checked again"
    );

    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert!(
        world.state.borrow().contact_age().is_some(),
        "the last contact stays known"
    );
    assert_eq!(world.revision(), loaded, "a check changes no settings");
}

#[test]
fn a_save_stores_only_what_the_hub_accepted() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(refused()), Reply::Now(connected())]);
    let hub = world.hub();
    let loaded = world.revision();

    assert_eq!(
        world.save(&hub, "", TOKEN),
        Err(HubSaveError::Draft(HubDraftError::AddressRequired))
    );
    assert_eq!(
        world.save(&hub, "http://hub.example.invalid", TOKEN),
        Err(HubSaveError::Draft(HubDraftError::AddressInsecure))
    );
    assert!(fake.requests().is_empty(), "a refused draft asks nothing");

    assert_eq!(
        world.save(&hub, fake.address(), TOKEN),
        Err(HubSaveError::Check(HubError::Refused))
    );
    assert!(!world.private_file().exists());
    assert_eq!(world.status(), HubStatus::Off);
    assert_eq!(world.revision(), loaded);

    assert_eq!(
        world.save(&hub, fake.address(), TOKEN),
        Ok(Durability::Durable)
    );
    assert_eq!(fake.requests().len(), 2);
    assert_eq!(world.status(), HubStatus::Connected);
    assert_eq!(world.stored_host().as_deref(), Some(fake.host()));
    assert_ne!(
        world.revision(),
        loaded,
        "a Save's commit is a new revision"
    );

    let other = world.fake(vec![Reply::Now(connected())]);
    assert_eq!(
        world.save(&hub, other.address(), ""),
        Err(HubSaveError::Draft(HubDraftError::TokenForNewAddress)),
        "the saved token is not sent to a new address"
    );
    assert!(other.requests().is_empty());
}

/// A timer that fires while the settings are still being read still checks
/// a saved Hub once they are.
#[test]
fn a_start_up_check_waits_for_the_settings() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(connected())]);
    world.store(fake.settings());
    let mut load = world.hold(Op::Load);
    let hub = world.start(HubClient::new().unwrap());
    world.entered(&mut load);
    assert_eq!(world.status(), HubStatus::Loading);
    hub.check_at_start_up();
    load.release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(world.status(), HubStatus::Connected);
}

/// A start-up check that comes while Test runs waits behind nothing: Test
/// checks the settings, and one request goes out.
#[test]
fn a_start_up_check_during_a_test_asks_nothing_more() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(connected(), held),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.test();
    world.block_on(fake.received(1));
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    hub.check_at_start_up();
    assert_eq!(
        hub.sides.shared.model().pending,
        1,
        "nothing is queued behind the Test"
    );
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(world.status(), HubStatus::Connected);
}

/// Two start-up checks asked for while the settings are read make one
/// request: the second finds them checked when its turn comes.
#[test]
fn two_start_up_checks_during_the_read_make_one_request() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(connected()), Reply::Now(connected())]);
    world.store(fake.settings());
    let mut load = world.hold(Op::Load);
    let hub = world.start(HubClient::new().unwrap());
    world.entered(&mut load);
    hub.check_at_start_up();
    hub.check_at_start_up();
    load.release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(world.status(), HubStatus::Connected);
}

/// After any press, the start-up check asks nothing: here a Save the new
/// Hub refused leaves the saved one as it was.
#[test]
fn a_press_ends_the_start_up_check_for_the_run() {
    let world = World::new();
    let saved = world.fake(vec![Reply::Now(connected())]);
    world.store(saved.settings());
    let hub = world.hub();
    let other = world.fake(vec![Reply::Now(refused())]);
    assert_eq!(
        world.save(&hub, other.address(), TOKEN),
        Err(HubSaveError::Check(HubError::Refused))
    );
    hub.check_at_start_up();
    world.settle(&hub);
    assert!(saved.requests().is_empty());
    assert_eq!(world.status(), HubStatus::Unchecked);
    assert_eq!(world.stored_host().as_deref(), Some(saved.host()));
    drop(hub);

    // A Save pressed, its draft never sent, while the start-up check waits
    // for the settings to be read.
    let mut load = world.hold(Op::Load);
    let hub = world.start(HubClient::new().unwrap());
    world.entered(&mut load);
    hub.check_at_start_up();
    let _abandoned = hub.begin_save(world.revision()).unwrap();
    load.release.send(()).unwrap();
    world.settle(&hub);
    assert!(saved.requests().is_empty(), "the press came first");
}

/// From the press of Remove, nothing is sent with the settings it removes:
/// not a start-up check queued before it, not a Test or a start-up check
/// pressed while the unlink is held.
#[test]
fn a_removal_sends_nothing_with_the_settings_it_removes() {
    let world = World::new();
    let fake = world.fake(vec![Reply::Now(connected())]);
    world.store(fake.settings());
    let mut load = world.hold(Op::Load);
    let hub = world.start(HubClient::new().unwrap());
    world.entered(&mut load);
    hub.check_at_start_up();
    // The revision the settings get once they are read.
    let removed = hub.remove(HubRevision(1));
    load.release.send(()).unwrap();
    assert_eq!(world.block_on(removed), Some(Ok(Durability::Durable)));
    world.settle(&hub);
    assert!(fake.requests().is_empty());
    assert_eq!(world.status(), HubStatus::Off);

    world.store(fake.settings());
    let hub = world.restart(hub);
    let shown = world.revision();
    let mut unlink = world.hold(Op::Remove);
    let removed = hub.remove(world.revision());
    assert_eq!(world.status(), HubStatus::Removing, "at the press");
    world.entered(&mut unlink);
    hub.test();
    hub.check_at_start_up();
    let press = hub.begin_save(shown).unwrap();
    let save = hub.save(press, world.draft("", "new-token"));
    unlink.release.send(()).unwrap();
    assert_eq!(world.block_on(removed), Some(Ok(Durability::Durable)));
    assert_eq!(
        world.block_on(save),
        Some(Err(HubSaveError::Changed)),
        "a blank field cannot mean removed settings"
    );
    world.settle(&hub);
    assert!(fake.requests().is_empty());
    assert_eq!(world.status(), HubStatus::Off);
    assert_ne!(
        world.revision(),
        shown,
        "a Remove's commit is a new revision"
    );
}

/// A Remove is confirmed for the Hub its sheet showed. One saved by a write
/// that had begun at the press stays.
#[test]
fn a_removal_leaves_a_hub_saved_after_it_was_confirmed() {
    let world = World::new();
    let shown = world.fake(vec![]);
    world.store(shown.settings());
    let hub = world.hub();
    let other = world.fake(vec![Reply::Now(connected())]);
    let mut write = world.hold(Op::Save);
    let confirmed = world.revision();
    let saved = hub.save(
        hub.begin_save(confirmed).unwrap(),
        world.draft(other.address(), TOKEN),
    );
    world.entered(&mut write);
    let removed = hub.remove(confirmed);
    write.release.send(()).unwrap();
    assert_eq!(world.block_on(saved), Some(Err(HubSaveError::Superseded)));
    assert_eq!(world.block_on(removed), Some(Err(HubRemoveError::Changed)));
    assert_eq!(world.stored_host().as_deref(), Some(other.host()));
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Connected);
    assert_eq!(state.saved().unwrap().address().host(), other.host());

    // Confirmed for that one, twice: the second finds it gone.
    let (first, second) = (hub.remove(world.revision()), hub.remove(world.revision()));
    assert_eq!(world.block_on(first), Some(Ok(Durability::Durable)));
    assert_eq!(world.block_on(second), Some(Ok(Durability::Durable)));
    assert_eq!(world.stored_host(), None);
}

/// Remove, then Save of a complete draft while the unlink is held: the
/// Save was pressed last, so its settings are stored and shown.
#[test]
fn a_save_pressed_after_a_removal_is_stored() {
    let world = World::new();
    let old = world.fake(vec![]);
    world.store(old.settings());
    let hub = world.hub();
    let mut unlink = world.hold(Op::Remove);
    let removed = hub.remove(world.revision());
    world.entered(&mut unlink);
    let new = world.fake(vec![Reply::Now(connected())]);
    let press = hub.begin_save(world.revision()).unwrap();
    let save = hub.save(press, world.draft(new.address(), TOKEN));
    unlink.release.send(()).unwrap();
    assert_eq!(world.block_on(removed), Some(Ok(Durability::Durable)));
    assert_eq!(world.block_on(save), Some(Ok(Durability::Durable)));
    assert_eq!(world.stored_host().as_deref(), Some(new.host()));
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Connected);
    assert_eq!(state.saved().unwrap().address().host(), new.host());
    assert!(old.requests().is_empty());
}

/// A write that has begun finishes; the Save pressed after it then runs
/// and replaces it, and the first sheet hears it was replaced.
#[test]
fn a_newer_save_replaces_a_write_in_progress() {
    let world = World::new();
    let hub = world.hub();
    let first = world.fake(vec![Reply::Now(connected())]);
    let second = world.fake(vec![Reply::Now(connected())]);
    let mut write = world.hold(Op::Save);
    let save_first = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(first.address(), TOKEN),
    );
    world.entered(&mut write);
    let save_second = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(second.address(), TOKEN),
    );
    write.release.send(()).unwrap();
    assert_eq!(
        world.block_on(save_first),
        Some(Err(HubSaveError::Superseded))
    );
    assert_eq!(world.block_on(save_second), Some(Ok(Durability::Durable)));
    assert_eq!(world.stored_host().as_deref(), Some(second.host()));
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Connected);
    assert_eq!(state.saved().unwrap().address().host(), second.host());
}

/// A Test's refusal that arrives after a Save press is not published, even
/// when the Save then fails.
#[test]
fn a_check_ended_by_a_press_publishes_nothing() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![Reply::Held(refused(), held)]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.test();
    world.block_on(fake.received(1));
    world.wait_for(|status| matches!(status, HubStatus::Checking(_)));
    let press = hub.begin_save(world.revision()).unwrap();
    assert_eq!(world.status(), HubStatus::Unchecked, "at the press");
    let _ = release.send(());
    let saved = hub.save(press, world.draft("http://hub.example.invalid", TOKEN));
    assert_eq!(
        world.block_on(saved),
        Some(Err(HubSaveError::Draft(HubDraftError::AddressInsecure)))
    );
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Unchecked);
}

/// A Save press ends a check that would wait out its whole timeout.
#[test]
fn a_check_that_never_answers_is_ended_by_a_save_press() {
    let world = World::new();
    let silent = world.fake(vec![Reply::Never]);
    world.store(silent.settings());
    let hub = world.hub();
    hub.test();
    world.block_on(silent.received(1));
    let press = hub.begin_save(world.revision()).unwrap();
    assert!(!matches!(world.status(), HubStatus::Checking(_)));
    let other = world.fake(vec![Reply::Now(connected())]);
    let started = std::time::Instant::now();
    let saved = hub.save(press, world.draft(other.address(), TOKEN));
    assert_eq!(world.block_on(saved), Some(Ok(Durability::Durable)));
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(silent.requests().len(), 1);
}

/// A check that completes after a change describes settings that are gone.
#[test]
fn a_completion_from_before_a_change_changes_nothing() {
    let world = World::new();
    let (release_test, held_test) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(refused(), held_test),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();

    // A token replaced while a check of the old one is in flight.
    hub.test();
    world.block_on(fake.received(1));
    world.wait_for(|status| matches!(status, HubStatus::Checking(_)));
    assert_eq!(world.save(&hub, "", "new-token"), Ok(Durability::Durable));
    assert_eq!(world.status(), HubStatus::Connected);
    let _ = release_test.send(());
    world.settle(&hub);
    assert_eq!(
        world.status(),
        HubStatus::Connected,
        "the old token's refusal"
    );

    // A Hub removed while it is checked.
    let (release_test, held_test) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Now(connected()),
        Reply::Held(connected(), held_test),
    ]);
    world.store(fake.settings());
    let hub = world.restart(hub);
    hub.test();
    world.settle(&hub);
    assert!(world.state.borrow().contact_age().is_some());
    hub.test();
    world.block_on(fake.received(2));
    world.remove(&hub);
    assert_eq!(world.status(), HubStatus::Off);
    let _ = release_test.send(());
    world.settle(&hub);
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Off, "a removed Hub's answer");
    assert!(state.saved().is_none() && state.contact_age().is_none());

    // A Save ended by a Remove sends nothing afterwards and writes nothing.
    let (release_save, held_save) = oneshot::channel();
    let fake = world.fake(vec![Reply::Held(connected(), held_save)]);
    let save = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(fake.address(), TOKEN),
    );
    world.block_on(fake.received(1));
    world.wait_for_activity(HubActivity::Checking(HubChecking::New));
    world.remove(&hub);
    let _ = release_save.send(());
    assert_eq!(world.block_on(save), Some(Err(HubSaveError::Superseded)));
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1);
    assert!(!world.private_file().exists());
    assert_eq!(world.status(), HubStatus::Off);
}

/// A blank field means the saved settings the sheet showed at the press.
#[test]
fn a_save_is_bound_to_the_settings_its_sheet_showed() {
    let world = World::new();
    let shown = world.fake(vec![Reply::Now(connected())]);
    world.store(shown.settings());
    let hub = world.hub();
    let revision = world.revision();

    // An earlier Save of Hub B still checking at the press is replaced, and
    // the new token goes to the Hub the sheet showed.
    let (release, held) = oneshot::channel();
    let earlier = world.fake(vec![Reply::Held(connected(), held)]);
    let first = hub.save(
        hub.begin_save(revision).unwrap(),
        world.draft(earlier.address(), TOKEN),
    );
    world.block_on(earlier.received(1));
    let pressed = hub.begin_save(revision).unwrap();
    let _ = release.send(());
    assert_eq!(
        world.block_on(first),
        Some(Err(HubSaveError::Superseded)),
        "the later press replaced it"
    );
    assert_eq!(world.stored_host().as_deref(), Some(shown.host()));
    let saved = hub.save(pressed, world.draft("", "new-token"));
    assert_eq!(world.block_on(saved), Some(Ok(Durability::Durable)));
    let sent = shown.requests();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("Bearer new-token"));
    assert_eq!(earlier.requests().len(), 1, "nothing more went to B");

    // A sheet that still shows the old address after the saved one changed:
    // its blank address is refused before any request.
    let stale = world.revision();
    let changed = world.fake(vec![Reply::Now(connected())]);
    assert_eq!(
        world.save(&hub, changed.address(), TOKEN),
        Ok(Durability::Durable)
    );
    let saved = hub.save(
        hub.begin_save(stale).unwrap(),
        world.draft("", "newer-token"),
    );
    assert_eq!(world.block_on(saved), Some(Err(HubSaveError::Changed)));
    let saved = hub.save(
        hub.begin_save(stale).unwrap(),
        world.draft(shown.address(), ""),
    );
    assert_eq!(world.block_on(saved), Some(Err(HubSaveError::Changed)));
    world.settle(&hub);
    assert_eq!(shown.requests().len(), 1);
    assert_eq!(changed.requests().len(), 1);
    assert_eq!(world.stored_host().as_deref(), Some(changed.host()));
}

/// A Save whose press is no longer the newest when its turn comes asks
/// nothing.
#[test]
fn a_save_pressed_before_another_press_asks_nothing() {
    let world = World::new();
    let hub = world.hub();
    let fake = world.fake(vec![Reply::Now(connected())]);
    let first = hub.begin_save(world.revision()).unwrap();
    let removed = hub.remove(world.revision());
    let saved = hub.save(first, world.draft(fake.address(), TOKEN));
    assert_eq!(world.block_on(removed), Some(Ok(Durability::Durable)));
    assert_eq!(world.block_on(saved), Some(Err(HubSaveError::Superseded)));
    world.settle(&hub);
    assert!(fake.requests().is_empty());
    assert!(!world.private_file().exists());
}

/// A write that fails changes nothing that is shown.
#[test]
fn a_failed_write_keeps_the_saved_hub() {
    let world = World::new();
    let saved = world.fake(vec![Reply::Now(connected())]);
    world.store(saved.settings());
    let hub = world.hub();
    let revision = world.revision();
    world.fail(Op::Remove);
    assert_eq!(
        world.block_on(hub.remove(world.revision())),
        Some(Err(HubRemoveError::Storage(HubSettingsUnavailable)))
    );
    assert_eq!(world.status(), HubStatus::Unchecked, "no longer removing");
    assert_eq!(world.revision(), revision);
    assert_eq!(world.stored_host().as_deref(), Some(saved.host()));

    let other = world.fake(vec![Reply::Now(connected())]);
    world.fail(Op::Save);
    assert_eq!(
        world.save(&hub, other.address(), TOKEN),
        Err(HubSaveError::Storage(HubSettingsUnavailable))
    );
    let state = world.state.borrow().clone();
    assert_eq!(state.saved().unwrap().address().host(), saved.host());
    assert_eq!(state.revision(), revision);

    hub.test();
    world.settle(&hub);
    assert_eq!(
        saved.requests().len(),
        1,
        "the saved Hub is still the one checked"
    );
}

/// Save A, then Save B while A is checking: B was pressed last, so B is
/// stored and A is not.
#[test]
fn the_later_of_two_saves_wins() {
    let world = World::new();
    let hub = world.hub();
    let (release, held) = oneshot::channel();
    let first = world.fake(vec![Reply::Held(connected(), held)]);
    let second = world.fake(vec![Reply::Now(connected())]);
    let save_first = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(first.address(), TOKEN),
    );
    world.block_on(first.received(1));
    assert_eq!(
        world.save(&hub, second.address(), TOKEN),
        Ok(Durability::Durable)
    );
    let _ = release.send(());
    assert_eq!(
        world.block_on(save_first),
        Some(Err(HubSaveError::Superseded))
    );
    assert_eq!(world.stored_host().as_deref(), Some(second.host()));
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Connected);
    assert_eq!(state.saved().unwrap().address().host(), second.host());
    assert_eq!(first.requests().len(), 1);
}

/// One check at a time: Test does nothing while one runs.
#[test]
fn ten_presses_of_test_make_one_request() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(connected(), held),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    for _ in 0..10 {
        hub.test();
    }
    world.block_on(fake.received(1));
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(world.status(), HubStatus::Connected);
}

/// Test and the start-up check do nothing while a Save checks.
#[test]
fn test_during_a_saves_check_does_nothing() {
    let world = World::new();
    let hub = world.hub();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Held(connected(), held),
        Reply::Now(connected()),
    ]);
    let save = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(fake.address(), TOKEN),
    );
    world.block_on(fake.received(1));
    world.wait_for(|status| matches!(status, HubStatus::Checking(_)));
    hub.test();
    hub.check_at_start_up();
    release.send(()).unwrap();
    assert_eq!(world.block_on(save), Some(Ok(Durability::Durable)));
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 1, "the Save's check alone");
    assert_eq!(world.status(), HubStatus::Connected);
}

/// Runs `future` on `runtime`, within the deadline.
fn drive<T>(runtime: &Runtime, future: impl Future<Output = T>) -> T {
    runtime.block_on(async {
        tokio::time::timeout(DEADLINE, future)
            .await
            .expect("finishes in time")
    })
}

/// A check asked for before a press, and not begun when the press came,
/// never runs: not before a Remove, not in front of a Save. Nor does one
/// asked for after a Save press once that Save's draft is queued.
#[test]
fn a_check_asked_for_before_a_press_does_not_run() {
    let world = World::new();
    let saved = world.fake(vec![Reply::Now(connected())]);
    world.store(saved.settings());
    // The worker runs only while this runtime is driven, so a check stays
    // queued until then.
    let worker = Builder::new_current_thread().enable_all().build().unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    hub.test();
    let removed = hub.remove(world.revision());
    assert_eq!(drive(&worker, removed), Some(Ok(Durability::Durable)));
    drive(&worker, hub.settled());
    assert!(
        saved.requests().is_empty(),
        "nothing went with removed settings"
    );
    drop(hub);

    world.store(saved.settings());
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    let other = world.fake(vec![Reply::Now(connected())]);
    hub.test();
    let press = hub.begin_save(world.revision()).unwrap();
    let save = hub.save(press, world.draft(other.address(), TOKEN));
    assert_eq!(drive(&worker, save), Some(Ok(Durability::Durable)));
    assert!(
        saved.requests().is_empty(),
        "nothing ran in front of the Save"
    );
    assert_eq!(other.requests().len(), 1);
    drop(hub);

    // A Save pressed whose draft never comes still ends the Test before it.
    world.store(saved.settings());
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    hub.test();
    let _abandoned = hub.begin_save(world.revision()).unwrap();
    drive(&worker, hub.settled());
    assert!(saved.requests().is_empty(), "the press came first");
    drop(hub);

    // Test pressed after a Save press and before its draft: once the draft
    // is queued, the check waiting in front of it does not start.
    world.store(saved.settings());
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    let third = world.fake(vec![Reply::Now(connected())]);
    let press = hub.begin_save(world.revision()).unwrap();
    hub.test();
    let save = hub.save(press, world.draft(third.address(), TOKEN));
    assert_eq!(drive(&worker, save), Some(Ok(Durability::Durable)));
    assert!(saved.requests().is_empty(), "no check in front of the Save");
    assert_eq!(third.requests().len(), 1);
}

/// The worker holds the catalog and runs on the runtime it is given, so
/// dropping the Hub and that runtime leaves nothing holding the catalog,
/// even while a check waits for an answer.
#[test]
fn a_stopped_hub_holds_no_catalog_while_a_check_waits() {
    let world = World::new();
    let silent = world.fake(vec![Reply::Never]);
    world.store(silent.settings());
    let alone = Arc::strong_count(world.catalog.as_ref().unwrap());
    let worker = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    worker.block_on(hub.settled());
    hub.test();
    world.block_on(silent.received(1));
    world.wait_for(|status| matches!(status, HubStatus::Checking(_)));
    assert!(Arc::strong_count(world.catalog.as_ref().unwrap()) > alone);
    drop(hub);
    // The check ended with the Hub's runtime, which is not a failure.
    let state = world.wait_for(|status| !matches!(status, HubStatus::Checking(_)));
    assert_eq!(state.status(), HubStatus::Unchecked);
    drop(worker);
    assert_eq!(Arc::strong_count(world.catalog.as_ref().unwrap()), alone);
}

/// Dropping the Hub ends its worker though the catalog's runtime lives on,
/// so nothing of the Hub holds the catalog afterwards.
#[test]
fn a_dropped_hub_lets_the_catalog_go_on_a_runtime_that_lives_on() {
    let world = World::new();
    let fake = world.fake(vec![]);
    world.store(fake.settings());
    let alone = Arc::strong_count(world.catalog.as_ref().unwrap());
    let (hub, dropped) = world.start_watched();
    world.settle(&hub);
    assert!(Arc::strong_count(world.catalog.as_ref().unwrap()) > alone);
    drop(hub);
    world.block_on(dropped).unwrap();
    assert_eq!(Arc::strong_count(world.catalog.as_ref().unwrap()), alone);
}

/// When the runtime the worker runs on stops mid-command, every Save and
/// Remove waiting on it hears that the Hub stopped.
#[test]
fn presses_waiting_on_a_stopped_worker_resolve() {
    let world = World::new();
    let hub_address = world.fake(vec![Reply::Now(connected())]);
    let worker = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    worker.block_on(hub.settled());
    let mut write = world.hold(Op::Save);
    let save = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(hub_address.address(), TOKEN),
    );
    world.entered(&mut write);
    let removed = hub.remove(world.revision());
    drop(worker);
    assert_eq!(world.block_on(save), None);
    assert_eq!(world.block_on(removed), None);
    assert!(hub.begin_save(world.revision()).is_none());
    assert!(!world.private_file().exists());
}

/// Dropping the runtime the worker runs on, while the Hub lives and a
/// request waits for its answer, leaves nothing holding the catalog at once.
#[test]
fn a_stopped_worker_holds_no_catalog_while_its_request_waits() {
    let world = World::new();
    let silent = world.fake(vec![Reply::Never]);
    world.store(silent.settings());
    let alone = Arc::strong_count(world.catalog.as_ref().unwrap());
    let worker = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    worker.block_on(hub.settled());
    hub.test();
    world.block_on(silent.received(1));
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    drop(worker);
    assert_eq!(Arc::strong_count(world.catalog.as_ref().unwrap()), alone);
    // The worker's end ended its request and left no activity published.
    assert_eq!(world.state.borrow().activity(), HubActivity::Idle);
    assert_eq!(world.status(), HubStatus::Unchecked);
    drop(hub);
}

/// Once the worker has stopped, a press changes nothing: it publishes no
/// "removing", counts no command and resolves `None`.
#[test]
fn a_stopped_worker_changes_nothing() {
    let world = World::new();
    let fake = world.fake(vec![]);
    world.store(fake.settings());
    let worker = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    worker.block_on(hub.settled());
    drop(worker);
    let mut seen = world.state.clone();
    let before = seen.borrow_and_update().clone();
    assert_eq!(world.block_on(hub.remove(world.revision())), None);
    assert!(
        hub.begin_save(before.revision()).is_none(),
        "no Save can run"
    );
    hub.test();
    hub.check_at_start_up();
    assert!(!seen.has_changed().unwrap(), "nothing was published");
    assert_eq!(world.status(), HubStatus::Unchecked);
    assert!(fake.requests().is_empty());
    assert!(world.private_file().exists());
}

/// Test pressed between a Save press and its draft: the request to the old
/// Hub ends when the Save is queued, and the Save is not held up by it.
#[test]
fn a_test_between_a_save_press_and_its_draft_does_not_hold_up_the_save() {
    let world = World::new();
    let silent = world.fake(vec![Reply::Never]);
    world.store(silent.settings());
    let hub = world.hub();
    let press = hub.begin_save(world.revision()).unwrap();
    hub.test();
    world.block_on(silent.received(1));
    let new = world.fake(vec![Reply::Now(connected())]);
    let started = std::time::Instant::now();
    let saved = hub.save(press, world.draft(new.address(), TOKEN));
    assert_eq!(world.block_on(saved), Some(Ok(Durability::Durable)));
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(world.stored_host().as_deref(), Some(new.host()));
    assert_eq!(world.status(), HubStatus::Connected);
}

/// After a press, the start-up check queues nothing, so it cannot swallow
/// a Test pressed meanwhile.
#[test]
fn a_start_up_check_after_a_press_leaves_test_alone() {
    let world = World::new();
    let saved = world.fake(vec![
        Reply::Now(connected()),
        Reply::Now(connected()),
        Reply::Now(connected()),
    ]);
    world.store(saved.settings());
    // The worker runs only while this runtime is driven, so whatever the
    // start-up check queued is still queued when Test is pressed.
    let worker = Builder::new_current_thread().enable_all().build().unwrap();
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    let refused = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft("http://hub.example.invalid", TOKEN),
    );
    assert_eq!(
        drive(&worker, refused),
        Some(Err(HubSaveError::Draft(HubDraftError::AddressInsecure)))
    );
    hub.check_at_start_up();
    hub.test();
    drive(&worker, hub.settled());
    assert_eq!(saved.requests().len(), 1, "Test ran");
    drop(hub);

    // Nor once the settings were checked.
    let hub = world.start_on(worker.handle(), HubClient::new().unwrap());
    drive(&worker, hub.settled());
    hub.test();
    drive(&worker, hub.settled());
    assert_eq!(world.status(), HubStatus::Connected);
    hub.check_at_start_up();
    hub.test();
    drive(&worker, hub.settled());
    assert_eq!(saved.requests().len(), 3, "the second Test ran");
    assert_eq!(world.status(), HubStatus::Connected);
}

/// The revision moves only when the saved settings differ, and a Save of
/// the saved settings that the Hub refuses is that Hub's check.
#[test]
fn the_revision_moves_only_when_the_settings_change() {
    let world = World::new();
    let hub = world.hub();
    let nothing = world.revision();
    world.remove(&hub);
    assert_eq!(world.revision(), nothing, "a Remove of nothing");
    drop(hub);

    let fake = world.fake(vec![
        Reply::Now(connected()),
        Reply::Now(connected()),
        Reply::Now(refused()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.test();
    world.settle(&hub);
    let saved = world.revision();
    assert_eq!(
        world.save(&hub, fake.address(), TOKEN),
        Ok(Durability::Durable)
    );
    assert_eq!(world.revision(), saved, "a Save of the same settings");
    assert_eq!(
        world.save(&hub, fake.address(), TOKEN),
        Err(HubSaveError::Check(HubError::Refused))
    );
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    assert_eq!(world.revision(), saved);
}

/// Panics in each lookup, as a fault inside the request would.
struct PanickingLookup;

impl Resolve for PanickingLookup {
    fn resolve(&self, _: Name) -> Resolving {
        panic!("the lookup failed inside the request");
    }
}

/// A request that panics is a failure of its own, and "checking" clears.
#[test]
fn a_request_that_panics_fails_as_unexpected() {
    let world = World::new();
    world.store(settings("https://hub.example.invalid"));
    let hub = world.hub_with(HubClient::resolving_with(Arc::new(PanickingLookup)));
    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Unexpected));
}

/// A Save whose request the Hub's own stop ends hears that the Hub stopped.
#[test]
fn a_save_ended_by_the_hubs_stop_hears_none() {
    let world = World::new();
    let hub = world.hub();
    let silent = world.fake(vec![Reply::Never]);
    let saved = hub.save(
        hub.begin_save(world.revision()).unwrap(),
        world.draft(silent.address(), TOKEN),
    );
    world.block_on(silent.received(1));
    drop(hub);
    assert_eq!(world.block_on(saved), None);
    assert!(!world.private_file().exists());
}

/// Holds each lookup on a blocking thread until the test ends, as a
/// stalled `getaddrinfo` does.
struct StalledLookup {
    entered: Arc<(Mutex<usize>, Condvar)>,
    release: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl Resolve for StalledLookup {
    fn resolve(&self, _: Name) -> Resolving {
        let entered = Arc::clone(&self.entered);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let (count, changed) = &*entered;
                *count.lock().unwrap() += 1;
                changed.notify_all();
                let _ = release.lock().unwrap().recv();
            })
            .await?;
            let none: Addrs = Box::new(std::iter::empty::<SocketAddr>());
            Ok(none)
        })
    }
}

/// The Hub's lookups block threads of its own runtime only.
#[test]
fn a_stalled_lookup_never_holds_up_the_catalog() {
    let mut world = World::new();
    world.store(settings("https://hub.example.invalid"));
    world
        .block_on(world.catalog().load_watch_history())
        .unwrap();
    let entered = Arc::new((Mutex::new(0), Condvar::new()));
    let (stall, release) = mpsc::channel();
    let hub = world.hub_with(HubClient::resolving_with(Arc::new(StalledLookup {
        entered: Arc::clone(&entered),
        release: Arc::new(Mutex::new(release)),
    })));
    for _ in 0..8 {
        hub.test();
    }
    {
        let (count, changed) = &*entered;
        let count = count.lock().unwrap();
        let (count, timeout) = changed
            .wait_timeout_while(count, DEADLINE, |count| *count < 1)
            .unwrap();
        assert!(!timeout.timed_out(), "the lookup is stalled: {count}");
    }

    let catalog = world.catalog();
    assert!(world.block_on(catalog.saved_source_locations()).is_ok());
    assert!(world.block_on(catalog.clear_watch_history()).is_ok());
    assert_eq!(*entered.0.lock().unwrap(), 1, "one check at a time");

    let (dropped, done) = mpsc::channel();
    let runtime = std::mem::replace(
        &mut world.runtime,
        Builder::new_current_thread().build().unwrap(),
    );
    let catalog = world.catalog.take();
    std::thread::spawn(move || {
        drop(hub);
        drop(catalog);
        drop(runtime);
        let _ = dropped.send(());
    });
    assert!(
        done.recv_timeout(DEADLINE).is_ok(),
        "the Hub and the catalog drop at once"
    );
    drop(stall);
}

#[test]
fn formatting_shows_neither_the_token_nor_the_host() {
    let world = World::new();
    world.store(settings("https://hub.example.invalid"));
    let hub = world.hub();
    let state = world.state.borrow().clone();
    let mut rendered = format!(
        "{state:?} {:?} {:?} {:?} {:?} {:?}",
        state.setup(),
        state.saved(),
        hub.begin_save(world.revision()).unwrap(),
        HubChecking::Saved,
        HubChecking::New
    );
    for status in [
        HubStatus::Loading,
        HubStatus::Off,
        HubStatus::Unchecked,
        HubStatus::Checking(HubChecking::Saved),
        HubStatus::Checking(HubChecking::New),
        HubStatus::Removing,
        HubStatus::Connected,
    ] {
        rendered.push_str(&format!(" {status:?} {}", status.name()));
    }
    for error in [
        HubError::Unreachable,
        HubError::Refused,
        HubError::Misconfigured,
        HubError::Unexpected,
    ] {
        let status = HubStatus::Failed(error);
        rendered.push_str(&format!(" {status:?} {} {error}", status.name()));
        let save = HubSaveError::Check(error);
        rendered.push_str(&format!(" {save:?} {save}"));
    }
    for save in [
        HubSaveError::Draft(HubDraftError::TokenForNewAddress),
        HubSaveError::Superseded,
        HubSaveError::Changed,
        HubSaveError::Storage(HubSettingsUnavailable),
    ] {
        rendered.push_str(&format!(" {save:?} {save}"));
    }
    assert!(rendered.contains("HubAddress(<private>)"), "{rendered}");
    assert!(!rendered.contains("example"));
    assert!(!rendered.contains(TOKEN));
}

/// A Save whose press is no longer the newest is refused at once and ends
/// nothing: a Test pressed after the newer Save still runs and finishes.
#[test]
fn a_stale_saves_draft_leaves_a_newer_test_alone() {
    let world = World::new();
    let (release, held) = oneshot::channel();
    let fake = world.fake(vec![
        Reply::Now(connected()),
        Reply::Held(connected(), held),
    ]);
    let hub = world.hub();
    let stale = hub.begin_save(world.revision()).unwrap();
    assert_eq!(
        world.save(&hub, fake.address(), TOKEN),
        Ok(Durability::Durable)
    );
    hub.test();
    world.block_on(fake.received(2));
    world.wait_for_activity(HubActivity::Checking(HubChecking::Saved));
    let superseded = hub.save(stale, world.draft(fake.address(), TOKEN));
    assert_eq!(
        world.state.borrow().activity(),
        HubActivity::Checking(HubChecking::Saved),
        "the Test runs on"
    );
    assert_eq!(
        world.block_on(superseded),
        Some(Err(HubSaveError::Superseded))
    );
    release.send(()).unwrap();
    world.settle(&hub);
    assert_eq!(fake.requests().len(), 2);
    assert_eq!(world.status(), HubStatus::Connected);
}

/// A Save of the saved settings is their check, whatever the write then
/// does: an accepted one replaces an earlier refusal though the write fails.
#[test]
fn a_save_of_the_saved_settings_is_their_check_though_the_write_fails() {
    let world = World::new();
    let fake = world.fake(vec![
        Reply::Now(refused()),
        Reply::Now(connected()),
        Reply::Now(refused()),
        Reply::Now(connected()),
    ]);
    world.store(fake.settings());
    let hub = world.hub();
    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    // The check is published in the step that accepts it, before the write.
    let mut write = world.hold(Op::Save);
    let press = hub.begin_save(world.revision()).unwrap();
    let saved = hub.save(press, world.draft("", ""));
    world.entered(&mut write);
    let check = world.state.borrow().saved().map(SavedHub::check);
    assert_eq!(check, Some(HubCheck::Connected));
    write.release.send(()).unwrap();
    assert_eq!(world.block_on(saved), Some(Ok(Durability::Durable)));

    hub.test();
    world.settle(&hub);
    assert_eq!(world.status(), HubStatus::Failed(HubError::Refused));
    world.fail(Op::Save);
    assert!(matches!(
        world.save(&hub, "", ""),
        Err(HubSaveError::Storage(_))
    ));
    let state = world.state.borrow().clone();
    assert_eq!(state.status(), HubStatus::Connected);
    assert!(state.contact_age().is_some());
    assert_eq!(fake.requests().len(), 4);
}

/// Where an address or a Save elsewhere points: one of two Hubs.
#[derive(Clone, Copy, Debug)]
enum At {
    A,
    B,
}

/// One thing that happens before the viewer presses Save.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// Another sheet saves this Hub. First, it is the Hub saved before.
    Saved(At),
    Address(At),
    /// The same origin, written another way.
    AddressAgain(At),
    AddressThatDoesNotParse,
    AddressCleared,
    TokenBegun,
    /// Ends the edit that was begun, with this text.
    Token(&'static str),
}

/// The one rule about a typed token: it goes to the Hub in effect when its
/// edit began, or nowhere. Each Save claims that the sheet showed the settings
/// saved now, so nothing the form knows helps.
#[test]
fn a_typed_token_reaches_only_the_hub_it_was_typed_for() {
    use {At::*, Step::*};
    const FOR_A: &str = "tok-for-a";
    const FOR_B: &str = "tok-for-b";
    let to_a = (Some(FOR_A), None);
    let to_b = (None, Some(FOR_B));
    let nowhere = (None, None);
    let orders: &[(&[Step], _)] = &[
        // The address and the token in either order.
        (&[Address(A), TokenBegun, Token(FOR_A)], to_a),
        (&[TokenBegun, Token(FOR_A), Address(A)], to_a),
        (&[Saved(A), Address(B), TokenBegun, Token(FOR_B)], to_b),
        (&[Saved(A), TokenBegun, Token(FOR_A), Address(B)], nowhere),
        (
            &[Address(A), TokenBegun, Token(FOR_A), Address(B), Address(A)],
            nowhere,
        ),
        // A blank address is the saved Hub.
        (&[Saved(A), TokenBegun, Token(FOR_A)], to_a),
        (
            &[
                Saved(A),
                Address(B),
                TokenBegun,
                Token(FOR_B),
                AddressCleared,
            ],
            nowhere,
        ),
        // The same origin, before and after.
        (&[Saved(A), AddressAgain(A), TokenBegun, Token(FOR_A)], to_a),
        (&[Saved(A), TokenBegun, Token(FOR_A), AddressAgain(A)], to_a),
        // An address that does not parse names no Hub, and nor does clearing
        // it. One typed after it does.
        (
            &[
                Saved(A),
                AddressThatDoesNotParse,
                TokenBegun,
                Token(FOR_B),
                AddressCleared,
            ],
            nowhere,
        ),
        (
            &[
                Saved(A),
                AddressThatDoesNotParse,
                TokenBegun,
                Token(FOR_B),
                Address(B),
            ],
            to_b,
        ),
        (
            &[
                AddressThatDoesNotParse,
                TokenBegun,
                Token(FOR_A),
                AddressCleared,
                Address(A),
            ],
            nowhere,
        ),
        (
            &[
                Saved(A),
                TokenBegun,
                Token(FOR_A),
                AddressThatDoesNotParse,
                AddressCleared,
            ],
            nowhere,
        ),
        // The saved Hub replaced before, during and after the token's edit.
        (&[Saved(A), Saved(B), TokenBegun, Token(FOR_B)], to_b),
        (&[Saved(A), TokenBegun, Saved(B), Token(FOR_A)], nowhere),
        (&[Saved(A), TokenBegun, Token(FOR_A), Saved(B)], nowhere),
        (
            &[Saved(A), TokenBegun, Saved(B), Token(FOR_A), Address(B)],
            nowhere,
        ),
        (
            &[Saved(A), TokenBegun, Saved(B), Token(FOR_A), Address(A)],
            to_a,
        ),
        // The first Hub saved during and after it.
        (&[TokenBegun, Saved(B), Token(FOR_A)], nowhere),
        (&[TokenBegun, Token(FOR_A), Saved(B)], nowhere),
        (&[TokenBegun, Token(FOR_A), Saved(B), Address(A)], to_a),
        // Another edit of a token keeps what it is for.
        (
            &[
                Saved(A),
                TokenBegun,
                Token(FOR_A),
                Saved(B),
                TokenBegun,
                Token(FOR_A),
            ],
            nowhere,
        ),
        (
            &[TokenBegun, Token(FOR_A), Saved(B), TokenBegun, Token(FOR_A)],
            nowhere,
        ),
        // One emptied is gone, and the next is for the Hub there then.
        (
            &[
                Saved(A),
                TokenBegun,
                Token(FOR_A),
                Saved(B),
                TokenBegun,
                Token(""),
                TokenBegun,
                Token(FOR_B),
            ],
            to_b,
        ),
        // The address replaced while the token is typed.
        (&[Saved(A), TokenBegun, Address(B), Token(FOR_A)], nowhere),
        (&[TokenBegun, Address(B), Token(FOR_A)], nowhere),
    ];
    for (steps, expected) in orders {
        let world = World::new();
        let replies = || (0..4).map(|_| Reply::Now(connected())).collect();
        let (a, b) = (world.fake(replies()), world.fake(replies()));
        let address = |at| match at {
            A => a.address().to_owned(),
            B => b.address().to_owned(),
        };
        let hub = world.hub();
        let mut draft = HubDraft::default();
        let mut edit = None;
        for step in *steps {
            let state = world.state.borrow().clone();
            let saved = state.saved().map(SavedHub::address);
            let typed = match *step {
                Saved(at) => {
                    let stored = world.save(&hub, &address(at), TOKEN);
                    assert_eq!(stored, Ok(Durability::Durable));
                    continue;
                }
                TokenBegun => {
                    edit = Some(draft.begin_token(saved));
                    continue;
                }
                Token(text) => {
                    draft.set_token(edit.take().unwrap(), text.to_owned());
                    continue;
                }
                Address(at) => address(at),
                AddressAgain(at) => format!(" {}/ ", address(at).replace("http", "HTTP")),
                AddressThatDoesNotParse => "hub.example.invalid".to_owned(),
                AddressCleared => String::new(),
            };
            draft.set_address(typed, saved);
        }
        let press = hub.begin_save(world.revision()).unwrap();
        world.block_on(hub.save(press, draft)).unwrap().ok();
        let heard = |fake: &Fake| {
            let all = fake.requests().join("\n");
            let mut tokens = [FOR_A, FOR_B]
                .into_iter()
                .filter(|token| all.contains(token));
            (tokens.next(), tokens.next())
        };
        assert_eq!(heard(&a), (expected.0, None), "A after {steps:?}");
        assert_eq!(heard(&b), (expected.1, None), "B after {steps:?}");
    }
}

/// The line under Share watch history never repeats the failure the
/// status line shows, and shows its reason while the status line shows
/// something else, as a check under way.
#[test]
fn the_share_reason_hides_only_behind_the_failure_the_status_shows() {
    use HubActivity::{Checking, Idle};
    use HubCheck::{Connected, Failed};
    use HubError::{Refused, Unreachable};
    let state = |activity, check, reason| HubState {
        setup: crate::HubSetup::Saved(SavedHub {
            address: settings("https://hub.invalid").address().clone(),
            check,
            last_contact: None,
        }),
        activity,
        revision: HubRevision(2),
        permit: None,
        history: None,
        follows: None,
        follows_sync: None,
        sharing: Some(crate::HubSharingStatus {
            sent_at: None,
            read_at: None,
            failed: reason,
            accounted: false,
            device_unknown: false,
        }),
        received: None,
    };
    for (activity, check, reason, shown) in [
        (Idle, Failed(Refused), Some(Refused), None),
        (
            Checking(HubChecking::Saved),
            Failed(Refused),
            Some(Refused),
            Some(Refused),
        ),
        (Idle, Failed(Unreachable), Some(Refused), Some(Refused)),
        (Idle, Connected, Some(Unreachable), Some(Unreachable)),
    ] {
        let state = state(activity, check, reason);
        assert_eq!(
            state.sharing().unwrap().failed(),
            shown,
            "{:?}",
            state.status()
        );
    }
}
