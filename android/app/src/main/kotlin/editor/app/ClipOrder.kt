package editor.app

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

private val CARD = 56.dp
private val LIFTED_CARD = 64.dp
private val CARD_STEP = 62.dp
private val ORDER_MARGIN = 22.dp
val ORDER_HEIGHT = 112.dp
private val CARD_TOP = 34.dp
private val SCROLL_EDGE = 48.dp
private val SCROLL_STEP = 6.dp
private val CARD_SHAPE = RoundedCornerShape(6.dp)

/** The clips as cards of one size. One that is held follows the finger. */
class ClipOrder {
    var isOpen by mutableStateOf(false)
    var held by mutableStateOf<Clip?>(null)
        private set
    var fingerX by mutableFloatStateOf(0f)
        private set
    private var hasMoved by mutableStateOf(false)

    val list = LazyListState()

    fun lift(clip: Clip, x: Float) {
        held = clip
        fingerX = x
        hasMoved = false
    }

    fun drag(x: Float) {
        fingerX = x
        hasMoved = true
    }

    fun drop() {
        held = null
    }

    /** The place of the card under the finger. */
    fun Density.placeAt(x: Float, count: Int): Int {
        val scrolled = list.firstVisibleItemIndex * CARD_STEP.toPx() + list.firstVisibleItemScrollOffset
        return ((x - ORDER_MARGIN.toPx() + scrolled) / CARD_STEP.toPx()).toInt().coerceIn(0, count - 1)
    }

    /** Where the held clip goes. `null` when it is held no more or an undo took it away. */
    fun Density.target(clips: List<Clip>): Int? {
        val from = clips.indexOfFirst { it.clipId == held?.clipId }
        // A short row cannot bring every card under the finger, so a finger that rests moves nothing.
        return if (from < 0) null else if (hasMoved) placeAt(fingerX, clips.size) else from
    }
}

/** The timeline, and the order of the clips once one of them is held for a while. */
@Composable
fun TimelineOrOrder(
    player: Player,
    order: ClipOrder,
    thumbnails: Thumbnails,
    waves: Waves,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHapticFeedback.current
    var width by remember { mutableFloatStateOf(0f) }

    // One place takes the touches of both, so the finger that opened the order goes on to drag.
    Box(
        modifier.pointerInput(player, order) {
            detectDragGesturesAfterLongPress(
                onDragStart = { place ->
                    width = size.width.toFloat()
                    val clips = player.info?.clips.orEmpty()
                    val scale = TimelineScale(player, this, width)
                    val clip = when {
                        clips.size < 2 -> null
                        order.isOpen -> clips[with(order) { placeAt(place.x, clips.size) }]
                        scale.handleAt(place.x) != null -> null
                        else -> scale.clipAt(place.x)
                    }
                    if (clip != null) {
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        player.pause()
                        order.lift(clip, place.x)
                        if (!order.isOpen) {
                            order.isOpen = true
                            val under = clips.indexOf(clip) * CARD_STEP.toPx() + ORDER_MARGIN.toPx() + CARD.toPx() / 2
                            order.list.requestScrollToItem(0, (under - place.x).roundToInt().coerceAtLeast(0))
                        }
                    }
                },
                onDrag = { change, _ -> order.drag(change.position.x) },
                onDragEnd = {
                    val clips = player.info?.clips.orEmpty()
                    val to = with(order) { target(clips) }
                    val held = order.held
                    if (held != null && to != null && clips[to].clipId != held.clipId) player.move(held, to)
                    order.drop()
                },
                onDragCancel = order::drop,
            )
        },
    ) {
        if (order.isOpen) Cards(player, order, thumbnails, width) else Timeline(player, thumbnails, waves)
    }
}

@Composable
private fun Cards(player: Player, order: ClipOrder, thumbnails: Thumbnails, width: Float) {
    val clips = player.info?.clips.orEmpty()
    val density = LocalDensity.current
    val to = with(order) { density.target(clips) }
    val held = order.held.takeIf { to != null }

    LaunchedEffect(clips, thumbnails) { thumbnails.load(clips.map { thumbnails.moment(it, it.fromMicros) }) }

    Box(Modifier.fillMaxWidth().height(ORDER_HEIGHT)) {
        val shown = if (held == null || to == null) {
            clips
        } else {
            clips.filter { it.clipId != held.clipId }.toMutableList().apply { add(to, held) }
        }
        LazyRow(
            state = order.list,
            contentPadding = PaddingValues(horizontal = ORDER_MARGIN),
            horizontalArrangement = Arrangement.spacedBy(CARD_STEP - CARD),
            // The list would take the finger away from the held card.
            userScrollEnabled = order.held == null,
        ) {
            items(shown) { clip ->
                Column(Modifier.padding(top = CARD_TOP).width(CARD), horizontalAlignment = Alignment.CenterHorizontally) {
                    if (clip.clipId == held?.clipId) {
                        Box(Modifier.size(CARD).border(2.dp, Palette.handle, CARD_SHAPE))
                    } else {
                        CardPicture(clip, thumbnails, Modifier.size(CARD).clip(CARD_SHAPE))
                        Text(player.info?.clock(clip.duration).orEmpty(), Modifier.padding(top = 4.dp), style = Type.small)
                    }
                }
            }
        }

        if (held != null) {
            LaunchedEffect(order, width) {
                val (edge, step) = with(density) { SCROLL_EDGE.toPx() to SCROLL_STEP.toPx() }
                while (true) {
                    withFrameNanos {}
                    if (order.fingerX < edge) order.list.scrollBy(-step)
                    if (order.fingerX > width - edge) order.list.scrollBy(step)
                }
            }
            Box(
                Modifier.offset { IntOffset((order.fingerX - LIFTED_CARD.toPx() / 2).roundToInt(), 0) }
                    .size(LIFTED_CARD).clip(CONTROL_SHAPE).border(2.dp, Color.White, CONTROL_SHAPE),
                contentAlignment = Alignment.Center,
            ) {
                CardPicture(held, thumbnails, Modifier.matchParentSize().padding(2.dp))
                Box(Modifier.background(Color.Black.copy(alpha = 0.6f), CARD_SHAPE)) {
                    Icon(Icons.grip, null, tint = Color.White)
                }
            }
        }
    }
}

@Composable
private fun CardPicture(clip: Clip, thumbnails: Thumbnails, modifier: Modifier) {
    Canvas(modifier.background(Palette.track)) {
        thumbnails[thumbnails.moment(clip, clip.fromMicros)]?.let { fill(it, Offset.Zero, size) }
    }
}
