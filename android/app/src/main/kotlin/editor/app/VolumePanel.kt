package editor.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/** The same limit as in `crates/core/src/project.rs`. */
private const val MAX_VOLUME = 200
private const val MAX_FADE_SECONDS = 5

@Composable
fun VolumeSettings(player: Player, clip: Clip) {
    val info = player.info ?: return
    val locale = LocalLocale.current.platformLocale
    val framesPerSecond = info.frameRate.numerator.toDouble() / info.frameRate.denominator
    val longest = (MAX_FADE_SECONDS * framesPerSecond).roundToLong().coerceIn(1, maxOf(clip.duration, 1))

    @Composable
    fun Fade(name: String, frames: Long, onChange: (Long) -> Unit) {
        val time = stringResource(R.string.seconds, decimal(info.seconds(frames), locale))
        LabeledSlider(name, time, frames.toFloat() / longest) { to, isFirst ->
            if (isFirst) player.startDrag()
            onChange((to * longest).roundToLong())
        }
        Spacer(Modifier.height(12.dp))
    }

    Column {
        VolumeSlider(player, clip)
        Spacer(Modifier.height(12.dp))
        Fade(stringResource(R.string.fade_in), clip.fadeIn) { player.setFades(clip, it, clip.fadeOut) }
        Fade(stringResource(R.string.fade_out), clip.fadeOut) { player.setFades(clip, clip.fadeIn, it) }
        Toggle(stringResource(R.string.denoise), clip.isDenoised) { player.setDenoised(clip, it) }
        Toggle(stringResource(R.string.muted), clip.isMuted) { player.setMuted(clip, it) }
    }
}

@Composable
fun VolumeSlider(player: Player, clip: Clip) {
    val percent = stringResource(R.string.percent, clip.volumePercent)
    LabeledSlider(stringResource(R.string.volume), percent, clip.volumePercent.toFloat() / MAX_VOLUME) { to, isFirst ->
        if (isFirst) player.startDrag()
        player.setVolume(clip, (to * MAX_VOLUME).roundToInt())
    }
}
