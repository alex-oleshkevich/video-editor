package editor.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private val RAIL_WIDTH = 88.dp
private val PANE_WIDTH = 336.dp
private val STANDING_PANE_WIDTH = 320.dp
private val TRACK_NAME_WIDTH = 82.dp

/** The places in the row at the bottom of a standing tablet. */
private const val ADD_TOOLS = 6

/** What to add is on the left, or at the bottom when the tablet stands. What is selected is on the right. */
@Composable
fun TabletEditor(parts: EditorParts, isStanding: Boolean, hasTwoPanes: Boolean) {
    val player = parts.player
    Column(Modifier.fillMaxSize().insetsPadding(WindowInsets.safeDrawing)) {
        Row(Modifier.padding(start = 12.dp, end = GUTTER, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(Icons.back, stringResource(R.string.back_to_projects), parts.onBack)
            Text(
                player.info?.name.orEmpty(),
                Modifier.weight(1f).semantics { heading() },
                style = Type.heading,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            UndoRedo(player)
            ExportButton(parts, Modifier.padding(start = GUTTER))
        }
        Row(Modifier.weight(1f)) {
            if (!isStanding) {
                Column(Modifier.width(RAIL_WIDTH).padding(8.dp), Arrangement.spacedBy(8.dp)) {
                    MediaButton(parts, Modifier.fillMaxWidth())
                    CaptionsButton(parts, Modifier.fillMaxWidth())
                }
                if (parts.captions.isOpen) {
                    CaptionsPane(player, parts.captions, Modifier.width(PANE_WIDTH).fillMaxHeight())
                    Box(Modifier.width(1.dp).fillMaxHeight().background(Palette.rule))
                }
            }
            Preview(player, Modifier.weight(1f).fillMaxHeight().padding(horizontal = GUTTER).padding(top = 8.dp, bottom = 12.dp))
            // The captions of a narrow tablet that lies are already on the left, in the place of this pane.
            if (isStanding || hasTwoPanes || !parts.captions.isOpen) {
                Box(Modifier.width(1.dp).fillMaxHeight().background(Palette.rule))
                val pane = Modifier.width(if (isStanding) STANDING_PANE_WIDTH else PANE_WIDTH).fillMaxHeight()
                if (isStanding && parts.captions.isOpen) CaptionsPane(player, parts.captions, pane) else SidePane(parts, pane)
            }
        }
        // The keyboard takes the place of the timeline, so that the video and the text stay in sight.
        if (WindowInsets.ime.getBottom(LocalDensity.current) > 0) return@Column
        Box(Modifier.fillMaxWidth().height(1.dp).background(Palette.rule))
        TimelineBar(parts)
        Row(Modifier.padding(bottom = 8.dp).heightIn(min = ORDER_HEIGHT)) {
            Column(Modifier.width(TRACK_NAME_WIDTH).padding(start = GUTTER, top = GUTTER), Arrangement.spacedBy(2.dp)) {
                Icon(Icons.film, null, Modifier.size(20.dp), tint = Palette.muted)
                Text(stringResource(R.string.video_track), style = Type.small)
            }
            TimelineOrOrder(player, parts.order, parts.thumbnails, Modifier.weight(1f).clipToBounds())
        }
        if (isStanding) {
            Row(Modifier.fillMaxWidth().padding(horizontal = GUTTER, vertical = 12.dp)) {
                MediaButton(parts, Modifier.weight(1f))
                CaptionsButton(parts, Modifier.weight(1f))
                Spacer(Modifier.weight(ADD_TOOLS - 2f))
            }
        }
    }
}

@Composable
private fun SidePane(parts: EditorParts, modifier: Modifier) {
    val player = parts.player
    val clip = player.selected
    val panel = parts.panel
    Column(modifier.verticalScroll(rememberScrollState()).padding(horizontal = GUTTER, vertical = 8.dp)) {
        if (clip == null) {
            Text(stringResource(R.string.clip_hint), Modifier.padding(top = 12.dp), style = Type.note)
        } else if (panel != null) {
            // The arrow itself, not its touch area, starts at the edge of the text.
            Row(Modifier.offset(x = (-12).dp).padding(bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(Icons.back, stringResource(R.string.back), { parts.onPanel(null) })
                Text(stringResource(panel.title), Modifier.semantics { heading() }, style = Type.heading)
            }
            ClipSettings(panel, player, clip)
        } else {
            Text(stringResource(R.string.clip), Modifier.padding(vertical = 12.dp).semantics { heading() }, style = Type.heading)
            if (clip.hasSound) VolumeSlider(player, clip)
            if (!clip.isImage) SpeedSlider(player, clip, stringResource(R.string.speed))
            ClipLength(player, clip)
            Spacer(Modifier.height(8.dp))
            if (clip.hasSound) {
                MenuRow(Icons.volume, stringResource(R.string.clip_sound), { parts.onPanel(ClipPanel.Volume) })
            }
        }
    }
}

/** What to do with the selected clip, then the play button right over the playhead. */
@Composable
private fun TimelineBar(parts: EditorParts) {
    val player = parts.player
    val clip = player.selected
    BoxWithConstraints(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
        val playhead = TRACK_NAME_WIDTH + (maxWidth - TRACK_NAME_WIDTH) / 2
        Row(verticalAlignment = Alignment.CenterVertically) {
            Row(
                Modifier.width(playhead - 24.dp).padding(start = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                // What is left after the others.
                val slot = Modifier.weight(1f, fill = false)
                if (parts.order.isOpen) {
                    TextTool(Icons.check, stringResource(R.string.done), { parts.order.isOpen = false }, Modifier)
                    Text(stringResource(R.string.order_hint), slot, style = Type.note, maxLines = 2)
                } else if (clip != null) {
                    TextTool(Icons.split, stringResource(R.string.split), { player.split(clip) }, slot, player.canSplit(clip))
                    TextTool(Icons.swap, stringResource(R.string.order), { parts.order.isOpen = true }, Modifier, player.canReorder)
                    TextTool(Icons.trash, stringResource(R.string.delete), { player.delete(clip) }, Modifier)
                }
            }
            PlayButton(player)
            Time(player, Modifier.padding(start = 8.dp).weight(1f))
            Text(player.speed, Modifier.padding(end = GUTTER), style = Type.small)
        }
    }
}

@Composable
private fun TextTool(icon: ImageVector, text: String, onClick: () -> Unit, modifier: Modifier, isEnabled: Boolean = true) {
    Row(
        modifier.height(48.dp).clip(CONTROL_SHAPE).clickable(isEnabled, role = Role.Button, onClick = onClick)
            .alpha(if (isEnabled) 1f else DISABLED_ALPHA).padding(horizontal = 6.dp),
        Arrangement.spacedBy(6.dp),
        Alignment.CenterVertically,
    ) {
        Icon(icon, null, Modifier.size(20.dp), tint = Palette.text)
        Text(text, style = Type.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}
