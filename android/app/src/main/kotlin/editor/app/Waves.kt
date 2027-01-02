package editor.app

import androidx.compose.runtime.mutableStateMapOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The same number as in `crates/sound/src/waveform.rs`. */
private const val WAVE_RATE = 50
private const val WAVE_STEP_MICROS = 1_000_000L / WAVE_RATE
private const val LOUDEST = 255f
private const val READ_AT_ONCE = 2

/**
 * How loud the sources are along their way. For the thread of the screen. One for the app: reading
 * a long sound cannot be stopped, so a project opened again must find it and not start another.
 */
object Waves {
    private val scope = MainScope()
    private val readers = Dispatchers.IO.limitedParallelism(READ_AT_ONCE)
    private val kept = mutableStateMapOf<String, ByteArray>()
    private val started = mutableSetOf<String>()

    fun load(clips: List<Clip>) {
        for (path in clips.filter { it.hasSound }.map { it.path }) {
            if (!started.add(path)) continue
            scope.launch {
                val peaks = withContext(readers) { runCatching { NativeSession.waveform(path) }.getOrNull() }
                // A sound that this phone cannot read has no wave.
                if (peaks == null) started -= path else kept[path] = peaks
            }
        }
    }

    /** The loudest moment of a part of a source, from 0 to 1. */
    fun level(path: String, micros: LongRange): Float {
        val peaks = kept[path] ?: return 0f
        val part = (micros.first / WAVE_STEP_MICROS).toInt()..(micros.last / WAVE_STEP_MICROS).toInt()
        return part.maxOf { peaks.getOrElse(it) { 0 }.toUByte().toInt() } / LOUDEST
    }
}
