package xyz.ponbac.sparrow.shield;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.function.LongSupplier;

/**
 * Pure JVM-testable coordinator for alternating Android {@code JobScheduler}
 * catalog refresh jobs. Keeps at most one native background worker active at a
 * time, serializes retries through a single FIFO worker thread, registers
 * native cancellation handles before releasing the coordinator lock, and
 * reconciles live scheduling intent on completion.
 */
final class CatalogRefreshCoordinator<P> {
    static final int JOB_ID_A = 0x5350_0101;
    static final int JOB_ID_B = 0x5350_0102;
    static final long DEFAULT_INTERVAL_MILLIS = 6L * 60L * 60L * 1000L;
    static final long MIN_LATENCY_MILLIS = 1_000L;
    static final long DELAY_UNCONFIGURED = -1L;
    static final long DELAY_STARTING = -2L;

    interface SchedulerBackend {
        boolean isTelevision();
        boolean hasPendingJob(int jobId);
        boolean scheduleJob(int jobId, long delayMillis);
        void cancelJob(int jobId);
    }

    interface NativeBridge {
        void registerRun(long runId);
        void cancelRun(long runId);
        void unregisterRun(long runId);
        long[] runBackgroundRefresh(long runId);
        long[] currentScheduleIntent();
    }

    interface MainDispatcher {
        void post(Runnable runnable);
    }

    interface JobFinishCallback<P> {
        void finish(P params, boolean needsReschedule);
    }

    private static final class ActiveRun<P> {
        final long runId;
        final int ownerJobId;
        final P ownerParams;
        final JobFinishCallback<P> finishCallback;

        ActiveRun(long runId, int ownerJobId, P ownerParams, JobFinishCallback<P> finishCallback) {
            this.runId = runId;
            this.ownerJobId = ownerJobId;
            this.ownerParams = ownerParams;
            this.finishCallback = finishCallback;
        }
    }

    private final Object lock = new Object();
    private final SchedulerBackend scheduler;
    private final NativeBridge nativeBridge;
    private final MainDispatcher mainDispatcher;
    private final ExecutorService workerExecutor;
    private final LongSupplier monotonicNanos;

    private ActiveRun<P> activeRun;
    private long nextRunId = 1L;
    private long playbackFloorEpoch = -1L;
    private long playbackFloorDeadlineNanos = 0L;

    CatalogRefreshCoordinator(
            SchedulerBackend scheduler,
            NativeBridge nativeBridge,
            MainDispatcher mainDispatcher,
            LongSupplier elapsedRealtimeNanos) {
        this(
                scheduler,
                nativeBridge,
                mainDispatcher,
                Executors.newSingleThreadExecutor(runnable -> {
                    Thread thread = new Thread(runnable, "sparrow-bg-refresh");
                    thread.setDaemon(true);
                    return thread;
                }),
                elapsedRealtimeNanos);
    }

    CatalogRefreshCoordinator(
            SchedulerBackend scheduler,
            NativeBridge nativeBridge,
            MainDispatcher mainDispatcher,
            ExecutorService workerExecutor) {
        this(scheduler, nativeBridge, mainDispatcher, workerExecutor, System::nanoTime);
    }

    CatalogRefreshCoordinator(
            SchedulerBackend scheduler,
            NativeBridge nativeBridge,
            MainDispatcher mainDispatcher,
            ExecutorService workerExecutor,
            LongSupplier monotonicNanos) {
        this.scheduler = scheduler;
        this.nativeBridge = nativeBridge;
        this.mainDispatcher = mainDispatcher;
        this.workerExecutor = workerExecutor;
        this.monotonicNanos = monotonicNanos;
    }

    static int otherJobId(int jobId) {
        return jobId == JOB_ID_A ? JOB_ID_B : JOB_ID_A;
    }

    boolean onStartJob(P params, int jobId, JobFinishCallback<P> finishCallback) {
        final long runId;
        synchronized (lock) {
            if (!scheduler.isTelevision()) {
                scheduler.cancelJob(JOB_ID_A);
                scheduler.cancelJob(JOB_ID_B);
                return false;
            }
            if (activeRun != null) {
                // Keep a single worker owner; do not overwrite or cancel the
                // running job. It will reconcile the latest schedule on finish.
                return false;
            }
            // Reconcile an OS retry of `jobId` with any stale pending alternate.
            scheduler.cancelJob(otherJobId(jobId));
            runId = nextRunId++;
            // Register the native cancel handle synchronously under `lock`
            // before dispatching so any `onStopJob` before native entry is
            // guaranteed to be observed.
            nativeBridge.registerRun(runId);
            activeRun = new ActiveRun<>(runId, jobId, params, finishCallback);
        }

        workerExecutor.execute(() -> {
            boolean stillActive;
            synchronized (lock) {
                stillActive = activeRun != null && activeRun.runId == runId;
            }
            if (!stillActive) {
                nativeBridge.unregisterRun(runId);
                return;
            }
            long[] workerFloor = null;
            try {
                workerFloor = nativeBridge.runBackgroundRefresh(runId);
            } finally {
                nativeBridge.unregisterRun(runId);
                long[] finalFloor = workerFloor;
                mainDispatcher.post(() -> onWorkerCompleted(runId, finalFloor));
            }
        });
        return true;
    }

    boolean onStopJob(int jobId) {
        synchronized (lock) {
            if (activeRun != null && activeRun.ownerJobId == jobId) {
                long stoppedRunId = activeRun.runId;
                activeRun = null;
                nativeBridge.cancelRun(stoppedRunId);
                return true;
            }
            return false;
        }
    }

    private void onWorkerCompleted(long completedRunId, long[] workerFloor) {
        final ActiveRun<P> finished;
        final boolean needsReschedule;
        synchronized (lock) {
            if (activeRun == null || activeRun.runId != completedRunId) {
                return;
            }
            finished = activeRun;
            int alternateId = otherJobId(finished.ownerJobId);
            if (!scheduler.isTelevision()) {
                scheduler.cancelJob(alternateId);
                activeRun = null;
                needsReschedule = false;
            } else {
                long[] live = nativeBridge.currentScheduleIntent();
                long liveEpoch = (live != null && live.length >= 2) ? live[0] : 0L;
                long liveDelay = (live != null && live.length >= 2) ? live[1] : DELAY_STARTING;
                long floorEpoch = (workerFloor != null && workerFloor.length >= 2)
                        ? workerFloor[0]
                        : 0L;
                long floorDelay = (workerFloor != null && workerFloor.length >= 2)
                        ? workerFloor[1]
                        : -1L;

                if (floorDelay >= 0L) {
                    playbackFloorEpoch = floorEpoch;
                    playbackFloorDeadlineNanos =
                            monotonicNanos.getAsLong() + TimeUnit.MILLISECONDS.toNanos(floorDelay);
                } else {
                    clearPlaybackFloor();
                }

                if (liveDelay >= 0L) {
                    long delay = applyPlaybackFloor(liveEpoch, liveDelay);
                    boolean scheduled = scheduler.scheduleJob(
                            alternateId, Math.max(delay, MIN_LATENCY_MILLIS));
                    activeRun = null;
                    needsReschedule = !scheduled;
                } else if (liveDelay == DELAY_UNCONFIGURED) {
                    clearPlaybackFloor();
                    scheduler.cancelJob(alternateId);
                    activeRun = null;
                    needsReschedule = false;
                } else {
                    // Starting / transitioning / unavailable state: keep any
                    // pending successor intact or ask the OS to reschedule.
                    boolean hasSuccessor = scheduler.hasPendingJob(alternateId);
                    activeRun = null;
                    needsReschedule = !hasSuccessor;
                }
            }
        }
        finished.finishCallback.finish(finished.ownerParams, needsReschedule);
    }

    private void clearPlaybackFloor() {
        playbackFloorEpoch = -1L;
        playbackFloorDeadlineNanos = 0L;
    }

    private long applyPlaybackFloor(long liveEpoch, long liveDelay) {
        if (playbackFloorEpoch < 0L) {
            return liveDelay;
        }
        if (playbackFloorEpoch != liveEpoch) {
            clearPlaybackFloor();
            return liveDelay;
        }
        long remainingNanos = playbackFloorDeadlineNanos - monotonicNanos.getAsLong();
        if (remainingNanos <= 0L) {
            clearPlaybackFloor();
            return liveDelay;
        }
        long remainingMillis = (remainingNanos + 999_999L) / 1_000_000L;
        return Math.max(liveDelay, remainingMillis);
    }

    boolean reconcileSchedule() {
        synchronized (lock) {
            if (!scheduler.isTelevision()) {
                clearPlaybackFloor();
                scheduler.cancelJob(JOB_ID_A);
                scheduler.cancelJob(JOB_ID_B);
                return true;
            }
            long[] live = nativeBridge.currentScheduleIntent();
            long liveEpoch = (live != null && live.length >= 2) ? live[0] : 0L;
            long liveDelay = (live != null && live.length >= 2) ? live[1] : DELAY_STARTING;

            if (liveDelay == DELAY_STARTING) {
                if (activeRun != null) {
                    return true;
                }
                boolean pendingA = scheduler.hasPendingJob(JOB_ID_A);
                boolean pendingB = scheduler.hasPendingJob(JOB_ID_B);
                if (pendingA) {
                    if (pendingB) {
                        scheduler.cancelJob(JOB_ID_B);
                    }
                    return true;
                }
                if (pendingB) {
                    return true;
                }
                return scheduler.scheduleJob(JOB_ID_A, DEFAULT_INTERVAL_MILLIS);
            }
            if (liveDelay == DELAY_UNCONFIGURED) {
                clearPlaybackFloor();
                if (activeRun != null) {
                    scheduler.cancelJob(otherJobId(activeRun.ownerJobId));
                    return true;
                }
                scheduler.cancelJob(JOB_ID_A);
                scheduler.cancelJob(JOB_ID_B);
                return true;
            }

            long clamped = Math.max(applyPlaybackFloor(liveEpoch, liveDelay), MIN_LATENCY_MILLIS);
            if (activeRun != null) {
                return scheduler.scheduleJob(otherJobId(activeRun.ownerJobId), clamped);
            }

            // Idle atomic replacement: schedule the alternate ID first, and
            // cancel the previously pending ID only after RESULT_SUCCESS.
            boolean pendingA = scheduler.hasPendingJob(JOB_ID_A);
            boolean pendingB = scheduler.hasPendingJob(JOB_ID_B);
            int targetId = (pendingA && !pendingB) ? JOB_ID_B : JOB_ID_A;
            int oldId = otherJobId(targetId);
            boolean scheduled = scheduler.scheduleJob(targetId, clamped);
            if (scheduled && ((oldId == JOB_ID_A && pendingA) || (oldId == JOB_ID_B && pendingB))) {
                scheduler.cancelJob(oldId);
            }
            return scheduled;
        }
    }
}
