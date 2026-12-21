package com.mystegui.ferrokey.autofill

import android.text.InputType
import com.mystegui.ferrokey.autofill.Fields.Box
import com.mystegui.ferrokey.autofill.Fields.Kind
import org.junit.Assert.assertEquals
import org.junit.Test

class FieldsTest {
    private fun box(id: String, kind: Kind, domain: String? = "bank.com", focused: Boolean = false, scheme: String? = "https") =
        Box(id, kind, domain, scheme, focused)

    @Test fun embeddedFrameNeverGetsThePagesLogin() {
        val page = listOf(box("user", Kind.USER, focused = true), box("pw", Kind.PASSWORD), box("adPw", Kind.PASSWORD, "ads.net"))
        assertEquals(listOf("user", "pw"), Fields.sameSite(page).map { it.id })
        // Tapping the box in the frame fills the frame, as that site.
        val frame = listOf(box("user", Kind.USER), box("pw", Kind.PASSWORD), box("adPw", Kind.PASSWORD, "ads.net", focused = true))
        assertEquals(listOf("adPw"), Fields.sameSite(frame).map { it.id })
        val insecure = listOf(box("pw", Kind.PASSWORD, focused = true), box("httpPw", Kind.PASSWORD, scheme = "http"))
        assertEquals(listOf("pw"), Fields.sameSite(insecure).map { it.id })
    }

    @Test fun browserAddressBarIsNotPartOfThePage() {
        val b = listOf(box("bar", Kind.TEXT, domain = null, scheme = null), box("pw", Kind.PASSWORD, focused = true))
        assertEquals(listOf("pw"), Fields.sameSite(b).map { it.id })
    }

    @Test fun usernameIsTheTextBoxBeforeThePassword() {
        val b = listOf(box("a", Kind.TEXT), box("b", Kind.TEXT), box("pw", Kind.PASSWORD), box("c", Kind.TEXT))
        assertEquals(listOf("b"), Fields.usernames(b))
        assertEquals(emptyList<String>(), Fields.usernames(listOf(box("a", Kind.TEXT))))
    }

    @Test fun hintsAsChromeAndAppsSendThem() {
        fun k(hint: String) = Fields.kindOf(listOf(hint), mapOf("type" to "text"), 0, "", true)
        assertEquals(Kind.OTP, k("one-time-code"))
        assertEquals(Kind.OTP, k("2faappotpcode"))
        assertEquals(Kind.PASSWORD, k("current-password"))
        assertEquals(Kind.USER, k("username"))
        assertEquals(Kind.TEXT, k("given-name"))
    }

    @Test fun emptyEntriesFromAppsAreSkipped() {
        assertEquals(listOf("username"), Fields.lowerHints(arrayOf(null, "Username")))
        assertEquals(emptyList<String>(), Fields.lowerHints(null))
        assertEquals(mapOf("type" to "text", "id" to ""), Fields.lowerAttrs(listOf(null to "x", null to null, "Type" to "TEXT", "id" to null)))
        assertEquals(emptyMap<String, String>(), Fields.lowerAttrs(null))
    }

    @Test fun visiblePasswordTypeAloneIsNotAPassword() {
        val t = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        fun k(words: String) = Fields.kindOf(emptyList(), emptyMap(), t, words, true)
        assertEquals(Kind.USER, k("username"))
        assertEquals(Kind.TEXT, k("nickname"))
        assertEquals(Kind.PASSWORD, k("password_field"))
        assertEquals(Kind.PASSWORD, Fields.kindOf(emptyList(), emptyMap(), InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD, "", true))
    }
}
