package com.mystegui.ferrokey.vault

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TotpTest {
    // RFC 6238 appendix B, secret "12345678901234567890".
    private val secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"

    @Test fun rfcVectors() {
        assertEquals("287082", Totp.code(secret, 59))
        assertEquals("081804", Totp.code("gezd gnbv gy3t qojq gezd gnbv gy3t qojq", 1111111109))
        assertEquals("94287082", Totp.code("otpauth://totp/x?secret=$secret&digits=8", 59))
    }

    @Test fun badSecrets() {
        assertNull(Totp.code("", 59))
        assertNull(Totp.code("not base32 !!", 59))
    }
}
