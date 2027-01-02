package editor.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.maxLengthTrim
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.flow.drop

private const val BYTES_PER_MEGABYTE = 1_000_000L
private const val MICROS_PER_SECOND = 1_000_000L
private const val STYLES_IN_ROW = 2
private const val OPAQUE = 0xFF000000.toInt()
private val PLATE_SHAPE = RoundedCornerShape(4.dp)

/** The same limit as in `crates/core/src/operation.rs`. */
private const val LONGEST_PHRASE = 500

@Composable
fun CaptionsSheet(player: Player, captions: Captions, modifier: Modifier) =
    Panel(captionsTitle(captions), captions::hide, modifier, captions.onBack) { CaptionsContent(player, captions, Modifier) }

/** The same beside the video of a tablet. */
@Composable
fun CaptionsPane(player: Player, captions: Captions, modifier: Modifier) {
    Column(modifier.padding(horizontal = GUTTER, vertical = 8.dp)) {
        PanelHeading(captionsTitle(captions), captions::hide, captions.onBack)
        CaptionsContent(player, captions, Modifier.fillMaxHeight())
    }
}

private val Captions.onBack: (() -> Unit)? get() = if (page == CaptionsPage.Main) null else ::back

@Composable
private fun captionsTitle(captions: Captions) = when (captions.page) {
    CaptionsPage.Main -> stringResource(R.string.captions)
    CaptionsPage.Languages -> stringResource(R.string.speech_language)
    is CaptionsPage.Phrase -> stringResource(R.string.phrase)
}

@Composable
private fun CaptionsContent(player: Player, captions: Captions, modifier: Modifier) {
    val info = player.info ?: return
    Column(modifier) {
        when (val page = captions.page) {
            CaptionsPage.Languages -> Scrolling { Languages(captions) }
            is CaptionsPage.Phrase -> {
                val caption = info.caption(page.captionId)
                if (caption != null) {
                    Scrolling { Phrase(player, captions, info, caption) }
                } else {
                    // An undo took it away.
                    LaunchedEffect(page) { captions.back() }
                }
            }
            CaptionsPage.Main -> when {
                captions.work != SpeechWork.None -> Scrolling { Work(captions, captions.work) }
                info.captions.isEmpty() -> Scrolling { Start(captions) }
                else -> Tabs(player, captions, info)
            }
        }
    }
}

@Composable
private fun Start(captions: Captions) {
    val model = captions.model ?: return
    if (!model.runsHere) {
        Text(stringResource(R.string.phone_too_old), style = Type.note)
        Spacer(Modifier.height(GUTTER))
        PrimaryButton(stringResource(R.string.write_captions), captions::write)
        return
    }

    val hint = if (captions.hasModel) {
        stringResource(R.string.captions_hint)
    } else {
        stringResource(R.string.captions_hint_first, stringResource(R.string.megabytes, megabytes(model.size)))
    }
    Text(hint, style = Type.note)
    ValueRow(
        stringResource(R.string.speech_language),
        captions.language.title ?: stringResource(R.string.detect_language),
        captions::chooseLanguage,
    )
    Spacer(Modifier.height(GUTTER))
    PrimaryButton(stringResource(R.string.create_captions), captions::create)
}

@Composable
private fun Work(captions: Captions, work: SpeechWork) {
    when (work) {
        SpeechWork.None -> Unit
        is SpeechWork.Downloading -> {
            Progress(
                stringResource(R.string.downloading_model),
                stringResource(R.string.megabytes_of, megabytes(work.bytes), megabytes(work.size)),
                work.bytes.toFloat() / work.size,
            )
            Spacer(Modifier.height(GUTTER))
            PlainButton(stringResource(R.string.cancel), captions::cancel, Palette.raised)
        }
        is SpeechWork.Hearing -> {
            val (done, total, text) = work.progress
            Progress(
                stringResource(R.string.hearing),
                if (total > 0) stringResource(R.string.of, clock(done), clock(total)) else "",
                // The first words come after half a minute of sound.
                if (done > 0) done.toFloat() / total else null,
            )
            Text(text, Modifier.padding(vertical = 12.dp), style = Type.note, minLines = 2, maxLines = 2, overflow = TextOverflow.Ellipsis)
            PlainButton(stringResource(R.string.cancel), captions::cancel, Palette.raised)
        }
        SpeechWork.Silent -> {
            Text(stringResource(R.string.no_speech), style = Type.body)
            Text(stringResource(R.string.no_speech_hint), Modifier.padding(top = 4.dp), style = Type.note)
            Spacer(Modifier.height(GUTTER))
            PlainButton(stringResource(R.string.try_language), captions::chooseLanguage, Palette.raised)
            PlainButton(stringResource(R.string.write_captions), captions::write)
        }
        is SpeechWork.Failed -> {
            Text(stringResource(work.reason), style = Type.body)
            Spacer(Modifier.height(GUTTER))
            PlainButton(stringResource(R.string.try_again), captions::create, Palette.raised)
            PlainButton(stringResource(R.string.write_captions), captions::write)
        }
    }
}

/** `share` is `null` while nobody can tell. */
@Composable
private fun Progress(name: String, value: String, share: Float?) {
    Row(Modifier.padding(bottom = 12.dp).semantics { liveRegion = LiveRegionMode.Polite }) {
        Text(name, Modifier.weight(1f), style = Type.body)
        Text(value, style = Type.note)
    }
    val bar = Modifier.fillMaxWidth().height(2.dp)
    if (share == null) {
        LinearProgressIndicator(bar, Palette.accent, Palette.track)
    } else {
        LinearProgressIndicator({ share }, bar, Palette.accent, Palette.track, gapSize = 0.dp, drawStopIndicator = {})
    }
}

@Composable
private fun Languages(captions: Captions) {
    for (language in SpeechLanguage.entries) {
        val isChosen = language == captions.language
        Row(
            Modifier.fillMaxWidth().heightIn(min = 52.dp)
                .selectable(isChosen, role = Role.RadioButton) { captions.choose(language) },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(language.title ?: stringResource(R.string.detect_language), Modifier.weight(1f), style = Type.body)
            if (isChosen) Icon(Icons.check, null, tint = Palette.text)
        }
    }
}

@Composable
private fun ColumnScope.Tabs(player: Player, captions: Captions, info: ProjectInfo) {
    val names = CaptionsTab.entries.associateWith { stringResource(it.title) }
    Choice(CaptionsTab.entries, captions.tab, names::getValue) { captions.tab = it }
    Spacer(Modifier.height(GUTTER))
    when (captions.tab) {
        CaptionsTab.Style -> Scrolling { Styles(player, info) }
        CaptionsTab.Text -> Phrases(player, captions, info)
    }
}

@Composable
private fun Styles(player: Player, info: ProjectInfo) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        for (row in info.captionStyles.chunked(STYLES_IN_ROW)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (offered in row) {
                    val isChosen = offered.style == info.captionStyle
                    StyleTile(offered, isChosen, Modifier.weight(1f)) { if (!isChosen) player.setCaptionStyle(offered.style) }
                }
                repeat(STYLES_IN_ROW - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun StyleTile(offered: OfferedStyle, isChosen: Boolean, modifier: Modifier, onChoose: () -> Unit) {
    Column(modifier.selectable(isChosen, role = Role.RadioButton, onClick = onChoose), Arrangement.spacedBy(6.dp)) {
        Box(
            Modifier.fillMaxWidth().height(56.dp).clip(CONTROL_SHAPE).background(Palette.raised)
                .border(2.dp, if (isChosen) Color.White else Color.Transparent, CONTROL_SHAPE),
            contentAlignment = Alignment.Center,
        ) {
            StyleSample(offered)
        }
        Text(styleName(offered.style), style = Type.small, color = if (isChosen) Palette.text else Palette.muted)
    }
}

@Composable
private fun styleName(style: CaptionStyle) = stringResource(
    when (style) {
        CaptionStyle.Marker -> R.string.style_marker
        CaptionStyle.Accent -> R.string.style_accent
        CaptionStyle.CurrentWord -> R.string.style_karaoke
        CaptionStyle.OneWord -> R.string.style_one_word
        CaptionStyle.Plate -> R.string.style_plate
        CaptionStyle.Typewriter -> R.string.style_typing
        CaptionStyle.Handwriting -> R.string.style_handwriting
        CaptionStyle.Plain -> R.string.style_quiet
        CaptionStyle.Outline -> R.string.style_outline
    },
)

/** Two words as the style shows them. */
@Composable
private fun StyleSample(offered: OfferedStyle) {
    val (first, second) = stringResource(R.string.sample_first) to stringResource(R.string.sample_second)
    val both = "$first $second"
    val letters = Type.heading

    Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
        when (offered.style) {
            CaptionStyle.Marker, CaptionStyle.Accent -> {
                Text(first, style = letters)
                KeyWord(second, offered)
            }
            CaptionStyle.CurrentWord -> {
                Text(first, style = letters)
                Text(second, style = letters, color = Palette.muted)
            }
            CaptionStyle.OneWord -> Text(second, style = letters, fontSize = 19.sp)
            CaptionStyle.Plate -> {
                Text(both, Modifier.background(Color.White, PLATE_SHAPE).padding(horizontal = 8.dp), Color.Black, style = letters)
            }
            CaptionStyle.Typewriter -> {
                Text(stringResource(R.string.sample_typed), style = letters, fontFamily = Type.typewriter)
                Box(Modifier.size(2.dp, 16.dp).background(Color.White))
            }
            CaptionStyle.Handwriting -> Text(both, style = letters, fontFamily = Type.handwriting, fontSize = 22.sp)
            CaptionStyle.Plain -> Text(both, style = letters, fontWeight = FontWeight.Normal)
            CaptionStyle.Outline -> Text(both, style = letters.copy(shadow = Shadow(Color.Black, blurRadius = 6f)))
        }
    }
}

@Composable
private fun KeyWord(word: String, offered: OfferedStyle) {
    val color = Color(OPAQUE or offered.keyColor)
    if (offered.isKeyMarked) {
        Text(word, Modifier.background(color, PLATE_SHAPE).padding(horizontal = 5.dp), style = Type.heading)
    } else {
        Text(word, color = color, style = Type.heading)
    }
}

@Composable
private fun ColumnScope.Phrases(player: Player, captions: Captions, info: ProjectInfo) {
    val current = info.captionAt(player.frame)
    val list = rememberLazyListState()
    LaunchedEffect(Unit) {
        val index = info.captions.indexOf(current)
        if (index > 0) list.scrollToItem(index - 1)
    }

    LazyColumn(Modifier.weight(1f, fill = false), list) {
        items(info.captions, { it.captionId }) { caption ->
            val isCurrent = caption == current
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp)
                    .drawBehind { if (isCurrent) drawAround(Palette.raised) }
                    .clickable(role = Role.Button) { captions.edit(caption) }
                    .padding(vertical = 12.dp),
            ) {
                Text(info.clock(caption.start), Modifier.width(44.dp).padding(top = 3.dp), style = Type.small)
                Text(caption.text, style = Type.body)
            }
        }
    }
    Spacer(Modifier.height(12.dp))
    PlainButton(stringResource(R.string.find_key_words), player::findKeyWords, Palette.raised)
}

/** The background is wider than the row, so that the text stays in line with the rest of the panel. */
private fun DrawScope.drawAround(color: Color) {
    val edge = 8.dp.toPx()
    drawRoundRect(color, Offset(-edge, 0f), Size(size.width + edge * 2, size.height), CornerRadius(edge))
}

@Composable
private fun Phrase(player: Player, captions: Captions, info: ProjectInfo, caption: Caption) {
    // What is typed is ahead of the project. After an undo the project is right.
    val field = remember(caption.captionId, player.historySteps) { TextFieldState(caption.text) }
    var isTyping by remember(field) { mutableStateOf(false) }
    LaunchedEffect(field) {
        snapshotFlow { field.text.toString() }.drop(1).collect {
            if (!isTyping) player.startDrag()
            isTyping = true
            captions.type(caption.captionId, it)
        }
    }

    val label = stringResource(R.string.phrase)
    BasicTextField(
        field,
        Modifier.fillMaxWidth().background(Palette.raised, RoundedCornerShape(12.dp)).padding(GUTTER)
            .semantics { contentDescription = label },
        inputTransformation = InputTransformation.maxLengthTrim(LONGEST_PHRASE),
        textStyle = Type.body,
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
        cursorBrush = SolidColor(Palette.accent),
    )

    Text(stringResource(R.string.key_words), Modifier.padding(top = GUTTER, bottom = 8.dp), style = Type.note)
    val offered = info.captionStyles.first { it.style == info.captionStyle }
    val keyColor = Color(OPAQUE or offered.keyColor)
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        caption.words.forEachIndexed { index, word ->
            val color = if (word.isKey) Color.Black else Palette.text
            Row(
                Modifier.heightIn(min = 48.dp).clip(CONTROL_SHAPE).background(if (word.isKey) keyColor else Palette.raised)
                    .toggleable(word.isKey, role = Role.Checkbox) {
                        // The next letter begins its own step of the history.
                        isTyping = false
                        player.markWord(caption.captionId, index)
                    }
                    .padding(horizontal = 14.dp),
                Arrangement.spacedBy(8.dp),
                Alignment.CenterVertically,
            ) {
                if (word.isKey) Icon(Icons.check, null, Modifier.size(18.dp), tint = color)
                Text(word.text, style = Type.button, color = color)
            }
        }
    }
}

private fun megabytes(bytes: Long) = (bytes / BYTES_PER_MEGABYTE).toInt()

private fun clock(micros: Long) = clockOf(micros / MICROS_PER_SECOND)
