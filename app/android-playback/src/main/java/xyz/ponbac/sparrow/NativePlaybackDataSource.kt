package xyz.ponbac.sparrow

import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.DataSpec
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import java.io.IOException

internal fun interface NativePlaybackReader {
  fun read(identity: NativePlaybackIdentity, output: ByteArray, offset: Int, length: Int): Int
}

@OptIn(UnstableApi::class)
internal class NativePlaybackDataSource(
  private val identity: NativePlaybackIdentity,
  private val reader: NativePlaybackReader,
) : BaseDataSource(true) {
  private var opened = false

  override fun open(dataSpec: DataSpec): Long {
    if (opened || dataSpec.uri != PLAYBACK_URI || dataSpec.position != 0L) {
      throw DataSourceException(PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE)
    }
    transferInitializing(dataSpec)
    opened = true
    transferStarted(dataSpec)
    return C.LENGTH_UNSET.toLong()
  }

  override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
    if (!opened) {
      throw IOException("native playback is not open")
    }
    if (length == 0) {
      return 0
    }
    val read = reader.read(identity, buffer, offset, length)
    return when {
      read > 0 -> {
        bytesTransferred(read)
        read
      }
      read == 0 -> C.RESULT_END_OF_INPUT
      else -> throw NativePlaybackReadInterrupted()
    }
  }

  override fun getUri(): Uri? = if (opened) PLAYBACK_URI else null

  override fun close() {
    if (!opened) {
      return
    }
    opened = false
    transferEnded()
  }

  companion object {
    val PLAYBACK_URI: Uri = Uri.parse("sparrow-native://playback/live.ts")
  }
}

internal class NativePlaybackReadInterrupted : IOException("native playback became unavailable")

internal fun Throwable.isReadInterrupted(): Boolean =
  generateSequence(this) { it.cause }.any { it is NativePlaybackReadInterrupted }

/**
 * An interrupted reader never recovers, and only the owner can open another.
 * Retrying it here would hide the loss until the stall timeout.
 */
@OptIn(UnstableApi::class)
internal class NativePlaybackLoadErrorPolicy : DefaultLoadErrorHandlingPolicy() {
  override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorHandlingPolicy.LoadErrorInfo): Long =
    if (loadErrorInfo.exception.isReadInterrupted()) {
      C.TIME_UNSET
    } else {
      super.getRetryDelayMsFor(loadErrorInfo)
    }
}
