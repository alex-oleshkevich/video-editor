package editor.app

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

private const val SECONDS_PER_MINUTE = 60

@Composable
fun EditorScreen(player: Player, onBack: () -> Unit) {
    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
        IconButton(Icons.back, stringResource(R.string.back_to_projects), onBack, Modifier.padding(top = 8.dp))
        Preview(player, Modifier.weight(1f).fillMaxWidth().padding(horizontal = GUTTER))
        Transport(player)
    }
}

@Composable
private fun Preview(player: Player, modifier: Modifier) {
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val info = player.info
        val picture = player.picture
        val (videoWidth, videoHeight) = when {
            info != null -> info.width to info.height
            picture != null -> picture.image.width to picture.image.height
            else -> {
                if (player.hasFailed) Text(stringResource(R.string.frame_not_drawn), style = Type.note, textAlign = TextAlign.Center)
                return@BoxWithConstraints
            }
        }

        val scale = minOf(constraints.maxWidth.toFloat() / videoWidth, constraints.maxHeight.toFloat() / videoHeight)
        if (info != null) {
            // More pixels than the finished video has would add nothing.
            val drawn = minOf(scale, 1f)
            val (width, height) = listOf(info.width, info.height).map { (it * drawn).roundToInt().coerceAtLeast(1) }
            LaunchedEffect(player, width, height) { player.resize(width, height) }
        }

        val size = with(LocalDensity.current) { Modifier.size((videoWidth * scale).toDp(), (videoHeight * scale).toDp()) }
        Box(size.clip(RoundedCornerShape(10.dp)).background(Palette.sheet), contentAlignment = Alignment.Center) {
            val message = when {
                info?.frameCount == 0L -> R.string.no_video_yet
                player.hasFailed -> R.string.frame_not_drawn
                else -> null
            }
            if (message != null) {
                Text(stringResource(message), Modifier.padding(GUTTER), style = Type.note, textAlign = TextAlign.Center)
            } else {
                picture?.let { Image(it.image, stringResource(R.string.preview), Modifier.fillMaxSize()) }
            }
        }
    }
}

@Composable
private fun Transport(player: Player) {
    Box(Modifier.fillMaxWidth().padding(horizontal = GUTTER, vertical = 8.dp)) {
        if (player.speed.isNotEmpty()) Text(player.speed, Modifier.align(Alignment.CenterStart), style = Type.small)
        IconButton(
            icon = if (player.isPlaying) Icons.pause else Icons.play,
            label = stringResource(if (player.isPlaying) R.string.pause else R.string.play),
            onClick = if (player.isPlaying) player::pause else player::play,
            modifier = Modifier.align(Alignment.Center),
        )
        player.info?.let { info ->
            val time = buildAnnotatedString {
                withStyle(SpanStyle(Palette.text)) { append(info.clock(player.picture?.frame ?: 0)) }
                append(" / ${info.clock(info.frameCount)}")
            }
            Text(time, Modifier.align(Alignment.CenterEnd), style = Type.small)
        }
    }
}

private fun ProjectInfo.clock(frame: Long): String {
    val seconds = frame * frameRate.denominator / frameRate.numerator
    return "%d:%02d".format(seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE)
}
