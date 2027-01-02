package editor.app

import java.nio.ByteBuffer

/** The Rust side of an open project. A failure is a `RuntimeException`. */
internal object NativeSession {
    init {
        System.loadLibrary("editor_android")
    }

    /** The clock of a video, which Android does not tell. */
    external fun ticksPerSecond(path: String): Long

    external fun create(folder: String, name: String, sources: String)

    external fun open(folder: String): Long

    /** A second session with the video as it is now. Later edits do not change it. */
    external fun snapshot(handle: Long): Long

    external fun close(handle: Long)

    external fun info(handle: Long): String

    external fun apply(handle: Long, operation: String, isSameDrag: Boolean)

    external fun trim(handle: Long, clipId: String, isStart: Boolean, by: Long, isSameDrag: Boolean)

    external fun insert(handle: Long, index: Int, sources: String)

    external fun undo(handle: Long)

    external fun redo(handle: Long)

    /** `WAVE_RATE` loudness values for each second of a file. Decodes all of it. */
    external fun waveform(path: String): ByteArray

    /** The mixed sound from a frame on, as the video is now. */
    external fun openSound(handle: Long, fromFrame: Long): Long

    external fun readSound(sound: Long, samples: ByteBuffer)

    external fun closeSound(sound: Long)

    /** The speech model that this phone needs, as `SpeechModel`. */
    external fun speechModel(): String

    external fun openListening(): Long

    /** Hears the speech of the parts. Slow. An empty language detects it, and then the own one of the phone wins a close call. */
    external fun listen(
        listening: Long,
        parts: String,
        model: String,
        language: String,
        ownLanguage: String,
        cacheFolder: String,
    )

    external fun listeningProgress(listening: Long): String

    /** `listen` ends with a failure after the piece that it reads now. */
    external fun cancelListening(listening: Long)

    external fun closeListening(listening: Long)

    /** What to listen to for the captions of the video. */
    external fun heardParts(handle: Long): String

    /** `false` when nothing was heard: then the old captions stay. */
    external fun putCaptions(handle: Long, listening: Long): Boolean

    /** The id of the new caption, or nothing when there is no room for it. */
    external fun addCaption(handle: Long, frame: Long, text: String): String

    external fun typeCaption(handle: Long, captionId: String, text: String, isSameDrag: Boolean)

    /** Makes a word a key word, or a plain one again. */
    external fun markWord(handle: Long, captionId: String, index: Int)

    /** `false` when there are no new ones. */
    external fun findKeyWords(handle: Long): Boolean

    /** Writes the edits of all projects that still wait for it. */
    external fun save()

    external fun wanted(handle: Long, frame: Long): String

    external fun putVideo(
        handle: Long,
        moment: String,
        width: Int,
        height: Int,
        rotationDegrees: Int,
        matrix: Int,
        isFullRange: Boolean,
        luma: ByteBuffer,
        lumaStride: Int,
        blue: ByteBuffer,
        red: ByteBuffer,
        chromaStride: Int,
        chromaPixelStride: Int,
    )

    external fun putImage(handle: Long, moment: String, width: Int, height: Int, pixels: ByteBuffer)

    external fun draw(handle: Long, frame: Long, width: Int, height: Int, pixels: ByteBuffer)

    /** Draws a frame into the planes of an input picture of the encoder. */
    external fun drawForVideo(
        handle: Long,
        frame: Long,
        width: Int,
        height: Int,
        luma: ByteBuffer,
        lumaStride: Int,
        blue: ByteBuffer,
        red: ByteBuffer,
        chromaStride: Int,
        chromaPixelStride: Int,
    )
}
