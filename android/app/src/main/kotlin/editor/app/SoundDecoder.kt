package editor.app

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import java.io.Closeable
import java.io.IOException
import java.nio.ByteBuffer

/**
 * Gives the sound of a file in blocks with the decoder of the phone. Rust finds this class and its
 * public methods by name. For one thread.
 */
class SoundDecoder private constructor(
    private val extractor: MediaExtractor,
    private val codec: MediaCodec,
    /** When the first picture is, or the first sound of a file without pictures. */
    private val firstMicros: Long,
) : Closeable {
    private val track = TrackDecoder(extractor, codec)
    private var held: TrackDecoder.Output? = null

    @get:JvmName("blockMicros")
    var blockMicros = 0L
        private set
    @get:JvmName("rate")
    var rate = 0
        private set
    @get:JvmName("channels")
    var channels = 0
        private set
    @get:JvmName("isFloat")
    var isFloat = false
        private set

    fun seek(micros: Long) {
        held = null
        track.seek(firstMicros + micros)
    }

    /** Valid until the next call. `null` after the last block. */
    fun next(): ByteBuffer? {
        held?.let { codec.releaseOutputBuffer(it.index, false) }
        held = null
        val block = track.next() ?: return null
        held = block

        val format = codec.getOutputFormat(block.index)
        blockMicros = block.micros - firstMicros
        rate = format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        isFloat = when (format.getInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)) {
            AudioFormat.ENCODING_PCM_16BIT -> false
            AudioFormat.ENCODING_PCM_FLOAT -> true
            else -> throw IOException("the decoder gives samples of an unknown kind")
        }

        return checkNotNull(codec.getOutputBuffer(block.index)).slice()
    }

    override fun close() {
        codec.release()
        extractor.release()
    }

    companion object {
        /** `null` when the file has no sound. */
        @JvmStatic
        fun open(path: String): SoundDecoder? {
            val extractor = MediaExtractor()
            var codec: MediaCodec? = null
            try {
                extractor.setDataSource(path)
                val sounds = extractor.tracks("audio/")
                val codecs = MediaCodecList(MediaCodecList.REGULAR_CODECS)
                // A phone can add a spatial sound that others cannot decode next to the usual one.
                val sound = sounds.firstOrNull { codecs.findDecoderForFormat(extractor.getTrackFormat(it)) != null }
                    ?: sounds.firstOrNull()
                if (sound == null) {
                    extractor.release()
                    return null
                }

                val first = extractor.tracks("video/").firstOrNull() ?: sound
                extractor.selectTrack(first)
                val firstMicros = extractor.sampleTime.coerceAtLeast(0)
                extractor.unselectTrack(first)
                extractor.selectTrack(sound)
                extractor.seekTo(0, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)

                val format = extractor.getTrackFormat(sound)
                codec = MediaCodec.createDecoderByType(checkNotNull(format.getString(MediaFormat.KEY_MIME)))
                codec.configure(format, null, null, 0)
                codec.start()

                return SoundDecoder(extractor, codec, firstMicros)
            } catch (error: Exception) {
                codec?.release()
                extractor.release()
                throw error
            }
        }
    }
}

/** The tracks of a kind, such as `video/`. */
fun MediaExtractor.tracks(kind: String): List<Int> =
    (0 until trackCount).filter { getTrackFormat(it).getString(MediaFormat.KEY_MIME).orEmpty().startsWith(kind) }
