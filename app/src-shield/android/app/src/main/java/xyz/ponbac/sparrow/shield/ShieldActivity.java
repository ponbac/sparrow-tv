package xyz.ponbac.sparrow.shield;

import android.app.Activity;
import android.app.UiModeManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.widget.FrameLayout;
import dev.rune.RuneView;

import java.io.FileDescriptor;
import java.io.PrintWriter;
import java.util.concurrent.atomic.AtomicLong;

public final class ShieldActivity extends Activity {
    private static final AtomicLong NEXT_HOST_ID = new AtomicLong(1);
    private final Handler main = new Handler(Looper.getMainLooper());
    private long hostId;
    private ShieldPlayback playback;
    private RuneView guide;
    private boolean activityResumed;
    private HandheldWindow handheld;
    private boolean started;
    private boolean imeVisible;

    static {
        ShieldNative.ensureLoaded();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        nativePrewarm(getCacheDir().getAbsolutePath());
        hostId = NEXT_HOST_ID.getAndIncrement();
        UiModeManager uiMode = getSystemService(UiModeManager.class);
        boolean isTelevision = uiMode != null
                && uiMode.getCurrentModeType() == Configuration.UI_MODE_TYPE_TELEVISION;

        FrameLayout root = new FrameLayout(this) {
            @Override
            public boolean dispatchKeyEventPreIme(KeyEvent event) {
                if (isTelevision && Build.VERSION.SDK_INT < 33
                        && event.getKeyCode() == KeyEvent.KEYCODE_BACK && guide.onCheckIsTextEditor()) {
                    if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled()) {
                        guideBack();
                    }
                    return true;
                }
                return super.dispatchKeyEventPreIme(event);
            }
        };
        String versionName = "";
        long versionCode = 0L;
        try {
            PackageInfo info = getPackageManager().getPackageInfo(getPackageName(), 0);
            if (info.versionName != null) {
                versionName = info.versionName;
            }
            versionCode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P
                    ? info.getLongVersionCode()
                    : info.versionCode;
        } catch (PackageManager.NameNotFoundException ignored) {
        }
        AppUpdater.initializeProcessOnce(getApplicationContext(), versionCode);
        boolean releaseBuild = "xyz.ponbac.sparrow".equals(getPackageName())
                && (getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) == 0;
        nativeStart(
                getApplicationContext(),
                getDataDir().getAbsolutePath(),
                getCacheDir().getAbsolutePath(),
                versionName,
                releaseBuild,
                isTelevision);

        nativeRegisterHost(hostId, isTelevision, supportsPictureInPicture());
        guide = new RuneView(this, "sparrow_shield") {
            @Override
            public InputConnection onCreateInputConnection(EditorInfo info) {
                InputConnection input = super.onCreateInputConnection(info);
                return input == null ? null : new InputConnectionWrapper(input, false) {
                    /** Rune drops the keyboard's action key while a word is being composed, so commit the word first. */
                    @Override
                    public boolean performEditorAction(int action) {
                        finishComposingText();
                        return super.performEditorAction(action);
                    }
                };
            }
        };
        guide.setZOrderMediaOverlay(true);
        root.addView(guide, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        playback = new ShieldPlayback(this, root, guide, hostId, isTelevision);
        View cover = isTelevision ? new View(this) : null;
        if (cover != null) {
            cover.setBackgroundColor(getColor(R.color.guide_ink));
            root.addView(cover);
        }
        guide.setOnFirstFrame(() -> {
            if (cover != null) {
                root.removeView(cover);
            }
            CatalogRefreshScheduler.reconcileSchedule(this);
            return kotlin.Unit.INSTANCE;
        });
        if (isTelevision && Build.VERSION.SDK_INT >= 33) {
            root.setOnApplyWindowInsetsListener((view, insets) -> {
                boolean visible = insets.isVisible(WindowInsets.Type.ime());
                // The IME takes Back through its own callback here, so no key event arrives.
                if (imeVisible && !visible && hasWindowFocus() && guide.onCheckIsTextEditor()) {
                    guideBack();
                }
                imeVisible = visible;
                return insets;
            });
        }
        setContentView(root);
        if (!isTelevision) {
            handheld = new HandheldWindow(this, root);
        }
        guide.requestFocus();
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(0, this::onBackPressed);
        }
    }

    // Pausing for a dialog or picture-in-picture leaves playback visible until onStop.
    @Override
    protected void onStart() {
        super.onStart();
        guide.onStart();
        started = true;
        playback.onActivityStarted();
        nativeCatalogActive(hostId, true);
    }

    @Override
    protected void onStop() {
        guide.onStop();
        started = false;
        playback.onActivityStopped();
        nativeCatalogActive(hostId, false);
        CatalogRefreshScheduler.reconcileSchedule(this);
        super.onStop();
    }

    @Override
    protected void onResume() {
        super.onResume();
        activityResumed = true;
        guide.onResume();
        nativeUpdateActivityResumed(hostId, AppUpdater.canRequestPackageInstalls(this));
    }

    @Override
    protected void onPause() {
        activityResumed = false;
        nativeUpdateActivityPaused(hostId);
        guide.onPause();
        super.onPause();
    }

    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        playback.onUserLeaveHint();
    }

    @Override
    public void onPictureInPictureModeChanged(boolean active, Configuration configuration) {
        super.onPictureInPictureModeChanged(active, configuration);
        if (handheld != null) {
            playback.onPictureInPictureModeChanged(active);
        }
    }

    @Override
    protected void onDestroy() {
        main.removeCallbacksAndMessages(null);
        guide.onDestroy();
        playback.onActivityDestroyed();
        nativeDestroy(hostId, isFinishing());
        super.onDestroy();
    }

    public ShieldPlayback getPlaybackHost() {
        return playback;
    }


    void sendPictureInPictureTransport(boolean play) {
        if (started && isInPictureInPictureMode()) {
            nativePictureTransport(hostId, play);
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (handheld == null) {
            // Rune translates the transport keys, including repeats and releases.
            int code = switch (event.getKeyCode()) {
                case KeyEvent.KEYCODE_CHANNEL_UP, KeyEvent.KEYCODE_BUTTON_R1 -> KeyEvent.KEYCODE_MEDIA_NEXT;
                case KeyEvent.KEYCODE_CHANNEL_DOWN, KeyEvent.KEYCODE_BUTTON_L1 -> KeyEvent.KEYCODE_MEDIA_PREVIOUS;
                default -> 0;
            };
            if (code != 0) {
                guide.dispatchKeyEvent(new KeyEvent(event.getDownTime(), event.getEventTime(),
                        event.getAction(), code, event.getRepeatCount(), event.getMetaState(),
                        event.getDeviceId(), event.getScanCode(), event.getFlags(), event.getSource()));
                return true;
            }
        }
        return super.dispatchKeyEvent(event);
    }

    /** Rune gives Back to the keyboard while a word is being composed, so commit the word first. */
    private boolean guideBack() {
        InputConnection input = guide.onCreateInputConnection(new EditorInfo());
        if (input != null) {
            input.finishComposingText();
        }
        return guide.handleBack();
    }

    @Override
    public void onBackPressed() {
        if (!guideBack() && !playback.enterPictureInPictureOnBack()) {
            finish();
        }
    }

    public void setImmersive(long id, boolean immersive) {
        postForHost(id, () -> handheld.setImmersive(immersive));
    }

    boolean supportsPictureInPicture() {
        return getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE);
    }

    public void showPictureInPicture(long id) {
        postForHost(id, playback::enterPictureInPicture);
    }

    private native void nativePictureTransport(long id, boolean play);

    public boolean canRequestPackageInstalls() {
        return AppUpdater.canRequestPackageInstalls(getApplicationContext());
    }

    public boolean canOpenUnknownSourcesSettings() {
        return AppUpdater.canOpenUnknownSourcesSettings(getApplicationContext());
    }

    public boolean openUnknownSourcesSettings(long id) {
        if (!AppUpdater.canOpenUnknownSourcesSettings(getApplicationContext())) {
            return false;
        }
        postForHost(id, () -> {
            if (!AppUpdater.openUnknownSourcesSettings(this)) {
                nativeSettingsLaunchFailed();
            }
        });
        return true;
    }

    public int stageAndCommitUpdate(long id, String apkPath, long targetVersionCode) {
        if (id != hostId) {
            return -1;
        }
        return AppUpdater.stageAndCommitApk(
                getApplicationContext(),
                apkPath,
                targetVersionCode,
                ShieldActivity::nativeRegisterInstallSession);
    }

    public boolean launchPendingUpdateConfirmation(long id, int sessionId) {
        if (!AppUpdater.hasPendingConfirmation(sessionId)) {
            return false;
        }
        postForHost(id, () -> {
            if (!activityResumed || isInPictureInPictureMode() || isFinishing() || isDestroyed()) {
                return;
            }
            if (!nativeClaimPendingConfirmation(id, sessionId)) {
                return;
            }
            if (AppUpdater.launchPendingConfirmation(this, sessionId)) {
                nativeConfirmLaunched(sessionId);
            } else {
                nativeConfirmLaunchFailed(sessionId);
            }
        });
        return true;
    }

    static void dispatchInstallStatus(int sessionId, int outcome, boolean hasConfirmIntent) {
        nativeInstallStatus(sessionId, outcome, hasConfirmIntent);
    }

    private void postForHost(long id, Runnable operation) {
        main.post(() -> {
            if (id == hostId && !isFinishing() && !isDestroyed()) {
                operation.run();
            }
        });
    }

    @Override
    public void dump(String prefix, FileDescriptor fd, PrintWriter writer, String[] args) {
        if (args != null) {
            for (String arg : args) {
                if ("--sparrow-guide".equals(arg)) {
                    writer.print(prefix);
                    writer.println(nativeSnapshot());
                    return;
                }
            }
        }
        super.dump(prefix, fd, writer, args);
    }

    private native void nativePrewarm(String cacheDir);

    private native void nativeStart(
            Context applicationContext,
            String dataDir,
            String cacheDir,
            String versionName,
            boolean releaseBuild,
            boolean television);
    private native void nativeRegisterHost(long id, boolean television, boolean supportsPip);
    private native void nativeUpdateActivityResumed(long id, boolean canInstall);
    private native void nativeUpdateActivityPaused(long id);
    private static native boolean nativeRegisterInstallSession(int sessionId);
    private static native void nativeInstallStatus(int sessionId, int outcome, boolean hasConfirmIntent);
    private static native boolean nativeClaimPendingConfirmation(long hostId, int sessionId);
    private static native void nativeConfirmLaunched(int sessionId);
    private static native void nativeConfirmLaunchFailed(int sessionId);
    private static native void nativeSettingsLaunchFailed();
    private native void nativeCatalogActive(long id, boolean active);
    private native void nativeDestroy(long id, boolean finishing);
    private native String nativeSnapshot();
}
