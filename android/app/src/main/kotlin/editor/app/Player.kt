package editor.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.util.concurrent.Executors
import kotlin.math.roundToLong
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.measureTime
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** One on the screen, one on its way there, one being drawn. */
private const val PICTURES = 3
private const val MEASURED_FRAMES = 90
private const val P95 = 0.95

/** Between two looks at the clock of the sound. */
private val CLOCK_STEP = 1.milliseconds
private val LONGEST_CLOCK_WAIT = 10.milliseconds

/** Edits that follow each other quickly are written once. */
private val SAVE_DELAY = 500.milliseconds

/** Shows, plays and edits the video of a project. Everything slow runs on its own thread. */
class Player(context: Context, folder: File, private val cover: File) {
    class Picture(val frame: Long, val image: ImageBitmap)

    /** A finger holds an edge of this clip. The clip is as the finger found it. */
    private class Trim(val clip: Clip, val isStart: Boolean)

    private val thread = Executors.newSingleThreadExecutor()
    private val scope = CoroutineScope(SupervisorJob() + thread.asCoroutineDispatcher())
    private var session: ProjectSession? = null
    private var pictures = emptyList<Bitmap>()
    private var drawn = 0
    private val focus = SoundFocus(context, onInterrupted = ::pause)
    private var playing: Job? = null
    private var resizing: Job? = null
    private var showing: Job? = null
    private var dragging: Job? = null
    private var saving: Job? = null
    private var isDragOpen = false
    private var isEdited = false
    private val times = ArrayDeque<Duration>()
    private var pausedAt by mutableFloatStateOf(0f)
    private var trim by mutableStateOf<Trim?>(null)

    var info by mutableStateOf<ProjectInfo?>(null)
        private set
    var picture by mutableStateOf<Picture?>(null)
        private set
    var isPlaying by mutableStateOf(false)
        private set
    var hasFailed by mutableStateOf(false)
        private set

    private var selectedId by mutableStateOf<String?>(null)
    val selected: Clip? get() = info?.clip(selectedId)

    /** Why the last thing the person did has no result. */
    @get:StringRes
    var problem by mutableStateOf<Int?>(null)

    /** How long the last frames took, for a debug build. */
    var speed by mutableStateOf("")
        private set

    /** Where the playhead is, in frames. A finger can hold it between two. */
    val position: Float
        get() {
            if (isPlaying) return (picture?.frame ?: 0).toFloat()
            val held = trim?.takeIf { it.isStart } ?: return pausedAt.coerceIn(0f, lastFrame.toFloat())
            // What is after the start stays in its place on the screen, so the edge follows the finger.
            return pausedAt - (held.clip.duration - (selected?.duration ?: held.clip.duration))
        }
    val frame: Long get() = position.roundToLong().coerceIn(0, lastFrame)

    private val lastFrame get() = ((info?.frameCount ?: 0) - 1).coerceAtLeast(0)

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
            show(frame)
        }
    }

    fun play() {
        val info = info ?: return
        if (isPlaying || info.frameCount == 0L) return
        val first = if (frame >= lastFrame) 0 else frame
        showing?.cancel()
        isPlaying = true
        focus.take()
        playing = scope.launch {
            hasFailed = false
            val session = session ?: return@launch
            session.playSound(first, onFailed = { problem = R.string.no_sound }).use { sound ->
                var next = first
                while (next < info.frameCount && !hasFailed) {
                    show(next)
                    // A pause that came during a slow frame must not end the next play.
                    ensureActive()
                    // A slow phone leaves frames out and keeps the time.
                    next = maxOf(next + 1, first + info.framesIn(sound.elapsed))
                    val due = info.timeOf(next - first)
                    // The sound can start late, so its clock is looked at again.
                    while (sound.elapsed < due) delay((due - sound.elapsed).coerceIn(CLOCK_STEP, LONGEST_CLOCK_WAIT))
                }
            }
            withContext(Dispatchers.Main) { pause() }
        }
    }

    fun pause() {
        if (!isPlaying) return
        playing?.cancel()
        pausedAt = position
        isPlaying = false
        focus.leave()
    }

    fun seek(to: Float) {
        pause()
        val before = frame
        pausedAt = to
        if (frame != before) showFrame()
    }

    /** The playhead goes into the clip, so the tools always work on what is shown. */
    fun select(clip: Clip?) {
        selectedId = clip?.clipId
        if (clip != null) seekInto(clip)
    }

    private fun seekInto(clip: Clip) = seek(position.coerceIn(clip))

    fun split(clip: Clip) {
        val at = frame - clip.start
        edit { split(clip, at) }
    }

    fun move(clip: Clip, toIndex: Int) = edit { move(clip, toIndex) }

    fun delete(clip: Clip) {
        selectedId = null
        edit { delete(clip) }
    }

    fun insertAfterPlayhead(sources: List<Source>) {
        val clips = info?.clips.orEmpty()
        val before = info?.clipAt(frame)
        edit { insert(clips.indexOf(before) + 1, sources) }
        // The person sees the first new clip.
        pausedAt = (before?.end ?: 0).toFloat()
    }

    fun undo() = edit { undo() }

    fun redo() = edit { redo() }

    fun setMuted(clip: Clip, isMuted: Boolean) = edit { setMuted(clip, isMuted) }

    fun setDenoised(clip: Clip, isDenoised: Boolean) = edit { setDenoised(clip, isDenoised) }

    /** What the sliders and `trimBy` do until the next `startDrag` is one step of the history. */
    fun startDrag() {
        pause()
        scope.launch { isDragOpen = false }
    }

    fun setSpeed(clip: Clip, percent: Int) = drag({ isSameDrag -> setSpeed(clip, percent, isSameDrag) }) {
        // A faster clip can end before the playhead.
        withContext(Dispatchers.Main) { selected?.let { pausedAt = position.coerceIn(it) } }
        frame
    }

    fun setVolume(clip: Clip, percent: Int) = drag({ isSameDrag -> setVolume(clip, percent, isSameDrag) }) { frame }

    fun setFades(clip: Clip, fadeIn: Long, fadeOut: Long) =
        drag({ isSameDrag -> setFades(clip, fadeIn, fadeOut, isSameDrag) }) { frame }

    /** A finger takes an edge of the selected clip. */
    fun startTrim(isStart: Boolean) {
        val clip = selected ?: return
        startDrag()
        trim = Trim(clip, isStart)
    }

    /** Moves the edge by so many frames from where the finger found it, and shows the frame there. */
    fun trimBy(frames: Long) {
        val held = trim ?: return
        drag({ isSameDrag -> trim(held.clip.clipId, held.isStart, frames, isSameDrag) }) {
            selected?.let { if (held.isStart) it.start else it.end - 1 } ?: frame
        }
    }

    fun endTrim() {
        // After the last step, which can still wait for the thread.
        scope.launch {
            withContext(Dispatchers.Main) {
                pausedAt = position
                trim = null
                selected?.let { pausedAt = position.coerceIn(it) }
                showFrame()
            }
        }
    }

    /** Does not wait for more edits. */
    fun save() = save(Duration.ZERO)

    /** `onClosed` runs on the thread of the player when all is on the disk. */
    fun close(onClosed: () -> Unit) {
        pause()
        scope.cancel()
        thread.execute {
            // The writer keeps what it could not write, so the next save tries again.
            runCatching { NativeSession.save() }
            session?.use { if (isEdited) runCatching { it.saveCover(cover) } }
            onClosed()
        }
        thread.shutdown()
    }

    private fun edit(change: ProjectSession.() -> Unit) {
        pause()
        scope.launch {
            val session = session ?: return@launch
            runCatching { session.change() }.onFailure { problem = R.string.edit_refused }
            finishEdit(session)
            show(frame)
        }
    }

    /** Only the newest step counts, so a slow phone leaves out those the finger has already passed. */
    private fun drag(change: ProjectSession.(isSameDrag: Boolean) -> Unit, shownAfter: suspend () -> Long) {
        dragging?.cancel()
        dragging = scope.launch {
            val session = session ?: return@launch
            runCatching { session.change(isDragOpen) }.onFailure { problem = R.string.edit_refused }
            isDragOpen = true
            finishEdit(session)
            show(shownAfter())
        }
    }

    private fun finishEdit(session: ProjectSession) {
        info = session.info
        isEdited = true
        save(SAVE_DELAY)
    }

    private fun save(delay: Duration) {
        saving?.cancel()
        saving = scope.launch(Dispatchers.IO) {
            delay(delay)
            runCatching { NativeSession.save() }.onFailure { problem = R.string.not_saved }
        }
    }

    private fun showFrame() {
        showing?.cancel()
        showing = scope.launch { show(frame) }
    }

    private fun show(frame: Long) {
        val session = session ?: return
        if (session.info.frameCount == 0L || pictures.isEmpty()) return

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

    private fun Float.coerceIn(clip: Clip) = coerceIn(clip.start.toFloat(), (clip.end - 1).toFloat())

    private fun ProjectInfo.framesIn(time: Duration): Long =
        time.inWholeMicroseconds * frameRate.numerator / (1.seconds.inWholeMicroseconds * frameRate.denominator)

    private fun ProjectInfo.timeOf(frames: Long): Duration =
        1.seconds * (frames.toDouble() * frameRate.denominator / frameRate.numerator)
}
