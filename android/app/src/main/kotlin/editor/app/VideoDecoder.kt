package editor.app

import android.graphics.ImageFormat
import android.media.Image
import android.media.ImageReader
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import java.io.Closeable
import java.io.IOException
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource

private const val HELD_IMAGES = 3
private const val CODEC_WAIT_MICROS = 10_000L
private const val LONGEST_WAIT_SECONDS = 10L
private const val FAR_AHEAD_MICROS = 2_000_000L
private const val LARGEST_BT601_HEIGHT = 576
/** The same limit as in `crates/core/src/storage.rs`. */
const val LARGEST_SIDE = 8192
private const val UHD_LONG_SIDE = 3840
private const val FIRST_MIXED_STANDARD = 64
private const val MIXED_PRIMARIES = 7

/** Gives any picture of a video file with the decoder of the phone. For one thread. */
class VideoDecoder(path: String) : Closeable {
    private class Output(val index: Int, val micros: Long)

    private val releases = mutableListOf<() -> Unit>()
    private val extractor = MediaExtractor()
    private val codec: MediaCodec
    private val reader: ImageReader
    private val imagesReady = Semaphore(0)
    private val firstMicros: Long
    private var isInputDone = false
    private var isOutputDone = false

    /** Decoded, but later than the last wanted moment. */
    private var next: Output? = null
    private var shown: Image? = null
    private var shownMicros: Long

    /** Android takes such a video for BT.2020, the desktop and most players for BT.709. */
    private val isUnmarkedUhd: Boolean

    val rotationDegrees: Int
    val matrix: Int
        get() = when (val standard = codec.outputFormat.optional(MediaFormat.KEY_COLOR_STANDARD)) {
            MediaFormat.COLOR_STANDARD_BT709 -> 709
            MediaFormat.COLOR_STANDARD_BT601_PAL, MediaFormat.COLOR_STANDARD_BT601_NTSC -> 601
            MediaFormat.COLOR_STANDARD_BT2020 -> if (isUnmarkedUhd) 709 else 2020
            null -> if (reader.height > LARGEST_BT601_HEIGHT) 709 else 601
            else -> mixedMatrix(standard)
        }
    val isFullRange: Boolean
        get() = codec.outputFormat.optional(MediaFormat.KEY_COLOR_RANGE) == MediaFormat.COLOR_RANGE_FULL

    init {
        try {
            releases += extractor::release
            extractor.setDataSource(path)
            val track = (0 until extractor.trackCount).firstOrNull {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME).orEmpty().startsWith("video/")
            } ?: throw IOException("no video track")
            extractor.selectTrack(track)

            val format = extractor.getTrackFormat(track)
            rotationDegrees = format.optional(MediaFormat.KEY_ROTATION) ?: 0
            val width = format.optional(MediaFormat.KEY_WIDTH) ?: 0
            val height = format.optional(MediaFormat.KEY_HEIGHT) ?: 0
            if (width !in 1..LARGEST_SIDE || height !in 1..LARGEST_SIDE) throw IOException("a video of an impossible size")

            isUnmarkedUhd = !format.containsKey(MediaFormat.KEY_COLOR_STANDARD) && maxOf(width, height) >= UHD_LONG_SIDE

            val imageThread = HandlerThread("decoded-images").apply { start() }
            releases += { imageThread.quitSafely() }
            reader = ImageReader.newInstance(width, height, ImageFormat.YUV_420_888, HELD_IMAGES)
            releases += reader::close
            reader.setOnImageAvailableListener({ imagesReady.release() }, Handler(imageThread.looper))
            codec = MediaCodec.createDecoderByType(checkNotNull(format.getString(MediaFormat.KEY_MIME)))
            releases += codec::release
            codec.configure(format, reader.surface, null, 0)
            codec.start()

            val first = decode() ?: throw IOException("the video has no picture")
            next = first
            firstMicros = first.micros
            shownMicros = first.micros
        } catch (error: Exception) {
            close()
            throw error
        }
    }

    /**
     * The last picture that is not after `micros` from the first one. Valid until the next call. After
     * a failure the decoder can only be closed.
     */
    fun pictureAt(micros: Long): Image {
        val target = firstMicros + micros
        if (target !in shownMicros..shownMicros + FAR_AHEAD_MICROS) seek(target)

        // Only the picture after it tells that a picture is the wanted one.
        var wanted: Output? = null
        while (true) {
            val following = next ?: decode() ?: break
            next = following
            if (following.micros > target && (wanted != null || shown != null)) break
            wanted?.let { codec.releaseOutputBuffer(it.index, false) }
            wanted = following
            next = null
        }
        wanted?.let { draw(it) }

        return shown ?: throw IOException("the video has no picture")
    }

    private fun draw(output: Output) {
        shown?.close()
        shown = null
        codec.releaseOutputBuffer(output.index, true)
        if (!imagesReady.tryAcquire(LONGEST_WAIT_SECONDS, TimeUnit.SECONDS)) {
            throw IOException("the decoder gave no picture")
        }
        shown = reader.acquireNextImage()
        shownMicros = output.micros
    }

    private fun seek(target: Long) {
        extractor.seekTo(target, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        codec.flush()
        next = null
        shown?.close()
        shown = null
        isInputDone = false
        isOutputDone = false
    }

    /** The next decoded picture in the order of time, or `null` after the last one. */
    private fun decode(): Output? {
        val info = MediaCodec.BufferInfo()
        val started = TimeSource.Monotonic.markNow()
        while (!isOutputDone) {
            if (started.elapsedNow() > LONGEST_WAIT_SECONDS.seconds) throw IOException("the decoder is stuck")
            feed()
            val index = codec.dequeueOutputBuffer(info, CODEC_WAIT_MICROS)
            if (index < 0) continue
            isOutputDone = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
            if (info.size > 0) return Output(index, info.presentationTimeUs)
            codec.releaseOutputBuffer(index, false)
        }
        return null
    }

    private fun feed() {
        while (!isInputDone) {
            val index = codec.dequeueInputBuffer(0)
            if (index < 0) return
            val size = extractor.readSampleData(checkNotNull(codec.getInputBuffer(index)), 0)
            if (size < 0) {
                isInputDone = true
                codec.queueInputBuffer(index, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            } else {
                codec.queueInputBuffer(index, 0, size, extractor.sampleTime, 0)
                extractor.advance()
            }
        }
    }

    override fun close() {
        shown?.close()
        for (release in releases.asReversed()) {
            try {
                release()
            } catch (_: RuntimeException) {
                // The others still have to be released.
            }
        }
        releases.clear()
    }
}

/**
 * Android has no constant for a video with the matrix of one standard and the primaries of another:
 * it adds both up, as `ColorUtils.cpp` does.
 */
private fun mixedMatrix(standard: Int): Int = when ((standard - FIRST_MIXED_STANDARD) / MIXED_PRIMARIES) {
    2, 3 -> 601
    5, 6 -> 2020
    else -> 709
}

private fun MediaFormat.optional(key: String): Int? = if (containsKey(key)) getInteger(key) else null
