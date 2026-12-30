package editor.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.os.Build
import android.os.PowerManager
import androidx.compose.ui.graphics.asAndroidBitmap
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val CHANNEL = "export"
private const val PROGRESS_ID = 1
private const val WHOLE = 100
private const val CANCEL = "editor.app.CANCEL_EXPORT"
private val NOTIFICATION_STEP = 1.seconds

/** Android ends such work after six hours itself. */
private val LONGEST_WORK = 6.hours

/** Keeps the app working while `Exports` writes, also with the screen off, and shows how far it is. */
class ExportService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var watching: Job? = null
    private var newestStartId = 0
    private lateinit var wakeLock: PowerManager.WakeLock

    override fun onCreate() {
        super.onCreate()
        val channel = NotificationChannel(CHANNEL, getString(R.string.export), NotificationManager.IMPORTANCE_LOW)
        manager().createNotificationChannel(channel)
        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "editor:export")
        wakeLock.acquire(LONGEST_WORK.inWholeMilliseconds)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == CANCEL) Exports.current?.let(Exports::remove)
        val type = when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM -> ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROCESSING
            else -> ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        }
        startForeground(PROGRESS_ID, progress(), type)
        newestStartId = startId
        if (watching == null) watching = scope.launch { watch() }
        return START_NOT_STICKY
    }

    private suspend fun watch() {
        while (Exports.current != null) {
            manager().notify(PROGRESS_ID, progress())
            delay(NOTIFICATION_STEP)
        }
        watching = null
        // Another export can be on its way to this service.
        stopSelf(newestStartId)
    }

    private fun progress(): Notification {
        val export = Exports.current
        val left = (export?.state as? ExportState.Running)?.left
        val text = listOfNotNull(export?.name, left?.let { timeLeft(resources, it) }).joinToString()
        val cancel = PendingIntent.getService(
            this, 0, Intent(this, ExportService::class.java).setAction(CANCEL), PendingIntent.FLAG_IMMUTABLE,
        )
        return notification(this, getString(R.string.export_running), text, export)
            .setProgress(WHOLE, export?.percent ?: 0, export?.percent == 0)
            .setOngoing(true)
            .addAction(Notification.Action.Builder(null, getString(R.string.cancel), cancel).build())
            .build()
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        Exports.stopAll()
        stopSelf()
    }

    override fun onDestroy() {
        scope.cancel()
        wakeLock.release()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?) = null

    companion object {
        /** The person is not in the app, so a notification of its own stays until it is seen. */
        fun tellResult(context: Context, export: Export) {
            val done = export.state as? ExportState.Done
            val title = context.getString(if (done != null) R.string.video_ready else R.string.export_failed)
            val bytes = done?.files?.sumOf { it.bytes }?.let { megabytes(context.resources, it) }
            val notification = notification(context, title, listOfNotNull(export.name, bytes).joinToString(), export)
                .setAutoCancel(true)
            if (done != null) {
                val share = PendingIntent.getActivity(
                    context, export.projectId.hashCode(), shareIntent(context, done.files),
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                )
                notification.addAction(Notification.Action.Builder(null, context.getString(R.string.share), share).build())
            }
            context.manager().notify(export.projectId, 0, notification.build())
        }

        fun forgetResult(context: Context, projectId: String) = context.manager().cancel(projectId, 0)

        private fun notification(context: Context, title: String, text: String, export: Export?): Notification.Builder {
            val open = PendingIntent.getActivity(
                context, export?.projectId.hashCode(), MainActivity.intent(context, export?.projectId),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.notification)
                .setContentTitle(title)
                .setContentText(text)
                .setContentIntent(open)
                .setOnlyAlertOnce(true)
                .setLargeIcon(export?.picture?.let { Icon.createWithBitmap(it.asAndroidBitmap()) })
        }

        private fun Context.manager() = getSystemService(NotificationManager::class.java)
    }
}
