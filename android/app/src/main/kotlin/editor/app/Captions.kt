package editor.app

import android.content.Context
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

private val PROGRESS_STEP = 100.milliseconds

@Serializable
data class SpeechProgress(
    @SerialName("done_micros") val doneMicros: Long,
    @SerialName("total_micros") val totalMicros: Long,
    /** What was heard last. */
    val text: String,
)

/** One pass over the speech of a video, in Rust. */
class Listening : Closeable {
    private val handle = NativeSession.openListening()

    val progress get() = Json.decodeFromString<SpeechProgress>(NativeSession.listeningProgress(handle))

    /** Slow. Fails when it is cancelled. */
    fun listen(parts: String, model: File, language: SpeechLanguage, cacheFolder: File) =
        NativeSession.listen(handle, parts, model.path, language.code, Locale.getDefault().language, cacheFolder.path)

    fun cancel() = NativeSession.cancelListening(handle)

    fun putInto(session: Long) = NativeSession.putCaptions(session, handle)

    override fun close() = NativeSession.closeListening(handle)
}

/** The languages of the desktop. Each one is written in itself, so it is found in any language of the phone. */
enum class SpeechLanguage(val code: String, val title: String?) {
    Detected("", null),
    Russian("ru", "Русский"),
    Ukrainian("uk", "Українська"),
    Belarusian("be", "Беларуская"),
    English("en", "English"),
}

sealed interface SpeechWork {
    data object None : SpeechWork

    data class Downloading(val bytes: Long, val size: Long) : SpeechWork

    data class Hearing(val progress: SpeechProgress) : SpeechWork

    /** Done, but there is no speech. */
    data object Silent : SpeechWork

    class Failed(@param:StringRes val reason: Int) : SpeechWork
}

sealed interface CaptionsPage {
    data object Main : CaptionsPage

    data object Languages : CaptionsPage

    data class Phrase(val captionId: String) : CaptionsPage
}

enum class CaptionsTab(@param:StringRes val title: Int) { Style(R.string.style), Text(R.string.text) }

/** The panel of captions and the work it started. Lives as long as the open project. */
class Captions(private val context: Context, private val player: Player) : Closeable {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var job: Job? = null

    /** Where the history was when the phrase on the page lost its last letter. */
    private var erasedAt: Int? = null

    var isOpen by mutableStateOf(false)
        private set
    var page by mutableStateOf<CaptionsPage>(CaptionsPage.Main)
        private set
    var tab by mutableStateOf(CaptionsTab.Style)
    var language by mutableStateOf(SpeechLanguage.Detected)
        private set
    var work by mutableStateOf<SpeechWork>(SpeechWork.None)
        private set

    /** `null` until the phone has looked. */
    var model by mutableStateOf<SpeechModel?>(null)
        private set
    var hasModel by mutableStateOf(false)
        private set

    fun open() {
        isOpen = true
        page = CaptionsPage.Main
        if (model == null) {
            scope.launch { withContext(Dispatchers.IO) { SpeechModel.forThisPhone().also(::show) } }
        }
    }

    private fun show(model: SpeechModel) {
        hasModel = model.installed(context) != null
        this.model = model
    }

    fun hide() {
        leavePhrase()
        isOpen = false
    }

    fun back() {
        if (page == CaptionsPage.Main) return hide()
        leavePhrase()
        page = CaptionsPage.Main
    }

    fun chooseLanguage() {
        page = CaptionsPage.Languages
    }

    fun choose(language: SpeechLanguage) {
        this.language = language
        if (work == SpeechWork.Silent) work = SpeechWork.None
        page = CaptionsPage.Main
    }

    fun edit(caption: Caption) {
        player.seek(caption.start.toFloat())
        page = CaptionsPage.Phrase(caption.captionId)
    }

    /** A phrase by hand, at the playhead. */
    fun write() {
        scope.launch {
            val captionId = player.writeCaption(context.getString(R.string.new_phrase)) ?: return@launch
            work = SpeechWork.None
            tab = CaptionsTab.Text
            page = CaptionsPage.Phrase(captionId)
        }
    }

    /** A phrase whose words are all erased is gone. */
    private fun leavePhrase() {
        val captionId = (page as? CaptionsPage.Phrase)?.captionId ?: return
        erasedAt?.let { player.deleteErased(captionId, it) }
        erasedAt = null
    }

    fun type(captionId: String, text: String) {
        // The project keeps no empty phrase.
        erasedAt = if (text.isBlank()) player.historySteps else null
        if (erasedAt == null) player.typeCaption(captionId, text)
    }

    /** Hears the video and puts captions into it. Downloads the model the first time. */
    fun create() {
        val model = model ?: return
        val previous = job
        work = if (hasModel) SpeechWork.Hearing(SpeechProgress(0, 0, "")) else SpeechWork.Downloading(0, model.size)
        job = scope.launch {
            // A cancelled one can still be winding down.
            previous?.join()
            val parts = player.heardParts()
            if (parts == null) {
                work = SpeechWork.Failed(R.string.nothing_to_hear)
                return@launch
            }
            val file = model.installed(context) ?: download(model) ?: return@launch
            hear(parts, file)
        }
    }

    private suspend fun download(model: SpeechModel): File? {
        val done = AtomicLong()
        return try {
            watched({ SpeechWork.Downloading(done.get(), model.size) }) {
                model.download(context) {
                    ensureActive()
                    done.set(it)
                }
            }.also { hasModel = true }
        } catch (_: IOException) {
            work = SpeechWork.Failed(R.string.model_not_downloaded)
            null
        }
    }

    private suspend fun hear(parts: String, model: File) = Listening().use { listening ->
        try {
            watched({ SpeechWork.Hearing(listening.progress) }, onStop = listening::cancel) {
                listening.listen(parts, model, language, File(context.cacheDir, "speech"))
            }
            work = if (player.putCaptions(listening)) SpeechWork.None else SpeechWork.Silent
        } catch (_: RuntimeException) {
            // A cancellation comes here too.
            currentCoroutineContext().ensureActive()
            work = SpeechWork.Failed(R.string.speech_failed)
        }
    }

    /** Runs slow work and shows how far it is. `onStop` ends it when the coroutine is cancelled. */
    private suspend fun <T> watched(
        progress: () -> SpeechWork,
        onStop: () -> Unit = {},
        run: suspend CoroutineScope.() -> T,
    ): T = coroutineScope {
        val running = async(Dispatchers.IO, block = run)
        try {
            while (running.isActive) {
                work = progress()
                delay(PROGRESS_STEP)
            }
        } finally {
            onStop()
        }
        running.await()
    }

    fun cancel() {
        job?.cancel()
        work = SpeechWork.None
    }

    override fun close() {
        hide()
        scope.cancel()
    }
}
