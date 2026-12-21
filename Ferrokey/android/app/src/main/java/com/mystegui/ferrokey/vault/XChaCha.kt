package com.mystegui.ferrokey.vault

import javax.crypto.Cipher
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * XChaCha20-Poly1305, as used by the Rust `chacha20poly1305` crate.
 * Android and Java only ship the 12-byte-nonce ChaCha20-Poly1305, so the 24-byte
 * nonce is handled the standard way: HChaCha20(key, nonce[0..16]) gives a subkey,
 * and the last 8 nonce bytes (after 4 zero bytes) become the 12-byte nonce.
 */
object XChaCha {
    /** Decrypts and checks the tag; throws on any mismatch. */
    fun open(key: ByteArray, nonce: ByteArray, ciphertext: ByteArray, aad: ByteArray) =
        run(Cipher.DECRYPT_MODE, key, nonce, ciphertext, aad)

    /** Encrypts and appends the tag. The nonce must be new and random every time. */
    fun seal(key: ByteArray, nonce: ByteArray, plain: ByteArray, aad: ByteArray) =
        run(Cipher.ENCRYPT_MODE, key, nonce, plain, aad)

    private fun run(mode: Int, key: ByteArray, nonce: ByteArray, data: ByteArray, aad: ByteArray): ByteArray {
        require(key.size == 32 && nonce.size == 24)
        val subkey = hchacha20(key, nonce.copyOfRange(0, 16))
        val iv = ByteArray(12).also { System.arraycopy(nonce, 16, it, 4, 8) }
        try {
            val c = Cipher.getInstance("ChaCha20-Poly1305")
            c.init(mode, SecretKeySpec(subkey, "ChaCha20"), IvParameterSpec(iv))
            c.updateAAD(aad)
            return c.doFinal(data)
        } finally {
            subkey.fill(0)
        }
    }

    internal fun hchacha20(key: ByteArray, nonce16: ByteArray): ByteArray {
        val s = IntArray(16)
        s[0] = 0x61707865; s[1] = 0x3320646e; s[2] = 0x79622d32; s[3] = 0x6b206574
        for (i in 0 until 8) s[4 + i] = le32(key, i * 4)
        for (i in 0 until 4) s[12 + i] = le32(nonce16, i * 4)
        repeat(10) {
            qr(s, 0, 4, 8, 12); qr(s, 1, 5, 9, 13); qr(s, 2, 6, 10, 14); qr(s, 3, 7, 11, 15)
            qr(s, 0, 5, 10, 15); qr(s, 1, 6, 11, 12); qr(s, 2, 7, 8, 13); qr(s, 3, 4, 9, 14)
        }
        val out = ByteArray(32)
        val words = intArrayOf(s[0], s[1], s[2], s[3], s[12], s[13], s[14], s[15])
        for (i in 0 until 8) for (b in 0 until 4) out[i * 4 + b] = (words[i] ushr (8 * b)).toByte()
        s.fill(0)
        return out
    }

    private fun le32(b: ByteArray, o: Int) =
        (b[o].toInt() and 0xff) or ((b[o + 1].toInt() and 0xff) shl 8) or
            ((b[o + 2].toInt() and 0xff) shl 16) or ((b[o + 3].toInt() and 0xff) shl 24)

    private fun qr(s: IntArray, a: Int, b: Int, c: Int, d: Int) {
        s[a] += s[b]; s[d] = Integer.rotateLeft(s[d] xor s[a], 16)
        s[c] += s[d]; s[b] = Integer.rotateLeft(s[b] xor s[c], 12)
        s[a] += s[b]; s[d] = Integer.rotateLeft(s[d] xor s[a], 8)
        s[c] += s[d]; s[b] = Integer.rotateLeft(s[b] xor s[c], 7)
    }
}
