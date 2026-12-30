package editor.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Point
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document as Columns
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
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

private const val PROJECT_FILE = "project.json"
private const val MAX_FOLDER_DEPTH = 4
private const val COPY_BUFFER_BYTES = 1 shl 20
private const val PICTURE_SIDE = 512
private const val PERCENT = 100L

/** The same limit as in `crates/core/src/storage.rs`. */
private const val MAX_PROJECT_BYTES = 64L * 1024 * 1024

/** Finished videos and the mark of an open project stay on the computer. */
private val NOT_COPIED = setOf("renders", "project.lock")

data class ProjectCard(val projectId: String, val name: String, val changedAt: Long, val cover: File)

/** A project on its way into the app. The picture is there as soon as the phone has one. */
data class ImportedProject(val name: String, val picture: Bitmap?, val percent: Int)

class NotAProject : IOException("the folder has no project file")

class UnreadableProject(cause: Exception? = null) : IOException(cause)

class UnreadableFile(cause: Exception? = null) : IOException(cause)

/** The projects inside the app. */
class ProjectStore(private val context: Context) {
    private val projects = File(context.filesDir, "projects")
    private val covers = File(context.filesDir, "covers")
    private val json = Json { ignoreUnknownKeys = true }

    @Serializable
    private class ProjectFile(val name: String, val media: List<Media> = emptyList(), val videos: List<Video> = emptyList())

    @Serializable
    private class Media(@SerialName("media_id") val mediaId: String, val kind: String, val file: String)

    @Serializable
    private class Video(val clips: List<Clip> = emptyList())

    @Serializable
    private class Clip(@SerialName("media_id") val mediaId: String)

    private class Document(val documentId: String, val name: String, val isFolder: Boolean, val bytes: Long)

    private class Picked(val uri: Uri, val name: String, val extension: String, val isImage: Boolean, val bytes: Long)

    fun folder(projectId: String) = File(projects, projectId)

    fun cover(projectId: String) = File(covers, projectId)

    /** The newest first. */
    fun list(): List<ProjectCard> = projects.listFiles().orEmpty()
        .mapNotNull { folder ->
            val name = runCatching { read(folder).name }.getOrNull()
            name?.let { ProjectCard(folder.name, it, File(folder, PROJECT_FILE).lastModified(), cover(folder.name)) }
        }
        .sortedByDescending { it.changedAt }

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
            // The app that gives the files can throw anything.
            throw if (error is RuntimeException && error !is CancellationException) IOException(error) else error
        }
    }

    private fun measure(path: File, target: String, file: Picked): Source = try {
        if (file.isImage) measureImage(path, target, file.name) else measureVideo(path, target, file.name)
    } catch (error: Exception) {
        throw UnreadableFile(error)
    }

    /** Copies a project folder into the app and returns its id. The folder itself is only read. */
    suspend fun import(tree: Uri, onProgress: (ImportedProject) -> Unit): String = add { copy ->
        val top = children(tree, DocumentsContract.getTreeDocumentId(tree))
        val projectFile = top.find { it.name == PROJECT_FILE && !it.isFolder } ?: throw NotAProject()
        var projectBytes = 0L
        copy(uri(tree, projectFile), File(copy, PROJECT_FILE)) { bytes ->
            projectBytes += bytes
            if (projectBytes > MAX_PROJECT_BYTES) throw UnreadableProject()
        }
        val project = try {
            read(copy)
        } catch (error: IllegalArgumentException) {
            throw UnreadableProject(error)
        }
        var progress = ImportedProject(project.name, picture = null, percent = 0)
        onProgress(progress)

        val files = files(tree, top.filter { it.name !in NOT_COPIED && it.name != PROJECT_FILE }, copy, depth = 1)
        progress = progress.copy(picture = picture(tree, project, files, copy))
        val total = files.sumOf { (_, document) -> document.bytes }.coerceAtLeast(1)
        var copied = 0L
        for ((target, document) in files) {
            copy(uri(tree, document), target) { bytes ->
                copied += bytes
                onProgress(progress.copy(percent = (copied * PERCENT / total).coerceAtMost(PERCENT).toInt()))
            }
        }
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

    private fun read(folder: File): ProjectFile = json.decodeFromString(File(folder, PROJECT_FILE).readText())

    /** A small picture of the first clip, taken from the original before it is copied. */
    private fun picture(tree: Uri, project: ProjectFile, files: List<Pair<File, Document>>, folder: File): Bitmap? {
        val mediaId = project.videos.firstOrNull()?.clips?.firstOrNull()?.mediaId
        val media = project.media.find { it.mediaId == mediaId } ?: return null
        val (_, document) = files.find { (target, _) -> target == File(folder, media.file) } ?: return null
        val uri = uri(tree, document)
        return runCatching {
            if (media.kind == "video") {
                MediaMetadataRetriever().use {
                    it.setDataSource(context, uri)
                    it.getScaledFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, PICTURE_SIDE, PICTURE_SIDE)
                }
            } else {
                val size = Point(PICTURE_SIDE, PICTURE_SIDE)
                DocumentsContract.getDocumentThumbnail(context.contentResolver, uri, size, null)
            }
        }.getOrNull()
    }

    private fun files(tree: Uri, documents: List<Document>, into: File, depth: Int): List<Pair<File, Document>> {
        if (depth > MAX_FOLDER_DEPTH) throw IOException("the folder is too deep")
        return documents.flatMap { document ->
            // Another app gives the names, so one could point outside of the copy.
            val isPlain = document.name.isNotEmpty() && document.name !in setOf(".", "..") && '/' !in document.name
            if (!isPlain) throw IOException("a file has a strange name")

            val target = File(into, document.name)
            if (document.isFolder) {
                files(tree, children(tree, document.documentId), target, depth + 1)
            } else {
                listOf(target to document)
            }
        }
    }

    private fun children(tree: Uri, documentId: String): List<Document> {
        val columns = arrayOf(
            Columns.COLUMN_DOCUMENT_ID, Columns.COLUMN_DISPLAY_NAME, Columns.COLUMN_MIME_TYPE, Columns.COLUMN_SIZE,
        )
        val uri = DocumentsContract.buildChildDocumentsUriUsingTree(tree, documentId)
        val rows = context.contentResolver.query(uri, columns, null, null, null) ?: throw IOException("no answer")
        return rows.use {
            buildList {
                while (it.moveToNext()) {
                    val isFolder = it.getString(2) == Columns.MIME_TYPE_DIR
                    add(Document(it.getString(0), it.getString(1).orEmpty(), isFolder, it.getLong(3).coerceAtLeast(0)))
                }
            }
        }
    }

    private fun uri(tree: Uri, document: Document) = DocumentsContract.buildDocumentUriUsingTree(tree, document.documentId)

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
