package editor.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

/** A few screens of the timeline. */
private const val KEPT = 160
private const val SECOND_MICROS = 1_000_000L

/** Small pictures of the clips, one for each second of a source. For the thread of the screen. */
class Thumbnails(private val height: Int) {
    data class Moment(val path: String, val isImage: Boolean, val second: Long)

    /** The one used longest ago is first. `null` stands for a moment without a picture. */
    private val kept = object : LinkedHashMap<Moment, ImageBitmap?>(KEPT, 1f, true) {
        override fun removeEldestEntry(eldest: Map.Entry<Moment, ImageBitmap?>) = size > KEPT
    }

    /** Whoever draws the pictures reads this, and so draws again when there are more. */
    private var loaded by mutableIntStateOf(0)

    fun moment(clip: Clip, micros: Long) =
        Moment(clip.path, clip.isImage, if (clip.isImage) 0 else micros / SECOND_MICROS)

    operator fun get(moment: Moment): ImageBitmap? {
        loaded
        return kept[moment]
    }

    suspend fun load(moments: Collection<Moment>) {
        for ((path, missing) in moments.filter { it !in kept }.groupBy { it.path }) {
            withContext(Dispatchers.IO) {
                val retriever = if (missing.first().isImage) null else MediaMetadataRetriever()
                try {
                    runCatching { retriever?.setDataSource(path) }
                    for (moment in missing) {
                        val picture = runCatching {
                            if (retriever == null) photo(path) else retriever.pictureAt(moment.second * SECOND_MICROS)
                        }.getOrNull()
                        withContext(Dispatchers.Main) {
                            kept[moment] = picture?.asImageBitmap()
                            loaded++
                        }
                        ensureActive()
                    }
                } finally {
                    retriever?.release()
                }
            }
        }
    }

    /** The sides are limits. Twice the height keeps a wide picture as high as the timeline. */
    private fun MediaMetadataRetriever.pictureAt(micros: Long): Bitmap? =
        getScaledFrameAtTime(micros, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, height * 2, height * 2)

    private fun photo(path: String): Bitmap =
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(File(path))) { decoder, info, _ ->
            decoder.setTargetSampleSize((minOf(info.size.width, info.size.height) / height).coerceAtLeast(1))
        }
}
