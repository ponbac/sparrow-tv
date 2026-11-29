package xyz.ponbac.sparrow.shield;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.DEFAULT_INTERVAL_MILLIS;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.DELAY_STARTING;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.DELAY_UNCONFIGURED;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.JOB_ID_A;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.JOB_ID_B;
import static xyz.ponbac.sparrow.shield.CatalogRefreshCoordinator.MIN_LATENCY_MILLIS;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Queue;
import java.util.concurrent.AbstractExecutorService;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.LongFunction;
import org.junit.After;
import org.junit.Test;

public final class CatalogRefreshCoordinatorTest {
    private static final long[] NO_PLAYBACK_FLOOR = new long[] {0L, -1L};
    private final List<ExecutorService> executors = new ArrayList<>();

    @After
    public void tearDown() {
        for (ExecutorService executor : executors) {
            executor.shutdownNow();
        }
    }

    private ExecutorService newFifoExecutor() {
        ExecutorService executor = Executors.newSingleThreadExecutor(r -> {
            Thread t = new Thread(r, "test-sparrow-bg");
            t.setDaemon(true);
            return t;
        });
        executors.add(executor);
        return executor;
    }

    /** Single-threaded FIFO executor that pauses before executing its first task. */
    private static final class GatedFirstTaskExecutor extends AbstractExecutorService {
        private final ExecutorService delegate;
        private final CountDownLatch firstQueued;
        private final CountDownLatch releaseFirst;
        private final AtomicBoolean gated = new AtomicBoolean(false);

        GatedFirstTaskExecutor(
                ExecutorService delegate, CountDownLatch firstQueued, CountDownLatch releaseFirst) {
            this.delegate = delegate;
            this.firstQueued = firstQueued;
            this.releaseFirst = releaseFirst;
        }

        @Override
        public void execute(Runnable command) {
            if (gated.compareAndSet(false, true)) {
                delegate.execute(() -> {
                    firstQueued.countDown();
                    try {
                        assertTrue(releaseFirst.await(5, TimeUnit.SECONDS));
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                    command.run();
                });
            } else {
                delegate.execute(command);
            }
        }

        @Override
        public void shutdown() {
            delegate.shutdown();
        }

        @Override
        public List<Runnable> shutdownNow() {
            return delegate.shutdownNow();
        }

        @Override
        public boolean isShutdown() {
            return delegate.isShutdown();
        }

        @Override
        public boolean isTerminated() {
            return delegate.isTerminated();
        }

        @Override
        public boolean awaitTermination(long timeout, TimeUnit unit) throws InterruptedException {
            return delegate.awaitTermination(timeout, unit);
        }
    }

    private static final class FakeScheduler implements CatalogRefreshCoordinator.SchedulerBackend {
        boolean television = true;
        boolean failNextSchedule = false;
        final Map<Integer, Long> pendingJobs = new HashMap<>();
        final List<String> log = new ArrayList<>();

        @Override
        public synchronized boolean isTelevision() {
            return television;
        }

        @Override
        public synchronized boolean hasPendingJob(int jobId) {
            return pendingJobs.containsKey(jobId);
        }

        @Override
        public synchronized boolean scheduleJob(int jobId, long delayMillis) {
            log.add("schedule:" + jobId + ":" + delayMillis);
            if (failNextSchedule) {
                failNextSchedule = false;
                return false;
            }
            pendingJobs.put(jobId, delayMillis);
            return true;
        }

        @Override
        public synchronized void cancelJob(int jobId) {
            log.add("cancel:" + jobId);
            pendingJobs.remove(jobId);
        }
    }

    private static final class FakeNativeBridge implements CatalogRefreshCoordinator.NativeBridge {
        final ConcurrentHashMap<Long, AtomicBoolean> registeredRuns = new ConcurrentHashMap<>();
        final List<Long> runHistory = new ArrayList<>();
        final List<Long> unregisteredHistory = new ArrayList<>();
        volatile long[] liveIntent = new long[] {1L, DEFAULT_INTERVAL_MILLIS};
        volatile LongFunction<long[]> runner = runId -> NO_PLAYBACK_FLOOR;

        @Override
        public void registerRun(long runId) {
            registeredRuns.put(runId, new AtomicBoolean(false));
        }

        @Override
        public void cancelRun(long runId) {
            AtomicBoolean cancelled = registeredRuns.get(runId);
            if (cancelled != null) {
                cancelled.set(true);
            }
        }

        @Override
        public void unregisterRun(long runId) {
            registeredRuns.remove(runId);
            synchronized (unregisteredHistory) {
                unregisteredHistory.add(runId);
            }
        }

        boolean isCancelled(long runId) {
            AtomicBoolean cancelled = registeredRuns.get(runId);
            return cancelled == null || cancelled.get();
        }

        @Override
        public long[] runBackgroundRefresh(long runId) {
            synchronized (runHistory) {
                runHistory.add(runId);
            }
            return runner.apply(runId);
        }

        @Override
        public long[] currentScheduleIntent() {
            return liveIntent;
        }
    }

    private static final class ManualMainDispatcher
            implements CatalogRefreshCoordinator.MainDispatcher {
        private final Queue<Runnable> queue = new ArrayDeque<>();
        private final Object monitor = new Object();

        @Override
        public void post(Runnable runnable) {
            synchronized (monitor) {
                queue.add(runnable);
                monitor.notifyAll();
            }
        }

        void waitForAtLeast(int count) throws InterruptedException {
            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
            synchronized (monitor) {
                while (queue.size() < count) {
                    long remainingMs = TimeUnit.NANOSECONDS.toMillis(deadline - System.nanoTime());
                    if (remainingMs <= 0) {
                        throw new AssertionError(
                                "Timed out waiting for " + count + " main callbacks; had " + queue.size());
                    }
                    monitor.wait(remainingMs);
                }
            }
        }

        int drainAll() {
            int ran = 0;
            while (true) {
                Runnable next;
                synchronized (monitor) {
                    next = queue.poll();
                }
                if (next == null) {
                    return ran;
                }
                next.run();
                ran++;
            }
        }
    }

    private record FinishCall(String params, boolean needsReschedule) {}

    @Test
    public void secondStartWhileFirstStalledIsRejectedAndStopCancelsFirstOnly() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CountDownLatch aEntered = new CountDownLatch(1);
        CountDownLatch aObservedCancel = new CountDownLatch(1);

        bridge.runner = runId -> {
            aEntered.countDown();
            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
            while (!bridge.isCancelled(runId) && System.nanoTime() < deadline) {
                try {
                    Thread.sleep(5);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                    break;
                }
            }
            if (bridge.isCancelled(runId)) {
                aObservedCancel.countDown();
            }
            return NO_PLAYBACK_FLOOR;
        };

        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertTrue(aEntered.await(5, TimeUnit.SECONDS));

        // Second start on alternate ID while A is running returns false and does not clobber A.
        assertFalse(coordinator.onStartJob("B", JOB_ID_B, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertFalse(coordinator.onStopJob(JOB_ID_B));

        // Stopping A cancels A's worker and requests OS reschedule.
        assertTrue(coordinator.onStopJob(JOB_ID_A));
        assertTrue(aObservedCancel.await(5, TimeUnit.SECONDS));

        main.waitForAtLeast(1);
        main.drainAll();
        // Stopped job must never call jobFinished.
        assertTrue(finishes.isEmpty());
    }

    @Test
    public void stopBeforeWorkerRunnableStartsUnregistersAndAllowsRetry() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CountDownLatch firstQueued = new CountDownLatch(1);
        CountDownLatch releaseFirst = new CountDownLatch(1);

        CatalogRefreshCoordinator<String> coordinator = new CatalogRefreshCoordinator<>(
                scheduler,
                bridge,
                main,
                new GatedFirstTaskExecutor(newFifoExecutor(), firstQueued, releaseFirst));
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A1", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertTrue(firstQueued.await(5, TimeUnit.SECONDS));

        // Stop A1 before its worker runnable even checks activeRun, then queue retry A2.
        assertTrue(coordinator.onStopJob(JOB_ID_A));
        assertTrue(coordinator.onStartJob("A2", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));

        releaseFirst.countDown();
        main.waitForAtLeast(1);
        main.drainAll();

        // Run 1 never entered nativeRunBackgroundRefresh and was unregistered; Run 2 completed.
        synchronized (bridge.runHistory) {
            assertEquals(List.of(2L), bridge.runHistory);
        }
        synchronized (bridge.unregisteredHistory) {
            assertTrue(bridge.unregisteredHistory.contains(1L));
        }
        assertEquals(List.of(new FinishCall("A2", false)), finishes);
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void stopDuringNativeEntryHandoffObservesRegisteredTokenAndAllowsRetry() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CountDownLatch nativeEntry = new CountDownLatch(1);
        CountDownLatch releaseNativeEntry = new CountDownLatch(1);
        AtomicInteger run1SawCancelled = new AtomicInteger();
        AtomicInteger run2Completed = new AtomicInteger();

        bridge.runner = runId -> {
            if (runId == 1L) {
                // Pause at JNI entry after the runnable passed its activeRun check
                // and before native work inspects the pre-registered cancel token.
                nativeEntry.countDown();
                try {
                    assertTrue(releaseNativeEntry.await(5, TimeUnit.SECONDS));
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                }
                if (bridge.isCancelled(runId)) {
                    run1SawCancelled.incrementAndGet();
                    return NO_PLAYBACK_FLOOR;
                }
                throw new AssertionError("Run 1 missed cancellation across pre-native handoff");
            }
            run2Completed.incrementAndGet();
            return NO_PLAYBACK_FLOOR;
        };

        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A1", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertTrue(nativeEntry.await(5, TimeUnit.SECONDS));

        // OS stops A1 and retries A2 while A1 is at native entry.
        assertTrue(coordinator.onStopJob(JOB_ID_A));
        assertTrue(coordinator.onStartJob("A2", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));

        releaseNativeEntry.countDown();
        main.waitForAtLeast(2);
        main.drainAll();

        assertEquals(1, run1SawCancelled.get());
        assertEquals(1, run2Completed.get());
        assertEquals(List.of(new FinishCall("A2", false)), finishes);
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void stopAndRetrySerializeThroughFifoExecutorUntilFirstWorkerExits() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CountDownLatch a1Entered = new CountDownLatch(1);
        CountDownLatch a1SawCancel = new CountDownLatch(1);
        CountDownLatch releaseA1 = new CountDownLatch(1);
        AtomicInteger activeNativeWorkers = new AtomicInteger();
        AtomicInteger maxConcurrentNativeWorkers = new AtomicInteger();

        bridge.runner = runId -> {
            int active = activeNativeWorkers.incrementAndGet();
            maxConcurrentNativeWorkers.accumulateAndGet(active, Math::max);
            try {
                if (runId == 1L) {
                    a1Entered.countDown();
                    long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
                    while (!bridge.isCancelled(runId) && System.nanoTime() < deadline) {
                        Thread.sleep(5);
                    }
                    assertTrue(bridge.isCancelled(runId));
                    a1SawCancel.countDown();
                    assertTrue(releaseA1.await(5, TimeUnit.SECONDS));
                    return NO_PLAYBACK_FLOOR;
                }
                return NO_PLAYBACK_FLOOR;
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return NO_PLAYBACK_FLOOR;
            } finally {
                activeNativeWorkers.decrementAndGet();
            }
        };

        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A1", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertTrue(a1Entered.await(5, TimeUnit.SECONDS));
        assertTrue(coordinator.onStopJob(JOB_ID_A));
        assertTrue(a1SawCancel.await(5, TimeUnit.SECONDS));

        // Retry starts while A1 is still draining.
        assertTrue(coordinator.onStartJob("A2", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        Thread.sleep(40);
        synchronized (bridge.runHistory) {
            assertEquals(List.of(1L), bridge.runHistory);
        }

        releaseA1.countDown();
        main.waitForAtLeast(2);
        main.drainAll();

        assertEquals(1, maxConcurrentNativeWorkers.get());
        synchronized (bridge.runHistory) {
            assertEquals(List.of(1L, 2L), bridge.runHistory);
        }
        assertEquals(List.of(new FinishCall("A2", false)), finishes);
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void completionReconcilesLiveIntentAndDoesNotCancelActivityScheduledSuccessor()
            throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CountDownLatch workerDone = new CountDownLatch(1);

        // Worker runs while unconfigured (epoch 1), then Activity configures (epoch 2) before completion runs.
        bridge.liveIntent = new long[] {1L, DELAY_UNCONFIGURED};
        bridge.runner = runId -> {
            workerDone.countDown();
            return NO_PLAYBACK_FLOOR;
        };

        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        assertTrue(workerDone.await(5, TimeUnit.SECONDS));
        main.waitForAtLeast(1);

        // Before A's completion callback runs on main, Activity saves config (epoch 2) and reconciles.
        bridge.liveIntent = new long[] {2L, 30_000L};
        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));

        // Now A's completion runs and sees live intent (epoch 2, 30s) rather than stale worker Unconfigured.
        main.drainAll();
        assertEquals(List.of(new FinishCall("A", false)), finishes);
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));
        assertEquals(Long.valueOf(30_000L), scheduler.pendingJobs.get(JOB_ID_B));
    }

    @Test
    public void reconcileAndCompletionDuringConfigTransitionPreservePendingJob() throws Exception {
        // 1. onStop reconcile while config replacement is in recovery (DELAY_STARTING)
        //    must keep existing pending job instead of cancelling it.
        {
            FakeScheduler scheduler = new FakeScheduler();
            FakeNativeBridge bridge = new FakeNativeBridge();
            ManualMainDispatcher main = new ManualMainDispatcher();
            scheduler.pendingJobs.put(JOB_ID_A, DEFAULT_INTERVAL_MILLIS);
            bridge.liveIntent = new long[] {2L, DELAY_STARTING};
            CatalogRefreshCoordinator<String> coordinator =
                    new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());

            assertTrue(coordinator.reconcileSchedule());
            assertTrue(scheduler.hasPendingJob(JOB_ID_A));
        }

        // 2. Worker completion during config replacement recovery (DELAY_STARTING):
        //    no successor -> needsReschedule = true; existing successor B -> preserve B, needsReschedule = false.
        {
            FakeScheduler scheduler = new FakeScheduler();
            FakeNativeBridge bridge = new FakeNativeBridge();
            ManualMainDispatcher main = new ManualMainDispatcher();
            bridge.liveIntent = new long[] {2L, DELAY_STARTING};
            CatalogRefreshCoordinator<String> coordinator =
                    new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
            List<FinishCall> finishes = new ArrayList<>();

            assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
            main.waitForAtLeast(1);
            main.drainAll();
            assertEquals(List.of(new FinishCall("A", true)), finishes);
        }
        {
            FakeScheduler scheduler = new FakeScheduler();
            FakeNativeBridge bridge = new FakeNativeBridge();
            ManualMainDispatcher main = new ManualMainDispatcher();
            bridge.liveIntent = new long[] {2L, 60_000L};
            CatalogRefreshCoordinator<String> coordinator =
                    new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
            List<FinishCall> finishes = new ArrayList<>();

            assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
            main.waitForAtLeast(1);
            assertTrue(coordinator.reconcileSchedule());
            assertTrue(scheduler.hasPendingJob(JOB_ID_B));
            bridge.liveIntent = new long[] {3L, DELAY_STARTING};
            main.drainAll();
            assertEquals(List.of(new FinishCall("A", false)), finishes);
            assertTrue(scheduler.hasPendingJob(JOB_ID_B));
        }
    }

    @Test
    public void completionOnGenuineUnconfiguredCancelsAlternateAndDoesNotReschedule()
            throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        bridge.liveIntent = new long[] {2L, 60_000L};
        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        main.waitForAtLeast(1);
        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.hasPendingJob(JOB_ID_B));
        bridge.liveIntent = new long[] {3L, DELAY_UNCONFIGURED};
        main.drainAll();

        assertEquals(List.of(new FinishCall("A", false)), finishes);
        assertFalse(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void idleReplacementFailurePreservesExistingPendingJob() {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());

        scheduler.pendingJobs.put(JOB_ID_A, DEFAULT_INTERVAL_MILLIS);
        bridge.liveIntent = new long[] {2L, 60_000L};
        scheduler.failNextSchedule = true;

        assertFalse(coordinator.reconcileSchedule());
        assertTrue(scheduler.hasPendingJob(JOB_ID_A));
        assertFalse(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void scheduleFailureOnCompletionRequestsOsReschedule() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        bridge.liveIntent = new long[] {1L, DEFAULT_INTERVAL_MILLIS};
        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        main.waitForAtLeast(1);
        scheduler.failNextSchedule = true;
        main.drainAll();

        assertEquals(List.of(new FinishCall("A", true)), finishes);
        assertFalse(scheduler.hasPendingJob(JOB_ID_B));
    }

    @Test
    public void nonTelevisionCancelsBothJobIdsAndNeverSchedules() {
        FakeScheduler scheduler = new FakeScheduler();
        scheduler.television = false;
        scheduler.pendingJobs.put(JOB_ID_A, DEFAULT_INTERVAL_MILLIS);
        scheduler.pendingJobs.put(JOB_ID_B, DEFAULT_INTERVAL_MILLIS);
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());

        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.pendingJobs.isEmpty());

        scheduler.pendingJobs.put(JOB_ID_B, DEFAULT_INTERVAL_MILLIS);
        assertFalse(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> {}));
        assertTrue(scheduler.pendingJobs.isEmpty());
    }

    @Test
    public void playbackFloorAppliesOnMatchingEpochAndIsIgnoredAfterConfigChange()
            throws Exception {
        long fifteenMinutes = 15L * 60L * 1000L;

        // Matching epoch (covers both pure SkippedPlayback and mixed Completed+SkippedPlayback):
        // liveDelay == 0ms is raised to the 15-minute floor, AND a subsequent
        // onStop reconcileSchedule() on the same epoch retains the remaining floor
        // instead of shortening the job to MIN_LATENCY_MILLIS.
        {
            FakeScheduler scheduler = new FakeScheduler();
            FakeNativeBridge bridge = new FakeNativeBridge();
            ManualMainDispatcher main = new ManualMainDispatcher();
            long[] nowNanos = new long[] {1_000_000_000L};
            bridge.liveIntent = new long[] {4L, 0L};
            bridge.runner = runId -> new long[] {4L, fifteenMinutes};

            CatalogRefreshCoordinator<String> coordinator = new CatalogRefreshCoordinator<>(
                    scheduler, bridge, main, newFifoExecutor(), () -> nowNanos[0]);
            List<FinishCall> finishes = new ArrayList<>();

            assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
            main.waitForAtLeast(1);
            main.drainAll();

            assertEquals(List.of(new FinishCall("A", false)), finishes);
            assertEquals(Long.valueOf(fifteenMinutes), scheduler.pendingJobs.get(JOB_ID_B));

            // Two minutes later, Activity onStop reconciles on the same epoch with liveDelay == 0ms:
            // must preserve the remaining 13 minutes rather than collapsing to 1 second.
            nowNanos[0] += TimeUnit.MINUTES.toNanos(2);
            assertTrue(coordinator.reconcileSchedule());
            assertTrue(scheduler.hasPendingJob(JOB_ID_A));
            assertEquals(Long.valueOf(13L * 60L * 1000L), scheduler.pendingJobs.get(JOB_ID_A));

            // Once configuration epoch advances to 5, the old epoch-4 playback floor is cleared.
            bridge.liveIntent = new long[] {5L, 0L};
            assertTrue(coordinator.reconcileSchedule());
            assertTrue(scheduler.hasPendingJob(JOB_ID_B));
            assertEquals(Long.valueOf(MIN_LATENCY_MILLIS), scheduler.pendingJobs.get(JOB_ID_B));
        }

        // Config epoch changed between worker completion (epoch 4) and main-thread reconciliation
        // (epoch 5): old playback floor MUST NOT delay the newly saved configuration.
        {
            FakeScheduler scheduler = new FakeScheduler();
            FakeNativeBridge bridge = new FakeNativeBridge();
            ManualMainDispatcher main = new ManualMainDispatcher();
            bridge.liveIntent = new long[] {4L, 0L};
            bridge.runner = runId -> new long[] {4L, fifteenMinutes};

            CatalogRefreshCoordinator<String> coordinator =
                    new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
            List<FinishCall> finishes = new ArrayList<>();

            assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
            main.waitForAtLeast(1);
            bridge.liveIntent = new long[] {5L, 0L};
            main.drainAll();

            assertEquals(List.of(new FinishCall("A", false)), finishes);
            assertEquals(Long.valueOf(MIN_LATENCY_MILLIS), scheduler.pendingJobs.get(JOB_ID_B));
        }
    }

    @Test
    public void completionClampsZeroDelayToMinimumLatency() throws Exception {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        bridge.liveIntent = new long[] {1L, 0L};

        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());
        List<FinishCall> finishes = new ArrayList<>();

        assertTrue(coordinator.onStartJob("A", JOB_ID_A, (p, r) -> finishes.add(new FinishCall(p, r))));
        main.waitForAtLeast(1);
        main.drainAll();

        assertEquals(List.of(new FinishCall("A", false)), finishes);
        assertEquals(Long.valueOf(MIN_LATENCY_MILLIS), scheduler.pendingJobs.get(JOB_ID_B));
    }

    @Test
    public void firstTimeSaveCompletingAfterActivityStopReschedulesJob() {
        FakeScheduler scheduler = new FakeScheduler();
        FakeNativeBridge bridge = new FakeNativeBridge();
        ManualMainDispatcher main = new ManualMainDispatcher();
        CatalogRefreshCoordinator<String> coordinator =
                new CatalogRefreshCoordinator<>(scheduler, bridge, main, newFifoExecutor());

        // 1. Activity launches cold -> reconciles while starting and schedules JOB_ID_A.
        bridge.liveIntent = new long[] {0L, DELAY_STARTING};
        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.hasPendingJob(JOB_ID_A));

        // 2. Activity finishes while first-time Source Configuration save has not
        //    installed its configuration yet -> onStop sees Unconfigured and cancels jobs.
        bridge.liveIntent = new long[] {1L, DELAY_UNCONFIGURED};
        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.pendingJobs.isEmpty());

        // 3. The admitted save finishes in Rust and invokes process-wide
        //    reconcileSchedule() via application context after Activity is gone.
        bridge.liveIntent = new long[] {2L, DEFAULT_INTERVAL_MILLIS};
        assertTrue(coordinator.reconcileSchedule());
        assertTrue(scheduler.hasPendingJob(JOB_ID_A));
        assertEquals(Long.valueOf(DEFAULT_INTERVAL_MILLIS), scheduler.pendingJobs.get(JOB_ID_A));
    }
}
