package editor.app

import android.Manifest
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.time.Duration

private const val BYTES_PER_MEGABYTE = 1_000_000
private const val SECONDS_PER_MINUTE = 60
private const val WHOLE = 100f
private val WINDOW_WIDTH = 720.dp
private val WINDOW_HEIGHT = 560.dp
private val CHECKBOX_SHAPE = RoundedCornerShape(6.dp)

/** Opens the choice of files, and later tells how far they are. */
@Composable
fun ExportButton(parts: EditorParts, modifier: Modifier = Modifier) {
    val export = parts.export
    val info = parts.player.info
    val isEnabled = export != null || info != null && info.frameCount > 0
    Row(
        modifier.height(48.dp).alpha(if (isEnabled) 1f else DISABLED_ALPHA)
            .clickable(isEnabled, role = Role.Button, onClick = parts.onExport),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        when (val state = export?.state) {
            null -> Box(
                Modifier.height(40.dp).background(Color.White, CONTROL_SHAPE).padding(horizontal = 16.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(stringResource(R.string.export), style = Type.button, color = Color.Black, maxLines = 1)
            }
            ExportState.Waiting, is ExportState.Running -> {
                CircularProgressIndicator(
                    progress = { export.percent / WHOLE },
                    modifier = Modifier.size(18.dp),
                    color = Palette.accent,
                    strokeWidth = 2.dp,
                    trackColor = Palette.track,
                    gapSize = 0.dp,
                )
                Text(stringResource(R.string.percent, export.percent), style = Type.name)
            }
            is ExportState.Done, is ExportState.Failed -> {
                val isDone = state is ExportState.Done
                Icon(if (isDone) Icons.check else Icons.warning, null, Modifier.size(20.dp), tint = Palette.text)
                Text(stringResource(if (isDone) R.string.done else R.string.export_failed_short), style = Type.name)
            }
        }
    }
}

/** What lies over the editor from the choice of platforms to the finished videos. */
@Composable
fun ExportPages(model: AppModel, editor: Screen.Editor) {
    val export = Exports.of(editor.projectId)
    val state = export?.state
    val context = LocalContext.current
    val close = { model.exportPage = null }
    val forget = {
        close()
        export?.let(Exports::remove)
        ExportService.forgetResult(context, editor.projectId)
    }

    when {
        model.exportPage == ExportPage.Choice -> Choice(model, editor)
        export == null -> Unit
        // The person has to know it also after the sheet was closed.
        state is ExportState.Failed -> Sheet(stringResource(failureTitle(state.failure)), forget) {
            Text(stringResource(failureText(state.failure), state.time), style = Type.note)
            Spacer(Modifier.height(24.dp))
            PrimaryButton(stringResource(R.string.try_again), {
                Exports.remove(export)
                model.exportPage = ExportPage.Choice
            })
        }
        model.exportPage == null -> Unit
        state is ExportState.Done -> Page(stringResource(R.string.video_ready), forget, hasBack = false) {
            Finished(export, state.files, forget)
        }
        else -> Sheet(stringResource(R.string.export), close) { Progress(export, forget) }
    }
}

@Composable
private fun Choice(model: AppModel, editor: Screen.Editor) {
    val info = editor.player.info ?: return
    val draft by produceState<ExportDraft?>(null, editor) { value = model.exportDraft(editor) }
    var chosen by remember(draft) { mutableStateOf(draft?.chosen.orEmpty()) }
    var missing by remember { mutableStateOf<Pair<Long, Long>?>(null) }
    val format = remember(info) { VideoFormat(info) }
    val platforms = info.platforms.filter { it.name in chosen }
    val start = { model.export(editor, platforms, draft?.picture) }
    // Without the permission the work goes on the same, only its notification is not seen.
    val asking = rememberLauncherForActivityResult(RequestPermission()) { start() }
    val check = {
        val needed = platforms.sumOf { platform -> platform.parts.sumOf(format::estimatedBytes) }
        val free = model.missingSpace(needed)
        when {
            free != null -> missing = needed to free
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> asking.launch(Manifest.permission.POST_NOTIFICATIONS)
            else -> start()
        }
    }

    Page(stringResource(R.string.export), onBack = { model.exportPage = null }, hasBack = true, draft?.picture, info) {
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
            for (platform in info.platforms) {
                PlatformRow(platform, format, platform.name in chosen) { isChosen ->
                    chosen = if (isChosen) chosen + platform.name else chosen - platform.name
                }
            }
        }
        val count = platforms.sumOf { it.parts.size }
        PrimaryButton(
            if (count == 0) stringResource(R.string.export_none) else pluralStringResource(R.plurals.export_videos, count, count),
            check,
            Modifier.padding(vertical = GUTTER),
            isEnabled = count > 0,
        )
    }
    missing?.let { (needed, free) -> NoSpace(needed, free, onClose = { missing = null }, onRetry = { missing = null; check() }) }
}

@Composable
private fun NoSpace(needed: Long, free: Long, onClose: () -> Unit, onRetry: () -> Unit) {
    val context = LocalContext.current
    val resources = LocalResources.current
    Sheet(stringResource(R.string.no_space), onClose) {
        val left = stringResource(R.string.megabytes, free / BYTES_PER_MEGABYTE)
        Text(stringResource(R.string.space_needed, megabytes(resources, needed), left), style = Type.note)
        Spacer(Modifier.height(8.dp))
        MenuRow(
            Icons.trash,
            stringResource(R.string.free_space),
            { context.startActivity(Intent(Settings.ACTION_INTERNAL_STORAGE_SETTINGS)) },
            stringResource(R.string.free_space_hint),
        )
        Spacer(Modifier.height(16.dp))
        PrimaryButton(stringResource(R.string.try_again), onRetry)
    }
}

/** The whole screen of a phone, a window on a tablet. With `picture` the video is shown beside or above. */
@Composable
private fun Page(
    title: String,
    onBack: () -> Unit,
    hasBack: Boolean,
    picture: ImageBitmap? = null,
    info: ProjectInfo? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    BackHandler(onBack = onBack)
    BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        val (width, height) = with(LocalDensity.current) { constraints.maxWidth.toDp() to constraints.maxHeight.toDp() }
        val layout = editorLayout(width, height)
        if (layout == EditorLayout.Tablet || layout == EditorLayout.StandingTablet) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.6f)).clickable(null, null, onClick = onBack))
            Row(
                Modifier.padding(24.dp).widthIn(max = WINDOW_WIDTH).height(WINDOW_HEIGHT)
                    .background(Palette.sheet, RoundedCornerShape(16.dp)).border(1.dp, Palette.rule, RoundedCornerShape(16.dp))
                    .clickable(null, null) {}.padding(24.dp),
                Arrangement.spacedBy(32.dp),
            ) {
                if (info != null) Picture(picture, info, Modifier.weight(2f, fill = false).align(Alignment.CenterVertically))
                Column(Modifier.weight(3f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(title, Modifier.weight(1f).semantics { heading() }, style = Type.title)
                        IconButton(Icons.close, stringResource(R.string.close), onBack, Modifier.offset(x = 12.dp))
                    }
                    content()
                }
            }
        } else {
            val isOnSide = layout == EditorLayout.PhoneOnSide
            Column(Modifier.fillMaxSize().background(Palette.background).clickable(null, null) {}.insetsPadding(WindowInsets.safeDrawing)) {
                Row(Modifier.padding(horizontal = if (hasBack) 4.dp else GUTTER, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (hasBack) IconButton(Icons.back, stringResource(R.string.back), onBack)
                    Text(title, Modifier.padding(vertical = 8.dp).semantics { heading() }, style = Type.title)
                }
                if (info != null && !isOnSide) {
                    Row(Modifier.padding(GUTTER), Arrangement.spacedBy(GUTTER), Alignment.CenterVertically) {
                        Picture(picture, info, Modifier.size(width = 88.dp, height = 156.dp))
                        Column {
                            Text(info.name, style = Type.body, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            Text(info.clock(info.frameCount), style = Type.note)
                        }
                    }
                }
                Column(Modifier.weight(1f).padding(horizontal = GUTTER), content = content)
            }
        }
    }
}

/** The whole picture, whatever its shape is. */
@Composable
private fun Picture(picture: ImageBitmap?, info: ProjectInfo, modifier: Modifier) {
    Box(modifier, contentAlignment = Alignment.Center) {
        val ratio = info.width.toFloat() / info.height
        Box(Modifier.aspectRatio(ratio).clip(CONTROL_SHAPE).background(Palette.raised)) {
            if (picture != null) Image(picture, stringResource(R.string.preview), Modifier.fillMaxSize())
        }
    }
}

@Composable
private fun PlatformRow(platform: Platform, format: VideoFormat, isChosen: Boolean, onChange: (Boolean) -> Unit) {
    val tooLong = platform.exceededSeconds
    val row = Modifier.fillMaxWidth().heightIn(min = 60.dp)
    Row(
        if (tooLong == null) row.toggleable(isChosen, role = Role.Checkbox, onValueChange = onChange) else row,
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        Box(Modifier.size(28.dp), contentAlignment = Alignment.Center) {
            when {
                tooLong != null -> Icon(Icons.warning, null, tint = Palette.muted)
                isChosen -> Box(Modifier.fillMaxSize().background(Color.White, CHECKBOX_SHAPE), contentAlignment = Alignment.Center) {
                    Icon(Icons.check, null, Modifier.size(20.dp), tint = Color.Black)
                }
                else -> Box(Modifier.fillMaxSize().border(1.5.dp, Palette.handle, CHECKBOX_SHAPE))
            }
        }
        Column {
            Text(platform.name, style = Type.body, color = if (tooLong == null) Palette.text else Palette.muted)
            Text(platformNote(platform, format), style = Type.small)
        }
    }
}

@Composable
private fun platformNote(platform: Platform, format: VideoFormat): String {
    val tooLong = platform.exceededSeconds
    if (tooLong != null) {
        val minutes = tooLong / SECONDS_PER_MINUTE
        return pluralStringResource(R.plurals.not_longer, minutes, minutes)
    }

    val size = megabytes(LocalResources.current, platform.parts.sumOf(format::estimatedBytes))
    val count = platform.parts.size
    val shape = if (count == 1) "${format.width} × ${format.height}" else pluralStringResource(R.plurals.parts, count, count)
    return stringResource(R.string.about, shape, size)
}

@Composable
private fun Progress(export: Export, onCancel: () -> Unit) {
    val resources = LocalResources.current
    val running = export.state as? ExportState.Running
    Text(stringResource(R.string.export_hint), style = Type.note)
    Column(Modifier.heightIn(max = 320.dp).verticalScroll(rememberScrollState()).padding(vertical = GUTTER), Arrangement.spacedBy(16.dp)) {
        export.files.forEachIndexed { index, file ->
            Row(Modifier.heightIn(min = 72.dp), Arrangement.spacedBy(14.dp), Alignment.CenterVertically) {
                Box(Modifier.size(width = 52.dp, height = 68.dp).clip(CONTROL_SHAPE).background(Palette.raised)) {
                    export.picture?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
                }
                Column(Modifier.weight(1f)) {
                    Text(file.name, style = Type.body)
                    val at = running?.fileIndex ?: -1
                    if (index != at || running == null) {
                        Text(stringResource(if (index < at) R.string.done else R.string.in_queue), style = Type.small)
                    } else {
                        val percent = stringResource(R.string.percent, running.percent)
                        Text(listOfNotNull(percent, running.left?.let { timeLeft(resources, it) }).joinToString(), style = Type.small)
                        LinearProgressIndicator(
                            progress = { running.percent / WHOLE },
                            modifier = Modifier.padding(top = 6.dp).fillMaxWidth().height(2.dp),
                            color = Palette.accent,
                            trackColor = Palette.track,
                            strokeCap = StrokeCap.Butt,
                            gapSize = 0.dp,
                            drawStopIndicator = {},
                        )
                    }
                }
            }
        }
    }
    PlainButton(stringResource(if (export.files.size == 1) R.string.cancel else R.string.cancel_all), onCancel, Palette.raised)
}

@Composable
private fun ColumnScope.Finished(export: Export, files: List<FinishedFile>, onBack: () -> Unit) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val share = { shared: List<FinishedFile> -> context.startActivity(shareIntent(context, shared)) }
    Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
        export.picture?.let {
            Image(
                it,
                stringResource(R.string.preview),
                Modifier.padding(vertical = GUTTER).align(Alignment.CenterHorizontally).heightIn(max = 280.dp)
                    .aspectRatio(it.width.toFloat() / it.height, matchHeightConstraintsFirst = true).clip(CONTROL_SHAPE),
            )
        }
        for (file in files) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(file.name, Modifier.weight(1f), style = Type.body)
                Text(megabytes(resources, file.bytes), style = Type.note)
                // The icon itself, not its touch area, ends at the edge of the text.
                IconButton(Icons.share, stringResource(R.string.share_file, file.name), { share(listOf(file)) }, Modifier.offset(x = 12.dp))
            }
        }
        Text(stringResource(R.string.in_gallery), Modifier.fillMaxWidth().padding(vertical = 12.dp), style = Type.note, textAlign = TextAlign.Start)
    }
    PrimaryButton(stringResource(R.string.share), { share(files) }, Modifier.padding(top = GUTTER))
    PlainButton(stringResource(R.string.back_to_editor), onBack)
}

private fun failureTitle(failure: ExportFailure) =
    if (failure == ExportFailure.NoSpace) R.string.no_space else R.string.export_failed

private fun failureText(failure: ExportFailure) = when (failure) {
    ExportFailure.NoSpace -> R.string.export_no_space
    ExportFailure.UndrawnFrame -> R.string.export_no_frame
    ExportFailure.Stopped -> R.string.export_stopped
}

/** The menu of the phone with the apps that take videos. */
fun shareIntent(context: Context, files: List<FinishedFile>): Intent {
    val uris = files.map { it.uri }
    val send = if (uris.size == 1) {
        Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris.single())
    } else {
        Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
    }
    send.type = "video/mp4"
    send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    send.clipData = ClipData.newUri(context.contentResolver, null, uris.first())
        .apply { uris.drop(1).forEach { addItem(ClipData.Item(it)) } }

    return Intent.createChooser(send, null)
}

fun megabytes(resources: Resources, bytes: Long): String =
    resources.getString(R.string.megabytes, (bytes + BYTES_PER_MEGABYTE - 1) / BYTES_PER_MEGABYTE)

fun timeLeft(resources: Resources, time: Duration): String {
    val seconds = time.inWholeSeconds.toInt() + 1
    if (seconds < SECONDS_PER_MINUTE) return resources.getQuantityString(R.plurals.seconds_left, seconds, seconds)
    val minutes = (seconds + SECONDS_PER_MINUTE / 2) / SECONDS_PER_MINUTE
    return resources.getQuantityString(R.plurals.minutes_left, minutes, minutes)
}
