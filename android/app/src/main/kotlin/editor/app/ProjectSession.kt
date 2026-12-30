package editor.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.Image
import java.io.Closeable
import java.io.File
import java.nio.ByteBuffer
import kotlin.math.roundToInt
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject

private const val BYTES_PER_PIXEL = 4
private const val COVER_SIDE = 960
private const val COVER_QUALITY = 85

/** A photo of a new phone would take 200 MB in full size. */
private const val LARGEST_PHOTO_SIDE = 4096

/** A phone can refuse to run more at once. */
private const val MAX_OPEN_DECODERS = 4

/** The phone rounds the time of a picture to microseconds, sometimes up. */
private const val ROUNDING_MICROS = 2L

@Serializable
data class FrameRate(val numerator: Long, val denominator: Long)

/** A clip on the timeline. Its place is in frames, the part of the source it shows in microseconds. */
@Serializable
data class Clip(
    @SerialName("clip_id") val clipId: String,
    val path: String,
    @SerialName("is_image") val isImage: Boolean,
    val start: Long,
    val duration: Long,
    @SerialName("from_micros") val fromMicros: Long,
    @SerialName("to_micros") val toMicros: Long,
    @SerialName("speed_percent") val speedPercent: Int,
    @SerialName("has_sound") val hasSound: Boolean,
    @SerialName("volume_percent") val volumePercent: Int,
    @SerialName("fade_in") val fadeIn: Long,
    @SerialName("fade_out") val fadeOut: Long,
    @SerialName("is_denoised") val isDenoised: Boolean,
    @SerialName("is_muted") val isMuted: Boolean,
) {
    val end get() = start + duration
}

/** A place to publish the video. */
@Serializable
data class Platform(
    val name: String,
    @SerialName("is_own") val isOwn: Boolean,
    /** The longest video it takes, when this one is longer. */
    @SerialName("exceeded_seconds") val exceededSeconds: Int?,
    val parts: List<Part>,
)

/** The frames of one file. */
@Serializable
data class Part(val start: Long, val end: Long)

/** A phrase of the captions. Its place is in frames. */
@Serializable
data class Caption(
    @SerialName("caption_id") val captionId: String,
    val start: Long,
    val duration: Long,
    val text: String,
    val words: List<CaptionWord>,
)

@Serializable
data class CaptionWord(val text: String, @SerialName("is_key") val isKey: Boolean)

/** The names are those of the project file. */
@Serializable
enum class CaptionStyle {
    @SerialName("marker") Marker,
    @SerialName("accent") Accent,
    @SerialName("current_word") CurrentWord,
    @SerialName("one_word") OneWord,
    @SerialName("plate") Plate,
    @SerialName("typewriter") Typewriter,
    @SerialName("handwriting") Handwriting,
    @SerialName("plain") Plain,
    @SerialName("outline") Outline,
}

/** A style that the captions can have. */
@Serializable
data class OfferedStyle(
    val style: CaptionStyle,
    @SerialName("key_color") val keyColor: Int,
    /** The color is behind the key words, not in their letters. */
    @SerialName("is_key_marked") val isKeyMarked: Boolean,
)

/** The first video of a project. */
@Serializable
data class ProjectInfo(
    val name: String,
    val width: Int,
    val height: Int,
    @SerialName("frame_count") val frameCount: Long,
    @SerialName("frame_rate") val frameRate: FrameRate,
    @SerialName("video_id") val videoId: String,
    val clips: List<Clip>,
    @SerialName("can_undo") val canUndo: Boolean,
    @SerialName("can_redo") val canRedo: Boolean,
    val platforms: List<Platform>,
    val captions: List<Caption>,
    @SerialName("caption_style") val captionStyle: CaptionStyle,
    @SerialName("caption_styles") val captionStyles: List<OfferedStyle>,
) {
    fun caption(captionId: String) = captions.find { it.captionId == captionId }

    fun captionAt(frame: Long) = captions.find { frame in it.start..<it.start + it.duration }

    fun clip(clipId: String?) = clips.find { it.clipId == clipId }

    fun clipAt(frame: Long) = clips.find { frame in it.start..<it.end }
}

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
class ProjectSession private constructor(private var handle: Long) : Closeable {
    constructor(folder: File) : this(NativeSession.open(folder.path))

    /** The one used longest ago is first. */
    private val decoders = LinkedHashMap<String, VideoDecoder>(MAX_OPEN_DECODERS, 1f, true)

    private var pixels = ByteBuffer.allocateDirect(0)

    /** Overlays that this phone cannot read. They are left out, as on the desktop. */
    private val unreadable = mutableSetOf<String>()

    var info = readInfo()
        private set

    fun split(clip: Clip, at: Long) = change("split_clip", clip) { put("at", at) }

    fun move(clip: Clip, toIndex: Int) = change("move_clip", clip) { put("to_index", toIndex) }

    fun delete(clip: Clip) = change("delete_clip", clip)

    fun setSpeed(clip: Clip, percent: Int, isSameDrag: Boolean) =
        change("set_clip_speed", clip, isSameDrag) { put("speed_percent", percent) }

    fun setVolume(clip: Clip, percent: Int, isSameDrag: Boolean) =
        change("set_clip_volume", clip, isSameDrag) { put("volume_percent", percent) }

    fun setMuted(clip: Clip, isMuted: Boolean) = change("set_clip_muted", clip) { put("is_muted", isMuted) }

    fun setFades(clip: Clip, fadeIn: Long, fadeOut: Long, isSameDrag: Boolean) = apply("set_fade", isSameDrag) {
        putJsonObject("item") { put("clip_id", clip.clipId) }
        put("fade_in", fadeIn)
        put("fade_out", fadeOut)
    }

    fun setDenoised(clip: Clip, isDenoised: Boolean) = apply("set_denoised") {
        putJsonObject("item") { put("clip_id", clip.clipId) }
        put("is_denoised", isDenoised)
    }

    fun trim(clipId: String, isStart: Boolean, by: Long, isSameDrag: Boolean) =
        edit { NativeSession.trim(handle, clipId, isStart, by, isSameDrag) }

    fun insert(index: Int, sources: List<Source>) =
        edit { NativeSession.insert(handle, index, Json.encodeToString(sources)) }

    fun heardParts() = NativeSession.heardParts(handle)

    /** `false` when nothing was heard: then the old captions stay. */
    fun putCaptions(listening: Listening): Boolean {
        var isPut = false
        edit { isPut = listening.putInto(handle) }
        return isPut
    }

    /** The id of the new phrase. `null` when there is no room for it. */
    fun addCaption(frame: Long, text: String): String? {
        var captionId = ""
        edit { captionId = NativeSession.addCaption(handle, frame, text) }
        return captionId.ifEmpty { null }
    }

    fun typeCaption(captionId: String, text: String, isSameDrag: Boolean) =
        edit { NativeSession.typeCaption(handle, captionId, text, isSameDrag) }

    fun deleteCaption(captionId: String, isSameDrag: Boolean) =
        apply("delete_caption", isSameDrag) { put("caption_id", captionId) }

    fun markWord(captionId: String, index: Int) = edit { NativeSession.markWord(handle, captionId, index) }

    /** `false` when there are no new ones. */
    fun findKeyWords(): Boolean {
        var isFound = false
        edit { isFound = NativeSession.findKeyWords(handle) }
        return isFound
    }

    fun setCaptionStyle(style: CaptionStyle) = apply("set_caption_style") {
        put("style", Json.encodeToJsonElement(style))
        putJsonObject("look") {}
    }

    fun undo() = edit { NativeSession.undo(handle) }

    fun redo() = edit { NativeSession.redo(handle) }

    private fun change(
        operation: String,
        clip: Clip,
        isSameDrag: Boolean = false,
        details: JsonObjectBuilder.() -> Unit = {},
    ) = apply(operation, isSameDrag) {
        put("clip_id", clip.clipId)
        details()
    }

    /** The names are those of `Operation` in `crates/core`. */
    private fun apply(operation: String, isSameDrag: Boolean = false, details: JsonObjectBuilder.() -> Unit) = edit {
        val json = buildJsonObject {
            put("operation", operation)
            put("video_id", info.videoId)
            details()
        }
        NativeSession.apply(handle, json.toString(), isSameDrag)
    }

    private fun edit(change: () -> Unit) {
        change()
        info = readInfo()
    }

    private fun readInfo() = Json.decodeFromString<ProjectInfo>(NativeSession.info(handle))

    fun playSound(fromFrame: Long, onFailed: () -> Unit) =
        SoundRun(openSound(fromFrame), onFailed)

    /** The video as it is now, for an export. */
    fun snapshot() = ProjectSession(NativeSession.snapshot(handle))

    fun openSound(fromFrame: Long) = NativeSession.openSound(handle, fromFrame)

    /** Draws a frame over the whole of `bitmap`. */
    @Synchronized
    fun draw(frame: Long, bitmap: Bitmap) {
        decode(frame)
        if (pixels.capacity() != bitmap.byteCount) pixels = ByteBuffer.allocateDirect(bitmap.byteCount)
        NativeSession.draw(handle, frame, bitmap.width, bitmap.height, pixels)
        pixels.rewind()
        bitmap.copyPixelsFromBuffer(pixels)
    }

    /** Draws a frame into an input picture of the encoder. */
    @Synchronized
    fun draw(frame: Long, picture: Image) {
        decode(frame)
        val (luma, blue, red) = picture.planes
        NativeSession.drawForVideo(
            handle,
            frame,
            picture.width,
            picture.height,
            luma.buffer,
            luma.rowStride,
            blue.buffer,
            red.buffer,
            blue.rowStride,
            blue.pixelStride,
        )
    }

    /** Gives Rust the pictures that the frame needs. */
    private fun decode(frame: Long) {
        check(handle != 0L) { "the project is closed" }
        val wanted = Json.decodeFromString<List<Wanted>>(NativeSession.wanted(handle, frame))
        wanted.filterNot { it.moment.keepsAlpha && it.moment.mediaId in unreadable }.forEach(::put)
    }

    /** The first frame in a small size. `null` when there is none or it cannot be drawn. */
    fun cover(): Bitmap? {
        if (info.frameCount == 0L) return null
        val scale = COVER_SIDE.toFloat() / maxOf(info.width, info.height)
        val (width, height) = listOf(info.width, info.height).map { (it * scale).roundToInt().coerceAtLeast(1) }
        val cover = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        return cover.takeIf { runCatching { draw(0, it) }.isSuccess }
    }

    /** `false` when the first frame could not be saved. */
    fun saveCover(file: File): Boolean {
        if (info.frameCount == 0L) file.delete()
        val cover = cover() ?: return false

        file.parentFile?.mkdirs()
        return file.outputStream().use { cover.compress(Bitmap.CompressFormat.JPEG, COVER_QUALITY, it) }
    }

    private fun put(wanted: Wanted) {
        try {
            if (wanted.isImage) putImage(wanted) else putVideo(wanted)
        } catch (error: Exception) {
            if (!wanted.moment.keepsAlpha) throw error
            unreadable += wanted.moment.mediaId
        }
    }

    /** The phone can refuse a decoder or take one away for another app. With the others closed it may give one. */
    private fun putVideo(wanted: Wanted) {
        try {
            putDecoded(wanted)
        } catch (_: Exception) {
            closeDecoders()
            putDecoded(wanted)
        }
    }

    private fun putDecoded(wanted: Wanted) {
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
        closeDecoders()
        if (handle != 0L) NativeSession.close(handle)
        handle = 0
    }

    private fun closeDecoders() {
        decoders.values.forEach { it.close() }
        decoders.clear()
    }
}
