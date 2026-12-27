package xyz.ponbac.sparrow.shield

import android.app.Activity
import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import java.io.File
import java.io.FileInputStream
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicBoolean

internal enum class InstallOutcome(val code: Int) {
    PENDING_USER_ACTION(0),
    SUCCESS(1),
    ABORTED(2),
    FAILED(3),
}

internal enum class StartupReconciliation {
    NONE,
    CLEAR_COMPLETED,
    ABANDON_STALE,
}

/** Pure, JVM-testable policy for Android PackageInstaller paths, callbacks, and recovery. */
internal object UpdateInstallPolicy {
    fun isPathInsideUpdatesDir(updatesDirCanonical: File, candidateCanonical: File): Boolean {
        val rootPath = updatesDirCanonical.path.trimEnd(File.separatorChar) + File.separatorChar
        return candidateCanonical.path.startsWith(rootPath)
    }

    fun classifyStatus(status: Int): InstallOutcome = when (status) {
        PackageInstaller.STATUS_PENDING_USER_ACTION -> InstallOutcome.PENDING_USER_ACTION
        PackageInstaller.STATUS_SUCCESS -> InstallOutcome.SUCCESS
        PackageInstaller.STATUS_FAILURE_ABORTED -> InstallOutcome.ABORTED
        else -> InstallOutcome.FAILED
    }

    fun isOwnedCallback(sessionId: Int, ownedSessionId: Int): Boolean =
        sessionId > 0 && sessionId == ownedSessionId

    fun isTerminalCallback(outcome: InstallOutcome, hasConfirmIntent: Boolean): Boolean =
        outcome != InstallOutcome.PENDING_USER_ACTION || !hasConfirmIntent

    fun reconcilePreviousSession(
        storedSessionId: Int,
        storedVersionCode: Long,
        currentVersionCode: Long,
    ): StartupReconciliation {
        if (storedSessionId <= 0) return StartupReconciliation.NONE
        return if (storedVersionCode > 0 && currentVersionCode >= storedVersionCode) {
            StartupReconciliation.CLEAR_COMPLETED
        } else {
            StartupReconciliation.ABANDON_STALE
        }
    }
}

/** Process-scoped PackageInstaller bridge owned by the Rust updater worker. */
internal object AppUpdater {
    const val ACTION_INSTALL_RESULT = "xyz.ponbac.sparrow.shield.UPDATE_INSTALL_RESULT"
    const val EXTRA_SESSION_ID = "sparrow_update_session_id"

    private const val PREFS_NAME = "sparrow_updater_state"
    private const val KEY_SESSION_ID = "pending_session_id"
    private const val KEY_VERSION_CODE = "pending_version_code"

    private val initialized = AtomicBoolean(false)
    private val reconcileDone = CountDownLatch(1)
    private val lock = Any()
    private var ownedSessionId: Int = -1
    private var pendingConfirmSessionId: Int = -1
    private var pendingConfirmIntent: Intent? = null

    /** Runs once per process from ShieldActivity.onCreate without blocking the main thread. */
    @JvmStatic
    fun initializeProcessOnce(context: Context, currentVersionCode: Long) {
        if (!initialized.compareAndSet(false, true)) {
            return
        }
        val app = context.applicationContext
        Thread({
            try {
                reconcileOnProcessStart(app, currentVersionCode)
            } finally {
                reconcileDone.countDown()
            }
        }, "sparrow-update-reconcile").apply {
            isDaemon = true
            start()
        }
    }

    /** Blocks background update workers until one-time process startup cleanup completes. */
    @JvmStatic
    fun awaitStartupReconciliation() {
        if (!initialized.get()) {
            return
        }
        try {
            reconcileDone.await()
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
    }

    private fun reconcileOnProcessStart(app: Context, currentVersionCode: Long) {
        val installer = app.packageManager.packageInstaller
        val prefs = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val storedSessionId: Int
        val storedVersionCode: Long
        synchronized(lock) {
            if (ownedSessionId > 0) {
                return
            }
            storedSessionId = prefs.getInt(KEY_SESSION_ID, -1)
            storedVersionCode = prefs.getLong(KEY_VERSION_CODE, -1L)
        }

        try {
            for (info in installer.mySessions) {
                if (!info.isSealed) {
                    tryAbandon(installer, info.sessionId)
                }
            }
        } catch (_: SecurityException) {
        }

        when (UpdateInstallPolicy.reconcilePreviousSession(
            storedSessionId,
            storedVersionCode,
            currentVersionCode,
        )) {
            StartupReconciliation.ABANDON_STALE -> {
                tryAbandon(installer, storedSessionId)
                clearPrefsIfMatching(app, storedSessionId)
            }
            StartupReconciliation.CLEAR_COMPLETED -> clearPrefsIfMatching(app, storedSessionId)
            StartupReconciliation.NONE -> {}
        }

        synchronized(lock) {
            if (ownedSessionId <= 0) {
                sweepUpdatesCache(app)
            }
        }
    }

    @JvmStatic
    fun canRequestPackageInstalls(context: Context): Boolean {
        return try {
            context.packageManager.canRequestPackageInstalls()
        } catch (_: RuntimeException) {
            false
        }
    }

    /** Android still decides, and may ask for confirmation anyway. */
    @JvmStatic
    fun canInstallUnattended(context: Context): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && canRequestPackageInstalls(context)

    @JvmStatic
    fun isNetworkUnmetered(context: Context): Boolean =
        !context.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered

    @JvmStatic
    fun canOpenUnknownSourcesSettings(context: Context): Boolean {
        return try {
            unknownSourcesIntent(context.packageName).resolveActivity(context.packageManager) != null
        } catch (_: RuntimeException) {
            false
        }
    }

    /** Must be called on Android's main thread. */
    @JvmStatic
    fun openUnknownSourcesSettings(activity: Activity): Boolean {
        if (activity.isFinishing || activity.isDestroyed) {
            return false
        }
        return try {
            activity.startActivity(unknownSourcesIntent(activity.packageName))
            true
        } catch (_: ActivityNotFoundException) {
            false
        } catch (_: SecurityException) {
            false
        }
    }

    private fun unknownSourcesIntent(packageName: String): Intent =
        Intent(
            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
            Uri.parse("package:$packageName"),
        )

    /** Returns the session, 0 when Rust refused to register it, or -1 on failure. */
    @JvmStatic
    fun stageAndCommitApk(
        context: Context,
        apkPath: String,
        targetVersionCode: Long,
        unattended: Boolean,
    ): Int {
        awaitStartupReconciliation()
        val app = context.applicationContext
        val updatesDir = File(app.cacheDir, "updates").canonicalFile
        val apkFile = File(apkPath).canonicalFile
        if (!UpdateInstallPolicy.isPathInsideUpdatesDir(updatesDir, apkFile)
            || !apkFile.isFile
            || apkFile.length() <= 0L
        ) {
            return -1
        }

        val installer = app.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(app.packageName)
        params.setSize(apkFile.length())
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            params.setRequireUserAction(
                if (unattended) {
                    PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED
                } else {
                    PackageInstaller.SessionParams.USER_ACTION_REQUIRED
                },
            )
        }

        var sessionId = -1
        return try {
            sessionId = installer.createSession(params)
            installer.openSession(sessionId).use { session ->
                FileInputStream(apkFile).use { input ->
                    session.openWrite("sparrow-update.apk", 0, apkFile.length()).use { output ->
                        input.copyTo(output, bufferSize = 64 * 1024)
                        session.fsync(output)
                    }
                }

                // Register ownership with Kotlin and Rust before commit() can deliver any broadcast.
                synchronized(lock) {
                    ownedSessionId = sessionId
                    pendingConfirmSessionId = -1
                    pendingConfirmIntent = null
                }

                // Flush durably before session.commit() so startup recovery survives sudden death.
                val persisted = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putInt(KEY_SESSION_ID, sessionId)
                    .putLong(KEY_VERSION_CODE, targetVersionCode)
                    .commit()
                if (!persisted) {
                    throw IOException("Failed to persist update session ownership")
                }

                val callbackIntent = Intent(app, UpdateInstallReceiver::class.java).apply {
                    action = ACTION_INSTALL_RESULT
                    putExtra(EXTRA_SESSION_ID, sessionId)
                }
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
                val pending = PendingIntent.getBroadcast(app, sessionId, callbackIntent, flags)
                // Last, because a viewer who came back in the meantime must not be interrupted.
                if (!ShieldActivity.nativeRegisterInstallSession(sessionId, unattended)) {
                    abandonSession(app, sessionId)
                    return 0
                }
                session.commit(pending.intentSender)
            }
            sessionId
        } catch (_: Exception) {
            if (sessionId > 0) {
                synchronized(lock) {
                    if (ownedSessionId == sessionId) {
                        ownedSessionId = -1
                    }
                    if (pendingConfirmSessionId == sessionId) {
                        pendingConfirmSessionId = -1
                        pendingConfirmIntent = null
                    }
                }
                tryAbandon(installer, sessionId)
                clearPrefsIfMatching(app, sessionId)
            }
            -1
        }
    }

    @JvmStatic
    fun hasPendingConfirmation(sessionId: Int): Boolean = synchronized(lock) {
        UpdateInstallPolicy.isOwnedCallback(sessionId, ownedSessionId)
            && pendingConfirmSessionId == sessionId
            && pendingConfirmIntent != null
    }

    /**
     * Atomically consumes the pending confirmation intent and starts it on Android's main thread
     * so a session confirmation can never be launched twice.
     */
    @JvmStatic
    fun launchPendingConfirmation(activity: Activity, sessionId: Int): Boolean {
        if (activity.isFinishing || activity.isDestroyed) {
            return false
        }
        val intent = synchronized(lock) {
            if (UpdateInstallPolicy.isOwnedCallback(sessionId, ownedSessionId)
                && pendingConfirmSessionId == sessionId
            ) {
                val taken = pendingConfirmIntent
                pendingConfirmSessionId = -1
                pendingConfirmIntent = null
                taken
            } else {
                null
            }
        } ?: return false

        return try {
            activity.startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
    }

    @JvmStatic
    fun abandonSession(context: Context, sessionId: Int) {
        val app = context.applicationContext
        synchronized(lock) {
            if (ownedSessionId == sessionId) {
                ownedSessionId = -1
            }
            if (pendingConfirmSessionId == sessionId) {
                pendingConfirmSessionId = -1
                pendingConfirmIntent = null
            }
        }
        if (sessionId > 0) {
            tryAbandon(app.packageManager.packageInstaller, sessionId)
            clearPrefsIfMatching(app, sessionId)
        }
    }

    fun onInstallBroadcast(
        context: Context,
        sessionId: Int,
        status: Int,
        confirmIntent: Intent?,
    ) {
        val app = context.applicationContext
        val outcome = UpdateInstallPolicy.classifyStatus(status)
        if (!initialized.get()) {
            // Cold-started receiver before ShieldActivity loaded libsparrow_shield.so:
            // only touch state belonging to the persisted session.
            val storedSessionId = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .getInt(KEY_SESSION_ID, -1)
            if (!UpdateInstallPolicy.isOwnedCallback(sessionId, storedSessionId)) {
                return
            }
            if (outcome == InstallOutcome.PENDING_USER_ACTION) {
                tryAbandon(app.packageManager.packageInstaller, sessionId)
                clearPrefsIfMatching(app, sessionId)
            } else {
                clearPrefsIfMatching(app, sessionId)
                sweepUpdatesCache(app)
            }
            return
        }

        val isTerminal = UpdateInstallPolicy.isTerminalCallback(outcome, confirmIntent != null)
        val accepted = synchronized(lock) {
            if (!UpdateInstallPolicy.isOwnedCallback(sessionId, ownedSessionId)) {
                false
            } else {
                if (!isTerminal && confirmIntent != null) {
                    pendingConfirmSessionId = sessionId
                    pendingConfirmIntent = confirmIntent
                } else {
                    ownedSessionId = -1
                    if (pendingConfirmSessionId == sessionId) {
                        pendingConfirmSessionId = -1
                        pendingConfirmIntent = null
                    }
                }
                true
            }
        }
        if (!accepted) {
            return
        }

        if (isTerminal) {
            if (outcome == InstallOutcome.PENDING_USER_ACTION && confirmIntent == null) {
                tryAbandon(app.packageManager.packageInstaller, sessionId)
            }
            clearPrefsIfMatching(app, sessionId)
        }

        ShieldActivity.dispatchInstallStatus(sessionId, outcome.code, confirmIntent != null)
    }

    private fun tryAbandon(installer: PackageInstaller, sessionId: Int) {
        try {
            installer.abandonSession(sessionId)
        } catch (_: SecurityException) {
        } catch (_: IllegalArgumentException) {
        }
    }

    private fun clearPrefsIfMatching(context: Context, sessionId: Int) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        if (prefs.getInt(KEY_SESSION_ID, -1) == sessionId) {
            prefs.edit()
                .remove(KEY_SESSION_ID)
                .remove(KEY_VERSION_CODE)
                .commit()
        }
    }

    private fun sweepUpdatesCache(context: Context) {
        val dir = File(context.cacheDir, "updates")
        if (!dir.isDirectory) return
        dir.listFiles()?.forEach { file ->
            if (file.isFile) {
                file.delete()
            }
        }
    }
}
