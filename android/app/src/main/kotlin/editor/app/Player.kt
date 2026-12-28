package editor.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.util.concurrent.Executors
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlin.time.measureTime
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch

/** One on the screen, one on its way there, one being drawn. */
private const val PICTURES = 3
private const val MEASURED_FRAMES = 90
private const val P95 = 0.95

/** Shows the video of a project, without sound so far. Everything slow runs on its own thread. */
class Player(folder: File, cover: File) {
    class Picture(val frame: Long, val image: ImageBitmap)

    private val thread = Executors.newSingleThreadExecutor()
    private val scope = CoroutineScope(SupervisorJob() + thread.asCoroutineDispatcher())
    private var session: ProjectSession? = null
    private var pictures = emptyList<Bitmap>()
    private var drawn = 0
    private var playing: Job? = null
    private var resizing: Job? = null
    private val times = ArrayDeque<Duration>()

    var info by mutableStateOf<ProjectInfo?>(null)
        private set
    var picture by mutableStateOf<Picture?>(null)
        private set
    var isPlaying by mutableStateOf(false)
        private set
    var hasFailed by mutableStateOf(false)
        private set

    /** How long the last frames took, for a debug build. */
    var speed by mutableStateOf("")
        private set

    init {
        scope.launch {
            // The cover is the first frame, so the screen is never empty while the project opens.
            BitmapFactory.decodeFile(cover.path)?.let { picture = Picture(0, it.asImageBitmap()) }
            runCatching { ProjectSession(folder) }
                .onSuccess {
                    session = it
                    info = it.info
                }
                .onFailure { hasFailed = true }
        }
    }

    /** The size of the video on the screen in pixels. */
    fun resize(width: Int, height: Int) {
        resizing?.cancel()
        resizing = scope.launch {
            if (pictures.firstOrNull()?.let { it.width == width && it.height == height } == true) return@launch
            pictures = List(PICTURES) { Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888) }
            show(picture?.frame ?: 0)
        }
    }

    fun play() {
        val info = info ?: return
        if (isPlaying) return
        isPlaying = true
        playing = scope.launch {
            hasFailed = false
            val shown = picture?.frame ?: 0
            val first = if (shown >= info.frameCount - 1) 0 else shown
            val started = TimeSource.Monotonic.markNow()
            var next = first
            while (next < info.frameCount && !hasFailed) {
                show(next)
                // A pause that came during a slow frame must not end the next play.
                ensureActive()
                // A slow phone leaves frames out and keeps the time.
                next = maxOf(next + 1, first + info.framesIn(started.elapsedNow()))
                delay(info.timeOf(next - first) - started.elapsedNow())
            }
            isPlaying = false
        }
    }

    fun pause() {
        playing?.cancel()
        isPlaying = false
    }

    fun close() {
        scope.cancel()
        thread.execute { session?.close() }
        thread.shutdown()
    }

    private fun show(frame: Long) {
        val session = session ?: return
        val info = info ?: return
        if (info.frameCount == 0L || pictures.isEmpty()) return

        drawn = (drawn + 1) % PICTURES
        val bitmap = pictures[drawn]
        val time = measureTime { hasFailed = runCatching { session.draw(frame, bitmap) }.isFailure }
        if (hasFailed) return
        picture = Picture(frame, bitmap.asImageBitmap())
        if (BuildConfig.DEBUG) measure(time)
    }

    private fun measure(time: Duration) {
        times.addLast(time)
        if (times.size > MEASURED_FRAMES) times.removeFirst()
        val sorted = times.sorted()
        val (median, slow) = listOf(sorted[sorted.size / 2], sorted[(sorted.size * P95).toInt()])
        speed = "${median.inWholeMilliseconds} / ${slow.inWholeMilliseconds} ms"
    }

    private fun ProjectInfo.framesIn(time: Duration): Long =
        time.inWholeMicroseconds * frameRate.numerator / (1.seconds.inWholeMicroseconds * frameRate.denominator)

    private fun ProjectInfo.timeOf(frames: Long): Duration =
        1.seconds * (frames.toDouble() * frameRate.denominator / frameRate.numerator)
}
