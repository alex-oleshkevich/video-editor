package editor.app

import android.media.MediaCodec
import android.media.MediaExtractor
import java.io.IOException
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource

private const val CODEC_WAIT_MICROS = 10_000L
private const val LONGEST_WAIT_SECONDS = 10

/** Passes the selected track of a file through a started decoder. Its maker closes both. */
class TrackDecoder(private val extractor: MediaExtractor, private val codec: MediaCodec) {
    class Output(val index: Int, val micros: Long)

    private var isInputDone = false
    private var isOutputDone = false

    /** The next output is the last picture that stands alone before `micros`, or the sound there. */
    fun seek(micros: Long) {
        extractor.seekTo(micros, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        codec.flush()
        isInputDone = false
        isOutputDone = false
    }

    /** What comes next in the order of time, or `null` after the last one. The caller releases it. */
    fun next(): Output? {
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
}
