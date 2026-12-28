package editor.app

import androidx.compose.runtime.mutableStateMapOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The same number as in `crates/sound/src/waveform.rs`. */
private const val WAVE_RATE = 50
private const val WAVE_STEP_MICROS = 1_000_000L / WAVE_RATE
private const val LOUDEST = 255f

/** How loud the sources are along their way. For the thread of the screen. */
class Waves {
    private val kept = mutableStateMapOf<String, ByteArray>()

    suspend fun load(clips: List<Clip>) {
        for (path in clips.filter { it.hasSound }.map { it.path }.distinct()) {
            if (path in kept) continue
            // A sound that this phone cannot read has no wave.
            kept[path] = withContext(Dispatchers.IO) { runCatching { NativeSession.waveform(path) }.getOrDefault(ByteArray(0)) }
        }
    }

    /** The loudest moment of a part of a source, from 0 to 1. */
    fun level(path: String, micros: LongRange): Float {
        val peaks = kept[path] ?: return 0f
        val part = (micros.first / WAVE_STEP_MICROS).toInt()..(micros.last / WAVE_STEP_MICROS).toInt()
        return part.maxOf { peaks.getOrElse(it) { 0 }.toUByte().toInt() } / LOUDEST
    }
}
