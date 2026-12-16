mod support;

use std::{
    collections::{HashMap, VecDeque},
    io::{self, BufRead, Read},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::stream;
use sparrow_core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, CacheFlushOutcome, CatalogCacheMapping,
    Clock, CoreAdapters, CoreScheduleIntent, PrivateSourceValidators, RefreshOutcome,
    RefreshTrigger, RetryPolicyStore, SnapshotCandidate, SnapshotRevalidation, SnapshotScan,
    SnapshotSource, SnapshotStage, SnapshotStageRequest, SnapshotStore, SourceAccess,
    SourceAccessError, SourceAccessFailure, SourceByteStream, SourceConfiguration,
    SourceConfigurationInput, SourceKind, SourceRequest, SourceResponse, SourceRetryState,
    SourceState, SparrowCore, StoreError, ValidatedStage,
};
use tokio::sync::{Notify, oneshot, watch};

use support::MemorySnapshotStore;

const M3U_V1: &[u8] = b"#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\" group-title=\"News\",Alpha V1\nhttps://media.fixture.invalid/v1\n";
const M3U_V2: &[u8] = b"#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\" group-title=\"News\",Alpha V2\nhttps://media.fixture.invalid/v2\n";
const EPG_V1: &[u8] = br#"<tv><channel id="c1"><display-name>Alpha</display-name></channel><programme channel="c1" start="20260829120000 +0000" stop="20260829130000 +0000"><title>Morning V1</title></programme></tv>"#;
const EPG_V2: &[u8] = br#"<tv><channel id="c1"><display-name>Alpha</display-name></channel><programme channel="c1" start="20260829120000 +0000" stop="20260829130000 +0000"><title>Evening V2</title></programme></tv>"#;

fn utc(timestamp: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(timestamp)
        .expect("RFC 3339 timestamp")
        .with_timezone(&Utc)
}

fn config_with_epg() -> SourceConfiguration {
    SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "https://provider.fixture.invalid/channels.m3u",
        Some("https://provider.fixture.invalid/guide.xml"),
    ))
    .expect("valid source configuration")
}

fn config_m3u_only() -> SourceConfiguration {
    SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "https://provider.fixture.invalid/channels.m3u",
        None::<String>,
    ))
    .expect("valid m3u-only configuration")
}

#[derive(Clone)]
struct ManualClock {
    now: Arc<Mutex<DateTime<Utc>>>,
    changed: Arc<watch::Sender<u64>>,
}

impl ManualClock {
    fn at(timestamp: &str) -> Self {
        let (tx, _) = watch::channel(0);
        Self {
            now: Arc::new(Mutex::new(utc(timestamp))),
            changed: Arc::new(tx),
        }
    }

    fn set(&self, timestamp: &str) {
        *self.now.lock().expect("clock poisoned") = utc(timestamp);
        self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    fn advance(&self, delta: chrono::Duration) {
        let mut guard = self.now.lock().expect("clock poisoned");
        *guard += delta;
        drop(guard);
        self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }
}

#[async_trait]
impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.lock().expect("clock poisoned")
    }

    async fn wait_until(&self, deadline: DateTime<Utc>) {
        let mut rx = self.changed.subscribe();
        while self.now() < deadline {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

type RetryStateMap = HashMap<(SourceKind, [u8; 32]), SourceRetryState>;

#[derive(Clone, Default)]
struct MemoryRetryStore {
    entries: Arc<Mutex<RetryStateMap>>,
}

impl MemoryRetryStore {
    fn is_empty(&self) -> bool {
        self.entries
            .lock()
            .expect("retry store poisoned")
            .is_empty()
    }
}

#[async_trait]
impl RetryPolicyStore for MemoryRetryStore {
    async fn load(&self, source: SnapshotSource) -> Result<Option<SourceRetryState>, StoreError> {
        let key = (source.kind(), *source.key().as_bytes());
        Ok(self
            .entries
            .lock()
            .expect("retry store poisoned")
            .get(&key)
            .copied())
    }

    async fn save(
        &self,
        source: SnapshotSource,
        state: Option<SourceRetryState>,
    ) -> Result<(), StoreError> {
        let key = (source.kind(), *source.key().as_bytes());
        let mut map = self.entries.lock().expect("retry store poisoned");
        match state {
            Some(state) => {
                map.insert(key, state);
            }
            None => {
                map.remove(&key);
            }
        }
        Ok(())
    }
}

enum ScriptAction {
    Modified(Bytes),
    NotModified,
    Fail(SourceAccessError, Option<Duration>),
    StalledBody {
        first_chunk: Bytes,
        started: oneshot::Sender<()>,
        release: oneshot::Receiver<Bytes>,
    },
}

#[derive(Clone, Default)]
struct QueuedSource {
    actions: Arc<Mutex<HashMap<SourceKind, VecDeque<ScriptAction>>>>,
    opens: Arc<Mutex<HashMap<SourceKind, usize>>>,
}

impl QueuedSource {
    fn push(&self, kind: SourceKind, action: ScriptAction) {
        self.actions
            .lock()
            .expect("actions poisoned")
            .entry(kind)
            .or_default()
            .push_back(action);
    }

    fn opens(&self, kind: SourceKind) -> usize {
        self.opens
            .lock()
            .expect("opens poisoned")
            .get(&kind)
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait]
impl SourceAccess for QueuedSource {
    async fn open(&self, request: SourceRequest) -> Result<SourceResponse, SourceAccessFailure> {
        let kind = request.kind();
        *self
            .opens
            .lock()
            .expect("opens poisoned")
            .entry(kind)
            .or_default() += 1;
        let action = self
            .actions
            .lock()
            .expect("actions poisoned")
            .entry(kind)
            .or_default()
            .pop_front()
            .unwrap_or(ScriptAction::Fail(SourceAccessError::Unavailable, None));
        match action {
            ScriptAction::Modified(bytes) => {
                let len = bytes.len() as u64;
                let body: SourceByteStream = Box::pin(stream::iter(vec![Ok(bytes)]));
                Ok(SourceResponse::modified(
                    Some(len),
                    body,
                    PrivateSourceValidators::default(),
                ))
            }
            ScriptAction::NotModified => Ok(SourceResponse::not_modified(
                PrivateSourceValidators::default(),
            )),
            ScriptAction::Fail(reason, retry_after) => Err(match retry_after {
                Some(delay) => SourceAccessFailure::with_retry_after(reason, delay),
                None => SourceAccessFailure::new(reason),
            }),
            ScriptAction::StalledBody {
                first_chunk,
                started,
                release,
            } => {
                started.send(()).ok();
                let body: SourceByteStream = Box::pin(stream::unfold(
                    (Some(first_chunk), Some(release)),
                    |(first, release)| async move {
                        if let Some(chunk) = first {
                            return Some((Ok(chunk), (None, release)));
                        }
                        let rx = release?;
                        match rx.await {
                            Ok(rest) => Some((Ok(rest), (None, None))),
                            Err(_) => None,
                        }
                    },
                ));
                Ok(SourceResponse::modified(
                    None,
                    body,
                    PrivateSourceValidators::default(),
                ))
            }
        }
    }
}

#[derive(Clone)]
struct SyncGate {
    started: Arc<Notify>,
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl SyncGate {
    fn new() -> Self {
        Self {
            started: Arc::new(Notify::new()),
            state: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    async fn wait_started(&self) {
        self.started.notified().await;
    }

    fn release(&self) {
        let (lock, cvar) = &*self.state;
        let mut released = lock.lock().unwrap();
        *released = true;
        cvar.notify_all();
    }

    fn wait_released_blocking(&self) {
        self.started.notify_one();
        let (lock, cvar) = &*self.state;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cvar.wait(released).unwrap();
        }
    }
}

type ScanHook = (SourceKind, Arc<Notify>, Arc<Notify>);

/// Snapshot store wrapper that supports hooks on activate, revalidate, discard,
/// cache read/write, and blocking candidate reads.
#[derive(Clone)]
struct HookedStore {
    inner: MemorySnapshotStore,
    discards: Arc<AtomicUsize>,
    revalidate_calls: Arc<AtomicUsize>,
    cache_enabled: Arc<AtomicBool>,
    cache_writes: Arc<AtomicUsize>,
    fail_cache_writes: Arc<AtomicBool>,
    cache_bytes: Arc<Mutex<HashMap<[u8; 32], Vec<u8>>>>,
    cancel_on_activate: Arc<Mutex<Option<BackgroundRefreshCancel>>>,
    cancel_on_revalidate: Arc<Mutex<Option<BackgroundRefreshCancel>>>,
    cancel_on_discard: Arc<Mutex<Option<BackgroundRefreshCancel>>>,
    block_candidate_kind: Arc<Mutex<Option<(SourceKind, SyncGate)>>>,
    block_scan_kind: Arc<Mutex<Option<ScanHook>>>,
}

impl HookedStore {
    fn new() -> Self {
        Self {
            inner: MemorySnapshotStore::default(),
            discards: Arc::new(AtomicUsize::new(0)),
            revalidate_calls: Arc::new(AtomicUsize::new(0)),
            cache_enabled: Arc::new(AtomicBool::new(false)),
            cache_writes: Arc::new(AtomicUsize::new(0)),
            fail_cache_writes: Arc::new(AtomicBool::new(false)),
            cache_bytes: Arc::new(Mutex::new(HashMap::new())),
            cancel_on_activate: Arc::new(Mutex::new(None)),
            cancel_on_revalidate: Arc::new(Mutex::new(None)),
            cancel_on_discard: Arc::new(Mutex::new(None)),
            block_candidate_kind: Arc::new(Mutex::new(None)),
            block_scan_kind: Arc::new(Mutex::new(None)),
        }
    }

    fn enable_cache(&self) {
        self.cache_enabled.store(true, Ordering::Release);
    }
}

struct BlockingBufReader {
    inner: Box<dyn BufRead + Send>,
    gate: SyncGate,
    blocked_once: bool,
}

impl Read for BlockingBufReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.blocked_once {
            self.blocked_once = true;
            self.gate.wait_released_blocking();
        }
        self.inner.read(buf)
    }
}

impl BufRead for BlockingBufReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if !self.blocked_once {
            self.blocked_once = true;
            self.gate.wait_released_blocking();
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
    }
}

#[async_trait]
impl SnapshotStore for HookedStore {
    fn catalog_cache_enabled(&self) -> bool {
        self.cache_enabled.load(Ordering::Acquire)
    }

    fn open_mapped_catalog_cache(
        &self,
        key: &[u8; 32],
        _candidates: &[&SnapshotCandidate],
        validate: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Option<CatalogCacheMapping> {
        let bytes = self.cache_bytes.lock().unwrap().get(key).cloned()?;
        if !validate(&bytes) {
            return None;
        }
        Some(CatalogCacheMapping::new(bytes))
    }

    fn write_mapped_catalog_cache(
        &self,
        key: &[u8; 32],
        _candidates: &[&SnapshotCandidate],
        bytes: &[u8],
        is_cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> Option<CatalogCacheMapping> {
        self.cache_writes.fetch_add(1, Ordering::SeqCst);
        if is_cancelled() || self.fail_cache_writes.load(Ordering::Acquire) {
            return None;
        }
        let owned = bytes.to_vec();
        self.cache_bytes.lock().unwrap().insert(*key, owned.clone());
        Some(CatalogCacheMapping::new(owned))
    }

    async fn scan_candidates(&self, source: SnapshotSource) -> Result<SnapshotScan, StoreError> {
        let hook = {
            let mut guard = self.block_scan_kind.lock().unwrap();
            if guard
                .as_ref()
                .is_some_and(|(kind, _, _)| *kind == source.kind())
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some((_, started, release)) = hook {
            started.notify_one();
            release.notified().await;
        }
        self.inner.scan_candidates(source).await
    }

    async fn open_candidate(
        &self,
        candidate: &SnapshotCandidate,
    ) -> Result<Box<dyn BufRead + Send>, StoreError> {
        let reader = self.inner.open_candidate(candidate).await?;
        let hook = {
            let mut guard = self.block_candidate_kind.lock().unwrap();
            if guard
                .as_ref()
                .is_some_and(|(kind, _)| *kind == candidate.metadata().source().kind())
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some((_, gate)) = hook {
            return Ok(Box::new(BlockingBufReader {
                inner: reader,
                gate,
                blocked_once: false,
            }));
        }
        Ok(reader)
    }

    async fn adopt_candidate(
        &self,
        candidate: &SnapshotCandidate,
    ) -> Result<SnapshotCandidate, StoreError> {
        self.inner.adopt_candidate(candidate).await
    }

    fn supports_revalidation(&self) -> bool {
        true
    }

    async fn revalidate_candidate(
        &self,
        candidate: &SnapshotCandidate,
        revalidation: &SnapshotRevalidation,
    ) -> Result<SnapshotCandidate, StoreError> {
        self.revalidate_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(cancel) = self.cancel_on_revalidate.lock().unwrap().take() {
            cancel.cancel();
        }
        self.inner
            .revalidate_candidate(candidate, revalidation)
            .await
    }

    fn begin_stage(&self, request: SnapshotStageRequest) -> Result<SnapshotStage, StoreError> {
        self.inner.begin_stage(request)
    }

    async fn append(&self, stage: &SnapshotStage, chunk: Bytes) -> Result<(), StoreError> {
        self.inner.append(stage, chunk).await
    }

    async fn open_staged(
        &self,
        stage: &SnapshotStage,
    ) -> Result<Box<dyn BufRead + Send>, StoreError> {
        self.inner.open_staged(stage).await
    }

    async fn prepare_activation(&self, validated: &ValidatedStage) -> Result<(), StoreError> {
        self.inner.prepare_activation(validated).await
    }

    fn activate(&self, validated: &ValidatedStage) -> Result<SnapshotCandidate, StoreError> {
        let result = self.inner.activate(validated);
        if let Some(cancel) = self.cancel_on_activate.lock().unwrap().take() {
            cancel.cancel();
        }
        result
    }

    fn discard(&self, stage: SnapshotStage) -> Result<(), StoreError> {
        self.discards.fetch_add(1, Ordering::SeqCst);
        let result = self.inner.discard(stage);
        if let Some(cancel) = self.cancel_on_discard.lock().unwrap().take() {
            cancel.cancel();
            // Simulate disk unlink latency on a multi-threaded runtime so the
            // job waiter propagates cancellation into the flight before discard returns.
            std::thread::sleep(Duration::from_millis(25));
        }
        result
    }
}

#[tokio::test]
async fn background_refresh_cancellation_during_stalled_download_aborts_discards_and_reconciles_state()
 {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let retry_store = Arc::new(MemoryRetryStore::default());

    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let adapters = CoreAdapters::new(source.clone(), store.clone(), clock.clone())
        .with_retry_policy_store(retry_store.clone());
    let core = SparrowCore::bootstrap_installed(Some(config_m3u_only()), adapters)
        .await
        .expect("bootstrap succeeds");
    assert!(matches!(
        core.refresh(RefreshTrigger::Manual).await.m3u(),
        RefreshOutcome::Updated { .. }
    ));

    // Advance past 6h freshness so background refresh attempts a download.
    clock.advance(chrono::Duration::hours(7));
    let (started_tx, started_rx) = oneshot::channel();
    let (_release_tx, release_rx) = oneshot::channel();
    source.push(
        SourceKind::M3u,
        ScriptAction::StalledBody {
            first_chunk: Bytes::from_static(b"#EXTM3U\n"),
            started: started_tx,
            release: release_rx,
        },
    );

    let cancel = BackgroundRefreshCancel::new();
    let mut events = core.subscribe();
    let _ = events.recv().await; // drain initial snapshot

    let bg_core = core.clone();
    let bg_cancel = cancel.clone();
    let handle = tokio::spawn(async move { bg_core.refresh_background(bg_cancel).await });

    started_rx.await.expect("download started");
    cancel.cancel();

    let result = handle.await.expect("background task finished");
    assert_eq!(result, BackgroundRefreshResult::Cancelled);
    assert!(
        store.discards.load(Ordering::SeqCst) >= 1,
        "staged download must be discarded on cancellation"
    );
    // Source state must NOT remain stuck in Refreshing and must NOT record a failure.
    assert!(
        matches!(core.status().m3u(), SourceState::Stale { .. }),
        "cancelled refresh should reconcile source state back to Stale, got {:?}",
        core.status().m3u()
    );
    assert!(
        retry_store.is_empty(),
        "cancellation must not record retry backoff"
    );
}

#[tokio::test]
async fn foreground_attach_during_background_download_takes_ownership_and_ignores_job_cancel() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let adapters = CoreAdapters::new(source.clone(), store.clone(), clock.clone());
    let core = SparrowCore::bootstrap_installed(Some(config_m3u_only()), adapters)
        .await
        .expect("bootstrap succeeds");

    let (started_tx, started_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    source.push(
        SourceKind::M3u,
        ScriptAction::StalledBody {
            first_chunk: Bytes::from_static(b"#EXTM3U\n"),
            started: started_tx,
            release: release_rx,
        },
    );

    let cancel = BackgroundRefreshCancel::new();
    let bg_core = core.clone();
    let bg_cancel = cancel.clone();
    let bg_handle = tokio::spawn(async move { bg_core.refresh_background(bg_cancel).await });

    started_rx.await.expect("background download started");

    // Foreground Activity attaches to the same in-flight download.
    let fg_core = core.clone();
    let fg_handle = tokio::spawn(async move { fg_core.refresh(RefreshTrigger::Startup).await });
    tokio::task::yield_now().await;

    // Now the Android JobService is stopped: background job exits Cancelled,
    // but foreground keeps ownership and finishes the download cleanly.
    cancel.cancel();
    assert_eq!(bg_handle.await.unwrap(), BackgroundRefreshResult::Cancelled);

    let rest = Bytes::from_static(&M3U_V1[b"#EXTM3U\n".len()..]);
    release_tx.send(rest).expect("release stalled body");

    let fg_report = fg_handle.await.unwrap();
    assert!(
        matches!(fg_report.m3u(), RefreshOutcome::Updated { .. }),
        "foreground caller should complete the handed-off download, got {:?}",
        fg_report.m3u()
    );
    assert_eq!(source.opens(SourceKind::M3u), 1);
}

#[tokio::test]
async fn reverse_foreground_handoff_after_job_cancel_commits_waits_and_runs_fresh_refresh() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let adapters = CoreAdapters::new(source.clone(), store.clone(), clock.clone());
    let core = SparrowCore::bootstrap_installed(Some(config_m3u_only()), adapters)
        .await
        .expect("bootstrap succeeds");

    let (started_tx, started_rx) = oneshot::channel();
    let (mut release_tx, release_rx) = oneshot::channel();
    source.push(
        SourceKind::M3u,
        ScriptAction::StalledBody {
            first_chunk: Bytes::from_static(b"#EXTM3U\n"),
            started: started_tx,
            release: release_rx,
        },
    );
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );

    let cancel = BackgroundRefreshCancel::new();
    let bg_core = core.clone();
    let bg_cancel = cancel.clone();
    let bg_handle = tokio::spawn(async move { bg_core.refresh_background(bg_cancel).await });

    started_rx.await.expect("background download started");
    // Job cancellation commits FIRST (wait until the cancelled fetch drops the stalled body).
    cancel.cancel();
    release_tx.closed().await;
    // Foreground arrives right after cancellation commits.
    let fg_report = core.refresh(RefreshTrigger::Manual).await;
    assert_eq!(bg_handle.await.unwrap(), BackgroundRefreshResult::Cancelled);
    assert!(
        matches!(fg_report.m3u(), RefreshOutcome::Updated { .. }),
        "foreground must wait for cancelled flight cleanup and run fresh refresh, got {:?}",
        fg_report.m3u()
    );
    assert_eq!(source.opens(SourceKind::M3u), 2);
}

#[tokio::test]
async fn background_refresh_cancellation_after_activation_and_revalidation_still_publishes() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let adapters = CoreAdapters::new(source.clone(), store.clone(), clock.clone());
    let core = SparrowCore::bootstrap_installed(Some(config_m3u_only()), adapters)
        .await
        .expect("bootstrap succeeds");

    // 1. Cancel immediately after disk activate() commits: memory MUST still publish.
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let cancel_activate = BackgroundRefreshCancel::new();
    *store.cancel_on_activate.lock().unwrap() = Some(cancel_activate.clone());
    let _ = core.refresh_background(cancel_activate).await;
    assert!(
        core.status().generation().is_some(),
        "post-activation cancellation must still publish the activated candidate into memory"
    );

    // 2. Cancel during revalidate_candidate(): next refresh in same process must still succeed.
    clock.advance(chrono::Duration::hours(7));
    source.push(SourceKind::M3u, ScriptAction::NotModified);
    let cancel_reval = BackgroundRefreshCancel::new();
    *store.cancel_on_revalidate.lock().unwrap() = Some(cancel_reval.clone());
    let _ = core.refresh_background(cancel_reval).await;
    assert!(
        matches!(core.status().m3u(), SourceState::Fresh { validated_at } if *validated_at == clock.now()),
        "post-revalidation cancellation must still publish revalidated timestamp"
    );

    // 3. Subsequent refresh in the same process succeeds without disk/memory divergence.
    clock.advance(chrono::Duration::hours(7));
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V2)),
    );
    let report = core.refresh(RefreshTrigger::Manual).await;
    assert!(matches!(report.m3u(), RefreshOutcome::Updated { .. }));
}

#[tokio::test]
async fn persisted_retry_deadlines_survive_process_restart_and_only_due_source_requests() {
    // 11:00 -> seed EPG (due 17:00), 12:00 -> seed M3U (due 18:00).
    let store = Arc::new(HookedStore::new());
    let retry_store = Arc::new(MemoryRetryStore::default());
    let clock = Arc::new(ManualClock::at("2026-08-29T11:00:00Z"));
    let source1 = Arc::new(QueuedSource::default());
    source1.push(
        SourceKind::M3u,
        ScriptAction::Fail(SourceAccessError::Unavailable, None),
    );
    source1.push(
        SourceKind::Epg,
        ScriptAction::Modified(Bytes::from_static(EPG_V1)),
    );
    let adapters1 = CoreAdapters::new(source1.clone(), store.clone(), clock.clone())
        .with_retry_policy_store(retry_store.clone());
    let core1 = SparrowCore::bootstrap_installed(Some(config_with_epg()), adapters1)
        .await
        .expect("bootstrap 1");
    let _ = core1.refresh(RefreshTrigger::Manual).await;

    // 12:00 -> M3U succeeds (fresh until 18:00); EPG is still fresh until 17:00.
    clock.set("2026-08-29T12:00:00Z");
    source1.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let _ = core1.refresh(RefreshTrigger::Startup).await;

    // 17:50 -> EPG is stale (due 17:00), M3U is still fresh (due 18:00, in 10m!).
    // Background refresh requests ONLY EPG, which fails with Retry-After: 2h (19:50).
    clock.set("2026-08-29T17:50:00Z");
    source1.push(
        SourceKind::Epg,
        ScriptAction::Fail(
            SourceAccessError::Unavailable,
            Some(Duration::from_secs(7200)),
        ),
    );
    let res = core1
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    let BackgroundRefreshResult::Completed {
        next_attempt_at, ..
    } = res
    else {
        panic!("expected Completed, got {res:?}");
    };
    assert_eq!(
        next_attempt_at,
        utc("2026-08-29T18:00:00Z"),
        "next wakeup should be min(M3U 18:00, EPG 19:50) = 18:00"
    );
    drop(core1);

    // Process 2 (fresh runtime after process death!) wakes at 18:00:
    // ONLY M3U must be requested; EPG must be skipped because its persisted 19:50 Retry-After holds!
    clock.set("2026-08-29T18:00:00Z");
    let source2 = Arc::new(QueuedSource::default());
    source2.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V2)),
    );
    let adapters2 = CoreAdapters::new(source2.clone(), store.clone(), clock.clone())
        .with_retry_policy_store(retry_store.clone());
    let core2 = SparrowCore::bootstrap_installed(Some(config_with_epg()), adapters2)
        .await
        .expect("bootstrap 2");
    let res2 = core2
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert_eq!(
        source2.opens(SourceKind::M3u),
        1,
        "due M3U must be requested"
    );
    assert_eq!(
        source2.opens(SourceKind::Epg),
        0,
        "persisted 2h Retry-After must prevent early EPG contact after process death"
    );
    let BackgroundRefreshResult::Completed {
        next_attempt_at, ..
    } = res2
    else {
        panic!("expected Completed, got {res2:?}");
    };
    assert_eq!(next_attempt_at, utc("2026-08-29T19:50:00Z"));
    drop(core2);

    // Process 3: verify uncapped >6h Retry-After when ALL configured sources have an 8h Retry-After.
    clock.set("2026-08-30T01:00:00Z");
    let source3 = Arc::new(QueuedSource::default());
    source3.push(
        SourceKind::M3u,
        ScriptAction::Fail(
            SourceAccessError::Unavailable,
            Some(Duration::from_secs(8 * 3600)),
        ),
    );
    source3.push(
        SourceKind::Epg,
        ScriptAction::Fail(
            SourceAccessError::Unavailable,
            Some(Duration::from_secs(8 * 3600)),
        ),
    );
    let adapters3 = CoreAdapters::new(source3, store.clone(), clock.clone())
        .with_retry_policy_store(retry_store.clone());
    let core3 = SparrowCore::bootstrap_installed(Some(config_with_epg()), adapters3)
        .await
        .expect("bootstrap 3");
    let res3 = core3
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    let BackgroundRefreshResult::Completed {
        next_attempt_at, ..
    } = res3
    else {
        panic!("expected Completed, got {res3:?}");
    };
    assert_eq!(
        next_attempt_at,
        utc("2026-08-30T09:00:00Z"),
        "must NOT cap explicit 8h Retry-After to 6h"
    );
    drop(core3);

    // Process 4: preserve expired retry deadline on restart even when snapshot is fresh!
    let store_fresh = Arc::new(HookedStore::new());
    let retry_fresh = Arc::new(MemoryRetryStore::default());
    let clock_fresh = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let src_a = Arc::new(QueuedSource::default());
    src_a.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let c_a = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(src_a.clone(), store_fresh.clone(), clock_fresh.clone())
            .with_retry_policy_store(retry_fresh.clone()),
    )
    .await
    .unwrap();
    let _ = c_a.refresh(RefreshTrigger::Manual).await; // fresh until 18:00
    // Manual refresh at 12:10 fails -> backoff deadline 12:11 (snapshot still fresh until 18:00!).
    clock_fresh.set("2026-08-29T12:10:00Z");
    src_a.push(
        SourceKind::M3u,
        ScriptAction::Fail(SourceAccessError::Unavailable, None),
    );
    let _ = c_a.refresh(RefreshTrigger::Manual).await;
    drop(c_a);

    // Restart at 12:15 (retry deadline 12:11 already expired, snapshot still fresh until 18:00):
    // expired retry deadline MUST be preserved so M3U retries immediately!
    clock_fresh.set("2026-08-29T12:15:00Z");
    let src_b = Arc::new(QueuedSource::default());
    src_b.push(SourceKind::M3u, ScriptAction::NotModified);
    let c_b = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(src_b.clone(), store_fresh.clone(), clock_fresh.clone())
            .with_retry_policy_store(retry_fresh.clone()),
    )
    .await
    .unwrap();
    let _ = c_b.refresh_background(BackgroundRefreshCancel::new()).await;
    assert_eq!(
        src_b.opens(SourceKind::M3u),
        1,
        "expired persisted retry deadline must stay immediately due after restart"
    );
}

#[tokio::test]
async fn deferred_epg_restore_cancelled_before_foreground_retries_and_launches_automation() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let store = Arc::new(HookedStore::new());

    // Seed both snapshots without catalog cache so next cold start uses deferred EPG restore.
    let seed_src = Arc::new(QueuedSource::default());
    seed_src.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    seed_src.push(
        SourceKind::Epg,
        ScriptAction::Modified(Bytes::from_static(EPG_V1)),
    );
    let seed_core = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(seed_src, store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let _ = seed_core.refresh(RefreshTrigger::Manual).await;
    drop(seed_core);

    // Cold open with EPG candidate reader blocked so we can make job cancellation win.
    let epg_gate = SyncGate::new();
    *store.block_candidate_kind.lock().unwrap() = Some((SourceKind::Epg, epg_gate.clone()));

    let src = Arc::new(QueuedSource::default());
    let core = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(src.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();

    let cancel = BackgroundRefreshCancel::new();
    let bg_core = core.clone();
    let bg_cancel = cancel.clone();
    let bg_handle = tokio::spawn(async move { bg_core.refresh_background(bg_cancel).await });

    // Wait until deferred EPG blocking reader is stalled, then signal job cancel FIRST
    // and yield so the background task flips the shared restore's cancel flag before
    // foreground attaches.
    epg_gate.wait_started().await;
    cancel.cancel();
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Now foreground attaches via activate_automation() AFTER cancel already won,
    // then unblock the stalled XMLTV reader so it exits cancelled and foreground retries.
    core.activate_automation();
    epg_gate.release();

    assert_eq!(bg_handle.await.unwrap(), BackgroundRefreshResult::Cancelled);

    // Foreground must retry deferred EPG restore to completion and restore Fresh EPG state!
    let mut events = core.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(core.status().epg(), Some(SourceState::Fresh { .. })) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "foreground retry of cancelled deferred EPG restore timed out; status={:?}",
            core.status().epg()
        );
        tokio::time::timeout(Duration::from_millis(200), events.recv())
            .await
            .ok();
    }
}

#[tokio::test]
async fn background_refresh_skips_atomically_on_playback_and_detaches_from_foreground_flight() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let core = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();

    // 1. Direct job-only flight skips atomically when playback lease is held,
    //    clamping wakeup to now + 15m so it doesn't spin 1s jobs.
    let expected_epoch = core.schedule_intent().0;
    let lease = core.begin_playback_activity();
    let res = core
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert_eq!(
        res,
        BackgroundRefreshResult::SkippedPlayback {
            config_epoch: expected_epoch,
            next_attempt_at: utc("2026-08-29T12:15:00Z")
        }
    );
    assert_eq!(source.opens(SourceKind::M3u), 0);

    // 2. Foreground automatic flight already waiting on playback: background job
    //    joining it must detach with SkippedPlayback without disturbing foreground!
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let fg_core = core.clone();
    let fg_handle = tokio::spawn(async move { fg_core.refresh(RefreshTrigger::Startup).await });
    tokio::task::yield_now().await;

    let res2 = core
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert_eq!(
        res2,
        BackgroundRefreshResult::SkippedPlayback {
            config_epoch: expected_epoch,
            next_attempt_at: utc("2026-08-29T12:15:00Z")
        }
    );
    assert_eq!(source.opens(SourceKind::M3u), 0);

    // Drop playback lease -> intact foreground flight proceeds and completes!
    drop(lease);
    let fg_report = fg_handle.await.unwrap();
    assert!(matches!(fg_report.m3u(), RefreshOutcome::Updated { .. }));
    assert_eq!(source.opens(SourceKind::M3u), 1);
}

#[tokio::test]
async fn background_refresh_cache_flush_acknowledges_cold_hit_and_reports_write_failure() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let store = Arc::new(HookedStore::new());
    store.enable_cache();

    // 1. M3U updates while EPG fails -> cache flush still verifies the published M3U generation.
    let source1 = Arc::new(QueuedSource::default());
    source1.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    source1.push(
        SourceKind::Epg,
        ScriptAction::Fail(SourceAccessError::Unavailable, None),
    );
    let core1 = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(source1, store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let res1 = core1
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert!(
        matches!(
            res1,
            BackgroundRefreshResult::Completed {
                cache_flush: CacheFlushOutcome::Verified,
                ..
            }
        ),
        "M3U update with EPG failure should still verify warm cache, got {res1:?}"
    );
    drop(core1);

    // 2. Cold cache hit + unchanged revalidation returns Verified WITHOUT rewriting cache!
    let writes_before = store.cache_writes.load(Ordering::SeqCst);
    clock.advance(chrono::Duration::hours(7));
    let source2 = Arc::new(QueuedSource::default());
    source2.push(SourceKind::M3u, ScriptAction::NotModified);
    source2.push(
        SourceKind::Epg,
        ScriptAction::Fail(SourceAccessError::Unavailable, None),
    );
    let core2 = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(source2, store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let diag = core2.bootstrap_diagnostics();
    assert_eq!(diag.cache_hit, Some(true));
    assert_eq!(diag.raw_m3u_parses, 0);
    let res2 = core2
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert!(
        matches!(
            res2,
            BackgroundRefreshResult::Completed {
                cache_flush: CacheFlushOutcome::Verified,
                ..
            }
        ),
        "cold cache hit + revalidation must acknowledge Verified, got {res2:?}"
    );
    assert_eq!(
        store.cache_writes.load(Ordering::SeqCst),
        writes_before,
        "unchanged mapped generation must not rewrite catalog cache"
    );

    // 3. Failing cache write reports Unavailable (never falsely claims Verified).
    store.fail_cache_writes.store(true, Ordering::Release);
    clock.advance(chrono::Duration::hours(7));
    let source3 = Arc::new(QueuedSource::default());
    source3.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V2)),
    );
    source3.push(
        SourceKind::Epg,
        ScriptAction::Modified(Bytes::from_static(EPG_V2)),
    );
    let core3 = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(source3, store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let res3 = core3
        .refresh_background(BackgroundRefreshCancel::new())
        .await;
    assert!(
        matches!(
            res3,
            BackgroundRefreshResult::Completed {
                cache_flush: CacheFlushOutcome::Unavailable,
                ..
            }
        ),
        "failed cache write must report Unavailable, got {res3:?}"
    );
}

#[tokio::test]
async fn cold_recovery_cancellation_aborts_cleanly_without_fallback_adoption() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let store = Arc::new(HookedStore::new());

    // Build an M3U payload > 32 KiB so cold recovery offloads to spawn_blocking.
    let mut big_m3u = String::from("#EXTM3U\n");
    for i in 0..800 {
        big_m3u.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"c{i}\" group-title=\"News\",Channel {i}\nhttps://media.fixture.invalid/{i}.ts\n"
        ));
    }

    let src = Arc::new(QueuedSource::default());
    src.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from(big_m3u)),
    );
    let seed = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(src.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let _ = seed.refresh(RefreshTrigger::Manual).await;
    drop(seed);

    let m3u_gate = SyncGate::new();
    *store.block_candidate_kind.lock().unwrap() = Some((SourceKind::M3u, m3u_gate.clone()));

    let cancel = BackgroundRefreshCancel::new();
    let cancel_task = cancel.clone();
    let adapters = CoreAdapters::new(src, store.clone(), clock);
    let handle = tokio::spawn(async move {
        SparrowCore::bootstrap_installed_cancellable(
            Some(config_m3u_only()),
            adapters,
            &cancel_task,
        )
        .await
    });

    m3u_gate.wait_started().await;
    cancel.cancel();
    m3u_gate.release();

    let result = handle.await.unwrap().expect("no error on clean cancel");
    assert!(
        result.is_none(),
        "cancelled cold bootstrap must return Ok(None)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_playback_admission_exits_cleanly_while_playback_remains_held() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let core = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();

    // Hold playback across repeated concurrent start+cancel races on a
    // multi-threaded runtime so the background job enters playback admission
    // while playback stays held until AFTER the stopped job exits.
    let lease = core.begin_playback_activity();
    for _ in 0..20 {
        let cancel = BackgroundRefreshCancel::new();
        let bg_core = core.clone();
        let bg_cancel = cancel.clone();
        let bg = tokio::spawn(async move { bg_core.refresh_background(bg_cancel).await });
        tokio::task::yield_now().await;
        cancel.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(2), bg)
            .await
            .expect("stopped job must not stall while playback lease is held")
            .unwrap();
        assert!(
            matches!(
                outcome,
                BackgroundRefreshResult::Cancelled
                    | BackgroundRefreshResult::SkippedPlayback { .. }
            ),
            "unexpected outcome under playback cancel race: {outcome:?}"
        );
        assert!(
            !matches!(core.status().m3u(), SourceState::Deferred { .. }),
            "cancelled background job must not leave Deferred state behind: {:?}",
            core.status().m3u()
        );
    }
    drop(lease);
}

#[tokio::test]
async fn schedule_intent_reports_transitioning_during_configuration_replacement() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let core = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let _ = core.refresh(RefreshTrigger::Manual).await;
    let initial_epoch = core.schedule_intent().0;

    // Pause replacement recovery inside scan_candidates.
    let scan_started = Arc::new(Notify::new());
    let release_scan = Arc::new(Notify::new());
    *store.block_scan_kind.lock().unwrap() = Some((
        SourceKind::M3u,
        Arc::clone(&scan_started),
        Arc::clone(&release_scan),
    ));

    let next_config = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "https://provider.fixture.invalid/playlist-v2.m3u",
        None::<&str>,
    ))
    .unwrap();
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V2)),
    );
    let replace_core = core.clone();
    let replace_handle = tokio::spawn(async move {
        replace_core
            .replace_source_configuration(Some(next_config))
            .await
    });

    scan_started.notified().await;

    // During replacement recovery, schedule_intent MUST report Transitioning (not Unconfigured).
    let (mid_epoch, mid_intent) = core.schedule_intent();
    assert!(mid_epoch > initial_epoch);
    assert_eq!(mid_intent, CoreScheduleIntent::Transitioning);

    release_scan.notify_one();
    let _ = replace_handle.await.unwrap();

    let (final_epoch, final_intent) = core.schedule_intent();
    assert_eq!(final_epoch, mid_epoch);
    assert!(matches!(final_intent, CoreScheduleIntent::Scheduled(_)));
}

// Paused time: each sleep below returns only once every task is waiting, so the
// background refresh has joined the stalled M3U flight however loaded the machine is.
#[tokio::test(start_paused = true)]
async fn mixed_source_m3u_completed_epg_playback_skipped_carries_recheck_floor_and_epoch() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());

    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    source.push(
        SourceKind::Epg,
        ScriptAction::Modified(Bytes::from_static(EPG_V1)),
    );
    let core = SparrowCore::bootstrap_installed(
        Some(config_with_epg()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let _ = core.refresh(RefreshTrigger::Manual).await;
    let expected_epoch = core.schedule_intent().0;

    // Advance 7 hours so both M3U and EPG are stale.
    // Start a foreground Startup refresh where M3U is admitted and stalls in
    // StalledBody while EPG fails quickly (1m backoff) and clears its flight.
    clock.advance(chrono::Duration::hours(7));
    let (m3u_started_tx, m3u_started_rx) = oneshot::channel();
    let (m3u_release_tx, m3u_release_rx) = oneshot::channel();
    source.push(
        SourceKind::M3u,
        ScriptAction::StalledBody {
            first_chunk: Bytes::from_static(M3U_V2),
            started: m3u_started_tx,
            release: m3u_release_rx,
        },
    );
    source.push(
        SourceKind::Epg,
        ScriptAction::Fail(SourceAccessError::Unavailable, None),
    );
    let fg_core = core.clone();
    let fg = tokio::spawn(async move { fg_core.refresh(RefreshTrigger::Startup).await });
    m3u_started_rx.await.unwrap();

    // Wait until EPG's fast failure finishes and clears its flight.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !matches!(core.status().epg(), Some(SourceState::Failed { .. })) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for EPG failure; state={:?}",
            core.status().epg()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Advance 2 minutes so EPG's 1-minute backoff expires and EPG is due again,
    // then acquire a playback lease while M3U is already admitted in StalledBody.
    clock.advance(chrono::Duration::minutes(2));
    let _lease = core.begin_playback_activity();

    // Background refresh joins the already-admitted M3U flight while EPG hits
    // active playback and skips atomically -> Completed + playback_recheck_at floor!
    let bg_core = core.clone();
    let bg = tokio::spawn(async move {
        bg_core
            .refresh_background(BackgroundRefreshCancel::new())
            .await
    });
    // Let background refresh attach to the in-flight M3U flight and skip EPG on playback
    // before releasing M3U to complete Updated.
    tokio::time::sleep(Duration::from_millis(20)).await;
    m3u_release_tx.send(Bytes::new()).ok();

    let fg_report = fg.await.unwrap();
    assert!(matches!(fg_report.m3u(), RefreshOutcome::Updated { .. }));
    let res2 = bg.await.unwrap();
    let expected_floor = clock.now() + chrono::Duration::minutes(15);
    match res2 {
        BackgroundRefreshResult::Completed {
            config_epoch,
            next_attempt_at,
            playback_recheck_at,
            ..
        } => {
            assert_eq!(config_epoch, expected_epoch);
            assert_eq!(next_attempt_at, expected_floor);
            assert_eq!(playback_recheck_at, Some(expected_floor));
        }
        other => panic!("expected Completed with playback_recheck_at floor, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_identical_download_discard_skips_revalidation() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());

    // Seed initial M3U at 12:00.
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let core = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();
    let _ = core.refresh(RefreshTrigger::Manual).await;
    let initial_validated = match core.status().m3u() {
        SourceState::Fresh { validated_at } | SourceState::Stale { validated_at, .. } => {
            Some(*validated_at)
        }
        _ => None,
    };
    assert_eq!(initial_validated, Some(utc("2026-08-29T12:00:00Z")));

    // Advance 7 hours, serve byte-identical 200 OK body, and cancel inside discard().
    clock.advance(chrono::Duration::hours(7));
    let cancel = BackgroundRefreshCancel::new();
    *store.cancel_on_discard.lock().unwrap() = Some(cancel.clone());
    source.push(
        SourceKind::M3u,
        ScriptAction::Modified(Bytes::from_static(M3U_V1)),
    );
    let revalidates_before = store.revalidate_calls.load(Ordering::SeqCst);

    let res = core.refresh_background(cancel).await;
    assert_eq!(res, BackgroundRefreshResult::Cancelled);
    assert_eq!(
        store.revalidate_calls.load(Ordering::SeqCst),
        revalidates_before,
        "cancellation during identical-body discard must abort before revalidation"
    );
    let after_validated = match core.status().m3u() {
        SourceState::Fresh { validated_at } | SourceState::Stale { validated_at, .. } => {
            Some(*validated_at)
        }
        _ => None,
    };
    assert_eq!(
        after_validated, initial_validated,
        "validated_at must not advance when cancelled before revalidation"
    );
}

#[tokio::test]
async fn background_waiter_does_not_detach_on_manual_flight_during_playback() {
    let clock = Arc::new(ManualClock::at("2026-08-29T12:00:00Z"));
    let source = Arc::new(QueuedSource::default());
    let store = Arc::new(HookedStore::new());
    let core = SparrowCore::bootstrap_installed(
        Some(config_m3u_only()),
        CoreAdapters::new(source.clone(), store.clone(), clock.clone()),
    )
    .await
    .unwrap();

    // Hold playback lease while a Manual foreground refresh runs.
    let _lease = core.begin_playback_activity();
    let (started_tx, started_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    source.push(
        SourceKind::M3u,
        ScriptAction::StalledBody {
            first_chunk: Bytes::from_static(M3U_V1),
            started: started_tx,
            release: release_rx,
        },
    );

    let fg_core = core.clone();
    let fg = tokio::spawn(async move { fg_core.refresh(RefreshTrigger::Manual).await });
    started_rx.await.unwrap();

    // Background job joins the Manual flight while playback is active: it must
    // NOT detach with SkippedPlayback; it must share the Manual completion!
    let bg_core = core.clone();
    let bg = tokio::spawn(async move {
        bg_core
            .refresh_background(BackgroundRefreshCancel::new())
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !bg.is_finished(),
        "background waiter must wait for joined Manual flight instead of detaching"
    );

    release_tx.send(Bytes::new()).ok();
    let fg_report = fg.await.unwrap();
    assert!(matches!(fg_report.m3u(), RefreshOutcome::Updated { .. }));
    let bg_res = bg.await.unwrap();
    assert!(
        matches!(bg_res, BackgroundRefreshResult::Completed { .. }),
        "expected Completed from joined Manual flight, got {bg_res:?}"
    );
}
