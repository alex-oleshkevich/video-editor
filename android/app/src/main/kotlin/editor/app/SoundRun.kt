package editor.app

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTimestamp
import android.media.AudioTrack
import java.io.Closeable
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlin.time.Duration
import kotlin.time.Duration.Companion.nanoseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource

private const val SAMPLE_RATE = 48_000
private const val PAIR_BYTES = 2 * Float.SIZE_BYTES
private const val BLOCK_BYTES = 1024 * PAIR_BYTES

val PLAYED_SOUND: AudioAttributes = AudioAttributes.Builder()
    .setUsage(AudioAttributes.USAGE_MEDIA)
    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
    .build()

/** Plays the mixed `sound` from Rust until it is closed, and closes it there. */
class SoundRun(private val sound: Long, private val onFailed: () -> Unit) : Closeable {
    private val format = AudioFormat.Builder()
        .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
        .setSampleRate(SAMPLE_RATE)
        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
        .build()
    private val track = AudioTrack.Builder().setAudioAttributes(PLAYED_SOUND).setAudioFormat(format).build()
    private val timestamp = AudioTimestamp()
    private var played = Duration.ZERO

    /** Without the speaker the time goes on by itself from here. */
    private var silentSince: TimeSource.Monotonic.ValueTimeMark? = null
    private var isReleased = false

    @Volatile
    private var isClosed = false

    /** The time since the first sample that was heard. The picture follows it. */
    val elapsed: Duration
        @Synchronized get() {
            silentSince?.let { return played + it.elapsedNow() }
            if (!isReleased) played = maxOf(played, heard())
            return played
        }

    init {
        thread(name = "sound") {
            try {
                play()
            } catch (_: RuntimeException) {
                synchronized(this) { silentSince = TimeSource.Monotonic.markNow() }
                if (!isClosed) onFailed()
            } finally {
                NativeSession.closeSound(sound)
                synchronized(this) {
                    isReleased = true
                    track.release()
                }
            }
        }
    }

    private fun play() {
        val block = ByteBuffer.allocateDirect(BLOCK_BYTES).order(ByteOrder.nativeOrder())
        while (!isClosed) {
            block.rewind()
            NativeSession.readSound(sound, block)
            val written = track.write(block, BLOCK_BYTES, AudioTrack.WRITE_BLOCKING)
            check(written >= 0 || isClosed) { "the speaker is gone" }
            if (track.playState != AudioTrack.PLAYSTATE_PLAYING && !isClosed) track.play()
        }
    }

    private fun heard(): Duration {
        if (!track.getTimestamp(timestamp)) return 1.seconds * track.playbackHeadPosition / SAMPLE_RATE
        val since = (System.nanoTime() - timestamp.nanoTime).nanoseconds

        return 1.seconds * (timestamp.framePosition.toDouble() / SAMPLE_RATE) + since
    }

    @Synchronized
    override fun close() {
        isClosed = true
        if (isReleased) return
        // Ends a write that waits for room.
        track.pause()
        track.flush()
    }
}
