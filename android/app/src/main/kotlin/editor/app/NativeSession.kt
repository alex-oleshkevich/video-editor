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
}
