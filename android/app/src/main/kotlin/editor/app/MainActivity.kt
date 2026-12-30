package editor.app

import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.OpenDocumentTree
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.activity.viewModels
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier

class MainActivity : ComponentActivity() {
    private val model: AppModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val bar = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(bar, bar)
        setContent {
            EditorTheme { App(model) }
        }
        if (savedInstanceState == null) showExport(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        showExport(intent)
    }

    private fun showExport(intent: Intent) {
        intent.getStringExtra(PROJECT_ID)?.let(model::showExport)
    }

    override fun onStart() {
        super.onStart()
        Exports.isOnScreen = true
    }

    override fun onStop() {
        super.onStop()
        Exports.isOnScreen = false
        if (isChangingConfigurations) return
        (model.screen as? Screen.Editor)?.player?.run {
            pause()
            save()
        }
    }

    companion object {
        private const val PROJECT_ID = "project_id"

        /** Shows the export of a project in the screen that is open already. */
        fun intent(context: Context, projectId: String?): Intent = Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(PROJECT_ID, projectId)
    }
}

@Composable
private fun App(model: AppModel) {
    val folderPicker = rememberLauncherForActivityResult(OpenDocumentTree()) { it?.let(model::import) }
    val mediaPicker = rememberLauncherForActivityResult(PickMultipleVisualMedia()) {
        if (it.isNotEmpty()) model.create(it)
    }
    val addPicker = rememberLauncherForActivityResult(PickMultipleVisualMedia()) {
        val screen = model.screen
        if (it.isNotEmpty() && screen is Screen.Editor) model.addMedia(screen.projectId, screen.player, it)
    }
    // No HDR in the list makes the phone give such videos in usual colors, which the app can decode.
    val request = PickVisualMediaRequest(PickVisualMedia.MediaCapabilities.Builder().build(), isOrderedSelection = true)
    BackHandler(model.screen != Screen.Projects, model::back)

    Box(Modifier.fillMaxSize().background(Palette.background)) {
        when (val screen = model.screen) {
            Screen.Projects -> model.projects?.let { projects ->
                ProjectsScreen(
                    projects,
                    model.importing,
                    model.problem,
                    onOpen = model::open,
                    onCreate = { mediaPicker.launch(request) },
                    onImport = { folderPicker.launch(null) },
                    onCancelImport = model::cancelImport,
                    onProblemSeen = model::forgetProblem,
                )
            }
            is Screen.Editor -> {
                EditorScreen(
                    screen.player,
                    screen.captions,
                    model.addedPercent,
                    Exports.of(screen.projectId),
                    onBack = model::back,
                    onAddMedia = { addPicker.launch(request) },
                    onExport = {
                        model.exportPage = if (Exports.of(screen.projectId) == null) ExportPage.Choice else ExportPage.Progress
                    },
                )
                ExportPages(model, screen)
            }
        }
    }
}
