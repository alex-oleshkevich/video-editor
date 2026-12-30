package editor.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioFocusRequest
import android.media.AudioManager

/** Other apps are quiet while a video plays, and the video stops for a call or pulled out headphones. */
class SoundFocus(private val context: Context, onInterrupted: () -> Unit) {
    private val manager = context.getSystemService(AudioManager::class.java)
    private val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(PLAYED_SOUND)
        .setOnAudioFocusChangeListener { if (it < 0) onInterrupted() }
        .build()
    private val unplugged = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = onInterrupted()
    }

    fun take() {
        manager.requestAudioFocus(request)
        context.registerReceiver(unplugged, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    }

    fun leave() {
        context.unregisterReceiver(unplugged)
        manager.abandonAudioFocusRequest(request)
    }
}
