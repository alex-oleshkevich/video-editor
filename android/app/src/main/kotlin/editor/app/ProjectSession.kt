package editor.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.Image
import java.io.Closeable
import java.io.File
import java.nio.ByteBuffer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

private const val BYTES_PER_PIXEL = 4
/** A photo of a new phone would take 200 MB in full size. */
private const val LARGEST_PHOTO_SIDE = 4096

/** A phone can refuse to run more at once. */
private const val MAX_OPEN_DECODERS = 4

/** The phone rounds the time of a picture to microseconds, sometimes up. */
private const val ROUNDING_MICROS = 2L

@Serializable
data class FrameRate(val numerator: Long, val denominator: Long)

/** The first video of a project. */
@Serializable
data class ProjectInfo(
    val name: String,
    val width: Int,
    val height: Int,
    @SerialName("frame_count") val frameCount: Long,
    @SerialName("frame_rate") val frameRate: FrameRate,
)

@Serializable
private data class Moment(
    @SerialName("media_id") val mediaId: String,
    val ticks: Long,
    @SerialName("keeps_alpha") val keepsAlpha: Boolean,
)

@Serializable
private data class Wanted(
    val moment: Moment,
    val path: String,
    @SerialName("is_image") val isImage: Boolean,
    val micros: Long,
)

/** An open project: decodes what a frame needs and lets Rust draw it. */
class ProjectSession(folder: File) : Closeable {
    private var handle = NativeSession.open(folder.path)

    /** The one used longest ago is first. */
    private val decoders = LinkedHashMap<String, VideoDecoder>(MAX_OPEN_DECODERS, 1f, true)

    private var pixels = ByteBuffer.allocateDirect(0)

    /** Overlays that this phone cannot read. They are left out, as on the desktop. */
    private val unreadable = mutableSetOf<String>()

    val info: ProjectInfo = Json.decodeFromString(NativeSession.info(handle))

    /** Draws a frame over the whole of `bitmap`. */
    @Synchronized
    fun draw(frame: Long, bitmap: Bitmap) {
        check(handle != 0L) { "the project is closed" }
        val wanted = Json.decodeFromString<List<Wanted>>(NativeSession.wanted(handle, frame))
        wanted.filterNot { it.moment.keepsAlpha && it.moment.mediaId in unreadable }.forEach(::put)

        if (pixels.capacity() != bitmap.byteCount) pixels = ByteBuffer.allocateDirect(bitmap.byteCount)
        NativeSession.draw(handle, frame, bitmap.width, bitmap.height, pixels)
        pixels.rewind()
        bitmap.copyPixelsFromBuffer(pixels)
    }

    private fun put(wanted: Wanted) {
        try {
            if (wanted.isImage) putImage(wanted) else putVideo(wanted)
        } catch (error: Exception) {
            if (!wanted.moment.keepsAlpha) throw error
            unreadable += wanted.moment.mediaId
        }
    }

    private fun putVideo(wanted: Wanted) {
        val decoder = decoder(wanted)
        val image = try {
            decoder.pictureAt(wanted.micros + ROUNDING_MICROS)
        } catch (error: Exception) {
            decoders.remove(wanted.moment.mediaId)?.close()
            throw error
        }
        val crop = image.cropRect
        val (luma, blue, red) = image.planes

        NativeSession.putVideo(
            handle,
            Json.encodeToString(wanted.moment),
            crop.width(),
            crop.height(),
            decoder.rotationDegrees,
            decoder.matrix,
            decoder.isFullRange,
            luma.from(crop.left, crop.top),
            luma.rowStride,
            blue.from(crop.left / 2, crop.top / 2),
            red.from(crop.left / 2, crop.top / 2),
            blue.rowStride,
            blue.pixelStride,
        )
    }

    private fun decoder(wanted: Wanted): VideoDecoder {
        val mediaId = wanted.moment.mediaId
        decoders[mediaId]?.let { return it }

        if (decoders.size == MAX_OPEN_DECODERS) decoders.remove(decoders.keys.first())?.close()
        return VideoDecoder(wanted.path).also { decoders[mediaId] = it }
    }

    private fun Image.Plane.from(left: Int, top: Int): ByteBuffer =
        buffer.duplicate().apply { position(top * rowStride + left * pixelStride) }.slice()

    private fun putImage(wanted: Wanted) {
        val decoded = ImageDecoder.decodeBitmap(ImageDecoder.createSource(File(wanted.path))) { decoder, info, _ ->
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.isUnpremultipliedRequired = !wanted.moment.keepsAlpha
            decoder.setTargetSampleSize((maxOf(info.size.width, info.size.height) - 1) / LARGEST_PHOTO_SIDE + 1)
        }
        // A picture with 16 bits per channel comes in another format.
        val bitmap = if (decoded.config == Bitmap.Config.ARGB_8888) decoded else decoded.copy(Bitmap.Config.ARGB_8888, false)
        val pixels = ByteBuffer.allocateDirect(bitmap.width * bitmap.height * BYTES_PER_PIXEL)
        bitmap.copyPixelsToBuffer(pixels)
        NativeSession.putImage(handle, Json.encodeToString(wanted.moment), bitmap.width, bitmap.height, pixels)
    }

    @Synchronized
    override fun close() {
        decoders.values.forEach { it.close() }
        decoders.clear()
        if (handle != 0L) NativeSession.close(handle)
        handle = 0
    }
}
