package editor.app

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
fun SpeedPanel(player: Player, clip: Clip, onClose: () -> Unit) {
    val locale = LocalLocale.current.platformLocale
    val speed = clip.speedPercent
    val change = { percent: Int, isFirst: Boolean ->
        if (isFirst) player.startDrag()
        player.setSpeed(clip, percent)
    }

    Panel(stringResource(R.string.speed), onClose) {
        // The middle of the slider is the normal speed.
        val position = log(speed / MIN_SPEED, MAX_SPEED / MIN_SPEED)
        LabeledSlider(stringResource(R.string.pace), times(speed, locale), position) { to, isFirst ->
            val wanted = MIN_SPEED * (MAX_SPEED / MIN_SPEED).pow(to)
            change((wanted / SPEED_STEP).roundToInt() * SPEED_STEP, isFirst)
        }
        Choice(COMMON_SPEEDS, speed, { times(it, locale) }) { change(it, true) }
        Spacer(Modifier.height(12.dp))
        player.info?.let { info ->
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
    }
}

private fun times(percent: Int, locale: Locale) =
    NumberFormat.getInstance(locale).format(percent / NORMAL_SPEED.toDouble()) + "×"

private fun decimal(number: Double, locale: Locale): String =
    NumberFormat.getInstance(locale).apply { maximumFractionDigits = 1 }.format(number)
