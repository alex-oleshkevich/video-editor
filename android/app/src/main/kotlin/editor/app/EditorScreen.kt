package editor.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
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

/** The places in the row at the bottom. */
private const val TOOLS = 5

private enum class ClipPanel { Speed, Volume }

@Composable
fun EditorScreen(player: Player, addedPercent: Int?, onBack: () -> Unit, onAddMedia: () -> Unit) {
    val order = remember(player) { ClipOrder() }
    val filmHeight = with(LocalDensity.current) { FILM_HEIGHT.roundToPx() }
    val thumbnails = remember(player, filmHeight) { Thumbnails(filmHeight) }
    val waves = remember(player) { Waves() }
    val clip = player.selected
    // Another clip can be a photo, which has no speed and no sound.
    var panel by remember(player, clip?.clipId) { mutableStateOf<ClipPanel?>(null) }
    BackHandler(player.selected != null) { player.select(null) }
    BackHandler(order.isOpen) { order.isOpen = false }
    BackHandler(panel != null) { panel = null }

    // A panel is drawn down to the edge of the screen, so each bottom part keeps off that edge itself.
    val edges = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top)
    Column(Modifier.fillMaxSize().windowInsetsPadding(edges)) {
        if (panel == null) TopBar(player, onBack) else Spacer(Modifier.height(8.dp))
        Preview(player, Modifier.weight(1f).fillMaxWidth().padding(horizontal = GUTTER))
        if (panel == null) Transport(player, order) else Spacer(Modifier.height(8.dp))
        TimelineOrOrder(player, order, thumbnails, waves, Modifier.fillMaxWidth())
        when {
            clip != null && panel == ClipPanel.Speed -> SpeedPanel(player, clip) { panel = null }
            clip != null && panel == ClipPanel.Volume -> VolumePanel(player, clip) { panel = null }
            order.isOpen -> OrderDone { order.isOpen = false }
            else -> Tools(player, addedPercent, onAddMedia, { panel = it }, { order.isOpen = true })
        }
    }

    player.problem?.let { problem ->
        Sheet(stringResource(R.string.not_done), onClose = { player.problem = null }) {
            Text(stringResource(problem), style = Type.body)
        }
    }
}

@Composable
private fun TopBar(player: Player, onBack: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(vertical = 8.dp)) {
        IconButton(Icons.back, stringResource(R.string.back_to_projects), onBack)
        Row(Modifier.align(Alignment.Center)) {
            val info = player.info
            IconButton(Icons.undo, stringResource(R.string.undo), player::undo, isEnabled = info?.canUndo == true)
            IconButton(Icons.redo, stringResource(R.string.redo), player::redo, isEnabled = info?.canRedo == true)
        }
    }
}

@Composable
private fun OrderDone(onDone: () -> Unit) {
    Column(Modifier.navigationBarsPadding().padding(GUTTER), Arrangement.spacedBy(GUTTER)) {
        Text(
            stringResource(R.string.order_hint),
            Modifier.fillMaxWidth(),
            style = Type.note,
            textAlign = TextAlign.Center,
        )
        PrimaryButton(stringResource(R.string.done), onDone)
    }
}

@Composable
private fun Tools(
    player: Player,
    addedPercent: Int?,
    onAddMedia: () -> Unit,
    onPanel: (ClipPanel) -> Unit,
    onOrder: () -> Unit,
) {
    val clip = player.selected
    Row(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 8.dp, vertical = 12.dp)) {
        val slot = Modifier.weight(1f)
        if (clip == null) {
            val text = addedPercent?.let { stringResource(R.string.copying_short, it) } ?: stringResource(R.string.media)
            ToolButton(Icons.media, text, onAddMedia, slot, isEnabled = addedPercent == null && player.info != null)
            Spacer(Modifier.weight(TOOLS - 1f))
        } else {
            val canSplit = player.frame > clip.start && player.frame < clip.end
            val hasOrder = player.info.let { it != null && it.clips.size > 1 }
            ToolButton(Icons.split, stringResource(R.string.split), { player.split(clip) }, slot, canSplit)
            ToolButton(Icons.speed, stringResource(R.string.speed), { onPanel(ClipPanel.Speed) }, slot, !clip.isImage)
            ToolButton(Icons.volume, stringResource(R.string.volume), { onPanel(ClipPanel.Volume) }, slot, clip.hasSound)
            ToolButton(Icons.swap, stringResource(R.string.order), onOrder, slot, hasOrder)
            ToolButton(Icons.trash, stringResource(R.string.delete), { player.delete(clip) }, slot)
        }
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
private fun Transport(player: Player, order: ClipOrder) {
    Box(Modifier.fillMaxWidth().padding(horizontal = GUTTER, vertical = 8.dp)) {
        if (player.selected != null && !order.isOpen) {
            // The cross itself, not its touch area, starts at the edge of the video.
            val place = Modifier.align(Alignment.CenterStart).offset(x = (-12).dp)
            IconButton(Icons.close, stringResource(R.string.deselect), { player.select(null) }, place)
        } else if (player.speed.isNotEmpty()) {
            Text(player.speed, Modifier.align(Alignment.CenterStart), style = Type.small)
        }
        IconButton(
            icon = if (player.isPlaying) Icons.pause else Icons.play,
            label = stringResource(if (player.isPlaying) R.string.pause else R.string.play),
            onClick = if (player.isPlaying) player::pause else player::play,
            modifier = Modifier.align(Alignment.Center),
            isEnabled = player.info.let { it != null && it.frameCount > 0 },
        )
        player.info?.let { info ->
            val time = buildAnnotatedString {
                withStyle(SpanStyle(Palette.text)) { append(info.clock(player.frame)) }
                append(" / ${info.clock(info.frameCount)}")
            }
            Text(time, Modifier.align(Alignment.CenterEnd), style = Type.small)
        }
    }
}

fun ProjectInfo.clock(frame: Long): String {
    val seconds = seconds(frame).toLong()
    return "%d:%02d".format(seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE)
}

fun ProjectInfo.seconds(frames: Long): Double = frames.toDouble() * frameRate.denominator / frameRate.numerator
