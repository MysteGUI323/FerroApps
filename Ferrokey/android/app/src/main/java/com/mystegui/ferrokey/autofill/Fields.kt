package com.mystegui.ferrokey.autofill

import android.app.assist.AssistStructure
import android.text.InputType
import android.view.View
import android.view.autofill.AutofillId

/** What a login screen looks like to us: which boxes to fill, and whose screen it is. */
class Fields(
    val username: List<AutofillId>,
    val password: List<AutofillId>,
    val otp: List<AutofillId>,
    val packageName: String,
    /** Only set for real browsers; other apps could claim any web address. */
    val pageUrl: String?,
) {
    val all: List<AutofillId> get() = username + password + otp
    val isEmpty: Boolean get() = all.isEmpty()
    val inBrowser: Boolean get() = packageName in BROWSERS

    internal enum class Kind { USER, PASSWORD, OTP, TEXT, OTHER }

    /** One text box, and the web address of the page or embedded frame it's in. */
    internal class Box<T>(val id: T, val kind: Kind, val domain: String?, val scheme: String?, val focused: Boolean)

    companion object {
        /** Apps whose reported web address we trust. A WebView inside any other app is treated as that app. */
        val BROWSERS = setOf(
            "com.android.chrome", "com.chrome.beta", "com.chrome.dev", "com.chrome.canary", "org.chromium.chrome",
            "org.mozilla.firefox", "org.mozilla.firefox_beta", "org.mozilla.fenix", "org.mozilla.focus",
            "com.brave.browser", "com.brave.browser_beta", "com.microsoft.emmx", "com.sec.android.app.sbrowser",
            "com.opera.browser", "com.opera.mini.native", "com.vivaldi.browser", "com.kiwibrowser.browser",
            "com.duckduckgo.mobile.android", "org.torproject.torbrowser", "app.vanadium.browser",
            "org.cromite.cromite", "io.github.jqssun.helium", "us.spotco.fennec_dos", "com.mi.globalbrowser",
        )

        fun parse(s: AssistStructure): Fields {
            val pkg = s.activityComponent.packageName
            val found = mutableListOf<Box<AutofillId>>()

            fun visit(n: AssistStructure.ViewNode, parentDomain: String?, parentScheme: String?) {
                if (n.visibility != View.VISIBLE) return
                val own = !n.webDomain.isNullOrEmpty()
                val domain = if (own) n.webDomain else parentDomain
                val scheme = if (own) n.webScheme else parentScheme
                val id = n.autofillId
                if (id != null && n.autofillType == View.AUTOFILL_TYPE_TEXT) found += Box(id, kind(n), domain, scheme, n.isFocused)
                for (i in 0 until n.childCount) visit(n.getChildAt(i), domain, scheme)
            }
            for (i in 0 until s.windowNodeCount) visit(s.getWindowNodeAt(i).rootViewNode, null, null)

            val boxes = if (pkg in BROWSERS) sameSite(found) else found
            val page = boxes.firstOrNull()?.takeIf { pkg in BROWSERS && it.domain != null }
            return Fields(
                usernames(boxes), boxes.ids(Kind.PASSWORD), boxes.ids(Kind.OTP), pkg,
                page?.let { "${it.scheme?.lowercase() ?: "https"}://${it.domain}" },
            )
        }

        private fun <T> List<Box<T>>.ids(k: Kind) = filter { it.kind == k }.map { it.id }

        /**
         * A page can embed a frame from another website. Only fill the boxes that are on the same site as
         * the one you tapped, and match logins to that site, so a frame doesn't get the page's login.
         * This needs the browser to say where the frame is from. Chromium 158 does; Chrome 134 sent only the form
         * you tapped, always under the page's own address.
         */
        internal fun <T> sameSite(boxes: List<Box<T>>): List<Box<T>> {
            val main = boxes.firstOrNull { it.focused } ?: boxes.firstOrNull { it.kind == Kind.PASSWORD } ?: boxes.firstOrNull() ?: return boxes
            return boxes.filter { it.domain.equals(main.domain, ignoreCase = true) && it.scheme.equals(main.scheme, ignoreCase = true) }
        }

        /** No labelled username box: use the text box right before the password, like most password managers. */
        internal fun <T> usernames(boxes: List<Box<T>>): List<T> = boxes.ids(Kind.USER).ifEmpty {
            val pw = boxes.indexOfFirst { it.kind == Kind.PASSWORD }
            listOfNotNull(boxes.take(maxOf(pw, 0)).lastOrNull { it.kind == Kind.TEXT }?.id)
        }

        // Apps fill these lists in themselves, and some leave empty (null) entries in them.
        internal fun lowerHints(hints: Array<out String?>?): List<String> = hints?.mapNotNull { it?.lowercase() } ?: emptyList()

        internal fun lowerAttrs(attrs: List<Pair<String?, String?>>?): Map<String, String> =
            attrs?.mapNotNull { (name, value) -> name?.let { it.lowercase() to (value ?: "").lowercase() } }?.toMap() ?: emptyMap()

        private fun kind(n: AssistStructure.ViewNode): Kind {
            val attrs = lowerAttrs(n.htmlInfo?.attributes?.map { it?.first to it?.second })
            val isInput = n.className?.contains("EditText") == true ||
                (n.htmlInfo?.tag == "input" && attrs["type"] in setOf(null, "text", "tel"))
            return kindOf(
                lowerHints(n.autofillHints), attrs, n.inputType,
                listOfNotNull(n.idEntry, n.hint, attrs["name"], attrs["id"], attrs["placeholder"]).joinToString(" ").lowercase(), isInput,
            )
        }

        internal fun kindOf(hints: List<String>, attrs: Map<String, String>, inputType: Int, words: String, isInput: Boolean): Kind {
            val type = attrs["type"]
            val auto = attrs["autocomplete"] ?: ""
            val variation = inputType and InputType.TYPE_MASK_VARIATION
            val text = inputType and InputType.TYPE_MASK_CLASS == InputType.TYPE_CLASS_TEXT
            val number = inputType and InputType.TYPE_MASK_CLASS == InputType.TYPE_CLASS_NUMBER

            // Apps say "smsOTPCode" or "2faAppOTPCode"; Chrome passes on the page's "one-time-code".
            if (hints.any { "otp" in it || "onetimecode" in it.replace("-", "") || "2fa" in it } || "one-time-code" in auto) return Kind.OTP
            if (hints.any { "password" in it } || type == "password" || "password" in auto ||
                (text && variation in PASSWORD_VARIATIONS) ||
                // Many apps mark ordinary boxes "visible password" just to turn off autocorrect.
                (text && variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD && "pass" in words) ||
                (number && variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD)) return Kind.PASSWORD
            if (hints.any { it == "username" || it == "emailaddress" || it == "email" } || type == "email" ||
                "username" in auto || "email" in auto ||
                (text && variation in EMAIL_VARIATIONS) ||
                listOf("user", "email", "e-mail", "login", "account").any { it in words }) return Kind.USER
            if ("search" in words) return Kind.OTHER
            return if (isInput) Kind.TEXT else Kind.OTHER
        }

        private val PASSWORD_VARIATIONS = setOf(InputType.TYPE_TEXT_VARIATION_PASSWORD, InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD)
        private val EMAIL_VARIATIONS = setOf(InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS, InputType.TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS)
    }
}
