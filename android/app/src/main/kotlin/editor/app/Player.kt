package editor.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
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
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json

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
class Player(context: Context, private val folder: File, private val cover: File) {
    class Picture(val frame: Long, val image: ImageBitmap)

    /** A finger holds an edge of this clip. */
    private class Trim(val clipId: String, val isStart: Boolean)

    /** Where the playhead stands. While a finger holds the start of a clip, `trimmed` is that clip as it was found. */
    private class Playhead(val at: Float, val trimmed: Clip? = null)

    /** What a finger holds: all it does to one item is one step of the history. */
    private enum class Control { Speed, Volume, Fades, Trim, Text }

    private data class Gesture(val control: Control, val itemId: String)

    private val scope = CoroutineScope(SupervisorJob() + thread)

    /** The same thread. Closing cancels the pictures on their way, but not the edits. */
    private val edits = CoroutineScope(SupervisorJob() + thread)
    private val publishing = Any()
    private var session: ProjectSession? = null
    private var pictures = emptyList<Bitmap>()
    private var drawn = 0
    private val focus = SoundFocus(context, onInterrupted = ::pause)
    private var playing: Job? = null
    private var resizing: Job? = null
    private var showing: Job? = null
    private var dragging: Job? = null
    private var dragged: Gesture? = null
    private var saving: Job? = null

    /** Whose step is the newest one of the history. Used on the thread of the player. */
    private var openGesture: Gesture? = null
    private var isEdited = false
    private val times = ArrayDeque<Duration>()
    private var trim: Trim? = null
    private var playhead by mutableStateOf(Playhead(0f))

    var info by mutableStateOf<ProjectInfo?>(null)
        private set
    var picture by mutableStateOf<Picture?>(null)
        private set
    var isPlaying by mutableStateOf(false)
        private set
    var hasFailed by mutableStateOf(false)
        private set

    /** A folder that has no project yet: the first files make it. */
    var isNew by mutableStateOf(false)
        private set
    private var isClosed = false

    val name get() = if (isNew) folder.name else info?.name.orEmpty()

    private var selectedId by mutableStateOf<String?>(null)
    val selected: Clip? get() = info?.clip(selectedId)

    /** Why the last thing the person did has no result. */
    @get:StringRes
    var problem by mutableStateOf<Int?>(null)

    /** How long the last frames took, for a debug build. */
    var speed by mutableStateOf("")
        private set

    /** Where the playhead is, in frames. A finger can hold it between two. */
    val position: Float get() = drawnPosition.coerceIn(0f, lastFrame.toFloat())

    /** The place of the timeline that is drawn under the playhead. */
    val drawnPosition: Float
        get() {
            val at = playhead.at.coerceIn(0f, lastFrame.toFloat())
            val found = playhead.trimmed ?: return at
            // What is after the start stays in its place on the screen, so the edge follows the finger.
            return playhead.at - (found.duration - (info?.clip(found.clipId) ?: found).duration)
        }
    val frame: Long get() = position.roundToLong().coerceIn(0, lastFrame)

    private val lastFrame get() = ((info?.frameCount ?: 0) - 1).coerceAtLeast(0)

    init {
        scope.launch {
            if (folder.isDirectory && folder.isWithoutProject) {
                isNew = true
                return@launch
            }
            // The cover is the first frame, so the screen is never empty while the project opens.
            BitmapFactory.decodeFile(cover.path)?.let { picture = Picture(0, it.asImageBitmap()) }
            openSession()
        }
    }

    private fun openSession() {
        runCatching { ProjectSession(folder) }
            .onSuccess {
                session = it
                info = it.info
            }
            .onFailure { hasFailed = true }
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
        trim = null
        playhead = Playhead(first.toFloat())
        isPlaying = true
        focus.take()
        playing = scope.launch {
            hasFailed = false
            val session = session ?: return@launch
            session.playSound(first, onFailed = { problem = R.string.no_sound }).use { sound ->
                var next = first
                while (next < info.frameCount && !hasFailed) {
                    show(next, playing = coroutineContext.job)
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
        // No later picture may come after the playhead has stopped.
        synchronized(publishing) { playing?.cancel() }
        isPlaying = false
        focus.leave()
        // One from before the play can still be on its way.
        showFrame()
    }

    fun seek(to: Float) {
        pause()
        val before = frame
        playhead = Playhead(to)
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
        edit {
            delete(clip)
            // What takes its place is shown, not the end of a video that got shorter.
            playhead = Playhead(clip.start.toFloat())
        }
    }

    /** Returns `false` when the project does not take them. */
    suspend fun insertAfterPlayhead(sources: List<Source>): Boolean {
        if (isNew) return start(sources)
        val inserting = edit {
            val before = info.clipAt(frame)
            insert(info.clips.indexOf(before) + 1, sources)
            // The person sees the first new clip.
            playhead = Playhead((before?.end ?: 0).toFloat())
        }
        // The copied files can be long, and the app can be in the background by now.
        save()
        return inserting.await()
    }

    /** Makes the project of a new folder out of its first files. */
    private suspend fun start(sources: List<Source>): Boolean = edits.async {
        // A project that came there meanwhile is never written over.
        val isMade = !isClosed && folder.isWithoutProject &&
            runCatching { NativeSession.create(folder.path, folder.name, Json.encodeToString(sources)) }.isSuccess
        if (isMade) {
            isNew = false
            openSession()
            isEdited = true
            save()
        }
        isMade
    }.await()

    /** The first frame of the video as it is now. */
    suspend fun cover(): ImageBitmap? = edits.async { session?.cover()?.asImageBitmap() }.await()

    /** The video as it is now, for an export. */
    suspend fun snapshot(): ProjectSession? =
        edits.async { runCatching { session?.snapshot() }.getOrNull() }.await()

    val canReorder get() = info.let { it != null && it.clips.size > 1 }

    fun canSplit(clip: Clip) = frame > clip.start && frame < clip.end

    fun undo() = goThroughHistory { undo() }

    fun redo() = goThroughHistory { redo() }

    /** Changes with each undo and redo: what is being typed is no longer what the video has. */
    var historySteps by mutableStateOf(0)
        private set

    private fun goThroughHistory(step: ProjectSession.() -> Unit) = edit {
        step()
        this@Player.info = info
        historySteps++
    }

    /** What to listen to for the captions, as Rust wrote it. `null` when nothing in the video sounds. */
    suspend fun heardParts(): String? = edits.async { session?.heardParts()?.takeIf { it != "[]" } }.await()

    /** `false` when nothing was heard: then the old captions stay. */
    suspend fun putCaptions(listening: Listening): Boolean {
        var isPut = false
        val putting = edit { isPut = putCaptions(listening) }
        // The caller frees `listening` after this, so a cancel must wait for the edit too.
        withContext(NonCancellable) { putting.await() }
        return isPut
    }

    /** The phrase at the playhead: the one that is there, else a new one. */
    suspend fun writeCaption(text: String): String? {
        info?.captionAt(frame)?.let { return it.captionId }
        var captionId: String? = null
        val at = frame
        edit { captionId = addCaption(at, text) }.await()
        return captionId
    }

    /** All that is typed until the next `startDrag` is one step of the history. */
    fun typeCaption(captionId: String, text: String) =
        drag(Gesture(Control.Text, captionId)) { isSameDrag -> typeCaption(captionId, text, isSameDrag) }

    /**
     * Deletes a phrase that was erased at `step` of the history, in one step with the letters before the last one.
     * An undo or a redo after that has its own words.
     */
    fun deleteErased(captionId: String, step: Int) = drag(Gesture(Control.Text, captionId)) { isSameDrag ->
        if (historySteps == step) deleteCaption(captionId, isSameDrag)
    }

    fun markWord(captionId: String, index: Int) = edit { markWord(captionId, index) }

    fun findKeyWords() = edit { if (!findKeyWords()) problem = R.string.no_new_key_words }

    fun setCaptionStyle(style: CaptionStyle) = edit { setCaptionStyle(style) }

    fun setMuted(clip: Clip, isMuted: Boolean) = edit { setMuted(clip, isMuted) }

    fun setDenoised(clip: Clip, isDenoised: Boolean) = edit { setDenoised(clip, isDenoised) }

    /** What the sliders and `trimBy` do until the next `startDrag` is one step of the history. */
    fun startDrag() {
        pause()
        // The last step of the drag before this one still counts.
        dragging = null
        edits.launch { openGesture = null }
    }

    fun setSpeed(clip: Clip, percent: Int) = drag(Gesture(Control.Speed, clip.clipId)) { isSameDrag ->
        setSpeed(clip, percent, isSameDrag)
        // A faster clip can end before the playhead.
        this@Player.info = info
        keepInside(clip.clipId)
    }

    fun setVolume(clip: Clip, percent: Int) =
        drag(Gesture(Control.Volume, clip.clipId)) { isSameDrag -> setVolume(clip, percent, isSameDrag) }

    fun setFades(clip: Clip, fadeIn: Long, fadeOut: Long) =
        drag(Gesture(Control.Fades, clip.clipId)) { isSameDrag -> setFades(clip, fadeIn, fadeOut, isSameDrag) }

    /** A finger takes an edge of the selected clip. */
    fun startTrim(isStart: Boolean) {
        val clip = selected ?: return
        startDrag()
        trim = Trim(clip.clipId, isStart)
        if (isStart) edits.launch { playhead = Playhead(position, info?.clip(clip.clipId)) }
    }

    /** Moves the edge by so many frames from where the finger found it, and shows the frame there. */
    fun trimBy(frames: Long) {
        val held = trim ?: return
        val edge = { info?.clip(held.clipId)?.let { if (held.isStart) it.start else it.end - 1 } ?: frame }
        drag(Gesture(Control.Trim, held.clipId), edge) { isSameDrag ->
            trim(held.clipId, held.isStart, frames, isSameDrag)
        }
    }

    fun endTrim() {
        letGo()
        showFrame()
    }

    /** The finger can still be down, but it moves the edge no more. */
    private fun letGo() {
        val held = trim ?: return
        trim = null
        // After the last step, which can still wait for the thread.
        edits.launch { keepInside(held.clipId) }
    }

    private fun keepInside(clipId: String) {
        playhead = Playhead(info?.clip(clipId)?.let { position.coerceIn(it) } ?: position)
    }

    /** Writes the edits made so far, without a wait for more of them. */
    fun save() {
        edits.launch {
            write()
            saveCover()
        }
    }

    /** `onClosed` runs on the thread of the player, after the last edit went to the disk or could not. */
    fun close(onClosed: (isSaved: Boolean) -> Unit) {
        pause()
        scope.cancel()
        edits.launch {
            // The writer keeps what it could not write, so the next save tries again.
            val isSaved = runCatching { NativeSession.save() }.isSuccess
            session?.use { saveCover() }
            session = null
            isClosed = true
            onClosed(isSaved)
        }
    }

    /** The result is `false` when the project refused the change. */
    private fun edit(change: ProjectSession.() -> Unit): Deferred<Boolean> {
        pause()
        letGo()
        dragging = null
        val editing = edits.async {
            // A step of a drag replaces the newest step of the history, which is this edit now.
            openGesture = null
            perform(change)
        }
        showFrame()
        return editing
    }

    /** Only the newest step counts, so a slow phone leaves out those the finger has already passed. */
    private fun drag(
        gesture: Gesture,
        shown: () -> Long = { frame },
        change: ProjectSession.(isSameDrag: Boolean) -> Unit,
    ) {
        if (dragged == gesture) dragging?.cancel()
        dragged = gesture
        dragging = edits.launch {
            if (perform { change(openGesture == gesture) }) openGesture = gesture
        }
        showFrame(shown)
    }

    private fun perform(change: ProjectSession.() -> Unit): Boolean {
        val session = session ?: return false
        val isDone = runCatching { session.change() }.onFailure { problem = R.string.edit_refused }.isSuccess
        info = session.info
        isEdited = true
        saving?.cancel()
        saving = scope.launch(Dispatchers.IO) {
            delay(SAVE_DELAY)
            write()
        }
        return isDone
    }

    private fun write() {
        runCatching { NativeSession.save() }.onFailure { problem = R.string.not_saved }
    }

    private fun saveCover() {
        if (isEdited) runCatching { session?.saveCover(cover) }
    }

    private fun showFrame(shown: () -> Long = { frame }) {
        showing?.cancel()
        showing = scope.launch { show(shown()) }
    }

    /** While `playing` goes on, the playhead moves with the pictures. */
    private fun show(frame: Long, playing: Job? = null) {
        val session = session ?: return
        if (session.info.frameCount == 0L || pictures.isEmpty()) return

        drawn = (drawn + 1) % PICTURES
        val bitmap = pictures[drawn]
        val time = measureTime { hasFailed = runCatching { session.draw(frame, bitmap) }.isFailure }
        if (hasFailed) return
        synchronized(publishing) {
            if (playing?.isActive == false) return
            picture = Picture(frame, bitmap.asImageBitmap())
            if (playing != null) playhead = Playhead(frame.toFloat())
        }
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

    private companion object {
        /** One for all projects: a project that is opened again waits until its last edits are written. */
        val thread = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
    }
}
