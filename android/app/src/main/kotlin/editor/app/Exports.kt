package editor.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import java.util.concurrent.Executors
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val WHOLE = 100L

/** The first frames take longer than the others, so a guess from them would be wrong. */
private val FIRST_GUESS_AFTER = 3.seconds

/** Less than this after a failure means that the phone is full. */
private const val FULL_BELOW_BYTES = 20_000_000L

private class StoppedByPhone : CancellationException("the phone ended the export")

/** One file to make: `name` is that of the platform, with a number when it takes the video in parts. */
data class ExportFile(val name: String, val part: Part)

data class FinishedFile(val name: String, val uri: Uri, val bytes: Long)

enum class ExportFailure { NoSpace, UndrawnFrame, Stopped }

sealed interface ExportState {
    data object Waiting : ExportState

    /** The files before `fileIndex` are finished. */
    data class Running(val fileIndex: Int, val percent: Int, val left: Duration?) : ExportState

    data class Done(val files: List<FinishedFile>) : ExportState

    /** `time` is how much of the video was written, as the person reads it. */
    data class Failed(val failure: ExportFailure, val time: String) : ExportState
}

/** The videos to make from a project as it was when the person asked for them. */
class Export(
    val projectId: String,
    val picture: ImageBitmap?,
    val files: List<ExportFile>,
    val session: ProjectSession,
) {
    val name = session.info.name
    var state by mutableStateOf<ExportState>(ExportState.Waiting)
    var job: Job? = null

    val isActive get() = state is ExportState.Waiting || state is ExportState.Running

    /** Of all the files together. A part made before is only copied, so it adds nothing. */
    val percent: Int
        get() {
            val running = state as? ExportState.Running ?: return 0
            val lengths = files.mapIndexed { index, file ->
                val isCopy = files.take(index).any { it.part == file.part }
                if (isCopy) 0 else file.part.end - file.part.start
            }
            val done = lengths.take(running.fileIndex).sum() * WHOLE + lengths[running.fileIndex] * running.percent
            return (done / lengths.sum()).toInt()
        }
}

/** The exports of all projects, one after another. They outlive the screen; `ExportService` keeps the app alive. */
object Exports {
    private val scope =
        CoroutineScope(SupervisorJob() + Executors.newSingleThreadExecutor().asCoroutineDispatcher())
    private val exports = mutableStateListOf<Export>()

    /** The person looks at the app, so no notification has to tell that a video is ready. */
    var isOnScreen = false

    val current: Export? get() = exports.find { it.isActive }

    fun of(projectId: String): Export? = exports.find { it.projectId == projectId }

    fun start(context: Context, export: Export) {
        of(export.projectId)?.let(::remove)
        exports += export
        context.startForegroundService(Intent(context, ExportService::class.java))
        export.job = scope.launch { run(context, export) }.apply { invokeOnCompletion { export.session.close() } }
    }

    /** Ends an export, or forgets a finished one. */
    fun remove(export: Export) {
        export.job?.cancel()
        exports -= export
    }

    /** The phone lets no app work without an end. */
    fun stopAll() {
        for (export in exports) {
            export.job?.cancel(StoppedByPhone())
            // One that has not begun cannot tell it itself.
            if (export.state == ExportState.Waiting) export.state = export.failed(ExportFailure.Stopped)
        }
    }

    private suspend fun run(context: Context, export: Export) {
        val gallery = Gallery(context)
        val state = try {
            ExportState.Done(write(gallery, export))
        } catch (_: StoppedByPhone) {
            export.failed(ExportFailure.Stopped)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            val failure = when {
                gallery.freeBytes < FULL_BELOW_BYTES -> ExportFailure.NoSpace
                error is UndrawnFrame -> ExportFailure.UndrawnFrame
                else -> ExportFailure.Stopped
            }
            export.failed(failure)
        }
        withContext(NonCancellable + Dispatchers.Main) {
            export.state = state
            if (!isOnScreen) ExportService.tellResult(context, export)
        }
    }

    private suspend fun write(gallery: Gallery, export: Export): List<FinishedFile> {
        val job = checkNotNull(currentCoroutineContext()[Job])
        val finished = mutableMapOf<Part, Uri>()
        return export.files.mapIndexed { index, file ->
            export.state = ExportState.Running(index, percent = 0, left = null)
            val uri = gallery.save("${export.name} ${file.name}") { output ->
                val same = finished[file.part]
                if (same != null) {
                    gallery.copy(same, output, onChunk = { job.ensureActive() })
                } else {
                    val started = TimeSource.Monotonic.markNow()
                    val frames = file.part.end - file.part.start
                    VideoWriter(export.session, file.part, output.fileDescriptor).use { writer ->
                        writer.write { done ->
                            job.ensureActive()
                            val elapsed = started.elapsedNow()
                            val left = if (elapsed < FIRST_GUESS_AFTER) null else elapsed * ((frames - done).toDouble() / done)
                            export.state = ExportState.Running(index, (done * WHOLE / frames).toInt(), left)
                        }
                    }
                }
                // The end of a file takes time too, and the gallery shows it after this.
                job.ensureActive()
            }
            finished[file.part] = uri
            FinishedFile(file.name, uri, gallery.bytes(uri))
        }
    }

    private fun Export.failed(failure: ExportFailure): ExportState {
        val running = state as? ExportState.Running
        val written = running?.let { (files[it.fileIndex].part.end - files[it.fileIndex].part.start) * it.percent / WHOLE }
        return ExportState.Failed(failure, session.info.clock(written ?: 0))
    }
}
