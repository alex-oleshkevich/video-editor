package editor.app

import android.content.Context
import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.net.URL
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/** For the connection and for each read, not for the whole download. */
private const val NETWORK_TIMEOUT_MILLIS = 60_000

/** Tries in a row that add nothing before the download gives up. */
private const val MAX_FAILED_TRIES = 3
private const val CHUNK_BYTES = 64 * 1024

/** What recognises speech on the phone. It is downloaded once. */
@Serializable
class SpeechModel(
    val file: String,
    val size: Long,
    val sha256: String,
    val url: String,
    @SerialName("runs_here") val runsHere: Boolean,
) {
    private fun folder(context: Context) = File(context.noBackupFilesDir, "models")

    /** `null` until it is downloaded. */
    fun installed(context: Context): File? = File(folder(context), file).takeIf { it.length() == size }

    /**
     * Goes on from what an earlier try left. `onProgress` gets the bytes that are there and can throw to stop
     * the download.
     */
    fun download(context: Context, onProgress: (Long) -> Unit): File {
        val folder = folder(context).apply { mkdirs() }
        val part = File(folder, "$file.part")

        var failed = 0
        while (part.length() != size) {
            val before = part.length()
            try {
                fetch(part, onProgress)
            } catch (error: IOException) {
                failed = if (part.length() > before) 0 else failed + 1
                if (failed == MAX_FAILED_TRIES) throw error
            }
        }

        if (sha256(part) != sha256) {
            part.delete()
            throw IOException("the downloaded model is damaged")
        }
        val target = File(folder, file)
        if (!part.renameTo(target)) throw IOException("cannot keep the model")
        return target
    }

    private fun fetch(part: File, onProgress: (Long) -> Unit) {
        val connection = URL(url).openConnection() as HttpsURLConnection
        connection.connectTimeout = NETWORK_TIMEOUT_MILLIS
        connection.readTimeout = NETWORK_TIMEOUT_MILLIS
        val before = part.length()
        if (before > 0) connection.setRequestProperty("Range", "bytes=$before-")

        try {
            // A server without ranges sends the whole file again.
            val isRest = when (val code = connection.responseCode) {
                HttpsURLConnection.HTTP_PARTIAL -> true
                HttpsURLConnection.HTTP_OK -> false
                else -> throw IOException("the server answers $code")
            }
            RandomAccessFile(part, "rw").use { file ->
                var done = if (isRest) before else 0
                file.setLength(done)
                file.seek(done)
                val chunk = ByteArray(CHUNK_BYTES)
                connection.inputStream.use { input ->
                    while (true) {
                        onProgress(done)
                        val count = input.read(chunk)
                        if (count < 0) break
                        done += count
                        if (done > size) {
                            file.setLength(0)
                            throw IOException("the server sends more than the model has")
                        }
                        file.write(chunk, 0, count)
                    }
                }
                if (done < size) throw IOException("the connection closed too early")
            }
        } finally {
            connection.disconnect()
        }
    }

    private fun sha256(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val chunk = ByteArray(CHUNK_BYTES)
            generateSequence { input.read(chunk).takeIf { it >= 0 } }.forEach { digest.update(chunk, 0, it) }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    companion object {
        /** Slow the first time: it loads the Rust library. */
        fun forThisPhone(): SpeechModel = Json.decodeFromString(NativeSession.speechModel())
    }
}
