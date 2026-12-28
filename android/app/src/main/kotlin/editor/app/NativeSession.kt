package editor.app

import java.nio.ByteBuffer

/** The Rust side of an open project. A failure is a `RuntimeException`. */
internal object NativeSession {
    init {
        System.loadLibrary("editor_android")
    }

    external fun open(folder: String): Long

    external fun close(handle: Long)

    external fun info(handle: Long): String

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
