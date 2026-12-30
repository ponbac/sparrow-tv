package xyz.ponbac.sparrow.shield

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.media.MediaMetadata
import android.media.VolumeProvider
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import kotlin.math.roundToInt

/**
 * Keeps this phone feeding the TV while its screen is off or another app is
 * open, and puts the controls in the notification and on the lock screen.
 * Rust owns the connection. This follows it.
 */
class CastService : Service() {
  /** What the notification shows. */
  private data class Status(
    val device: String,
    val channel: String,
    val connecting: Boolean,
    val paused: Boolean,
    val volume: Double,
    val fixedVolume: Boolean,
  )

  private lateinit var session: MediaSession
  private lateinit var wakeLock: PowerManager.WakeLock
  private lateinit var wifiLock: WifiManager.WifiLock
  private var volume: VolumeProvider? = null

  override fun onBind(intent: Intent?): IBinder? = null

  // High performance still keeps Wi-Fi awake on the versions that need it.
  @Suppress("DEPRECATION")
  override fun onCreate() {
    super.onCreate()
    // A channel that exists only gets the new name.
    getSystemService(NotificationManager::class.java).createNotificationChannel(
      NotificationChannel(
        CHANNEL, AppLanguage.text("Casting", "Castning"), NotificationManager.IMPORTANCE_LOW,
      ),
    )
    wakeLock = getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "zippa:cast")
    wifiLock = applicationContext.getSystemService(WifiManager::class.java)
      .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "zippa:cast")
    session = MediaSession(this, "Zippa").apply {
      setCallback(object : MediaSession.Callback() {
        override fun onPlay() = nativeCommand(PLAY, 0.0)
        override fun onPause() = nativeCommand(PAUSE, 0.0)
        override fun onStop() = nativeCommand(DISCONNECT, 0.0)
        override fun onCustomAction(action: String, extras: android.os.Bundle?) {
          if (action == ACTION_DISCONNECT) nativeCommand(DISCONNECT, 0.0)
        }
      })
      isActive = true
    }
    running = this
    starting = false
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    when (intent?.action) {
      ACTION_PLAY -> nativeCommand(PLAY, 0.0)
      ACTION_PAUSE -> nativeCommand(PAUSE, 0.0)
      ACTION_DISCONNECT -> nativeCommand(DISCONNECT, 0.0)
    }
    // A service that was asked to start has to show itself, even if casting
    // ended in the meantime.
    val shown = status ?: Status("TV", "", connecting = true, paused = true, 0.0, true)
    apply(shown)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      startForeground(NOTIFICATION, notification(shown), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
    } else {
      startForeground(NOTIFICATION, notification(shown))
    }
    if (status == null) end()
    return START_NOT_STICKY
  }

  /** Casting that starts again right away gets a service of its own. */
  private fun end() {
    if (running === this) running = null
    holdAwake(false)
    stopSelf()
  }

  override fun onDestroy() {
    if (running === this) running = null
    holdAwake(false)
    session.release()
    super.onDestroy()
  }

  private fun show(next: Status) {
    apply(next)
    getSystemService(NotificationManager::class.java).notify(NOTIFICATION, notification(next))
  }

  private fun apply(next: Status) {
    session.setMetadata(
      MediaMetadata.Builder()
        .putString(MediaMetadata.METADATA_KEY_TITLE, next.title())
        .putString(MediaMetadata.METADATA_KEY_ARTIST, next.subtitle())
        // Live TV has no length, which hides the seek bar.
        .putLong(MediaMetadata.METADATA_KEY_DURATION, -1)
        .build(),
    )
    val state = when {
      next.connecting -> PlaybackState.STATE_BUFFERING
      next.paused -> PlaybackState.STATE_PAUSED
      else -> PlaybackState.STATE_PLAYING
    }
    session.setPlaybackState(
      PlaybackState.Builder()
        .setState(state, PlaybackState.PLAYBACK_POSITION_UNKNOWN, 1f, SystemClock.elapsedRealtime())
        .setActions(
          PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP,
        )
        .addCustomAction(
          PlaybackState.CustomAction.Builder(
            ACTION_DISCONNECT, stopCasting(), android.R.drawable.ic_menu_close_clear_cancel,
          ).build(),
        )
        .build(),
    )
    followVolume(next)
    holdAwake(!next.paused)
  }

  /** Points the volume keys at the TV. */
  private fun followVolume(next: Status) {
    val step = (next.volume * VOLUME_STEPS).roundToInt()
    val control =
      if (next.fixedVolume) VolumeProvider.VOLUME_CONTROL_FIXED else VolumeProvider.VOLUME_CONTROL_ABSOLUTE
    val current = volume
    if (current != null && current.volumeControl == control) {
      current.currentVolume = step
      return
    }
    val provider = object : VolumeProvider(control, VOLUME_STEPS, step) {
      override fun onSetVolumeTo(volume: Int) = change(volume)
      override fun onAdjustVolume(direction: Int) = change(currentVolume + direction)
      private fun change(volume: Int) {
        val step = volume.coerceIn(0, VOLUME_STEPS)
        if (step != currentVolume) {
          currentVolume = step
          nativeCommand(VOLUME, step.toDouble() / VOLUME_STEPS)
        }
      }
    }
    volume = provider
    session.setPlaybackToRemote(provider)
  }

  // The locks last as long as the Channel does, which nobody knows in advance.
  @SuppressLint("WakelockTimeout")
  private fun holdAwake(active: Boolean) {
    if (active == wakeLock.isHeld) return
    if (active) {
      wakeLock.acquire()
      wifiLock.acquire()
    } else {
      wakeLock.release()
      wifiLock.release()
    }
  }

  private fun notification(next: Status): Notification {
    val open = PendingIntent.getActivity(
      this, 0, Intent(this, ShieldActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
    )
    val transport =
      if (next.paused) action(ACTION_PLAY, AppLanguage.text("Play", "Spela"), android.R.drawable.ic_media_play)
      else action(ACTION_PAUSE, AppLanguage.text("Pause", "Pausa"), android.R.drawable.ic_media_pause)
    return Notification.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_cast)
      .setContentTitle(next.title())
      .setContentText(next.subtitle())
      .setContentIntent(open)
      .setCategory(Notification.CATEGORY_TRANSPORT)
      .setVisibility(Notification.VISIBILITY_PUBLIC)
      .setShowWhen(false)
      .setOngoing(true)
      .addAction(transport)
      .addAction(action(ACTION_DISCONNECT, stopCasting(), android.R.drawable.ic_menu_close_clear_cancel))
      .setStyle(
        Notification.MediaStyle().setMediaSession(session.sessionToken).setShowActionsInCompactView(0, 1),
      )
      .build()
  }

  private fun action(action: String, title: String, icon: Int): Notification.Action {
    val intent = Intent(this, CastService::class.java).setAction(action)
    val pending = PendingIntent.getService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE)
    return Notification.Action.Builder(Icon.createWithResource(this, icon), title, pending).build()
  }

  private fun Status.title() = channel.ifEmpty { "Zippa" }

  private fun Status.subtitle() =
    if (connecting) AppLanguage.text("Connecting to $device", "Ansluter till $device")
    else AppLanguage.text("On $device", "På $device")

  private fun stopCasting() = AppLanguage.text("Stop casting", "Sluta casta")

  private external fun nativeCommand(command: Int, value: Double)

  companion object {
    private const val CHANNEL = "cast"
    private const val NOTIFICATION = 1
    private const val VOLUME_STEPS = 20
    private const val ACTION_PLAY = "xyz.ponbac.sparrow.shield.CAST_PLAY"
    private const val ACTION_PAUSE = "xyz.ponbac.sparrow.shield.CAST_PAUSE"
    private const val ACTION_DISCONNECT = "xyz.ponbac.sparrow.shield.CAST_DISCONNECT"

    // Matches nativeCommand in crates/sparrow-shield/src/cast.rs.
    private const val PLAY = 0
    private const val PAUSE = 1
    private const val DISCONNECT = 2
    private const val VOLUME = 3

    private val main = Handler(Looper.getMainLooper())
    private var status: Status? = null
    private var running: CastService? = null
    /** Android accepted a start and hasn't created the service yet. */
    private var starting = false
    private var multicast: WifiManager.MulticastLock? = null

    /** An empty device means that casting has ended. */
    @JvmStatic
    fun update(
      context: Context,
      device: String,
      channel: String,
      connecting: Boolean,
      paused: Boolean,
      volume: Double,
      fixedVolume: Boolean,
    ) {
      val next = Status(device, channel, connecting, paused, volume, fixedVolume)
        .takeIf { device.isNotEmpty() }
      main.post {
        status = next
        val service = running
        when {
          next == null -> service?.end()
          service != null -> service.show(next)
          // Casting starts with a tap in the app, so the system allows this.
          // If it doesn't, the next change asks again.
          !starting -> starting = runCatching {
            context.startForegroundService(Intent(context, CastService::class.java))
          }.onFailure { Log.w("ZippaCast", "Couldn't start the service: ${it.javaClass.simpleName}") }
            .isSuccess
        }
      }
    }

    @JvmStatic
    fun speak(swedish: Boolean) {
      main.post {
        AppLanguage.swedish = swedish
        status?.let { running?.show(it) }
      }
    }

    /** Android drops the answers to a search for TVs unless an app asks for them. */
    @JvmStatic
    fun search(context: Context, active: Boolean) {
      main.post {
        multicast?.release()
        multicast = null
        if (active) {
          multicast = context.applicationContext.getSystemService(WifiManager::class.java)
            ?.createMulticastLock("zippa:cast")
            ?.apply { acquire() }
        }
      }
    }
  }
}
