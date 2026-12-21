package com.mystegui.ferrokey.vault

import java.net.URLDecoder
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/** 2FA codes from an otpauth:// URI or a bare base32 secret (RFC 6238), like the PC app. */
object Totp {
    class Spec(val secret: ByteArray, val digits: Int, val period: Int, val algorithm: String)

    fun parse(spec: String): Spec? {
        val s = spec.trim()
        if (s.isEmpty()) return null
        if (!s.startsWith("otpauth://", ignoreCase = true)) return base32(s)?.let { Spec(it, 6, 30, "HmacSHA1") }
        val q = s.substringAfter('?', "").split('&').mapNotNull {
            val k = it.substringBefore('=', ""); if (k.isEmpty()) null
            else k.lowercase() to URLDecoder.decode(it.substringAfter('='), "UTF-8")
        }.toMap()
        val secret = base32(q["secret"] ?: return null) ?: return null
        val alg = when (q["algorithm"]?.uppercase()) { "SHA256" -> "HmacSHA256"; "SHA512" -> "HmacSHA512"; else -> "HmacSHA1" }
        return Spec(secret, q["digits"]?.toIntOrNull()?.takeIf { it in 6..8 } ?: 6,
            q["period"]?.toIntOrNull()?.takeIf { it in 1..300 } ?: 30, alg)
    }

    fun code(spec: Spec, nowSecs: Long): String {
        val counter = nowSecs / spec.period
        val msg = ByteArray(8) { (counter ushr (56 - 8 * it)).toByte() }
        val h = Mac.getInstance(spec.algorithm).apply { init(SecretKeySpec(spec.secret, spec.algorithm)) }.doFinal(msg)
        val o = h.last().toInt() and 0xf
        val bin = ((h[o].toInt() and 0x7f) shl 24) or ((h[o + 1].toInt() and 0xff) shl 16) or
            ((h[o + 2].toInt() and 0xff) shl 8) or (h[o + 3].toInt() and 0xff)
        var mod = 1; repeat(spec.digits) { mod *= 10 }
        return (bin % mod).toString().padStart(spec.digits, '0')
    }

    fun code(spec: String, nowSecs: Long = System.currentTimeMillis() / 1000): String? = parse(spec)?.let { code(it, nowSecs) }

    private fun base32(s: String): ByteArray? {
        val clean = s.replace(" ", "").replace("-", "").trimEnd('=').uppercase()
        if (clean.isEmpty()) return null
        val alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
        val out = java.io.ByteArrayOutputStream()
        var buf = 0; var bits = 0
        for (c in clean) {
            val v = alphabet.indexOf(c); if (v < 0) return null
            buf = (buf shl 5) or v; bits += 5
            if (bits >= 8) { out.write((buf ushr (bits - 8)) and 0xff); bits -= 8 }
        }
        return out.toByteArray()
    }
}
