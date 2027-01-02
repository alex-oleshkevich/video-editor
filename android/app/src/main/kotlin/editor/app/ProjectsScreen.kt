package editor.app

import android.graphics.BitmapFactory
import android.text.format.DateUtils
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private const val COVER_RATIO = 9f / 16
private val WIDEST_BUTTON = 400.dp
private const val COPIED_ALPHA = 0.45f

@Composable
fun ProjectsScreen(
    projects: List<ProjectCard>,
    importing: ImportedProject?,
    @StringRes problem: Int?,
    onOpen: (String) -> Unit,
    onCreate: () -> Unit,
    onOpenFolder: () -> Unit,
    onCancelImport: () -> Unit,
    onProblemSeen: () -> Unit,
) {
    var isMenuOpen by remember { mutableStateOf(false) }

    BoxWithConstraints(Modifier.fillMaxSize().insetsPadding(WindowInsets.safeDrawing)) {
        val isWide = maxWidth >= SMALLEST_WIDE
        val isEmpty = projects.isEmpty() && importing == null
        val margin = if (isWide) 24.dp else GUTTER
        Column {
            Row(Modifier.padding(start = margin, end = margin - 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.projects), Modifier.weight(1f).semantics { heading() }, style = Type.title)
                IconButton(Icons.more, stringResource(R.string.more), { isMenuOpen = true })
                if (isWide && !isEmpty && importing == null) {
                    PrimaryButton(stringResource(R.string.new_project), onCreate, Modifier.padding(horizontal = 12.dp).width(152.dp))
                }
            }
            if (isEmpty) NoProjects(onCreate, onOpenFolder) else Covers(projects, importing, isWide, margin, onOpen, onCancelImport)
        }
        if (!isWide && !isEmpty && importing == null) {
            NewProjectButton(onCreate, Modifier.align(Alignment.BottomEnd).padding(GUTTER))
        }
    }

    if (isMenuOpen) {
        Sheet(stringResource(R.string.projects), onClose = { isMenuOpen = false }) {
            MenuRow(
                Icons.folder,
                stringResource(R.string.open_folder),
                onClick = {
                    isMenuOpen = false
                    onOpenFolder()
                },
                stringResource(R.string.open_folder_hint),
                isEnabled = importing == null,
            )
        }
    }
    if (problem == R.string.not_saved && !isMenuOpen) {
        Sheet(stringResource(R.string.not_done), onProblemSeen) {
            Text(stringResource(problem), style = Type.body)
        }
    } else if (problem != null && !isMenuOpen) {
        Sheet(stringResource(R.string.project_not_added), onProblemSeen) {
            Text(stringResource(problem), style = Type.body)
            Spacer(Modifier.height(24.dp))
            PrimaryButton(stringResource(R.string.choose_video), {
                onProblemSeen()
                onCreate()
            })
        }
    }
}

@Composable
private fun NoProjects(onCreate: () -> Unit, onOpenFolder: () -> Unit) {
    Column(Modifier.fillMaxSize().padding(horizontal = GUTTER), horizontalAlignment = Alignment.CenterHorizontally) {
        Column(
            Modifier.weight(1f).padding(horizontal = GUTTER),
            Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
            Alignment.CenterHorizontally,
        ) {
            Text(stringResource(R.string.no_projects), style = Type.title, textAlign = TextAlign.Center)
            Text(stringResource(R.string.no_projects_hint), style = Type.note, textAlign = TextAlign.Center)
        }
        Column(Modifier.padding(bottom = 24.dp).widthIn(max = WIDEST_BUTTON), Arrangement.spacedBy(8.dp)) {
            PrimaryButton(stringResource(R.string.choose_video), onCreate)
            PlainButton(stringResource(R.string.open_folder), onOpenFolder, Palette.raised)
        }
    }
}

@Composable
private fun NewProjectButton(onCreate: () -> Unit, modifier: Modifier) {
    Box(
        modifier.size(64.dp).clip(CircleShape).background(Color.White)
            .clickable(role = Role.Button, onClick = onCreate),
        contentAlignment = Alignment.Center,
    ) {
        Icon(Icons.plus, stringResource(R.string.new_project), tint = Color.Black)
    }
}

@Composable
private fun Covers(
    projects: List<ProjectCard>,
    importing: ImportedProject?,
    isWide: Boolean,
    margin: Dp,
    onOpen: (String) -> Unit,
    onCancelImport: () -> Unit,
) {
    val grid = rememberLazyGridState()
    LaunchedEffect(importing != null) { grid.scrollToItem(0) }

    LazyVerticalGrid(
        GridCells.Adaptive(minSize = if (isWide) 180.dp else 160.dp),
        state = grid,
        // The last names stay readable above the round button of a phone.
        contentPadding = PaddingValues(margin, GUTTER, margin, if (isWide) GUTTER else 96.dp),
        horizontalArrangement = Arrangement.spacedBy(if (isWide) 16.dp else 12.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        if (importing != null) item { ImportTile(importing, onCancelImport) }
        items(projects, key = { it.projectId }) { project ->
            val image by produceState<ImageBitmap?>(null, project.cover, project.changedAt) {
                value = withContext(Dispatchers.IO) { BitmapFactory.decodeFile(project.cover.path)?.asImageBitmap() }
            }
            Column(Modifier.clickable(role = Role.Button) { onOpen(project.projectId) }) {
                Cover(image)
                Caption(project.name, day(project.changedAt))
            }
        }
    }
}

@Composable
private fun ImportTile(project: ImportedProject, onCancel: () -> Unit) {
    Column {
        Cover(project.picture?.asImageBitmap(), Modifier.alpha(COPIED_ALPHA)) {
            IconButton(Icons.close, stringResource(R.string.cancel), onCancel, Modifier.align(Alignment.TopEnd))
            LinearProgressIndicator(
                progress = { project.percent / 100f },
                modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(3.dp),
                color = Palette.accent,
                trackColor = Palette.track,
                strokeCap = StrokeCap.Butt,
                gapSize = 0.dp,
                drawStopIndicator = {},
            )
        }
        Caption(project.name, stringResource(R.string.copying, project.percent))
    }
}

@Composable
private fun Cover(image: ImageBitmap?, imageModifier: Modifier = Modifier, over: @Composable BoxScope.() -> Unit = {}) {
    Box(Modifier.fillMaxWidth().aspectRatio(COVER_RATIO).clip(CONTROL_SHAPE).background(Palette.sheet)) {
        if (image != null) Image(image, null, imageModifier.fillMaxSize(), contentScale = ContentScale.Crop)
        over()
    }
}

@Composable
private fun Caption(name: String, note: String) {
    Text(name, Modifier.padding(top = 8.dp), style = Type.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
    Text(note, style = Type.small)
}

private fun day(time: Long): String =
    DateUtils.getRelativeTimeSpanString(time, System.currentTimeMillis(), DateUtils.DAY_IN_MILLIS).toString()
