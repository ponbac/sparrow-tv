package xyz.ponbac.sparrow.shield;

import android.annotation.SuppressLint;
import android.annotation.TargetApi;
import android.app.Activity;
import android.app.UiModeManager;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.view.KeyEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.widget.FrameLayout;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.io.FileDescriptor;
import java.io.PrintWriter;
import java.util.concurrent.atomic.AtomicLong;

public final class ShieldActivity extends Activity implements SurfaceHolder.Callback {
    private static final AtomicLong NEXT_HOST_ID = new AtomicLong(1);
    private final Handler main = new Handler(Looper.getMainLooper());
    private final HostPresses hostPresses = new HostPresses();
    private long hostId;
    private TvTextEditor editor;
    private SourceDraft sourceDraft;
    private SourceDraft hubDraft;
    private BackCallbacks backCallbacks;
    private ShieldPlayback playback;
    private HandheldWindow handheld;
    private boolean started;
    private boolean hostKeyRouting;
    private boolean activityResumed;
    private OpeningGuideView openingGuide;

    static {
        ShieldNative.ensureLoaded();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        hostId = NEXT_HOST_ID.getAndIncrement();
        UiModeManager uiMode = getSystemService(UiModeManager.class);
        boolean isTelevision = uiMode != null
                && uiMode.getCurrentModeType() == Configuration.UI_MODE_TYPE_TELEVISION;

        FrameLayout root = new FrameLayout(this);
        root.setFocusableInTouchMode(true);
        SurfaceView view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        root.addView(view, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        playback = new ShieldPlayback(this, root, view, hostId, isTelevision);
        editor = new TvTextEditor(root, this::updateBackCallbacks);
        sourceDraft = new SourceDraft(editor, SourceDraft.SOURCES, new DraftListener(SourceDraft.SOURCES));
        hubDraft = new SourceDraft(editor, SourceDraft.HUB, new DraftListener(SourceDraft.HUB));
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            backCallbacks = new BackCallbacks(getOnBackInvokedDispatcher(), this::routeBack, editor::cancel);
        }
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
                releaseBuild);
        nativeRegisterHost(hostId, isTelevision, playback.supportsPictureInPicture());
        CatalogRefreshScheduler.reconcileSchedule(this);
        updateMotionPreference();
        if (isTelevision && hostId == 1) {
            openingGuide = new OpeningGuideView(this);
            root.addView(openingGuide);
        }
        setContentView(root);
        if (!isTelevision) {
            handheld = new HandheldWindow(this, root, view);
        }
        root.requestFocus();
    }

    // Playback follows started, not resumed. Picture-in-picture, split screen
    // and a dialog over the app pause the Activity and leave the picture on
    // screen; only onStop means the picture cannot be seen. Playback never
    // outlives a visible picture, so there is no MediaSession, media
    // notification or foreground service.
    @Override
    protected void onStart() {
        super.onStart();
        started = true;
        playback.onActivityStarted();
        nativeCatalogActive(hostId, true);
    }

    @Override
    protected void onStop() {
        started = false;
        playback.onActivityStopped();
        cancelHostPresses();
        editor.retirePendingRequests();
        editor.cancel();
        nativeCatalogActive(hostId, false);
        CatalogRefreshScheduler.reconcileSchedule(this);
        super.onStop();
    }

    @Override
    protected void onResume() {
        super.onResume();
        activityResumed = true;
        updateMotionPreference();
        playback.setAmbientResumed(true);
        nativeResume(hostId);
        nativeUpdateActivityResumed(hostId, AppUpdater.canRequestPackageInstalls(this));
    }

    private void updateMotionPreference() {
        float scale = Settings.Global.getFloat(getContentResolver(), Settings.Global.ANIMATOR_DURATION_SCALE, 1f);
        scale = Float.isFinite(scale) && scale >= 0f ? Math.min(scale, 10f) : 1f;
        nativeAnimatorScale(scale, Math.round(ShieldPlaybackKt.PICTURE_REVEAL_MS * scale));
    }

    @Override
    protected void onPause() {
        activityResumed = false;
        nativeUpdateActivityPaused(hostId);
        playback.setAmbientResumed(false);
        cancelHostPresses();
        nativePause(hostId);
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
            if (active) {
                editor.retirePendingRequests();
                editor.cancel();
            }
            playback.onPictureInPictureModeChanged(active);
            nativePictureInPicture(hostId, active);
        }
    }

    @Override
    protected void onDestroy() {
        main.removeCallbacksAndMessages(null);
        sourceDraft.close(Long.MAX_VALUE);
        hubDraft.close(Long.MAX_VALUE);
        editor.close(Long.MAX_VALUE);
        if (backCallbacks != null) {
            backCallbacks.update(false, false);
        }
        playback.onActivityDestroyed();
        nativeDestroy(hostId, isFinishing());
        super.onDestroy();
    }

    public ShieldPlayback getPlaybackHost() {
        return playback;
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        sendSurface(holder);
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        sendSurface(holder);
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        nativeReleaseSurface(hostId);
    }

    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (!focused) {
            cancelHostPresses();
        }
    }

    // A dialog, an overlay, picture-in-picture, a pause or a stop takes the
    // keys: a press held then gets its Up elsewhere, or later an Up that is
    // not its own. The host hears it ended canceled and acts on nothing.
    private void cancelHostPresses() {
        for (int code : hostPresses.cancel()) {
            nativeHostKey(hostId, code, KeyEvent.ACTION_UP, 0, 0, true);
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int code = event.getKeyCode();
        int action = event.getAction();
        boolean down = action == KeyEvent.ACTION_DOWN;
        boolean up = action == KeyEvent.ACTION_UP;
        HostPresses.Step step = hostPresses.follow(code, down, up, event.getDownTime());
        if (step.endedHostPress()) {
            // This event is another press's: a repeat or an Up of it must
            // not be taken for the hold or the release of the one the host
            // still waits on.
            nativeHostKey(hostId, code, KeyEvent.ACTION_UP, 0, 0, true);
        }
        HostPresses.Press press = step.continued();
        boolean continuesPress = press != null;
        // Finish an existing guide press on the route that received its Down.
        if (editor.isOpen() && !(up && continuesPress)) {
            return super.dispatchKeyEvent(event);
        }
        boolean routeToHost = continuesPress ? press.routeToHost() : hostKeyRouting;
        // The menu key is consumed whenever host keys are routed, fullscreen
        // included; this Activity has no options menu for it to open. Only
        // on Home does the surface open Follow rows with it, but like every
        // routed key it disarms a pending "press again" confirmation and
        // cancels the arrival wherever it is pressed.
        boolean hostKey = isPlaybackKey(code) || isMenuKey(code);
        if ((!down && !up) || !(isGuideKey(code) || (routeToHost && hostKey))) {
            // Any other key ends a press the host waits on, as a routed one
            // would; this one still goes where it went.
            if (down && event.getRepeatCount() == 0) {
                cancelHostPresses();
            }
            return super.dispatchKeyEvent(event);
        }
        if (down && !continuesPress) {
            hostPresses.begin(code, event.getDownTime(), event.getRepeatCount(), routeToHost);
        }
        if (routeToHost) {
            // An Up that ends no press known here, as after a cancel, is
            // canceled too: it is not the release of anything pressed.
            boolean canceled = event.isCanceled() || (up && !continuesPress);
            nativeHostKey(
                    hostId, code, action, event.getMetaState(), event.getRepeatCount(), canceled);
        } else {
            nativeKey(code, action, event.getMetaState());
        }
        return true;
    }

    @Override
    @SuppressLint("GestureBackNavigation") // Android 13+ uses BackCallbacks for the Guide and editor.
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        routeBack();
    }

    @SuppressWarnings("deprecation")
    private void routeBack() {
        editor.retirePendingRequests();
        if (editor.cancel()) {
            return;
        }
        if (hostKeyRouting) {
            nativeBack(hostId);
        } else {
            super.onBackPressed();
        }
    }

    private void updateBackCallbacks() {
        if (backCallbacks != null) {
            backCallbacks.update(hostKeyRouting, editor.isOpen());
        }
    }

    /** Called from Rust with physical pixel bounds relative to the GPUI SurfaceView. */
    public void openTextEditor(long id, long generation, int mode, int x, int y, int width, int height,
                               String initialText) {
        postEditorRequest(id, generation, () -> {
            boolean opened = started && mode == TvTextEditor.QUERY
                    && editor.open(generation, mode, x, y, width, height, initialText,
                    (token, event, text) -> nativeEditorEvent(hostId, token, event, text));
            if (!opened) {
                nativeEditorEvent(hostId, generation, editor.rejectionEvent(generation, started), "");
            }
        });
    }

    public void closeTextEditor(long id, long generation) {
        if (id == hostId) {
            editor.retireRequest(generation);
            postForHost(id, () -> editor.close(generation));
        }
    }

    public void cancelTextEditor(long id) {
        postForHost(id, editor::cancel);
    }

    public void beginSourceDraft(long id, long session, String m3u, String epg) {
        postForHost(id, () -> sourceDraft.begin(session, started, m3u, epg));
    }

    public void beginHubDraft(long id, long session) {
        postForHost(id, () -> hubDraft.begin(session, started, null, null));
    }

    private SourceDraft draft(int form) {
        return form == SourceDraft.HUB ? hubDraft : sourceDraft;
    }

    public void clearSourceField(long id, long session, long editorGeneration, int field) {
        postEditorRequest(id, editorGeneration, () -> draft(SourceDraft.form(field)).clear(
                session, editorGeneration, field, started));
    }

    public void openSourceField(long id, long session, long editorGeneration, int field,
                                int x, int y, int width, int height, boolean secret) {
        postEditorRequest(id, editorGeneration, () -> draft(SourceDraft.form(field)).open(
                session, editorGeneration, field, x, y, width, height, secret, started));
    }

    private void postEditorRequest(long id, long generation, Runnable operation) {
        if (id == hostId) {
            editor.noteRequest(generation);
            postForHost(id, operation);
        }
    }

    /** The sheet names the Sources sheet, not a draft: the clipboard is no draft's. */
    public void copySourceDiagnostics(long id, long sheet, long attempt, String text) {
        postForHost(id, () -> {
            boolean copied = started && writeDiagnostics(text);
            nativeSourceClipboardResult(hostId, sheet, attempt, copied);
        });
    }

    public void copyPlaybackDiagnostics(long id, long attempt, String text) {
        postForHost(id, () -> {
            boolean copied = started && writeDiagnostics(text);
            nativePlaybackClipboardResult(hostId, attempt, copied);
        });
    }

    private boolean writeDiagnostics(String text) {
        try {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            if (clipboard != null) {
                clipboard.setPrimaryClip(ClipData.newPlainText("Sparrow diagnostics", text));
                return true;
            }
        } catch (RuntimeException unavailable) {
            // Report failure to the requesting view without logging the clipboard request.
        }
        return false;
    }

    public void saveSourceDraft(long id, long session, long attempt, int form) {
        postForHost(id, () -> draft(form).save(session, attempt, started));
    }

    public void finishSourceSave(long id, long session, long attempt, int form, boolean succeeded) {
        postForHost(id, () -> draft(form).finishSave(session, attempt, succeeded));
    }

    public void closeSourceDraft(long id, long session, int form) {
        postForHost(id, () -> draft(form).close(session));
    }

    public void repositionTextEditor(long id, long generation, int x, int y, int width, int height) {
        postForHost(id, () -> editor.reposition(generation, x, y, width, height));
    }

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
            if (!activityResumed || isFinishing() || isDestroyed()) {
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

    /** The current guide key route stays active until the native host installs its own handler. */
    public void setHostKeyRouting(long id, boolean enabled) {
        postForHost(id, () -> {
            hostKeyRouting = enabled;
            updateBackCallbacks();
        });
    }

    public void guidePresented(long id) {
        postForHost(id, () -> {
            if (openingGuide != null) {
                ((FrameLayout) openingGuide.getParent()).removeView(openingGuide);
                openingGuide = null;
            }
            nativePresented(id);
        });
    }

    public void finishFromNative(long id) {
        postForHost(id, () -> {
            if (!editor.isOpen() && !playback.enterPictureInPictureOnBack()) {
                finish();
            }
        });
    }

    public void setImmersive(long id, boolean immersive) {
        postForHost(id, () -> {
            if (handheld != null) {
                handheld.setImmersive(immersive);
            }
        });
    }

    public boolean enterPictureInPicture(long id) {
        if (id != hostId || !playback.canEnterPictureInPicture()) {
            return false;
        }
        postForHost(id, playback::enterPictureInPicture);
        return true;
    }

    void sendPictureInPictureKey(int code) {
        if (started && isInPictureInPictureMode()) {
            nativeHostKey(hostId, code, KeyEvent.ACTION_DOWN, 0, 0, false);
        }
    }

    void sendInsets(int top, int right, int bottom, int left, int ime) {
        nativeInsets(hostId, top, right, bottom, left, ime, getResources().getDisplayMetrics().density);
    }

    boolean sendTouch(int action, int index, int[] ids, float[] positions) {
        return nativeTouch(action, index, ids, positions);
    }

    private void postForHost(long id, Runnable operation) {
        main.post(() -> {
            if (id == hostId && !isFinishing() && !isDestroyed()) {
                operation.run();
            }
        });
    }

    private static boolean isGuideKey(int code) {
        return switch (code) {
            case KeyEvent.KEYCODE_DPAD_LEFT,
                    KeyEvent.KEYCODE_DPAD_RIGHT,
                    KeyEvent.KEYCODE_DPAD_UP,
                    KeyEvent.KEYCODE_DPAD_DOWN,
                    KeyEvent.KEYCODE_DPAD_CENTER,
                    KeyEvent.KEYCODE_ENTER -> true;
            default -> false;
        };
    }

    private static boolean isPlaybackKey(int code) {
        return switch (code) {
            case KeyEvent.KEYCODE_CHANNEL_UP,
                    KeyEvent.KEYCODE_CHANNEL_DOWN,
                    KeyEvent.KEYCODE_BUTTON_R1,
                    KeyEvent.KEYCODE_BUTTON_L1,
                    KeyEvent.KEYCODE_MEDIA_PLAY,
                    KeyEvent.KEYCODE_MEDIA_PAUSE,
                    KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE,
                    KeyEvent.KEYCODE_MEDIA_STOP -> true;
            default -> false;
        };
    }

    private static boolean isMenuKey(int code) {
        return code == KeyEvent.KEYCODE_MENU;
    }

    @TargetApi(Build.VERSION_CODES.TIRAMISU)
    private static final class BackCallbacks {
        private final OnBackInvokedDispatcher dispatcher;
        private final OnBackInvokedCallback host;
        private final OnBackInvokedCallback editor;
        private boolean hostRegistered;
        private boolean editorRegistered;

        BackCallbacks(OnBackInvokedDispatcher dispatcher, OnBackInvokedCallback host,
                      OnBackInvokedCallback editor) {
            this.dispatcher = dispatcher;
            this.host = host;
            this.editor = editor;
        }

        void update(boolean routeToHost, boolean editing) {
            if (hostRegistered != routeToHost) {
                if (routeToHost) {
                    dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, host);
                } else {
                    dispatcher.unregisterOnBackInvokedCallback(host);
                }
                hostRegistered = routeToHost;
            }
            if (editorRegistered != editing) {
                if (editing) {
                    // Back dismisses the editor and IME together, before the host's inner modal.
                    dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_OVERLAY, editor);
                } else {
                    dispatcher.unregisterOnBackInvokedCallback(editor);
                }
                editorRegistered = editing;
            }
        }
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

    private void sendSurface(SurfaceHolder holder) {
        nativeSurface(hostId, holder.getSurface(), getResources().getDisplayMetrics().density);
    }

    private native void nativeStart(
            Context applicationContext,
            String dataDir,
            String cacheDir,
            String versionName,
            boolean releaseBuild);
    private native void nativeRegisterHost(long id, boolean television, boolean supportsPictureInPicture);
    private native void nativeUpdateActivityResumed(long id, boolean canInstall);
    private native void nativeUpdateActivityPaused(long id);
    private static native boolean nativeRegisterInstallSession(int sessionId);
    private static native void nativeInstallStatus(int sessionId, int outcome, boolean hasConfirmIntent);
    private static native boolean nativeClaimPendingConfirmation(long hostId, int sessionId);
    private static native void nativeConfirmLaunched(int sessionId);
    private static native void nativeConfirmLaunchFailed(int sessionId);
    private static native void nativeSettingsLaunchFailed();
    private native void nativeInsets(long id, int top, int right, int bottom, int left, int ime, float density);
    private native boolean nativeTouch(int action, int index, int[] ids, float[] positions);
    private native void nativePictureInPicture(long id, boolean active);
    private native void nativeCatalogActive(long id, boolean active);
    private native void nativeSurface(long id, Surface surface, float density);
    private native void nativeReleaseSurface(long id);
    private native void nativeAnimatorScale(float scale, int revealMillis);
    private native void nativeResume(long id);
    private native void nativePause(long id);
    private native void nativeDestroy(long id, boolean finishing);
    private native void nativeKey(int keyCode, int action, int modifiers);
    private native void nativeHostKey(
            long id, int keyCode, int action, int modifiers, int repeatCount, boolean canceled);
    private native void nativePresented(long id);
    private native void nativeBack(long id);
    private native void nativeEditorEvent(long id, long generation, int event, String text);
    private native void nativeSourceDraftStatus(long id, long session, long attempt, int status);
    private native void nativeSourceClipboardResult(long id, long sheet, long attempt, boolean copied);
    private native void nativePlaybackClipboardResult(long id, long attempt, boolean copied);
    private native void nativeSourceFieldEvent(long id, long session, long editorGeneration,
                                              int field, int event, boolean hasText);
    private native void nativeSaveSourceDraft(long id, long session, long attempt, String m3u, String epg);
    private native void nativeSaveHubDraft(long id, long session, long attempt, String address, String token);

    /** Reports one form's draft to the Guide. Sessions are unique across forms. */
    private final class DraftListener implements SourceDraft.Listener {
        private final int form;

        DraftListener(int form) {
            this.form = form;
        }

        @Override
        public void onStatus(long session, long attempt, int status) {
            nativeSourceDraftStatus(hostId, session, attempt, status);
        }

        @Override
        public void onField(long session, long editorGeneration, int field, int event, boolean hasText) {
            nativeSourceFieldEvent(hostId, session, editorGeneration, field, event, hasText);
        }

        @Override
        public void onSave(long session, long attempt, String first, String second) {
            if (form == SourceDraft.HUB) {
                nativeSaveHubDraft(hostId, session, attempt, first, second);
            } else {
                nativeSaveSourceDraft(hostId, session, attempt, first, second);
            }
        }
    }
    private native String nativeSnapshot();
}
