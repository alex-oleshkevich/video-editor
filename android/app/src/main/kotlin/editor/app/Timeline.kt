package editor.app

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberScrollableState
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlinx.coroutines.flow.collectLatest

val FILM_HEIGHT = 56.dp
val FILM_MARGIN = 8.dp
private val WAVE_HEIGHT = 24.dp
private val WAVE_GAP = 4.dp
private val BAR_WIDTH = 1.dp
private val BAR_STEP = 3.dp
private const val FULL_VOLUME = 100f
private val TILE_WIDTH = 32.dp
private val SECOND_WIDTH = 45.dp
private val CLIP_GAP = 3.dp
private val HANDLE_WIDTH = 18.dp
private val HANDLE_TOUCH = 48.dp
private val BORDER = 2.dp

/** Where the clips are on the screen now, while the playhead stays in the middle. All in pixels. */
class TimelineScale(private val player: Player, private val density: Density, private val width: Float) {
    /** Read once: during a trim it takes a search through all clips. */
    private val position = player.drawnPosition
    private val frameWidth = player.info?.frameRate.let { rate ->
        val framesPerSecond = if (rate == null) 1f else rate.numerator.toFloat() / rate.denominator
        with(density) { SECOND_WIDTH.toPx() } / framesPerSecond
    }

    fun framesIn(pixels: Float) = pixels / frameWidth

    fun left(clip: Clip) = width / 2 + (clip.start - position) * frameWidth

    fun right(clip: Clip) = left(clip) + clip.duration * frameWidth

    fun clipAt(x: Float): Clip? = player.info?.clips?.find { x >= left(it) && x < right(it) }

    fun visible(): List<Clip> = player.info?.clips.orEmpty().filter { right(it) > 0 && left(it) < width }

    /** `true` for the start of the selected clip, `false` for its end, `null` for neither. */
    fun handleAt(x: Float): Boolean? {
        val clip = player.selected ?: return null
        val (half, touch) = with(density) { HANDLE_WIDTH.toPx() / 2 to HANDLE_TOUCH.toPx() / 2 }
        val (toStart, toEnd) = listOf(left(clip) - half - x, right(clip) + half - x).map { abs(it) }
        return if (minOf(toStart, toEnd) > touch) null else toStart < toEnd
    }

    /** The pictures of a clip in the visible part, each with the moment of the source it shows. */
    fun tiles(clip: Clip): List<Pair<Float, Long>> {
        val tile = with(density) { TILE_WIDTH.toPx() }
        val left = left(clip)
        val microsPerPixel = (clip.toMicros - clip.fromMicros) / (clip.duration * frameWidth)
        // Tied to the source, so the pictures stand still while an edge moves over them.
        val hidden = if (microsPerPixel > 0) (clip.fromMicros / microsPerPixel) % tile else 0f
        val first = left - hidden
        val skipped = floor(-first / tile).coerceAtLeast(0f)

        return generateSequence(first + skipped * tile) { it + tile }
            .takeWhile { it < minOf(right(clip), width) }
            .map { x -> x to (clip.fromMicros + ((x - left) * microsPerPixel).roundToLong()).coerceAtLeast(0) }
            .toList()
    }

    /** The bars of the wave of a clip in the visible part, each with the part of the source it stands for. */
    fun bars(clip: Clip): List<Pair<Float, LongRange>> {
        val step = with(density) { BAR_STEP.toPx() }
        val left = left(clip)
        val microsPerPixel = (clip.toMicros - clip.fromMicros) / (clip.duration * frameWidth)
        val hidden = if (microsPerPixel > 0) (clip.fromMicros / microsPerPixel) % step else 0f
        val skipped = floor((hidden - left) / step).coerceAtLeast(0f)

        return generateSequence(left - hidden + skipped * step) { it + step }
            .takeWhile { it < minOf(right(clip), width) }
            .filter { it >= left }
            .map { x ->
                val micros = clip.fromMicros + ((x - left) * microsPerPixel).roundToLong()
                x to micros..micros + (step * microsPerPixel).roundToLong()
            }
            .toList()
    }
}

/** The clips as strips of pictures. A finger moves them under the playhead, a tap selects one. */
@Composable
fun Timeline(player: Player, thumbnails: Thumbnails, waves: Waves, modifier: Modifier = Modifier) {
    var width by remember { mutableIntStateOf(0) }
    val density = LocalDensity.current
    val currentScale by rememberUpdatedState { TimelineScale(player, density, width.toFloat()) }

    LaunchedEffect(player, thumbnails) {
        snapshotFlow {
            val scale = currentScale()
            scale.visible().flatMap { clip -> scale.tiles(clip).map { (_, micros) -> thumbnails.moment(clip, micros) } }.toSet()
        }.collectLatest { thumbnails.load(it) }
    }

    val sources = player.info?.clips.orEmpty().filter { it.hasSound }.map { it.path }.distinct()
    LaunchedEffect(waves, sources) { waves.load(player.info?.clips.orEmpty()) }

    val scroll = rememberScrollableState { delta ->
        val before = player.position
        player.seek(before - currentScale().framesIn(delta))
        if (player.position == before) 0f else delta
    }
    val label = stringResource(R.string.timeline)
    val selectLabel = stringResource(R.string.select_clip)

    Canvas(
        modifier.fillMaxWidth().height(FILM_MARGIN + FILM_HEIGHT + WAVE_GAP + WAVE_HEIGHT).onSizeChanged { width = it.width }
            .semantics {
                contentDescription = label
                onClick(selectLabel) {
                    player.select(player.info?.clipAt(player.frame))
                    true
                }
            }
            .scrollable(scroll, Orientation.Horizontal)
            .pointerInput(player) {
                detectTapGestures { place ->
                    val clip = currentScale().clipAt(place.x)
                    player.select(if (clip?.clipId == player.selected?.clipId) null else clip)
                }
            }
            .pointerInput(player) { trimWithHandles(player) { currentScale() } },
    ) {
        val scale = currentScale()
        for (clip in scale.visible()) {
            film(clip, scale, thumbnails)
            if (clip.hasSound) wave(clip, scale, waves)
        }
        player.selected?.let { selection(scale.left(it), scale.right(it)) }

        val playhead = BORDER.toPx()
        drawRoundRect(
            Palette.accent,
            Offset((size.width - playhead) / 2, 0f),
            Size(playhead, size.height),
            CornerRadius(playhead / 2),
        )
    }
}

/** Takes the touches on the handles, so neither the scroll nor the tap sees them. */
private suspend fun PointerInputScope.trimWithHandles(
    player: Player,
    scale: () -> TimelineScale,
) = awaitEachGesture {
    val down = awaitFirstDown()
    val isStart = scale().handleAt(down.position.x) ?: return@awaitEachGesture
    down.consume()
    player.startTrim(isStart)
    var isHeld = true
    while (isHeld) {
        val change = awaitPointerEvent().changes.find { it.id == down.id }
        if (change != null) {
            player.trimBy(scale().framesIn(change.position.x - down.position.x).roundToLong())
            change.consume()
        }
        isHeld = change?.pressed == true
    }
    player.endTrim()
}

private fun DrawScope.film(clip: Clip, scale: TimelineScale, thumbnails: Thumbnails) {
    val gap = CLIP_GAP.toPx() / 2
    val (left, right) = scale.left(clip) + gap to scale.right(clip) - gap
    if (right <= left) return

    val top = FILM_MARGIN.toPx()
    val tile = Size(TILE_WIDTH.toPx(), FILM_HEIGHT.toPx())
    val shape = Path().apply {
        addRoundRect(RoundRect(Rect(left, top, right, top + tile.height), CornerRadius(4.dp.toPx())))
    }
    clipPath(shape) {
        drawRect(Palette.track, Offset(left, top), Size(right - left, tile.height))
        for ((x, micros) in scale.tiles(clip)) {
            thumbnails[thumbnails.moment(clip, micros)]?.let { fill(it, Offset(x, top), tile) }
        }
    }
}

private fun DrawScope.wave(clip: Clip, scale: TimelineScale, waves: Waves) {
    val bar = BAR_WIDTH.toPx()
    val middle = (FILM_MARGIN + FILM_HEIGHT + WAVE_GAP + WAVE_HEIGHT / 2).toPx()
    val volume = if (clip.isMuted) 0f else clip.volumePercent / FULL_VOLUME
    for ((x, micros) in scale.bars(clip)) {
        val half = (waves.level(clip.path, micros) * volume).coerceAtMost(1f) * WAVE_HEIGHT.toPx() / 2
        drawLine(Palette.handle, Offset(x, middle - half), Offset(x, middle + half), bar, StrokeCap.Round)
    }
}

/** Cuts off what does not fit. */
fun DrawScope.fill(image: ImageBitmap, at: Offset, size: Size) {
    val zoom = maxOf(size.width / image.width, size.height / image.height)
    val (shownWidth, shownHeight) = (size.width / zoom).roundToInt() to (size.height / zoom).roundToInt()
    drawImage(
        image,
        srcOffset = IntOffset((image.width - shownWidth) / 2, (image.height - shownHeight) / 2),
        srcSize = IntSize(shownWidth, shownHeight),
        dstOffset = IntOffset(at.x.roundToInt(), at.y.roundToInt()),
        dstSize = IntSize(size.width.roundToInt() + 1, size.height.roundToInt()),
    )
}

private fun DrawScope.selection(left: Float, right: Float) {
    val (border, handle, corner) = Triple(BORDER.toPx(), HANDLE_WIDTH.toPx(), CornerRadius(6.dp.toPx()))
    val (top, bottom) = FILM_MARGIN.toPx() - border to (FILM_MARGIN + FILM_HEIGHT).toPx() + border
    for (y in listOf(top, bottom - border)) drawRect(Palette.accent, Offset(left, y), Size(right - left, border))

    val start = RoundRect(Rect(left - handle, top, left, bottom), topLeft = corner, bottomLeft = corner)
    val end = RoundRect(Rect(right, top, right + handle, bottom), topRight = corner, bottomRight = corner)
    val mark = Size(2.dp.toPx(), 24.dp.toPx())
    for (edge in listOf(start, end)) {
        drawPath(Path().apply { addRoundRect(edge) }, Palette.accent)
        val center = Offset((edge.left + edge.right) / 2, (top + bottom) / 2)
        drawRoundRect(Color.White, center - Offset(mark.width / 2, mark.height / 2), mark, CornerRadius(mark.width / 2))
    }
}
