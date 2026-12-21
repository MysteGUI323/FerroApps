package com.mystegui.ferrokey

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import com.mystegui.ferrokey.vault.Entry
import com.mystegui.ferrokey.vault.Unlocked
import com.mystegui.ferrokey.vault.VaultFile
import com.mystegui.ferrokey.vault.WrongPassword
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream

/**
 * The unlocked vault, in this process's memory only. Locks itself after the idle time from
 * Settings. Shared by the screens and the autofill service (same process).
 */
object Session {
    private var key: ByteArray? = null
    private var list: List<Entry> = emptyList()
    private var lastUse = 0L
    private val main = Handler(Looper.getMainLooper())
    private var lockMs = 5 * 60_000L
    private val lockCheck = Runnable { checkIdle() }

    /** Called when the vault locks itself (not for a lock you asked for), so open screens can react. */
    val onAutoLock = mutableSetOf<() -> Unit>()

    val unlocked: Boolean get() { checkIdle(); return key != null }
    val entries: List<Entry> get() = if (unlocked) list else emptyList()
    fun entry(id: String) = entries.firstOrNull { it.id == id }
    val vaultKey: ByteArray? get() = key?.copyOf()

    class CantRead(msg: String) : Exception(msg)

    /**
     * The phone's own copy of the vault. The PC merges and replaces it over USB (`src/adb.rs` has the
     * same path), which works because this folder is open to USB debugging but to no other app.
     */
    private fun synced(ctx: Context): File? = ctx.getExternalFilesDir(null)?.let { File(it, "vault.fkv") }

    fun hasVault(ctx: Context) = Prefs(ctx).vaultUri != null || synced(ctx)?.isFile == true

    /** A file picked from a cloud folder is only read; the synced copy can be edited. */
    fun canEdit(ctx: Context) = Prefs(ctx).vaultUri == null

    private var stamp = 0L to 0L
    private fun stampOf(ctx: Context) = if (canEdit(ctx)) synced(ctx)?.let { it.lastModified() to it.length() } ?: (0L to 0L) else stamp

    /** Cheap check for a new file from the PC; re-reads it only when there is one. True = it did. */
    fun reloadIfChanged(ctx: Context): Boolean {
        if (!unlocked || stampOf(ctx) == stamp) return false
        reload(ctx)
        return true
    }

    /** Applies one change to the newest version of the file and saves it. */
    @Synchronized fun edit(ctx: Context, change: (JSONObject, Long) -> Unit) {
        val k = vaultKey ?: throw CantRead(ctx.getString(R.string.err_locked))
        val file = synced(ctx)?.takeIf { canEdit(ctx) } ?: throw CantRead(ctx.getString(R.string.err_cant_read))
        repeat(3) {
            val raw = readFile(ctx)
            val out = VaultFile.edit(raw, k) { change(it, System.currentTimeMillis() / 1000) }
            val tmp = File(file.path + ".new")
            try {
                FileOutputStream(tmp).use { it.write(out); it.fd.sync() }
                // The PC put a newer file there while we worked? Start again from that one.
                if (file.readBytes().contentEquals(raw)) {
                    if (!tmp.renameTo(file)) throw CantRead(ctx.getString(R.string.err_cant_write))
                    val s = stampOf(ctx)
                    set(ctx, k, VaultFile.openWithKey(out, k))
                    stamp = s
                    return
                }
            } finally { tmp.delete() }   // already gone when it was renamed
        }
        throw CantRead(ctx.getString(R.string.err_cant_write))
    }

    fun readFile(ctx: Context): ByteArray {
        val uri = Prefs(ctx).vaultUri
        if (uri == null) {
            val f = synced(ctx)?.takeIf { it.isFile } ?: throw CantRead(ctx.getString(R.string.err_no_vault))
            stamp = stampOf(ctx)   // before reading: a file that arrives meanwhile is noticed next time
            return try { f.readBytes() } catch (e: java.io.IOException) { throw CantRead(ctx.getString(R.string.err_cant_read)) }
        }
        return try {
            ctx.contentResolver.openInputStream(uri)?.use { it.readBytes() } ?: throw CantRead(ctx.getString(R.string.err_cant_read))
        } catch (e: SecurityException) {
            throw CantRead(ctx.getString(R.string.err_cant_read))
        } catch (e: java.io.IOException) {
            throw CantRead(ctx.getString(R.string.err_cant_read))
        }
    }

    /** Slow: run off the main thread. */
    fun unlockWithPassword(ctx: Context, password: CharArray) {
        val u: Unlocked = VaultFile.open(readFile(ctx), password)
        set(ctx, u.key, u.entries)
    }

    fun unlockWithKey(ctx: Context, k: ByteArray) = set(ctx, k, VaultFile.openWithKey(readFile(ctx), k))

    /** Re-reads the file with the key in memory, to pick up changes synced from the PC. */
    fun reload(ctx: Context) {
        val k = key ?: return
        try { set(ctx, k.copyOf(), VaultFile.openWithKey(readFile(ctx), k)) } catch (e: Exception) {
            // Master password changed on the PC, or the file is gone: start over from the unlock screen.
            if (e is WrongPassword) autoLock()
        }
    }

    private fun set(ctx: Context, k: ByteArray, e: List<Entry>) {
        key?.fill(0)
        key = k; list = e
        lockMs = Prefs(ctx).lockMinutes * 60_000L
        touch()
    }

    fun touch() {
        lastUse = SystemClock.elapsedRealtime()
        main.removeCallbacks(lockCheck)
        main.postDelayed(lockCheck, lockMs + 500)
    }

    private fun checkIdle() {
        if (key != null && SystemClock.elapsedRealtime() - lastUse > lockMs) autoLock()
        else if (key != null) { main.removeCallbacks(lockCheck); main.postDelayed(lockCheck, lockMs - (SystemClock.elapsedRealtime() - lastUse) + 500) }
    }

    private fun autoLock() {
        lock()
        main.post { onAutoLock.toList().forEach { it() } }
    }

    fun lock() {
        key?.fill(0); key = null; list = emptyList()
        main.removeCallbacks(lockCheck)
    }
}
