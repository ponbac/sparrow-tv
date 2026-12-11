package xyz.ponbac.sparrow.shield

import android.graphics.Bitmap
import android.view.PixelCopy
import java.nio.ByteBuffer
import java.nio.ByteOrder
import android.animation.ValueAnimator
import android.app.Activity
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.SurfaceControl
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.animation.DecelerateInterpolator
import android.widget.FrameLayout
import androidx.annotation.Keep
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.PlayerView
import xyz.ponbac.sparrow.NativePlaybackController
import xyz.ponbac.sparrow.NativePlaybackControls
import xyz.ponbac.sparrow.NativePlaybackIdentity
import xyz.ponbac.sparrow.NativePlaybackLifecycleFence
import xyz.ponbac.sparrow.NativePlaybackPlacement
import xyz.ponbac.sparrow.NativePlaybackReader
import xyz.ponbac.sparrow.NativePlaybackSignal
import xyz.ponbac.sparrow.NativePlaybackViewport
import xyz.ponbac.sparrow.PlaybackAudioFocus

internal const val PICTURE_REVEAL_MS = 240L

/** Per-Activity Media3 adapter. JNI submits work and gets its completion as an event. */
@Keep
class ShieldPlayback(
  private val activity: ShieldActivity,
  root: FrameLayout,
  private val guide: SurfaceView,
  private val hostId: Long,
  isTelevision: Boolean,
) {
  private val main = Handler(Looper.getMainLooper())
  private val lifecycle = NativePlaybackLifecycleFence()
  private val placement = ShieldPlaybackPlacement(root, guide, ::nativePictureAboveGuide) { nativePicturePlaced(hostId) }
  private val controller = NativePlaybackController(
    activity, placement, forceSilent = false,
    lifecycleFence = lifecycle,
  )
  private val pictureInPicture = if (isTelevision) null else PictureInPicturePlayback(activity, controller)

  @Volatile private var destroyed = false
  private var latestGeneration = 0L
  private var binding: Binding? = null
  private var retained: Binding? = null
  private var wakeGeneration = 0L
  private var wakeRequest = 0L

  // Read on Media3's loader thread. Rust's reader also checks the full identity.
  @Volatile private var loaderGeneration = 0L

  fun onActivityStarted() {
    controller.resumeForLifecycle()
  }

  fun onActivityStopped() {
    controller.pauseForLifecycle()
    binding?.let { current ->
      current.visibilityPaused = true
      current.focus.release()
    }
    pictureInPicture?.setPlayback(PictureInPicturePlayback.Playback.NONE)
    activity.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
  }

  fun onActivityDestroyed() {
    destroyed = true
    main.removeCallbacksAndMessages(null)
    onActivityStopped()
    pictureInPicture?.release()
    loaderGeneration = 0L
    binding = null
    retained = null
    controller.stopAll()
  }

  fun supportsPictureInPicture(): Boolean = pictureInPicture?.supported == true

  fun canEnterPictureInPicture(): Boolean = pictureInPicture?.canEnter() == true

  fun enterPictureInPicture(): Boolean = pictureInPicture?.enter() == true

  fun enterPictureInPictureOnBack(): Boolean = pictureInPicture?.enterOnBack() == true

  fun onUserLeaveHint() {
    pictureInPicture?.onUserLeaveHint()
  }

  fun onPictureInPictureModeChanged(active: Boolean) {
    // GPUI stops drawing while paused. Keep its last frame out of PiP.
    guide.visibility = if (active) View.INVISIBLE else View.VISIBLE
    controller.setPictureInPicture(active, retainPicture = retained != null)
    // PiP raised the player over its cover. Restore the Guide before an
    // editor can be attached, even if playback ended while in PiP.
    if (!active) guide.bringToFront()
  }

  fun startPlayback(
    host: Long,
    generation: Long,
    request: Long,
    session: String,
    stream: String,
    left: Int,
    top: Int,
    width: Int,
    height: Int,
    volume: Float,
    muted: Boolean,
    paused: Boolean,
    fullscreen: Boolean,
  ): Boolean {
    val ticket = lifecycle.startTicket() ?: return false
    val identity = NativePlaybackIdentity.parse(session, stream) ?: return false
    val viewport = NativePlaybackViewport.parse(left, top, width, height, fullscreen) ?: return false
    val controls = NativePlaybackControls.parse(volume, muted, paused) ?: return false
    return post(host, generation, request, Operation.START) {
      if (lifecycle.permits(ticket) && generation > latestGeneration && binding == null) {
        start(Presentation(generation, identity), viewport, controls).result()
      } else {
        Result.REJECTED
      }
    }
  }

  fun setPlaybackViewport(
    host: Long,
    generation: Long,
    request: Long,
    session: String,
    stream: String,
    left: Int,
    top: Int,
    width: Int,
    height: Int,
    fullscreen: Boolean,
  ): Boolean {
    val identity = NativePlaybackIdentity.parse(session, stream) ?: return false
    val viewport = if (width == 0 && height == 0) {
      null
    } else {
      NativePlaybackViewport.parse(left, top, width, height, fullscreen) ?: return false
    }
    val presentation = Presentation(generation, identity)
    return post(host, generation, request, Operation.VIEWPORT) {
      val live = binding
      val current = live ?: retained
      if (current?.presentation != presentation || request <= current.viewportRequest) {
        Result.REJECTED
      } else {
        current.viewportRequest = request
        when {
          viewport == null -> {
            if (!activity.isInPictureInPictureMode) placement.hideUntilPlaced()
            Result.ACCEPTED
          }
          live == null -> controller.setRetiredViewport(viewport).result()
          else -> controller.setViewport(identity, viewport).result()
        }
      }
    }
  }

  fun setPlaybackControls(
    host: Long,
    generation: Long,
    request: Long,
    session: String,
    stream: String,
    volume: Float,
    muted: Boolean,
    paused: Boolean,
  ): Boolean {
    val controls = NativePlaybackControls.parse(volume, muted, paused) ?: return false
    return postForBinding(host, generation, request, Operation.CONTROLS, session, stream) { current ->
      if (request <= current.controlsRequest) {
        Result.REJECTED
      } else {
        current.controlsRequest = request
        // Accept controls for the retiring stream, including across a quick
        // return to the Activity. Rust decides whether to present a new stream.
        val effective = if (current.visibilityPaused && !controls.paused) {
          checkNotNull(NativePlaybackControls.parse(volume, muted, paused = true))
        } else {
          controls
        }
        val applied = controller.setControls(current.presentation.identity, effective)
        if (applied) {
          setPlaying(current.focus, !effective.paused)
        }
        applied.result()
      }
    }
  }

  private var ambientEpoch = 0L
  // Main thread only. Rust may abandon a slow capture, so decline new ones
  // until the pending PixelCopy calls back.
  private var capturing = false
  private var lastAmbientAt = 0L
  private var resumed = false

  fun setAmbientSampling(epoch: Long) {
    main.post {
      ambientEpoch = epoch
      lastAmbientAt = 0L
    }
  }

  fun setAmbientResumed(value: Boolean) { resumed = value }

  private fun publishAmbient(pixels: IntArray, width: Int, height: Int, epoch: Long) {
    val now = android.os.SystemClock.elapsedRealtime()
    if (!ValueAnimator.areAnimatorsEnabled() && lastAmbientAt != 0L && now - lastAmbientAt < 3000L) return
    lastAmbientAt = now
    // Sample the centres of a 4 × 3 grid from the rolling still's pixels.
    val colors = IntArray(12) { i ->
      val x = (2 * (i % 4) + 1) * width / 8
      val y = (2 * (i / 4) + 1) * height / 6
      pixels[y * width + x]
    }
    fun average(vararg positions: Int): Int {
      fun channel(shift: Int) = positions.sumOf { (colors[it] ushr shift) and 255 } / positions.size
      return (channel(16) shl 16) or (channel(8) shl 8) or channel(0)
    }
    nativeAmbient(hostId, epoch, average(0, 1, 4), average(2, 3, 7), average(5, 6, 9, 10))
  }

  private external fun nativeAmbient(host: Long, epoch: Long, left: Int, right: Int, bottom: Int)

  fun capturePlaybackFrame(
    host: Long, generation: Long, request: Long, session: String, stream: String,
  ): Boolean {
    val identity = NativePlaybackIdentity.parse(session, stream) ?: return false
    val presentation = Presentation(generation, identity)
    if (destroyed || host != hostId || generation <= 0 || request <= 0) return false
    return main.post {
      if (destroyed) return@post
      val surface = placement.pictureSurface()
      fun complete(pixels: ByteArray?, width: Int = 0, height: Int = 0) {
        val valid = !destroyed && binding?.presentation == presentation
        nativePlaybackFrame(host, generation, request, width, height, if (valid) pixels else null)
      }
      if (capturing || binding?.presentation != presentation || surface == null ||
          surface.width <= 0 || surface.height <= 0) {
        complete(null)
        return@post
      }
      val epoch = ambientEpoch
      capturing = true
      copyPicture(surface, 640, 360) { colors, width, height ->
        capturing = false
        if (colors == null) return@copyPicture complete(null)
        try {
          if (epoch != 0L && epoch == ambientEpoch && resumed && !destroyed &&
              binding?.presentation == presentation && placement.visiblePicture() === surface) {
            publishAmbient(colors, width, height, epoch)
          }
          complete(bgra(colors), width, height)
        } catch (_: RuntimeException) {
          complete(null)
        }
      }
    }
  }

  /** Copies the visible picture for Rust to fly between the dock and fullscreen. */
  fun captureFlightStill(request: Long, maxWidth: Int, maxHeight: Int) {
    main.post {
      if (destroyed) return@post
      val surface = placement.visiblePicture()
      if (surface == null) {
        nativeFlightStill(hostId, request, 0, 0, null)
        return@post
      }
      copyPicture(surface, maxWidth, maxHeight) { colors, width, height ->
        if (!destroyed) nativeFlightStill(hostId, request, width, height, colors?.let(::bgra))
      }
    }
  }

  /** Scales the surface's current frame into at most [maxWidth] × [maxHeight] ARGB pixels. */
  private fun copyPicture(
    surface: SurfaceView,
    maxWidth: Int,
    maxHeight: Int,
    done: (IntArray?, Int, Int) -> Unit,
  ) {
    val scale = minOf(1f, maxWidth.toFloat() / surface.width, maxHeight.toFloat() / surface.height)
    val bitmap = try {
      Bitmap.createBitmap(
        maxOf(1, (surface.width * scale).toInt()),
        maxOf(1, (surface.height * scale).toInt()),
        Bitmap.Config.ARGB_8888,
      )
    } catch (_: RuntimeException) {
      return done(null, 0, 0)
    }
    try {
      PixelCopy.request(surface, bitmap, { result ->
        val width = bitmap.width
        val height = bitmap.height
        val colors = try {
          if (result == PixelCopy.SUCCESS) {
            IntArray(width * height).also { bitmap.getPixels(it, 0, width, 0, 0, width, height) }
          } else {
            null
          }
        } catch (_: RuntimeException) {
          null
        } finally {
          bitmap.recycle()
        }
        done(colors, width, height)
      }, main)
    } catch (_: RuntimeException) {
      bitmap.recycle()
      done(null, 0, 0)
    }
  }

  private fun bgra(colors: IntArray): ByteArray {
    val bytes = ByteBuffer.allocate(colors.size * 4).order(ByteOrder.LITTLE_ENDIAN)
    bytes.asIntBuffer().put(colors)
    return bytes.array()
  }

  fun samplePlayback(
    host: Long,
    generation: Long,
    request: Long,
    session: String,
    stream: String,
  ): Boolean = postForBinding(host, generation, request, Operation.SAMPLE, session, stream) { current ->
    val status = controller.status(current.presentation.identity)
    Result(status.isNotEmpty(), status)
  }

  fun stopPlayback(
    host: Long,
    generation: Long,
    request: Long,
    session: String,
    stream: String,
    retainPicture: Boolean,
  ): Boolean {
    val identity = NativePlaybackIdentity.parse(session, stream) ?: return false
    return post(host, generation, request, Operation.STOP) {
      stop(Presentation(generation, identity), retainPicture).result()
    }
  }

  fun setPlaybackScreenWake(host: Long, generation: Long, request: Long, enabled: Boolean): Boolean {
    val ticket = if (enabled) lifecycle.startTicket() ?: return false else null
    return post(host, generation, request, Operation.SCREEN_WAKE) {
      if (generation < wakeGeneration || (generation == wakeGeneration && request <= wakeRequest) ||
          (ticket != null && !lifecycle.permits(ticket))) {
        Result.REJECTED
      } else {
        wakeGeneration = generation
        wakeRequest = request
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (enabled) activity.window.addFlags(flag) else activity.window.clearFlags(flag)
        Result.ACCEPTED
      }
    }
  }

  private fun start(
    presentation: Presentation,
    viewport: NativePlaybackViewport,
    controls: NativePlaybackControls,
  ): Boolean {
    val (generation, identity) = presentation
    latestGeneration = generation
    val focus = PlaybackAudioFocus(activity) { signal(presentation, NativePlaybackSignal.AUDIO_FOCUS_LOST) }
    val reader = NativePlaybackReader { source, output, offset, length ->
      if (loaderGeneration == generation) {
        readNativePlayback(hostId, generation, source.sessionId, source.streamHandle, output, offset, length)
      } else {
        -1
      }
    }
    loaderGeneration = generation
    placement.beginBinding(retained?.presentation?.identity?.sessionId == identity.sessionId)
    if (!controller.start(identity, viewport, controls, reader) { signal(presentation, it) }) {
      loaderGeneration = 0L
      return false
    }
    retained = null
    binding = Binding(presentation, focus)
    setPlaying(focus, !controls.paused)
    return true
  }

  private fun stop(presentation: Presentation, retainPicture: Boolean): Boolean {
    val current = binding
    if (current?.presentation?.generation == presentation.generation) {
      if (current.presentation != presentation) return false
      loaderGeneration = 0L
      if (!controller.stop(presentation.identity, revealContent = !retainPicture)) return false
      current.focus.release()
      binding = null
      retained = current.takeIf { retainPicture }
      pictureInPicture?.setPlayback(
        if (retainPicture) PictureInPicturePlayback.Playback.PAUSED else PictureInPicturePlayback.Playback.NONE,
      )
    } else if (current == null && !retainPicture) {
      val previous = retained?.presentation
      // A replacement may have failed before it bound the player. Its clear
      // retires the old picture unless a more recent generation owns the gate.
      if (previous != null && (previous == presentation ||
          (previous.generation < presentation.generation && presentation.generation >= latestGeneration))) {
        controller.revealRetiredPicture()
        retained = null
        pictureInPicture?.setPlayback(PictureInPicturePlayback.Playback.NONE)
      }
    }
    // Retire even an unbound generation. A timed-out start arriving after
    // cleanup cannot claim the player later.
    latestGeneration = maxOf(latestGeneration, presentation.generation)
    return true
  }

  private fun setPlaying(focus: PlaybackAudioFocus, playing: Boolean) {
    focus.setPlaying(playing)
    pictureInPicture?.setPlayback(
      if (playing) PictureInPicturePlayback.Playback.PLAYING else PictureInPicturePlayback.Playback.PAUSED,
    )
  }

  private fun signal(presentation: Presentation, signal: NativePlaybackSignal) {
    val ticket = lifecycle.startTicket() ?: return
    main.post {
      val current = binding
      if (!destroyed && lifecycle.permits(ticket) && current?.presentation == presentation && !current.visibilityPaused) {
        if (signal == NativePlaybackSignal.FIRST_FRAME) {
          placement.firstFrame {
            if (!destroyed && lifecycle.permits(ticket) && binding?.presentation == presentation) {
              nativePlaybackSignal(hostId, presentation.generation, signal.wire)
            }
          }
        } else {
          nativePlaybackSignal(hostId, presentation.generation, signal.wire)
        }
      }
    }
  }

  private fun postForBinding(
    host: Long,
    generation: Long,
    request: Long,
    operation: Operation,
    session: String,
    stream: String,
    perform: (Binding) -> Result,
  ): Boolean {
    val identity = NativePlaybackIdentity.parse(session, stream) ?: return false
    val presentation = Presentation(generation, identity)
    return post(host, generation, request, operation) {
      val current = binding
      // The owner can have an in-flight request while processing HostVisibility.
      // Stop retires the exact binding after the transport is suspended.
      if (current?.presentation == presentation) {
        perform(current)
      } else {
        Result.REJECTED
      }
    }
  }

  private fun post(
    host: Long,
    generation: Long,
    request: Long,
    operation: Operation,
    perform: () -> Result,
  ): Boolean {
    if (host != hostId || generation <= 0 || request <= 0 || destroyed) return false
    return main.post {
      if (!destroyed) {
        val result = try {
          perform()
        } catch (_: RuntimeException) {
          Result.REJECTED
        }
        nativePlaybackAck(hostId, generation, request, operation.wire, result.accepted, result.status)
      }
    }
  }

  private fun Boolean.result(): Result = if (this) Result.ACCEPTED else Result.REJECTED

  private data class Presentation(val generation: Long, val identity: NativePlaybackIdentity)

  private class Binding(
    val presentation: Presentation,
    val focus: PlaybackAudioFocus,
  ) {
    var controlsRequest = 0L
    var viewportRequest = 0L
    var visibilityPaused = false
  }

  private enum class Operation(val wire: Int) {
    START(1), VIEWPORT(2), CONTROLS(3), SAMPLE(4), STOP(5), SCREEN_WAKE(6),
  }

  private data class Result(val accepted: Boolean, val status: String = "") {
    companion object {
      val ACCEPTED = Result(true)
      val REJECTED = Result(false)
    }
  }

  private external fun nativePlaybackAck(
    host: Long, generation: Long, request: Long, operation: Int, accepted: Boolean, status: String,
  )

  private external fun nativePlaybackFrame(
    host: Long, generation: Long, request: Long, width: Int, height: Int, pixels: ByteArray?,
  )

  private external fun nativePictureAboveGuide(): Boolean
  private external fun nativePicturePlaced(host: Long)
  private external fun nativeFlightStill(
    host: Long, request: Long, width: Int, height: Int, pixels: ByteArray?,
  )
  private external fun nativePlaybackSignal(host: Long, generation: Long, signal: Int)

  private external fun readNativePlayback(
    host: Long,
    generation: Long,
    session: String,
    stream: String,
    output: ByteArray,
    offset: Int,
    length: Int,
  ): Int
}

/** Only an opaque GL Guide needs Media3 in front. */
@OptIn(UnstableApi::class)
private class ShieldPlaybackPlacement(
  private val root: FrameLayout,
  private val guide: SurfaceView,
  private val pictureAboveGuide: () -> Boolean,
  private val picturePlaced: () -> Unit,
) : NativePlaybackPlacement {
  private var mountedPlayer: PlayerView? = null

  private var waitingForFrame = false
  private var pendingReveal: (() -> Unit)? = null
  private var reported = false

  private fun reportPlacement() {
    val player = mountedPlayer
    val visible = placed && !waitingForFrame && player != null && player.visibility == View.VISIBLE &&
      player.translationX == 0f && player.height > 0
    if (visible && !reported) picturePlaced()
    reported = visible
  }

  private var placed = false
  private var fade: ValueAnimator? = null

  override val showBuffering = PlayerView.SHOW_BUFFERING_NEVER

  fun beginBinding(retainPicture: Boolean) {
    pendingReveal = null
    if (!retainPicture) {
      fade?.cancel()
      waitingForFrame = true
    }
  }

  fun visiblePicture() = pictureSurface()?.takeIf {
    placed && !waitingForFrame && it.isShown && it.holder.surface.isValid
  }

  fun pictureSurface() = mountedPlayer?.videoSurfaceView as? SurfaceView

  fun firstFrame(report: () -> Unit) {
    if (!waitingForFrame) return report()
    if (!placed) {
      pendingReveal = { firstFrame(report) }
      return
    }
    val player = mountedPlayer ?: return
    waitingForFrame = false
    val surface = player.videoSurfaceView as SurfaceView
    if (pictureAboveGuide() && Build.VERSION.SDK_INT >= 29 && surface.surfaceControl.isValid) {
      // SurfaceView owns this independently composited platform layer. PlayerView alpha
      // does not reach it, and replacing the Surface invalidates this control.
      val control = surface.surfaceControl
      SurfaceControl.Transaction().use { tx ->
        tx.setAlpha(control, if (ValueAnimator.areAnimatorsEnabled()) 0f else 1f).apply()
      }
      if (ValueAnimator.areAnimatorsEnabled()) {
        fade = ValueAnimator.ofFloat(0f, 1f).apply {
          duration = PICTURE_REVEAL_MS
          interpolator = DecelerateInterpolator()
          addUpdateListener {
            if (control.isValid) SurfaceControl.Transaction().use { tx ->
              tx.setAlpha(control, it.animatedValue as Float).apply()
            }
          }
          start()
        }
      }
    }
    player.translationX = 0f
    reportPlacement()
    report()
  }

  // Rust supplies the explicit bounds in both modes. Media3 retains its view.
  override val televisionFullscreen: Boolean? = null
  override fun container(): ViewGroup = root

  override fun createPlayerView(activity: Activity): PlayerView = PlayerView(activity).apply {
    if (pictureAboveGuide()) (videoSurfaceView as SurfaceView).setZOrderOnTop(true)
    visibility = View.INVISIBLE
    addOnLayoutChangeListener { view, _, _, _, bottom, _, _, _, oldBottom ->
      if (view === mountedPlayer && bottom != oldBottom) reportPlacement()
    }
  }

  override fun mount(parent: ViewGroup, playerView: PlayerView) {
    parent.addView(playerView, parent.indexOfChild(guide), FrameLayout.LayoutParams(1, 1))
    mountedPlayer = playerView
  }

  fun hideUntilPlaced() {
    placed = false
    reportPlacement()
    moveOffscreen()
  }

  private fun moveOffscreen() {
    // Keep the SurfaceView attached so a retained frame can return after layout.
    val player = mountedPlayer ?: return
    val params = player.layoutParams as FrameLayout.LayoutParams
    val right = maxOf(player.right, params.leftMargin + params.width)
    player.translationX = -(right + root.width).toFloat()
  }

  override fun place(parent: ViewGroup, playerView: PlayerView, viewport: NativePlaybackViewport) {
    if (guide.width > 0 && guide.height > 0) {
      (playerView.videoSurfaceView as SurfaceView).holder.setFixedSize(guide.width, guide.height)
    }
    val x = guide.left + viewport.left
    val y = guide.top + viewport.top
    val current = playerView.layoutParams as FrameLayout.LayoutParams
    if (current.leftMargin != x || current.topMargin != y ||
        current.width != viewport.width || current.height != viewport.height) {
      playerView.layoutParams = FrameLayout.LayoutParams(viewport.width, viewport.height, Gravity.TOP or Gravity.LEFT).apply {
        leftMargin = x
        topMargin = y
      }
    }
    placed = true
    pendingReveal?.also { pendingReveal = null }?.invoke()
    if (waitingForFrame) moveOffscreen() else playerView.translationX = 0f
    playerView.visibility = View.VISIBLE
    reportPlacement()
  }

  override fun fillWindow(parent: ViewGroup, playerView: PlayerView) {
    val current = playerView.layoutParams as FrameLayout.LayoutParams
    if (current.width != ViewGroup.LayoutParams.MATCH_PARENT ||
        current.height != ViewGroup.LayoutParams.MATCH_PARENT ||
        current.leftMargin != 0 || current.topMargin != 0) {
      playerView.layoutParams = FrameLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT,
      )
    }
    playerView.translationX = 0f
    playerView.visibility = View.VISIBLE
    if (parent.getChildAt(parent.childCount - 1) !== playerView) playerView.bringToFront()
    placed = true
    pendingReveal?.also { pendingReveal = null }?.invoke()
  }

  override fun unmount(parent: ViewGroup, playerView: PlayerView) {
    pendingReveal = null
    fade?.cancel()
    if (mountedPlayer === playerView) {
      mountedPlayer = null
      reportPlacement()
    }
    parent.removeView(playerView)
  }

  override fun revealContent(parent: ViewGroup, playerView: PlayerView) {
    playerView.visibility = View.INVISIBLE
    reportPlacement()
  }
}
