package xyz.ponbac.sparrow.shield;

import android.app.UiModeManager;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.content.ComponentName;
import android.content.Context;
import android.content.res.Configuration;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;

final class CatalogRefreshScheduler {
    private static volatile CatalogRefreshCoordinator<JobParameters> instance;

    private CatalogRefreshScheduler() {}

    static CatalogRefreshCoordinator<JobParameters> coordinator(Context context) {
        CatalogRefreshCoordinator<JobParameters> existing = instance;
        if (existing != null) {
            return existing;
        }
        synchronized (CatalogRefreshScheduler.class) {
            if (instance == null) {
                Context appContext = context.getApplicationContext();
                Handler main = new Handler(Looper.getMainLooper());
                instance = new CatalogRefreshCoordinator<>(
                        new AndroidSchedulerBackend(appContext),
                        new AndroidNativeBridge(appContext),
                        main::post,
                        SystemClock::elapsedRealtimeNanos);
            }
            return instance;
        }
    }

    static boolean reconcileSchedule(Context context) {
        ShieldNative.ensureLoaded();
        return coordinator(context).reconcileSchedule();
    }

    private static final class AndroidSchedulerBackend
            implements CatalogRefreshCoordinator.SchedulerBackend {
        private final Context appContext;

        AndroidSchedulerBackend(Context appContext) {
            this.appContext = appContext;
        }

        @Override
        public boolean isTelevision() {
            UiModeManager uiMode = appContext.getSystemService(UiModeManager.class);
            return uiMode != null
                    && uiMode.getCurrentModeType() == Configuration.UI_MODE_TYPE_TELEVISION;
        }

        @Override
        public boolean hasPendingJob(int jobId) {
            JobScheduler scheduler = appContext.getSystemService(JobScheduler.class);
            return scheduler != null && scheduler.getPendingJob(jobId) != null;
        }

        @Override
        public boolean scheduleJob(int jobId, long delayMillis) {
            JobScheduler scheduler = appContext.getSystemService(JobScheduler.class);
            if (scheduler == null) {
                return false;
            }
            JobInfo info = new JobInfo.Builder(
                    jobId,
                    new ComponentName(appContext, CatalogRefreshJobService.class))
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                    .setMinimumLatency(Math.max(delayMillis, CatalogRefreshCoordinator.MIN_LATENCY_MILLIS))
                    .setPersisted(true)
                    .build();
            return scheduler.schedule(info) == JobScheduler.RESULT_SUCCESS;
        }

        @Override
        public void cancelJob(int jobId) {
            JobScheduler scheduler = appContext.getSystemService(JobScheduler.class);
            if (scheduler != null) {
                scheduler.cancel(jobId);
            }
        }
    }

    private static final class AndroidNativeBridge
            implements CatalogRefreshCoordinator.NativeBridge {
        private final Context appContext;

        AndroidNativeBridge(Context appContext) {
            this.appContext = appContext;
        }

        @Override
        public void registerRun(long runId) {
            CatalogRefreshJobService.nativeRegisterBackgroundRun(runId);
        }

        @Override
        public void cancelRun(long runId) {
            CatalogRefreshJobService.nativeCancelBackgroundRun(runId);
        }

        @Override
        public void unregisterRun(long runId) {
            CatalogRefreshJobService.nativeUnregisterBackgroundRun(runId);
        }

        @Override
        public long[] runBackgroundRefresh(long runId) {
            return CatalogRefreshJobService.nativeRunBackgroundRefresh(
                    runId, appContext, appContext.getDataDir().getAbsolutePath());
        }

        @Override
        public long[] currentScheduleIntent() {
            return nativeCurrentScheduleIntent();
        }
    }

    static native long[] nativeCurrentScheduleIntent();
}
