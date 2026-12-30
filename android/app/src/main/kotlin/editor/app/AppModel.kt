package editor.app

import android.app.Application
import android.content.Context
import android.net.Uri
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

sealed interface Screen {
    data object Projects : Screen

    class Editor(val projectId: String, val player: Player, val captions: Captions) : Screen
}

/** `Progress` turns into the finished videos by itself. */
enum class ExportPage { Choice, Progress }

/** What the choice of platforms starts with. */
class ExportDraft(val picture: ImageBitmap?, val chosen: Set<String>)

/** What is on the screen. Lives through a rotation and an unfolding of the phone. */
class AppModel(app: Application) : AndroidViewModel(app) {
    private val store = ProjectStore(app)
    private val gallery = Gallery(app)
    private var importJob: Job? = null
    private var addJob: Job? = null

    var screen by mutableStateOf<Screen>(Screen.Projects)
        private set

    var importing by mutableStateOf<ImportedProject?>(null)
        private set

    /** `null` until the list is read. */
    var projects by mutableStateOf<List<ProjectCard>?>(null)
        private set

    /** How much of the files for the open project is copied. `null` when none are on their way. */
    var addedPercent by mutableStateOf<Int?>(null)
        private set

    var exportPage by mutableStateOf<ExportPage?>(null)

    @get:StringRes
    var problem by mutableStateOf<Int?>(null)
        private set

    init {
        viewModelScope.launch { readProjects() }
        viewModelScope.launch(Dispatchers.IO) {
            if (Exports.current == null) runCatching { gallery.deleteUnfinished() }
        }
    }

    fun create(files: List<Uri>) {
        val name = getApplication<Application>().getString(R.string.new_video)
        add { onProgress -> store.create(name, files, onProgress) }
    }

    fun import(tree: Uri) = add { onProgress -> store.import(tree, onProgress) }

    private fun add(work: suspend (onProgress: (ImportedProject) -> Unit) -> String) {
        if (importJob?.isActive == true) return
        problem = null
        importJob = viewModelScope.launch {
            try {
                val projectId = withContext(Dispatchers.IO) {
                    work {
                        ensureActive()
                        importing = it
                    }
                }
                readProjects()
                if (screen == Screen.Projects) open(projectId)
            } catch (error: IOException) {
                problem = when (error) {
                    is NotAProject -> R.string.not_a_project
                    is UnreadableProject -> R.string.project_unreadable
                    is UnreadableFile -> R.string.file_unreadable
                    else -> R.string.project_not_copied
                }
            } finally {
                importing = null
            }
        }
    }

    fun cancelImport() {
        importJob?.cancel()
    }

    fun open(projectId: String) {
        // Two quick taps would open two players.
        if (screen != Screen.Projects) return
        val player = Player(getApplication(), store.folder(projectId), store.cover(projectId))
        screen = Screen.Editor(projectId, player, Captions(getApplication(), player))
    }

    fun back() {
        addJob?.cancel()
        (screen as? Screen.Editor)?.captions?.close()
        (screen as? Screen.Editor)?.player?.close(onClosed = { isSaved ->
            if (!isSaved) problem = R.string.not_saved
            // The cover and the place in the list can be new after an edit.
            viewModelScope.launch { readProjects() }
        })
        screen = Screen.Projects
        exportPage = null
    }

    /** What the person did the last time, else the platform of the project, else the two most used ones. */
    suspend fun exportDraft(editor: Screen.Editor): ExportDraft {
        editor.player.pause()
        val platforms = editor.player.info?.platforms.orEmpty()
        val own = platforms.filter { it.isOwn }.map { it.name }.ifEmpty { listOf("Reels", "TikTok") }
        val remembered = withContext(Dispatchers.IO) { choices().getStringSet(editor.projectId, null) }
        val chosen = remembered ?: own
        val possible = platforms.filter { it.exceededSeconds == null }.map { it.name }
        return ExportDraft(editor.player.cover(), chosen.intersect(possible.toSet()))
    }

    /** How much is free when that is too little for so many bytes. */
    fun missingSpace(bytes: Long): Long? = gallery.freeBytes.takeIf { it < bytes }

    fun export(editor: Screen.Editor, platforms: List<Platform>, picture: ImageBitmap?) {
        choices().edit().putStringSet(editor.projectId, platforms.map { it.name }.toSet()).apply()
        val files = platforms.flatMap { platform ->
            platform.parts.mapIndexed { index, part ->
                ExportFile(if (platform.parts.size == 1) platform.name else "${platform.name} ${index + 1}", part)
            }
        }
        viewModelScope.launch {
            val session = editor.player.snapshot()
            if (session == null) {
                editor.player.problem = R.string.export_not_started
                return@launch
            }
            Exports.start(getApplication(), Export(editor.projectId, picture, files, session))
            exportPage = ExportPage.Progress
        }
    }

    /** From a notification about it. */
    fun showExport(projectId: String) {
        // Another app can send any text as an id.
        if (Exports.of(projectId) == null) return
        if ((screen as? Screen.Editor)?.projectId != projectId) {
            if (screen != Screen.Projects) back()
            open(projectId)
        }
        exportPage = ExportPage.Progress
    }

    private fun choices() = getApplication<Application>().getSharedPreferences("exports", Context.MODE_PRIVATE)

    /** Puts files into the open project, after the clip under the playhead. */
    fun addMedia(projectId: String, player: Player, files: List<Uri>) {
        if (addJob?.isActive == true) return
        addJob = viewModelScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    val onPercent = { percent: Int ->
                        ensureActive()
                        addedPercent = percent
                    }
                    store.copySources(files, store.folder(projectId), onPercent) { sources ->
                        // The player finishes an insertion it took, so the wait cannot be cancelled either.
                        val isInserted = withContext(NonCancellable + Dispatchers.Main) {
                            player.insertAfterPlayhead(sources)
                        }
                        if (!isInserted) throw IOException("the project refused the files")
                    }
                }
            } catch (error: IOException) {
                player.problem = if (error is UnreadableFile) R.string.file_unreadable else R.string.not_added
            } finally {
                addedPercent = null
            }
        }
    }

    fun forgetProblem() {
        problem = null
    }

    override fun onCleared() = back()

    private suspend fun readProjects() {
        projects = withContext(Dispatchers.IO) { store.list() }
    }
}
