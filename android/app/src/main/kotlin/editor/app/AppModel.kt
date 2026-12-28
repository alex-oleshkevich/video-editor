package editor.app

import android.app.Application
import android.net.Uri
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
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

    class Editor(val projectId: String, val player: Player) : Screen
}

/** What is on the screen. Lives through a rotation and an unfolding of the phone. */
class AppModel(app: Application) : AndroidViewModel(app) {
    private val store = ProjectStore(app)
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

    @get:StringRes
    var problem by mutableStateOf<Int?>(null)
        private set

    init {
        viewModelScope.launch { readProjects() }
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
        screen = Screen.Editor(projectId, Player(getApplication(), store.folder(projectId), store.cover(projectId)))
    }

    fun back() {
        addJob?.cancel()
        (screen as? Screen.Editor)?.player?.close(onClosed = { isSaved ->
            if (!isSaved) problem = R.string.not_saved
            // The cover and the place in the list can be new after an edit.
            viewModelScope.launch { readProjects() }
        })
        screen = Screen.Projects
    }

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
