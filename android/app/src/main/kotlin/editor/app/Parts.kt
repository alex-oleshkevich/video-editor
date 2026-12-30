package editor.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderState
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.util.Locale

const val DISABLED_ALPHA = 0.4f
private val SHEET_SHAPE = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)

@Composable
fun IconButton(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isEnabled: Boolean = true,
) {
    Box(
        modifier.size(48.dp).clip(CONTROL_SHAPE).clickable(isEnabled, role = Role.Button, onClick = onClick)
            .alpha(if (isEnabled) 1f else DISABLED_ALPHA),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, label, tint = Palette.text)
    }
}

@Composable
fun MenuRow(icon: ImageVector, text: String, onClick: () -> Unit, hint: String? = null, isEnabled: Boolean = true) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).alpha(if (isEnabled) 1f else DISABLED_ALPHA)
            .clickable(isEnabled, role = Role.Button, onClick = onClick),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, tint = Palette.text)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(text, style = Type.body)
            if (hint != null) Text(hint, style = Type.small)
        }
        Icon(Icons.chevron, null, tint = Palette.muted)
    }
}

/** An icon over its name, in the row at the bottom of the editor. */
@Composable
fun ToolButton(
    icon: ImageVector,
    text: String,
    onClick: () -> Unit,
    modifier: Modifier,
    isEnabled: Boolean = true,
    isOpen: Boolean = false,
) {
    Column(
        modifier.heightIn(min = 56.dp).clip(CONTROL_SHAPE).background(if (isOpen) Palette.raised else Color.Transparent).clickable(isEnabled, role = Role.Button, onClick = onClick)
            .alpha(if (isEnabled) 1f else DISABLED_ALPHA),
        Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        Icon(icon, null, tint = Palette.text)
        Text(text, style = Type.small, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun PrimaryButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, isEnabled: Boolean = true) =
    WideButton(text, onClick, modifier, isEnabled, Color.White, Color.Black)

/** The second choice beside a `PrimaryButton`. */
@Composable
fun PlainButton(text: String, onClick: () -> Unit, color: Color = Color.Transparent) =
    WideButton(text, onClick, Modifier, isEnabled = true, color, Palette.text)

@Composable
private fun WideButton(text: String, onClick: () -> Unit, modifier: Modifier, isEnabled: Boolean, color: Color, textColor: Color) {
    Box(
        modifier.fillMaxWidth().alpha(if (isEnabled) 1f else DISABLED_ALPHA).heightIn(min = 52.dp).clip(CONTROL_SHAPE)
            .background(color).clickable(isEnabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, style = Type.button, color = textColor)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Sheet(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    ModalBottomSheet(
        onClose,
        // Half of a sheet can hide its buttons.
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        shape = SHEET_SHAPE,
        containerColor = Palette.sheet,
        contentColor = Palette.text,
        dragHandle = { Grip(Modifier.padding(top = 8.dp)) },
    ) {
        SheetContent(title, onClose, Modifier.navigationBarsPadding(), content)
    }
}

/** Settings under the timeline: the video above them stays in sight and shows each change. */
@Composable
fun Panel(title: String, onClose: () -> Unit, modifier: Modifier = Modifier, onBack: (() -> Unit)? = null, content: @Composable () -> Unit) {
    var pulled by remember { mutableFloatStateOf(0f) }
    val enough = with(LocalDensity.current) { 48.dp.toPx() }
    val pull = rememberDraggableState { pulled += it }

    Column(
        modifier.fillMaxWidth().background(Palette.sheet, SHEET_SHAPE).draggable(
            pull,
            Orientation.Vertical,
            onDragStopped = {
                if (pulled > enough) onClose()
                pulled = 0f
            },
        ),
    ) {
        Grip(Modifier.padding(top = 8.dp).align(Alignment.CenterHorizontally))
        SheetContent(title, onClose, Modifier.insetsPadding(WindowInsets.navigationBars.exclude(WindowInsets.ime)), content, onBack)
    }
}

/** On a low screen the settings are longer than the place under the timeline. */
@Composable
fun Scrolling(content: @Composable ColumnScope.() -> Unit) {
    val scroll = rememberScrollState()
    Column(Modifier.verticalScroll(scroll, enabled = scroll.maxValue > 0), content = content)
}

@Composable
private fun Grip(modifier: Modifier) = Box(modifier.size(32.dp, 4.dp).background(Palette.handle, CircleShape))

@Composable
private fun SheetContent(title: String, onClose: () -> Unit, modifier: Modifier, content: @Composable () -> Unit, onBack: (() -> Unit)? = null) {
    Column(modifier.padding(horizontal = GUTTER).padding(bottom = 24.dp)) {
        PanelHeading(title, onClose, onBack)
        content()
    }
}

/** The arrow and the cross themselves, not their touch areas, stand at the edges of the text. */
@Composable
fun PanelHeading(title: String, onClose: () -> Unit, onBack: (() -> Unit)?) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        if (onBack != null) IconButton(Icons.back, stringResource(R.string.back), onBack, Modifier.offset(x = (-12).dp))
        val shift = if (onBack == null) 0.dp else (-12).dp
        Text(title, Modifier.weight(1f).offset(x = shift).semantics { heading() }, style = Type.heading)
        IconButton(Icons.close, stringResource(R.string.close), onClose, Modifier.offset(x = 12.dp))
    }
}

/** A setting that opens its own page. */
@Composable
fun ValueRow(name: String, value: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(role = Role.Button, onClick = onClick),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(name, Modifier.weight(1f), style = Type.body)
        Text(value, Modifier.padding(horizontal = 12.dp), style = Type.note)
        Icon(Icons.chevron, null, tint = Palette.muted)
    }
}

/** `position` goes from 0 to 1. `onSlide` also tells whether the finger has just come down. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LabeledSlider(name: String, value: String, position: Float, onSlide: (Float, isFirst: Boolean) -> Unit) {
    val state = remember { SliderState(position) }
    var isHeld by remember { mutableStateOf(false) }
    // The finger is ahead of the edit it makes.
    LaunchedEffect(position, isHeld) { if (!isHeld) state.value = position }

    Column {
        Row {
            Text(name, Modifier.weight(1f), style = Type.name)
            Text(value, style = Type.note)
        }
        Slider(
            state,
            onValueChange = {
                state.value = it
                onSlide(it, !isHeld)
                isHeld = true
            },
            Modifier.semantics { contentDescription = name },
            onValueChangeFinished = { isHeld = false },
            thumb = { Box(Modifier.size(16.dp).background(Color.White, CircleShape)) },
            track = {
                Box(Modifier.fillMaxWidth().height(2.dp).background(Palette.track)) {
                    Box(Modifier.fillMaxWidth(it.value).fillMaxHeight().background(Palette.muted))
                }
            },
        )
    }
}

@Composable
fun Toggle(name: String, isOn: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).toggleable(isOn, role = Role.Switch, onValueChange = onChange),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(name, Modifier.weight(1f), style = Type.body)
        val place = if (isOn) Alignment.CenterEnd else Alignment.CenterStart
        Box(
            Modifier.size(44.dp, 26.dp).background(if (isOn) Color.White else Palette.track, CircleShape).padding(3.dp),
            contentAlignment = place,
        ) {
            Box(Modifier.size(20.dp).background(if (isOn) Palette.background else Palette.muted, CircleShape))
        }
    }
}

/** One of a few values. None is marked when the current one is not among them. */
@Composable
fun <T> Choice(values: List<T>, current: T, name: (T) -> String, onChoose: (T) -> Unit) {
    Row(Modifier.fillMaxWidth().background(Palette.raised, CONTROL_SHAPE)) {
        for (value in values) {
            val isChosen = value == current
            Box(
                Modifier.weight(1f).heightIn(min = 48.dp).clip(CONTROL_SHAPE)
                    .background(if (isChosen) Palette.track else Color.Transparent)
                    .selectable(isChosen, role = Role.RadioButton) { onChoose(value) },
                contentAlignment = Alignment.Center,
            ) {
                Text(name(value), style = Type.name, color = if (isChosen) Palette.text else Palette.muted)
            }
        }
    }
}

/** With one digit after the point, as the language writes it. */
fun decimal(number: Double, locale: Locale): String =
    NumberFormat.getInstance(locale).apply { maximumFractionDigits = 1 }.format(number)
