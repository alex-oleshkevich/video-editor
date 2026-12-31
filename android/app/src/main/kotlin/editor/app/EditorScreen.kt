package editor.app

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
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
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

private const val SECONDS_PER_MINUTE = 60

/** The places in the row at the bottom. */
private const val TOOLS = 5

val SMALLEST_WIDE = 600.dp
private val SMALLEST_TABLET = DpSize(840.dp, 560.dp)
private val SMALLEST_STANDING = 700.dp
private const val TABLET_RATIO = 1.2f
private val SMALLEST_TWO_PANES = 1160.dp

/** How much of a phone on its side the video may take. */
private const val WIDEST_VIDEO = 0.45f

/** The rest is for the video. */
private const val HIGHEST_PANEL = 0.65f

enum class ClipPanel(@param:StringRes val title: Int) { Speed(R.string.speed), Volume(R.string.volume) }

enum class EditorLayout { Phone, PhoneOnSide, Tablet, StandingTablet }

/** The size of the window decides, not the kind of the device. */
fun editorLayout(width: Dp, height: Dp) = when {
    width < SMALLEST_WIDE -> EditorLayout.Phone
    width >= SMALLEST_TABLET.width && height >= SMALLEST_TABLET.height && width >= height * TABLET_RATIO -> EditorLayout.Tablet
    height >= SMALLEST_STANDING -> EditorLayout.StandingTablet
    else -> EditorLayout.PhoneOnSide
}

/** What every layout of the editor shows. */
class EditorParts(
    val player: Player,
    val captions: Captions,
    val order: ClipOrder,
    val thumbnails: Thumbnails,
    val panel: ClipPanel?,
    val addedPercent: Int?,
    val onPanel: (ClipPanel?) -> Unit,
    val onBack: () -> Unit,
    val onAddMedia: () -> Unit,
    val export: Export?,
    val onExport: () -> Unit,
)

@Composable
fun EditorScreen(
    player: Player,
    captions: Captions,
    addedPercent: Int?,
    export: Export?,
    onBack: () -> Unit,
    onAddMedia: () -> Unit,
    onExport: () -> Unit,
) {
    val order = remember(player) { ClipOrder() }
    val filmHeight = with(LocalDensity.current) { FILM_HEIGHT.roundToPx() }
    val thumbnails = remember(player, filmHeight) { Thumbnails(filmHeight) }
    // Another clip can be a photo, which has no speed and no sound.
    var panel by remember(player, player.selected?.clipId) { mutableStateOf<ClipPanel?>(null) }
    BackHandler(player.selected != null) { player.select(null) }
    BackHandler(order.isOpen) { order.isOpen = false }
    BackHandler(panel != null) { panel = null }
    BackHandler(captions.isOpen, captions::back)

    val parts = EditorParts(
        player, captions, order, thumbnails, panel, addedPercent, { panel = it }, onBack, onAddMedia, export, onExport,
    )
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // `maxWidth` stays old when only the density changes.
        val (width, height) = with(LocalDensity.current) { constraints.maxWidth.toDp() to constraints.maxHeight.toDp() }
        when (val layout = editorLayout(width, height)) {
            EditorLayout.Phone -> PhoneEditor(parts)
            EditorLayout.PhoneOnSide -> PhoneOnSideEditor(parts)
            EditorLayout.Tablet, EditorLayout.StandingTablet ->
                TabletEditor(parts, layout == EditorLayout.StandingTablet, hasTwoPanes = width >= SMALLEST_TWO_PANES)
        }
    }

    player.problem?.let { problem ->
        Sheet(stringResource(R.string.not_done), onClose = { player.problem = null }) {
            Text(stringResource(problem), style = Type.body)
        }
    }
}

@Composable
private fun PhoneEditor(parts: EditorParts) {
    val player = parts.player
    // A panel is drawn down to the edge of the screen, so each bottom part keeps off that edge itself.
    val edges = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top)
    if (parts.captions.isOpen) {
        BoxWithConstraints(Modifier.fillMaxSize().insetsPadding(edges.union(WindowInsets.ime))) {
            val highest = maxHeight * HIGHEST_PANEL
            Column {
                Preview(player, Modifier.weight(1f).fillMaxWidth().padding(horizontal = GUTTER, vertical = 8.dp))
                CaptionsSheet(player, parts.captions, Modifier.heightIn(max = highest))
            }
        }
        return
    }
    Column(Modifier.fillMaxSize().insetsPadding(edges)) {
        if (parts.panel == null) TopBar(parts) else Spacer(Modifier.height(8.dp))
        Preview(player, Modifier.weight(1f).fillMaxWidth().padding(horizontal = GUTTER))
        if (parts.panel == null) Transport(player, parts.order) else Spacer(Modifier.height(8.dp))
        TimelineOrOrder(player, parts.order, parts.thumbnails, Modifier.fillMaxWidth())
        PhoneTools(parts)
    }
}

/** The video is on the left at its full height, and all the rest is to the right of it. */
@Composable
private fun PhoneOnSideEditor(parts: EditorParts) {
    val player = parts.player
    val edges = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top)
    BoxWithConstraints(Modifier.fillMaxSize().insetsPadding(edges)) {
        val ratio = player.info?.let { it.width.toFloat() / it.height } ?: 1f
        val videoWidth = minOf(maxHeight * ratio, maxWidth * WIDEST_VIDEO)
        Row(Modifier.fillMaxSize().padding(start = 8.dp, end = GUTTER)) {
            IconButton(Icons.back, stringResource(R.string.back_to_projects), parts.onBack, Modifier.padding(top = 8.dp))
            Preview(player, Modifier.width(videoWidth).fillMaxHeight().insetsPadding(WindowInsets.navigationBars).padding(vertical = GUTTER))
            if (parts.captions.isOpen) {
                CaptionsSheet(player, parts.captions, Modifier.weight(1f).padding(start = GUTTER, top = 8.dp).fillMaxHeight().insetsPadding(WindowInsets.ime))
                return@Row
            }
            Column(Modifier.weight(1f).padding(start = GUTTER)) {
                if (parts.panel == null) {
                    Transport(player, parts.order) {
                        UndoRedo(player)
                        ExportButton(parts)
                    }
                } else {
                    Spacer(Modifier.height(GUTTER))
                }
                TimelineOrOrder(player, parts.order, parts.thumbnails, Modifier.fillMaxWidth().clipToBounds())
                if (parts.panel == null) Spacer(Modifier.weight(1f)) else Spacer(Modifier.height(8.dp))
                PhoneTools(parts)
            }
        }
    }
}

@Composable
private fun PhoneTools(parts: EditorParts) {
    val clip = parts.player.selected
    val panel = parts.panel
    when {
        clip != null && panel != null ->
            Panel(stringResource(panel.title), { parts.onPanel(null) }) {
                Scrolling { ClipSettings(panel, parts.player, clip) }
            }
        parts.order.isOpen -> OrderDone { parts.order.isOpen = false }
        else -> Tools(parts)
    }
}

@Composable
fun ClipSettings(panel: ClipPanel, player: Player, clip: Clip) = when (panel) {
    ClipPanel.Speed -> SpeedSettings(player, clip)
    ClipPanel.Volume -> VolumeSettings(player, clip)
}

@Composable
private fun TopBar(parts: EditorParts) {
    Box(Modifier.fillMaxWidth().padding(vertical = 8.dp)) {
        IconButton(Icons.back, stringResource(R.string.back_to_projects), parts.onBack)
        UndoRedo(parts.player, Modifier.align(Alignment.Center))
        ExportButton(parts, Modifier.align(Alignment.CenterEnd).padding(end = GUTTER))
    }
}

@Composable
fun UndoRedo(player: Player, modifier: Modifier = Modifier) {
    val info = player.info
    Row(modifier) {
        IconButton(Icons.undo, stringResource(R.string.undo), player::undo, isEnabled = info?.canUndo == true)
        IconButton(Icons.redo, stringResource(R.string.redo), player::redo, isEnabled = info?.canRedo == true)
    }
}

@Composable
private fun OrderDone(onDone: () -> Unit) {
    Column(Modifier.insetsPadding(WindowInsets.navigationBars).padding(GUTTER), Arrangement.spacedBy(GUTTER)) {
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
private fun Tools(parts: EditorParts) {
    val player = parts.player
    val clip = player.selected
    Row(Modifier.fillMaxWidth().insetsPadding(WindowInsets.navigationBars).padding(horizontal = 8.dp, vertical = 12.dp)) {
        val slot = Modifier.weight(1f)
        if (clip == null) {
            MediaButton(parts, slot)
            CaptionsButton(parts, slot)
            Spacer(Modifier.weight(TOOLS - 2f))
        } else {
            ToolButton(Icons.split, stringResource(R.string.split), { player.split(clip) }, slot, player.canSplit(clip))
            ToolButton(Icons.speed, stringResource(R.string.speed), { parts.onPanel(ClipPanel.Speed) }, slot, !clip.isImage)
            ToolButton(Icons.volume, stringResource(R.string.volume), { parts.onPanel(ClipPanel.Volume) }, slot, clip.hasSound)
            ToolButton(Icons.swap, stringResource(R.string.order), { parts.order.isOpen = true }, slot, player.canReorder)
            ToolButton(Icons.trash, stringResource(R.string.delete), { player.delete(clip) }, slot)
        }
    }
}

@Composable
fun MediaButton(parts: EditorParts, modifier: Modifier) {
    val percent = parts.addedPercent
    val text = if (percent == null) stringResource(R.string.media) else stringResource(R.string.copying_short, percent)
    ToolButton(Icons.media, text, parts.onAddMedia, modifier, isEnabled = percent == null && (parts.player.info != null || parts.player.isNew))
}

@Composable
fun CaptionsButton(parts: EditorParts, modifier: Modifier) {
    val captions = parts.captions
    val onClick = if (captions.isOpen) captions::hide else captions::open
    val canOpen = parts.player.info.let { it != null && it.frameCount > 0 }
    ToolButton(Icons.captions, stringResource(R.string.captions), onClick, modifier, canOpen, captions.isOpen)
}

@Composable
fun Preview(player: Player, modifier: Modifier) {
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val info = player.info
        val picture = player.picture
        val (videoWidth, videoHeight) = when {
            info != null -> info.width to info.height
            picture != null -> picture.image.width to picture.image.height
            else -> {
                val message = when {
                    player.isNew -> R.string.no_video_yet
                    player.hasFailed -> R.string.frame_not_drawn
                    else -> null
                }
                if (message != null) Text(stringResource(message), style = Type.note, textAlign = TextAlign.Center)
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
private fun Transport(player: Player, order: ClipOrder, more: @Composable () -> Unit = {}) {
    Box(Modifier.fillMaxWidth().padding(horizontal = GUTTER, vertical = 8.dp)) {
        // The icons themselves, not their touch areas, start at the edge of the video.
        Row(Modifier.align(Alignment.CenterStart).offset(x = (-12).dp), verticalAlignment = Alignment.CenterVertically) {
            val canDeselect = player.selected != null && !order.isOpen
            if (canDeselect) IconButton(Icons.close, stringResource(R.string.deselect), { player.select(null) })
            more()
            if (!canDeselect) Text(player.speed, Modifier.padding(start = 12.dp), style = Type.small)
        }
        PlayButton(player, Modifier.align(Alignment.Center))
        Time(player, Modifier.align(Alignment.CenterEnd))
    }
}

@Composable
fun PlayButton(player: Player, modifier: Modifier = Modifier) = IconButton(
    icon = if (player.isPlaying) Icons.pause else Icons.play,
    label = stringResource(if (player.isPlaying) R.string.pause else R.string.play),
    onClick = if (player.isPlaying) player::pause else player::play,
    modifier = modifier,
    isEnabled = player.info.let { it != null && it.frameCount > 0 },
)

@Composable
fun Time(player: Player, modifier: Modifier = Modifier) {
    val info = player.info ?: return
    val time = buildAnnotatedString {
        withStyle(SpanStyle(Palette.text)) { append(info.clock(player.frame)) }
        append(" / ${info.clock(info.frameCount)}")
    }
    Text(time, modifier, style = Type.small)
}

fun ProjectInfo.clock(frame: Long) = clockOf(seconds(frame).toLong())

fun clockOf(seconds: Long) = "%d:%02d".format(seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE)

fun ProjectInfo.seconds(frames: Long): Double = frames.toDouble() * frameRate.denominator / frameRate.numerator
