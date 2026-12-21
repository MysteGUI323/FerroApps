package com.mystegui.ferrokey

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.os.SystemClock
import android.widget.Toast

/** Copies text; secrets are marked sensitive (hidden from previews) and wiped after about 20 seconds. */
object Clip {
    private const val LABEL = "ferrokey"
    private const val WIPE_MS = 20_000L
    private val main = Handler(Looper.getMainLooper())

    fun copy(ctx: Context, text: String, secret: Boolean, what: String) {
        val app = ctx.applicationContext
        val cm = app.getSystemService(ClipboardManager::class.java)
        val clip = ClipData.newPlainText(LABEL, text)
        if (secret) clip.description.extras = PersistableBundle().apply {
            putBoolean(if (Build.VERSION.SDK_INT >= 33) ClipDescription.EXTRA_IS_SENSITIVE else "android.content.extra.IS_SENSITIVE", true)
        }
        cm.setPrimaryClip(clip)
        cancelWipe(app)
        if (secret) {
            main.postDelayed({ wipe(app) }, WIPE_MS)
            // Android freezes apps soon after you leave them, and the timer above with them. An alarm
            // still gets through (a few seconds later), even if the app was closed in the meantime.
            app.getSystemService(AlarmManager::class.java)
                .set(AlarmManager.ELAPSED_REALTIME_WAKEUP, SystemClock.elapsedRealtime() + WIPE_MS, alarm(app))
        }
        // Android 13+ shows its own "copied" bubble.
        if (Build.VERSION.SDK_INT < 33) Toast.makeText(ctx, ctx.getString(R.string.copied, what), Toast.LENGTH_SHORT).show()
    }

    internal fun wipe(app: Context) {
        cancelWipe(app)
        val cm = app.getSystemService(ClipboardManager::class.java)
        // Leave it alone if you copied something else. Android hides the clipboard from apps in the
        // background (no description), and then wiping it anyway beats leaving a password there.
        val now = cm.primaryClipDescription
        if (now == null || now.label == LABEL) runCatching { cm.clearPrimaryClip() }
    }

    private fun cancelWipe(app: Context) {
        main.removeCallbacksAndMessages(null)
        app.getSystemService(AlarmManager::class.java).cancel(alarm(app))
    }

    private fun alarm(app: Context): PendingIntent =
        PendingIntent.getBroadcast(app, 0, Intent(app, ClipWipeReceiver::class.java), PendingIntent.FLAG_IMMUTABLE)
}

/** The alarm set by [Clip.copy]. */
class ClipWipeReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, i: Intent) = Clip.wipe(ctx.applicationContext)
}
