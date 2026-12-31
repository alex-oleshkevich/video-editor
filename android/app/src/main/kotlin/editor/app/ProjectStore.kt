package editor.app

import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Size
import android.webkit.MimeTypeMap
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

const val PROJECT_FILE = "project.json"
private const val COPY_BUFFER_BYTES = 1 shl 20
private const val PICTURE_SIDE = 512
private const val PERCENT = 100L

/** The same limit as in `crates/core/src/storage.rs`. */
private const val MAX_PROJECT_BYTES = 64L * 1024 * 1024

data class ProjectCard(val projectId: String, val name: String, val changedAt: Long, val cover: File)

/** A project on its way into the app. The picture is there as soon as the phone has one. */
data class ImportedProject(val name: String, val picture: Bitmap?, val percent: Int)

class FolderNotOnPhone : IOException("the folder is not on the phone")

class UnreadableFolder : IOException("the folder cannot be read")

class UnreadableProject(cause: Exception? = null) : IOException(cause)

class UnreadableFile(cause: Exception? = null) : IOException(cause)

/** The projects inside the app, and the folders of the phone that the person opened. */
class ProjectStore(private val context: Context) {
    private val projects = File(context.filesDir, "projects")
    private val covers = File(context.filesDir, "covers")

    /** The id of a project to the path of its folder. */
    private val opened = context.getSharedPreferences("folders", Context.MODE_PRIVATE)
    private val json = Json { ignoreUnknownKeys = true }

    @Serializable
    private class ProjectFile(val name: String)

    private class Picked(val uri: Uri, val name: String, val extension: String, val isImage: Boolean, val bytes: Long)

    fun folder(projectId: String) = opened.getString(projectId, null)?.let(::File) ?: File(projects, projectId)

    fun cover(projectId: String) = File(covers, projectId)

    /** The newest first. A folder that is gone, or has no project yet, is not in the list. */
    fun list(): List<ProjectCard> {
        val own = projects.listFiles().orEmpty().map { it.name }
        return (own + opened.all.keys)
            .mapNotNull { projectId ->
                val folder = folder(projectId)
                val name = runCatching { read(folder).name }.getOrNull()
                name?.let { ProjectCard(projectId, it, File(folder, PROJECT_FILE).lastModified(), cover(projectId)) }
            }
            .sortedByDescending { it.changedAt }
    }

    /** Takes a folder of the phone as a project and returns its id. One without a project stays untouched. */
    fun openFolder(tree: Uri): String {
        val folder = context.folderOf(tree) ?: throw FolderNotOnPhone()
        if (!folder.isDirectory || !folder.canRead()) throw UnreadableFolder()
        // The same folder is the same project.
        val projectId = UUID.nameUUIDFromBytes(folder.path.toByteArray()).toString()
        if (!folder.isWithoutProject) saveCover(folder, projectId)
        opened.edit().putString(projectId, folder.path).apply()
        return projectId
    }

    /** Makes a project of videos and photos, in their order, and returns its id. The originals are only read. */
    suspend fun create(name: String, uris: List<Uri>, onProgress: (ImportedProject) -> Unit): String = add { copy ->
        var progress = ImportedProject(name, picture = null, percent = 0)
        onProgress(progress)
        progress = progress.copy(picture = thumbnail(uris.first()))
        copySources(uris, copy, onPercent = { onProgress(progress.copy(percent = it)) }) { sources ->
            NativeSession.create(copy.path, name, Json.encodeToString(sources))
        }
    }

    /**
     * Copies videos and photos into a project folder for `use`. A failure, also there, or a cancel before it leaves
     * none of them.
     */
    suspend fun copySources(
        uris: List<Uri>,
        folder: File,
        onPercent: (Int) -> Unit,
        use: suspend (List<Source>) -> Unit,
    ) {
        val copies = mutableListOf<File>()
        val sourcesFolder = File(folder, "sources")
        val isNewSources = !sourcesFolder.exists()
        try {
            val picked = uris.map(::describe)
            val total = picked.sumOf { it.bytes }.coerceAtLeast(1)
            var copied = 0L
            val sources = picked.map { file ->
                val target = "sources/${UUID.randomUUID()}.${file.extension}"
                val path = File(folder, target).also(copies::add)
                copy(file.uri, path) { bytes ->
                    copied += bytes
                    onPercent((copied * PERCENT / total).coerceAtMost(PERCENT).toInt())
                }
                measure(path, target, file)
            }
            currentCoroutineContext().ensureActive()
            // The files belong to the project from here on, so a cancel must not come back as a failure.
            withContext(NonCancellable) { use(sources) }
        } catch (error: Exception) {
            copies.forEach { it.delete() }
            // Only an empty one goes.
            if (isNewSources) sourcesFolder.delete()
            // The app that gives the files can throw anything.
            throw if (error is RuntimeException && error !is CancellationException) IOException(error) else error
        }
    }

    private fun measure(path: File, target: String, file: Picked): Source = try {
        if (file.isImage) measureImage(path, target, file.name) else measureVideo(path, target, file.name)
    } catch (error: Exception) {
        throw UnreadableFile(error)
    }

    /** A project is filled in a folder of its own, so a failure or a cancel leaves nothing in the list. */
    private suspend fun add(fill: suspend (File) -> Unit): String {
        val projectId = UUID.randomUUID().toString()
        val copy = File(context.cacheDir, "import").apply { deleteRecursively() }
        try {
            fill(copy)
            saveCover(copy, projectId)
            projects.mkdirs()
            // The last steps take time too, and a cancel can come during them.
            currentCoroutineContext().ensureActive()
            if (!copy.renameTo(folder(projectId))) throw IOException("the project cannot be moved")
        } catch (error: CancellationException) {
            throw error
        } catch (error: RuntimeException) {
            // The app that gives the files can throw anything.
            throw IOException(error)
        } finally {
            copy.deleteRecursively()
            if (!folder(projectId).exists()) cover(projectId).delete()
        }
        return projectId
    }

    private fun describe(uri: Uri): Picked {
        val resolver = context.contentResolver
        val type = resolver.getType(uri).orEmpty()
        val extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: throw UnreadableFile()
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val row = resolver.query(uri, columns, null, null, null) ?: throw IOException("no answer")
        return row.use {
            if (!it.moveToFirst()) throw IOException("the file is gone")
            val name = it.getString(0).orEmpty().substringBeforeLast('.')
            Picked(uri, name, extension, type.startsWith("image/"), it.getLong(1).coerceAtLeast(0))
        }
    }

    private fun thumbnail(uri: Uri): Bitmap? =
        runCatching { context.contentResolver.loadThumbnail(uri, Size(PICTURE_SIDE, PICTURE_SIDE), null) }.getOrNull()

    private fun read(folder: File): ProjectFile {
        val file = File(folder, PROJECT_FILE)
        // It can be in any folder of the phone, so its size is not trusted.
        if (file.length() > MAX_PROJECT_BYTES) throw UnreadableProject()
        return json.decodeFromString(file.readText())
    }

    private fun copy(uri: Uri, target: File, onBytes: (Int) -> Unit) {
        target.parentFile?.mkdirs()
        val input = context.contentResolver.openInputStream(uri) ?: throw IOException("a file cannot be read")
        input.use {
            target.outputStream().use { output ->
                val buffer = ByteArray(COPY_BUFFER_BYTES)
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    output.write(buffer, 0, count)
                    onBytes(count)
                }
            }
        }
    }

    /** Also tells whether Rust accepts the project. One without its videos opens too, with no cover. */
    private fun saveCover(folder: File, projectId: String) {
        val session = try {
            ProjectSession(folder)
        } catch (error: RuntimeException) {
            throw UnreadableProject(error)
        }
        session.use { it.saveCover(cover(projectId)) }
    }
}
