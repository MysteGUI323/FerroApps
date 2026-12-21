package com.mystegui.ferrokey.vault

import org.json.JSONArray
import org.json.JSONObject
import java.security.SecureRandom

/**
 * Changes to the vault's JSON. Works on the JSON itself, not on [Entry], so everything the
 * phone doesn't know about (linked programs, auto-type sequences, newer fields) stays as it is.
 * The PC merges by `modified` and `deleted` (see `src/sync.rs`), so both are always kept up.
 */
object VaultEdit {
    /** The fields the phone can edit, as they're stored. */
    fun fields(e: Entry): Map<String, Any> = mapOf(
        "title" to e.title, "username" to e.username, "email" to e.email, "password" to e.password,
        "urls" to e.urls, "notes" to e.notes, "totp" to e.totp, "group" to e.group,
    )

    /**
     * Saves [new]. With [old] (the login as it was when editing began) only the fields you changed
     * are written, so a change synced from the PC in the meantime isn't undone.
     */
    fun put(vault: JSONObject, new: Entry, old: Entry?, now: Long) {
        val list = vault.optJSONArray("entries") ?: JSONArray().also { vault.put("entries", it) }
        val stored = (0 until list.length()).map { list.getJSONObject(it) }.firstOrNull { it.getString("id") == new.id }
        val o = stored ?: JSONObject().put("id", new.id).put("rules", JSONArray()).put("created", now).also { list.put(it) }
        val before = if (stored != null && old != null) fields(old) else emptyMap()
        for ((k, v) in fields(new)) if (before[k] != v) o.put(k, if (v is List<*>) JSONArray(v) else v)
        o.put("modified", maxOf(now, o.optLong("modified") + 1))
    }

    fun delete(vault: JSONObject, id: String, now: Long) {
        val list = vault.optJSONArray("entries") ?: return
        val i = (0 until list.length()).firstOrNull { list.getJSONObject(it).getString("id") == id } ?: return
        val time = maxOf(now, list.getJSONObject(i).optLong("modified"))
        list.remove(i)
        val gone = vault.optJSONArray("deleted") ?: JSONArray().also { vault.put("deleted", it) }
        gone.put(JSONObject().put("id", id).put("time", time))
    }

    /** Same characters as the PC app: no look-alikes like 0/O or 1/l/I. */
    fun generatePassword(length: Int = 24): String {
        val set = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_=+?"
        val r = SecureRandom()
        return String(CharArray(length) { set[r.nextInt(set.length)] })
    }
}
