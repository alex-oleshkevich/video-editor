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
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

sealed interface Screen {
    data object Projects : Screen

    class Editor(val player: Player) : Screen
}

/** What is on the screen. Lives through a rotation and an unfolding of the phone. */
class AppModel(app: Application) : AndroidViewModel(app) {
    private val store = ProjectStore(app)
    private var importJob: Job? = null

    var screen by mutableStateOf<Screen>(Screen.Projects)
        private set

    var importing by mutableStateOf<ImportedProject?>(null)
        private set

    /** `null` until the list is read. */
    var projects by mutableStateOf<List<ProjectCard>?>(null)
        private set

    @get:StringRes
    var problem by mutableStateOf<Int?>(null)
        private set

    init {
        viewModelScope.launch { readProjects() }
    }

    fun import(tree: Uri) {
        if (importJob?.isActive == true) return
        problem = null
        importJob = viewModelScope.launch {
            try {
                val projectId = withContext(Dispatchers.IO) {
                    store.import(tree) {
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
        screen = Screen.Editor(Player(store.folder(projectId), store.cover(projectId)))
    }

    fun back() {
        (screen as? Screen.Editor)?.player?.close()
        screen = Screen.Projects
    }

    fun forgetProblem() {
        problem = null
    }

    override fun onCleared() = back()

    private suspend fun readProjects() {
        projects = withContext(Dispatchers.IO) { store.list() }
    }
}
