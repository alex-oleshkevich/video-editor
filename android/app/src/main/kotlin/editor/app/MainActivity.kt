package editor.app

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
import androidx.compose.ui.res.stringResource

class MainActivity : ComponentActivity() {
    private val model: AppModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val bar = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(bar, bar)
        setContent {
            EditorTheme { App(model) }
        }
    }

    override fun onStop() {
        super.onStop()
        if (isChangingConfigurations) return
        (model.screen as? Screen.Editor)?.player?.run {
            pause()
            save()
        }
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
                    model.problem?.let { stringResource(it) },
                    onOpen = model::open,
                    onCreate = { mediaPicker.launch(request) },
                    onImport = { folderPicker.launch(null) },
                    onCancelImport = model::cancelImport,
                    onProblemSeen = model::forgetProblem,
                )
            }
            is Screen.Editor -> EditorScreen(
                screen.player,
                model.addedPercent,
                onBack = model::back,
                onAddMedia = { addPicker.launch(request) },
            )
        }
    }
}
