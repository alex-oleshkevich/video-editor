package editor.app

import android.graphics.ImageDecoder
import android.media.MediaExtractor
import android.media.MediaFormat
import java.io.File
import java.io.IOException
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

private const val HALF_TURN = 180

/** A small copy is enough to learn whether the phone reads a photo. */
private const val CHECKED_PHOTO_SIDE = 256

/** A video or a photo in a new project. The same fields as `Source` in Rust. */
@Serializable
class Source(
    val file: String,
    val name: String,
    @SerialName("is_image") val isImage: Boolean,
    val micros: Long,
    @SerialName("ticks_per_second") val ticksPerSecond: Long,
    val width: Int,
    val height: Int,
    @SerialName("has_audio") val hasAudio: Boolean,
    @SerialName("is_hdr") val isHdr: Boolean,
)

/** Fails when the phone cannot read the file. */
fun measureImage(path: File, file: String, name: String): Source {
    var width = 0
    var height = 0
    ImageDecoder.decodeBitmap(ImageDecoder.createSource(path)) { decoder, info, _ ->
        width = info.size.width
        height = info.size.height
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetSampleSize(maxOf(width, height) / CHECKED_PHOTO_SIDE + 1)
    }.recycle()
    if (maxOf(width, height) > LARGEST_SIDE) throw IOException("a photo of an impossible size")
    return Source(file, name, isImage = true, micros = 0, ticksPerSecond = 0, width, height, hasAudio = false, isHdr = false)
}

/** Fails when the phone cannot read the file. */
fun measureVideo(path: File, file: String, name: String): Source {
    VideoDecoder(path.path).close()

    val extractor = MediaExtractor()
    try {
        extractor.setDataSource(path.path)
        val tracks = (0 until extractor.trackCount).map(extractor::getTrackFormat)
        fun isA(kind: String, track: MediaFormat) = track.getString(MediaFormat.KEY_MIME).orEmpty().startsWith(kind)

        val video = tracks.firstOrNull { isA("video/", it) } ?: throw IOException("no video track")
        val (width, height) = video.getInteger(MediaFormat.KEY_WIDTH) to video.getInteger(MediaFormat.KEY_HEIGHT)
        val isUpright = video.getInteger(MediaFormat.KEY_ROTATION, 0) % HALF_TURN == 0
        val micros = video.getLong(MediaFormat.KEY_DURATION)
        if (micros <= 0) throw IOException("the video has no length")
        val transfer = video.getInteger(MediaFormat.KEY_COLOR_TRANSFER, 0)

        return Source(
            file,
            name,
            isImage = false,
            micros,
            NativeSession.ticksPerSecond(path.path),
            width = if (isUpright) width else height,
            height = if (isUpright) height else width,
            hasAudio = tracks.any { isA("audio/", it) },
            isHdr = transfer == MediaFormat.COLOR_TRANSFER_ST2084 || transfer == MediaFormat.COLOR_TRANSFER_HLG,
        )
    } finally {
        extractor.release()
    }
}
