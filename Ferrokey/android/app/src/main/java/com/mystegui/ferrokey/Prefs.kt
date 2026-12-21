package com.mystegui.ferrokey

import android.content.Context
import android.net.Uri
import android.util.Base64

/** App-private settings. Never holds the master password or anything readable from the vault. */
class Prefs(ctx: Context) {
    private val p = ctx.getSharedPreferences("ferrokey", Context.MODE_PRIVATE)

    /** A vault file picked by hand. None = the copy the PC syncs over USB. */
    var vaultUri: Uri?
        get() = p.getString("vault", null)?.let(Uri::parse)
        set(v) { p.edit().putString("vault", v?.toString()).remove("bio").apply() }

    /** Vault key wrapped by a fingerprint-protected Keystore key: IV + ciphertext. */
    var bioBlob: ByteArray?
        get() = p.getString("bio", null)?.let { Base64.decode(it, Base64.NO_WRAP) }
        set(v) { p.edit().putString("bio", v?.let { Base64.encodeToString(it, Base64.NO_WRAP) }).apply() }

    var lockMinutes: Int
        get() = p.getInt("lockMinutes", 5)
        set(v) { p.edit().putInt("lockMinutes", v).apply() }

    /** "Remember for this app": app package -> entry id. Only means something on this phone, so it isn't in the vault. */
    fun linkFor(pkg: String): String? = p.getString("link:$pkg", null)
    fun link(pkg: String, entryId: String) { p.edit().putString("link:$pkg", entryId).apply() }
    fun forgetLinks() { p.edit().apply { p.all.keys.filter { it.startsWith("link:") }.forEach(::remove) }.apply() }
}
