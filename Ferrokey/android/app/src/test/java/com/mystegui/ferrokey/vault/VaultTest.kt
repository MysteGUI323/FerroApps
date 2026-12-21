package com.mystegui.ferrokey.vault

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class VaultTest {
    // Made by the PC app: `ferrokey init` (password below) + `ferrokey add Discord -u alice`.
    private val raw = javaClass.getResource("/test.fkv")!!.readBytes()
    private val pw = "correct horse battery".toCharArray()

    @Test fun opensVaultMadeByPcApp() {
        val v = VaultFile.open(raw, pw)
        val e = v.entries.single()
        assertEquals("Discord", e.title)
        assertEquals("alice", e.loginName)
        assertEquals("s3cret", e.password)
        assertEquals(listOf("https://discord.com/login"), e.urls)
        // The saved key opens it again without the slow step (fingerprint unlock path).
        assertEquals("s3cret", VaultFile.openWithKey(raw, v.key).single().password)
    }

    @Test fun wrongPassword() {
        assertThrows(WrongPassword::class.java) { VaultFile.open(raw, "nope".toCharArray()) }
    }

    @Test fun tamperedHeaderIsRejected() {
        val bad = raw.copyOf().also { it[9] = (it[9].toInt() xor 1).toByte() }   // t_cost 3 -> 2
        assertThrows(WrongPassword::class.java) { VaultFile.open(bad, pw) }
    }

    @Test fun unsafeKdfRefusedBeforeWork() {
        val bad = raw.copyOf().also { for (i in 5..8) it[i] = 0xff.toByte() }
        assertThrows(NotAVault::class.java) { VaultFile.open(bad, pw) }
        assertThrows(NotAVault::class.java) { VaultFile.open("hello".toByteArray(), pw) }
    }

    @Test fun editsKeepEverythingElse() {
        val v = VaultFile.open(raw, pw)
        val old = v.entries.single()
        val new = Entry(old.id, old.title, "bob", old.email, "n\u00e9w/pw", old.urls, old.notes, old.totp, old.group)
        // The PC linked a program and changed the notes after editing began here.
        var out = VaultFile.edit(raw, v.key) { it.getJSONArray("entries").getJSONObject(0).put("notes", "from PC").put("rules", org.json.JSONArray("[{\"exe\":\"Discord.exe\"}]")) }
        out = VaultFile.edit(out, v.key) { VaultEdit.put(it, new, old, 5_000_000_000) }
        val e = VaultFile.open(out, pw).entries.single()   // the master password still opens it
        assertEquals(listOf("bob", "n\u00e9w/pw", "from PC"), listOf(e.username, e.password, e.notes))
        VaultFile.edit(out, v.key) {
            val o = it.getJSONArray("entries").getJSONObject(0)
            assertEquals(5_000_000_000, o.getLong("modified"))
            assertEquals("Discord.exe", o.getJSONArray("rules").getJSONObject(0).getString("exe"))
        }
        assertEquals(false, raw.copyOfRange(33, 57).contentEquals(out.copyOfRange(33, 57)))   // new nonce
    }

    @Test fun addAndDelete() {
        val v = VaultFile.open(raw, pw)
        val id = v.entries.single().id
        val added = Entry("11111111-2222-4333-8444-555555555555", "New", "u", "", "p", listOf("https://a.b"), "", "", "")
        val out = VaultFile.edit(raw, v.key) { VaultEdit.put(it, added, null, 100); VaultEdit.delete(it, id, 5_000_000_000) }
        assertEquals(listOf("New"), VaultFile.openWithKey(out, v.key).map { it.title })
        VaultFile.edit(out, v.key) {
            val d = it.getJSONArray("deleted").getJSONObject(0)
            assertEquals(id to 5_000_000_000, d.getString("id") to d.getLong("time"))
        }
    }

    @Test fun minimalJson() {
        val e = Entry.fromJson(JSONObject("""{"id":"x","title":"Old"}"""))
        assertEquals("", e.loginName)
        assertEquals(emptyList<String>(), e.urls)
    }

    @Test fun hchachaRfcVector() {
        // draft-irtf-cfrg-xchacha-03, section 2.2.1
        val key = hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
        val nonce = hex("000000090000004a0000000031415927")
        assertEquals("82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc",
            XChaCha.hchacha20(key, nonce).joinToString("") { "%02x".format(it) })
    }

    private fun hex(s: String) = ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}
