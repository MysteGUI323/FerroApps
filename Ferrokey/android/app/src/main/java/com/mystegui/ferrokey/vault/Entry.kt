package com.mystegui.ferrokey.vault

import org.json.JSONArray
import org.json.JSONObject

/** One login from the vault. Mirrors the fields of `src/entry.rs` that the phone uses. */
class Entry(
    val id: String,
    val title: String,
    val username: String,
    val email: String,
    val password: String,
    val urls: List<String>,
    val notes: String,
    val totp: String,
    val group: String,
) {
    /** Name to fill: the username, or the email when there is none (like the PC app). */
    val loginName: String get() = username.ifEmpty { email }

    companion object {
        fun fromJson(o: JSONObject) = Entry(
            id = o.getString("id"),
            title = o.optString("title"),
            username = o.optString("username"),
            email = o.optString("email"),
            password = o.optString("password"),
            urls = o.optJSONArray("urls").strings(),
            notes = o.optString("notes"),
            totp = o.optString("totp"),
            group = o.optString("group"),
        )

        private fun JSONArray?.strings(): List<String> =
            if (this == null) emptyList() else (0 until length()).map { optString(it) }.filter { it.isNotBlank() }
    }
}
