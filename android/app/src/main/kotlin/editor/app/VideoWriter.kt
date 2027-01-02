package editor.app

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import java.io.Closeable
import java.io.FileDescriptor
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource

private const val KEYFRAME_SECONDS = 2
private const val SOUND_BIT_RATE = 192_000
private const val SOUND_CHANNELS = 2
private const val PAIRS_PER_BLOCK = 1024

/** The AAC encoder of Android puts so much silence before the sound. */
private const val DELAY_PAIRS = 2048L

/** Less than a pair of samples. */
private const val ROUNDING_MICROS = 20L
private const val CODEC_WAIT_MICROS = 10_000L
private const val LONGEST_WAIT_SECONDS = 20
private const val MICROS_PER_SECOND = 1_000_000L

/** The same rule as in `crates/media/src/export.rs`, at the quality a platform gets there. */
private const val BITS_PER_PIXEL = 0.193

/** The shorter side of a video for a platform. */
private const val SHORT_SIDE = 1080

/** A picture of the video could not be made, so it is not the phone's writing that failed. */
class UndrawnFrame(cause: Exception) : IOException(cause)

/** What a finished file looks like. */
class VideoFormat(info: ProjectInfo) {
    private val shortest = minOf(info.width, info.height)
    private val frameRate = info.frameRate

    val width = fit(info.width)
    val height = fit(info.height)
    val framesPerSecond = frameRate.numerator.toDouble() / frameRate.denominator
    val bitRate = (width * height * framesPerSecond * BITS_PER_PIXEL).toInt()

    fun micros(frames: Long) = frames * MICROS_PER_SECOND * frameRate.denominator / frameRate.numerator

    fun estimatedBytes(part: Part) =
        (bitRate + SOUND_BIT_RATE).toLong() * micros(part.end - part.start) / MICROS_PER_SECOND / Byte.SIZE_BITS

    /** Encoders want even sides. */
    private fun fit(side: Int) = side * SHORT_SIDE / shortest / 2 * 2
}

/** Writes a part of the video as an MP4 with H.264 and AAC, which every phone can do. For one thread. */
class VideoWriter(private val session: ProjectSession, private val part: Part, output: FileDescriptor) : Closeable {
    private class Sample(val bytes: ByteBuffer, val info: MediaCodec.BufferInfo)

    private inner class Track(val codec: MediaCodec) {
        var index: Int? = null
        var isDone = false

        /** Made before the muxer knew the formats of both tracks. */
        val waiting = mutableListOf<Sample>()
    }

    private val format = VideoFormat(session.info)
    private val releases = mutableListOf<() -> Unit>()
    private val muxer = MediaMuxer(output, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
    private val video: Track
    private val sound: Track
    private val mixer: Long
    private val mixed = ByteBuffer.allocateDirect(PAIRS_PER_BLOCK * SOUND_CHANNELS * Float.SIZE_BYTES).order(ByteOrder.nativeOrder())
    private val end = format.micros(part.end - part.start)
    private var mixedPairs = 0L
    private var isMuxing = false

    init {
        releases += muxer::release
        try {
            video = track(videoFormat())
            sound = track(soundFormat())
            mixer = session.openSound(part.start)
            releases += { NativeSession.closeSound(mixer) }
        } catch (error: Exception) {
            close()
            throw error
        }
    }

    /** `onFrame` gets how many frames are written, and stops the work with an exception. */
    fun write(onFrame: (Long) -> Unit) {
        for (frame in part.start..<part.end) {
            onFrame(frame - part.start)
            putPicture(frame)
            while (soundMicros(mixedPairs - DELAY_PAIRS) < format.micros(frame + 1 - part.start)) putSound()
            drain()
        }
        video.codec.queueInputBuffer(input(video), 0, 0, end, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
        sound.codec.queueInputBuffer(input(sound), 0, 0, soundMicros(mixedPairs), MediaCodec.BUFFER_FLAG_END_OF_STREAM)

        val started = TimeSource.Monotonic.markNow()
        while (!video.isDone || !sound.isDone) {
            drain(CODEC_WAIT_MICROS)
            if (started.elapsedNow() > LONGEST_WAIT_SECONDS.seconds) throw IOException("the encoder is stuck")
        }
        muxer.stop()
    }

    private fun videoFormat() = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, format.width, format.height).apply {
        setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
        setInteger(MediaFormat.KEY_BIT_RATE, format.bitRate)
        setInteger(MediaFormat.KEY_FRAME_RATE, format.framesPerSecond.roundToInt())
        setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, KEYFRAME_SECONDS)
        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
        setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
    }

    private fun soundFormat() =
        MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, SAMPLE_RATE, SOUND_CHANNELS).apply {
            setInteger(MediaFormat.KEY_BIT_RATE, SOUND_BIT_RATE)
            setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
        }

    private fun track(format: MediaFormat): Track {
        val codec = MediaCodec.createEncoderByType(checkNotNull(format.getString(MediaFormat.KEY_MIME)))
        releases += codec::release
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        codec.start()
        return Track(codec)
    }

    private fun putPicture(frame: Long) {
        val index = input(video)
        val picture = checkNotNull(video.codec.getInputImage(index)) { "the encoder takes no pictures" }
        try {
            session.draw(frame, picture)
        } catch (error: Exception) {
            throw UndrawnFrame(error)
        }
        val bytes = format.width * format.height * 3 / 2
        video.codec.queueInputBuffer(index, 0, bytes, format.micros(frame - part.start), 0)
    }

    private fun putSound() {
        val index = input(sound)
        mixed.rewind()
        NativeSession.readSound(mixer, mixed)
        val micros = soundMicros(mixedPairs)
        val shorts = checkNotNull(sound.codec.getInputBuffer(index)).order(ByteOrder.nativeOrder()).asShortBuffer()
        val floats = mixed.asFloatBuffer()
        while (floats.hasRemaining()) {
            shorts.put((floats.get().coerceIn(-1f, 1f) * Short.MAX_VALUE).roundToInt().toShort())
        }
        mixedPairs += PAIRS_PER_BLOCK
        sound.codec.queueInputBuffer(index, 0, shorts.position() * Short.SIZE_BYTES, micros, 0)
    }

    private fun soundMicros(pairs: Long) = pairs * MICROS_PER_SECOND / SAMPLE_RATE

    /** An encoder with no room for more makes some when its output is taken. */
    private fun input(track: Track): Int {
        val started = TimeSource.Monotonic.markNow()
        while (true) {
            val index = track.codec.dequeueInputBuffer(CODEC_WAIT_MICROS)
            if (index >= 0) return index
            drain()
            if (started.elapsedNow() > LONGEST_WAIT_SECONDS.seconds) throw IOException("the encoder is stuck")
        }
    }

    private fun drain(waitMicros: Long = 0) {
        drain(video, waitMicros)
        drain(sound, waitMicros)
    }

    private fun drain(track: Track, waitMicros: Long) {
        while (!track.isDone) {
            val info = MediaCodec.BufferInfo()
            val index = track.codec.dequeueOutputBuffer(info, waitMicros)
            if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                track.index = muxer.addTrack(track.codec.outputFormat)
                startMuxer()
                continue
            }
            if (index < 0) return

            track.isDone = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
            // The muxer takes the setup of the codec from the format.
            if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                if (track == sound) info.presentationTimeUs -= soundMicros(DELAY_PAIRS)
                // The encoder puts silence before the start and after the end.
                if (info.presentationTimeUs in -ROUNDING_MICROS..<end) {
                    info.presentationTimeUs = info.presentationTimeUs.coerceAtLeast(0)
                    take(track, checkNotNull(track.codec.getOutputBuffer(index)), info)
                }
            }
            track.codec.releaseOutputBuffer(index, false)
        }
    }

    private fun take(track: Track, bytes: ByteBuffer, info: MediaCodec.BufferInfo) {
        if (isMuxing) {
            muxer.writeSampleData(checkNotNull(track.index), bytes, info)
            return
        }
        bytes.position(info.offset).limit(info.offset + info.size)
        val copy = ByteBuffer.allocateDirect(info.size).put(bytes)
        info.offset = 0
        track.waiting += Sample(copy, info)
    }

    private fun startMuxer() {
        val tracks = listOf(video, sound)
        if (tracks.any { it.index == null }) return
        muxer.start()
        isMuxing = true
        for (track in tracks) {
            track.waiting.forEach { take(track, it.bytes, it.info) }
            track.waiting.clear()
        }
    }

    override fun close() {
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
