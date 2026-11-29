package xyz.ponbac.sparrow.shield;

import android.app.job.JobParameters;
import android.app.job.JobService;
import android.content.Context;

public final class CatalogRefreshJobService extends JobService {
    @Override
    public boolean onStartJob(JobParameters params) {
        ShieldNative.ensureLoaded();
        return CatalogRefreshScheduler.coordinator(getApplicationContext())
                .onStartJob(params, params.getJobId(), this::jobFinished);
    }

    @Override
    public boolean onStopJob(JobParameters params) {
        ShieldNative.ensureLoaded();
        return CatalogRefreshScheduler.coordinator(getApplicationContext())
                .onStopJob(params.getJobId());
    }

    static native void nativeRegisterBackgroundRun(long runId);
    static native void nativeCancelBackgroundRun(long runId);
    static native void nativeUnregisterBackgroundRun(long runId);
    static native long[] nativeRunBackgroundRefresh(
            long runId, Context applicationContext, String dataDir);
}
