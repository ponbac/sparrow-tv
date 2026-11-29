package xyz.ponbac.sparrow.shield

import android.content.pm.PackageInstaller
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class UpdateInstallPolicyTest {
    @Test
    fun rejects_paths_outside_updates_cache_directory() {
        val root = File("/tmp/sparrow-cache/updates")
        assertTrue(
            UpdateInstallPolicy.isPathInsideUpdatesDir(
                root,
                File("/tmp/sparrow-cache/updates/sparrow-0.12.0.apk"),
            ),
        )
        assertFalse(
            UpdateInstallPolicy.isPathInsideUpdatesDir(
                root,
                File("/tmp/sparrow-cache/updates-evil/sparrow-0.12.0.apk"),
            ),
        )
        assertFalse(
            UpdateInstallPolicy.isPathInsideUpdatesDir(
                root,
                File("/tmp/sparrow-cache/sparrow-0.12.0.apk"),
            ),
        )
        assertFalse(UpdateInstallPolicy.isPathInsideUpdatesDir(root, root))
    }

    @Test
    fun classifies_package_installer_status_codes() {
        assertEquals(
            InstallOutcome.PENDING_USER_ACTION,
            UpdateInstallPolicy.classifyStatus(PackageInstaller.STATUS_PENDING_USER_ACTION),
        )
        assertEquals(
            InstallOutcome.SUCCESS,
            UpdateInstallPolicy.classifyStatus(PackageInstaller.STATUS_SUCCESS),
        )
        assertEquals(
            InstallOutcome.ABORTED,
            UpdateInstallPolicy.classifyStatus(PackageInstaller.STATUS_FAILURE_ABORTED),
        )
        assertEquals(
            InstallOutcome.FAILED,
            UpdateInstallPolicy.classifyStatus(PackageInstaller.STATUS_FAILURE_INVALID),
        )
        assertEquals(
            InstallOutcome.FAILED,
            UpdateInstallPolicy.classifyStatus(PackageInstaller.STATUS_FAILURE_CONFLICT),
        )
    }

    @Test
    fun reconciles_previous_committed_session_after_process_death() {
        assertEquals(
            StartupReconciliation.NONE,
            UpdateInstallPolicy.reconcilePreviousSession(-1, -1L, 11_004L),
        )
        assertEquals(
            StartupReconciliation.CLEAR_COMPLETED,
            UpdateInstallPolicy.reconcilePreviousSession(42, 12_000L, 12_000L),
        )
        assertEquals(
            StartupReconciliation.CLEAR_COMPLETED,
            UpdateInstallPolicy.reconcilePreviousSession(42, 12_000L, 12_001L),
        )
        assertEquals(
            StartupReconciliation.ABANDON_STALE,
            UpdateInstallPolicy.reconcilePreviousSession(42, 12_000L, 11_004L),
        )
    }

    @Test
    fun accepts_only_callbacks_matching_owned_session() {
        assertTrue(UpdateInstallPolicy.isOwnedCallback(42, 42))
        assertFalse(UpdateInstallPolicy.isOwnedCallback(41, 42))
        assertFalse(UpdateInstallPolicy.isOwnedCallback(-1, -1))
        assertFalse(UpdateInstallPolicy.isOwnedCallback(0, 0))
    }

    @Test
    fun treats_missing_confirm_intent_as_terminal_callback() {
        assertFalse(UpdateInstallPolicy.isTerminalCallback(InstallOutcome.PENDING_USER_ACTION, true))
        assertTrue(UpdateInstallPolicy.isTerminalCallback(InstallOutcome.PENDING_USER_ACTION, false))
        assertTrue(UpdateInstallPolicy.isTerminalCallback(InstallOutcome.SUCCESS, false))
        assertTrue(UpdateInstallPolicy.isTerminalCallback(InstallOutcome.ABORTED, false))
        assertTrue(UpdateInstallPolicy.isTerminalCallback(InstallOutcome.FAILED, false))
    }
}
