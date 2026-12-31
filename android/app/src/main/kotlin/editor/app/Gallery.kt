package editor.app

import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.os.StatFs
import android.provider.MediaStore
import android.provider.MediaStore.MediaColumns
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException

private const val LONGEST_NAME = 60
private const val CHUNK_BYTES = 1 shl 20
private val FORBIDDEN_IN_NAMES = Regex("[\\p{Cntrl}/\\\\:*?\"<>|]")

/** The finished videos of the app in the gallery of the phone. Nobody sees a file there before it is whole. */
class Gallery(private val context: Context) {
    private val resolver = context.contentResolver
    private val videos = MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)

    val freeBytes: Long get() = StatFs(Environment.getDataDirectory().path).availableBytes

    /** A failure or a cancel of `write` leaves no file. */
    fun save(name: String, write: (ParcelFileDescriptor) -> Unit): Uri {
        val row = ContentValues().apply {
            put(MediaColumns.DISPLAY_NAME, "${name.replace(FORBIDDEN_IN_NAMES, " ").trim().take(LONGEST_NAME)}.mp4")
            put(MediaColumns.MIME_TYPE, "video/mp4")
            put(MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_MOVIES)
            put(MediaColumns.IS_PENDING, 1)
        }
        val uri = resolver.insert(videos, row) ?: throw IOException("the gallery takes no file")
        try {
            open(uri, "rw").use(write)
            val shown = resolver.update(uri, ContentValues().apply { put(MediaColumns.IS_PENDING, 0) }, null, null)
            if (shown == 0) throw IOException("the gallery lost the file")
        } catch (error: Throwable) {
            resolver.delete(uri, null, null)
            throw error
        }
        return uri
    }

    /** `onChunk` can throw to stop it. */
    fun copy(from: Uri, into: ParcelFileDescriptor, onChunk: () -> Unit) {
        open(from, "r").use { source ->
            val input = FileInputStream(source.fileDescriptor)
            val output = FileOutputStream(into.fileDescriptor)
            val chunk = ByteArray(CHUNK_BYTES)
            while (true) {
                onChunk()
                val count = input.read(chunk)
                if (count < 0) break
                output.write(chunk, 0, count)
            }
        }
    }

    fun bytes(uri: Uri): Long = open(uri, "r").use { it.statSize }

    /** Exports that were being written when the phone ended the app. */
    fun deleteUnfinished() {
        // With access to all files the answer has the videos of other apps and of the projects too.
        val isOwnExport = "${MediaColumns.IS_PENDING} = 1 AND ${MediaColumns.OWNER_PACKAGE_NAME} = ? " +
            "AND ${MediaColumns.RELATIVE_PATH} = ?"
        val values = arrayOf(context.packageName, "${Environment.DIRECTORY_MOVIES}/")
        val columns = arrayOf(MediaColumns._ID)
        val rows = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val query = Bundle().apply {
                putString(ContentResolver.QUERY_ARG_SQL_SELECTION, isOwnExport)
                putStringArray(ContentResolver.QUERY_ARG_SQL_SELECTION_ARGS, values)
                putInt(MediaStore.QUERY_ARG_MATCH_PENDING, MediaStore.MATCH_ONLY)
            }
            resolver.query(videos, columns, query, null)
        } else {
            @Suppress("DEPRECATION")
            resolver.query(MediaStore.setIncludePending(videos), columns, isOwnExport, values, null)
        }
        rows?.use {
            while (it.moveToNext()) resolver.delete(Uri.withAppendedPath(videos, it.getString(0)), null, null)
        }
    }

    private fun open(uri: Uri, mode: String) =
        resolver.openFileDescriptor(uri, mode) ?: throw IOException("the gallery gives no file")
}
