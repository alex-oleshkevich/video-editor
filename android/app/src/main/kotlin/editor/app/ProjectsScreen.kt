package editor.app

import android.graphics.BitmapFactory
import android.text.format.DateUtils
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ModalBottomSheet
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
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private const val COVER_RATIO = 9f / 16
private const val COPIED_ALPHA = 0.45f
private const val DISABLED_ALPHA = 0.4f

@Composable
fun ProjectsScreen(
    projects: List<ProjectCard>,
    importing: ImportedProject?,
    problem: String?,
    onOpen: (String) -> Unit,
    onImport: () -> Unit,
    onCancelImport: () -> Unit,
    onProblemSeen: () -> Unit,
) {
    var isMenuOpen by remember { mutableStateOf(false) }

    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
        Row(Modifier.padding(start = GUTTER, end = 4.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.projects), Modifier.weight(1f).semantics { heading() }, style = Type.title)
            IconButton(Icons.more, stringResource(R.string.more), { isMenuOpen = true })
        }
        if (projects.isEmpty() && importing == null) {
            NoProjects(onImport)
        } else {
            Covers(projects, importing, onOpen, onCancelImport)
        }
    }

    if (isMenuOpen) {
        Sheet(stringResource(R.string.projects), onClose = { isMenuOpen = false }) {
            MenuRow(
                Icons.folder,
                stringResource(R.string.open_project),
                stringResource(R.string.open_project_hint),
                isEnabled = importing == null,
            ) {
                isMenuOpen = false
                onImport()
            }
        }
    }
    if (problem != null && !isMenuOpen) {
        Sheet(stringResource(R.string.open_project), onProblemSeen) {
            Text(problem, style = Type.body)
            Spacer(Modifier.height(24.dp))
            PrimaryButton(stringResource(R.string.choose_another_folder), onImport)
        }
    }
}

@Composable
private fun NoProjects(onImport: () -> Unit) {
    Column(Modifier.fillMaxSize().padding(horizontal = GUTTER), horizontalAlignment = Alignment.CenterHorizontally) {
        Column(
            Modifier.weight(1f).padding(horizontal = GUTTER),
            Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
            Alignment.CenterHorizontally,
        ) {
            Text(stringResource(R.string.no_projects), style = Type.title, textAlign = TextAlign.Center)
            Text(stringResource(R.string.no_projects_hint), style = Type.note, textAlign = TextAlign.Center)
        }
        PrimaryButton(stringResource(R.string.open_project), onImport, Modifier.padding(bottom = 24.dp))
    }
}

@Composable
private fun Covers(
    projects: List<ProjectCard>,
    importing: ImportedProject?,
    onOpen: (String) -> Unit,
    onCancelImport: () -> Unit,
) {
    val grid = rememberLazyGridState()
    LaunchedEffect(importing != null) { grid.scrollToItem(0) }

    LazyVerticalGrid(
        GridCells.Adaptive(minSize = 160.dp),
        state = grid,
        contentPadding = PaddingValues(GUTTER),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        if (importing != null) item { ImportTile(importing, onCancelImport) }
        items(projects, key = { it.projectId }) { project ->
            val image by produceState<ImageBitmap?>(null, project.cover) {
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Sheet(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    ModalBottomSheet(
        onClose,
        shape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp),
        containerColor = Palette.sheet,
        contentColor = Palette.text,
        dragHandle = {
            Box(Modifier.padding(top = 8.dp).size(32.dp, 4.dp).background(Palette.handle, CircleShape))
        },
    ) {
        Column(Modifier.padding(horizontal = GUTTER).padding(bottom = 24.dp).navigationBarsPadding()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f).semantics { heading() }, style = Type.heading)
                // The cross itself, not its touch area, ends at the edge of the text.
                IconButton(Icons.close, stringResource(R.string.close), onClose, Modifier.offset(x = 12.dp))
            }
            content()
        }
    }
}

@Composable
private fun MenuRow(icon: ImageVector, text: String, hint: String, isEnabled: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).alpha(if (isEnabled) 1f else DISABLED_ALPHA)
            .clickable(isEnabled, role = Role.Button, onClick = onClick),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(text, style = Type.body)
            Text(hint, style = Type.small)
        }
        Icon(Icons.chevron, null, tint = Palette.muted)
    }
}
