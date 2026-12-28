package editor.app

import android.app.Activity
import android.graphics.Bitmap
import android.os.Bundle
import android.widget.TextView
import java.io.File
import kotlin.concurrent.thread
import kotlin.time.measureTime

/** Saves frames of a project from the app's files as PNG, to compare them with the desktop. */
class FrameCheckActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val report = TextView(this)
        setContentView(report)

        val folder = File(filesDir, intent.getStringExtra("project").orEmpty())
        val frames = intent.getStringExtra("frames").orEmpty().split(",").map { it.toLong() }
        val width = intent.getIntExtra("width", 0)
        val height = intent.getIntExtra("height", 0)
        thread {
            val result = runCatching { save(folder, frames, width, height) }.getOrElse { "failed: $it" }
            File(folder, "report.txt").writeText(result)
            runOnUiThread { report.text = result }
        }
    }

    private fun save(folder: File, frames: List<Long>, width: Int, height: Int): String =
        ProjectSession(folder).use { session ->
            frames.joinToString("\n") { frame ->
                val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                val time = measureTime { session.draw(frame, bitmap) }
                File(folder, "phone-$frame.png").outputStream().use {
                    bitmap.compress(Bitmap.CompressFormat.PNG, 0, it)
                }
                "$frame: $time"
            }
        }
}
