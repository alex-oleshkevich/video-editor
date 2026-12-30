package editor.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.util.Locale
import kotlin.math.log
import kotlin.math.pow
import kotlin.math.roundToInt

/** The same limits as in `crates/core/src/operation.rs`. */
private const val MIN_SPEED = 10f
private const val MAX_SPEED = 1000f
private const val SPEED_STEP = 5
private const val NORMAL_SPEED = 100
private val COMMON_SPEEDS = listOf(50, 100, 150, 200, 400, 1000)

@Composable
fun SpeedSettings(player: Player, clip: Clip) {
    val locale = LocalLocale.current.platformLocale
    Column {
        SpeedSlider(player, clip, stringResource(R.string.pace))
        Choice(COMMON_SPEEDS, clip.speedPercent, { times(it, locale) }) {
            player.startDrag()
            player.setSpeed(clip, it)
        }
        Spacer(Modifier.height(12.dp))
        ClipLength(player, clip)
    }
}

@Composable
fun SpeedSlider(player: Player, clip: Clip, name: String) {
    val locale = LocalLocale.current.platformLocale
    // The middle of the slider is the normal speed.
    val position = log(clip.speedPercent / MIN_SPEED, MAX_SPEED / MIN_SPEED)
    LabeledSlider(name, times(clip.speedPercent, locale), position) { to, isFirst ->
        if (isFirst) player.startDrag()
        val wanted = MIN_SPEED * (MAX_SPEED / MIN_SPEED).pow(to)
        player.setSpeed(clip, (wanted / SPEED_STEP).roundToInt() * SPEED_STEP)
    }
}

@Composable
fun ClipLength(player: Player, clip: Clip) {
    val info = player.info ?: return
    val locale = LocalLocale.current.platformLocale
    val speed = clip.speedPercent
    val now = info.seconds(clip.duration)
    val text = when {
        speed == NORMAL_SPEED -> stringResource(R.string.speed_normal, decimal(now, locale))
        else -> {
            val before = decimal(now * speed / NORMAL_SPEED, locale)
            val text = if (speed > NORMAL_SPEED) R.string.speed_shorter else R.string.speed_longer
            stringResource(text, decimal(now, locale), before)
        }
    }
    Text(text, style = Type.note)
}

private fun times(percent: Int, locale: Locale) =
    NumberFormat.getInstance(locale).format(percent / NORMAL_SPEED.toDouble()) + "×"
