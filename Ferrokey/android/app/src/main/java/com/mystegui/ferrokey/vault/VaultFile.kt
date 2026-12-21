package com.mystegui.ferrokey.vault

import org.bouncycastle.crypto.generators.Argon2BytesGenerator
import org.bouncycastle.crypto.params.Argon2Parameters
import org.json.JSONObject
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.SecureRandom

class WrongPassword : Exception("Wrong master password, or the vault file is damaged")
class NotAVault(msg: String) : Exception(msg)

/** An opened vault: the derived key (for fingerprint unlock) and the entries. */
class Unlocked(val key: ByteArray, val entries: List<Entry>)

/**
 * Reads and writes ferrokey's FKV1 file (see `src/vault.rs`).
 *   "FKV1" | version 1 | m_cost, t_cost, p_cost (u32 LE) | salt 16 | nonce 24 | ciphertext+tag
 * The 57-byte header is authenticated as AAD.
 */
object VaultFile {
    private const val HEADER = 4 + 1 + 12 + 16 + 24

    class Header(val m: Int, val t: Int, val p: Int, val salt: ByteArray, val nonce: ByteArray)

    fun header(raw: ByteArray): Header {
        if (raw.size < HEADER + 16 || String(raw, 0, 4, Charsets.US_ASCII) != "FKV1")
            throw NotAVault("This file isn't a ferrokey vault")
        if (raw[4].toInt() != 1) throw NotAVault("Unsupported vault version ${raw[4]}")
        val b = ByteBuffer.wrap(raw, 5, 12).order(ByteOrder.LITTLE_ENDIAN)
        val m = b.int; val t = b.int; val p = b.int
        // Same limits as the PC app: a damaged file must not eat all memory or hang.
        if (m !in 8..2 * 1024 * 1024 || t !in 1..50 || p !in 1..64)
            throw NotAVault("The vault has unsafe key settings; it may be damaged")
        return Header(m, t, p, raw.copyOfRange(17, 33), raw.copyOfRange(33, 57))
    }

    /** Slow (Argon2id, 64 MiB by default): call off the main thread. */
    fun deriveKey(password: CharArray, h: Header): ByteArray {
        val params = Argon2Parameters.Builder(Argon2Parameters.ARGON2_id)
            .withVersion(Argon2Parameters.ARGON2_VERSION_13)
            .withSalt(h.salt)
            .withMemoryAsKB(h.m)
            .withIterations(h.t)
            .withParallelism(h.p)
            .build()
        val key = ByteArray(32)
        Argon2BytesGenerator().apply { init(params) }.generateBytes(password, key)
        return key
    }

    fun open(raw: ByteArray, password: CharArray): Unlocked {
        val key = deriveKey(password, header(raw))
        return Unlocked(key, openWithKey(raw, key))
    }

    fun openWithKey(raw: ByteArray, key: ByteArray): List<Entry> {
        val arr = json(raw, key).optJSONArray("entries") ?: return emptyList()
        return (0 until arr.length()).map { Entry.fromJson(arr.getJSONObject(it)) }.sortedBy { it.title.lowercase() }
    }

    /** The same vault with [change] made to its contents, encrypted again with a fresh nonce. */
    fun edit(raw: ByteArray, key: ByteArray, change: (JSONObject) -> Unit): ByteArray {
        val contents = json(raw, key).also(change)
        val nonce = ByteArray(24).also { SecureRandom().nextBytes(it) }
        val head = raw.copyOfRange(0, HEADER - 24) + nonce
        val plain = contents.toString().toByteArray(Charsets.UTF_8)
        try { return head + XChaCha.seal(key, nonce, plain, head) } finally { plain.fill(0) }
    }

    private fun json(raw: ByteArray, key: ByteArray): JSONObject {
        val h = header(raw)
        val plain = try {
            XChaCha.open(key, h.nonce, raw.copyOfRange(HEADER, raw.size), raw.copyOfRange(0, HEADER))
        } catch (e: java.security.GeneralSecurityException) {
            throw WrongPassword()
        }
        try { return JSONObject(String(plain, Charsets.UTF_8)) } finally { plain.fill(0) }
    }
}
