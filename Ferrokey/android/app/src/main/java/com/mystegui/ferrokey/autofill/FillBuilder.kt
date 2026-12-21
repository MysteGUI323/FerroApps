package com.mystegui.ferrokey.autofill

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.IntentSender
import android.graphics.drawable.Icon
import android.os.Build
import android.service.autofill.Dataset
import android.service.autofill.FillResponse
import android.service.autofill.InlinePresentation
import android.view.autofill.AutofillValue
import android.view.inputmethod.InlineSuggestionsRequest
import android.widget.RemoteViews
import android.annotation.TargetApi
import androidx.autofill.inline.UiVersions
import androidx.autofill.inline.v1.InlineSuggestionUi
import com.mystegui.ferrokey.MainActivity
import com.mystegui.ferrokey.Prefs
import com.mystegui.ferrokey.R
import com.mystegui.ferrokey.Session
import com.mystegui.ferrokey.vault.Entry
import com.mystegui.ferrokey.vault.SiteMatch
import com.mystegui.ferrokey.vault.Totp

/**
 * Builds what Android shows: the drop-down rows, and on Android 11+ the inline chips that
 * keyboards such as MysteGUI Keyboard draw above their keys.
 */
class FillBuilder(private val ctx: Context, private val f: Fields, private val inline: InlineSuggestionsRequest?) {
    private var inlineIndex = 0

    private companion object {
        /** Every row needs its own PendingIntent, or a later one would replace its extras. */
        val nextCode = java.util.concurrent.atomic.AtomicInteger()
    }

    /** Logins that belong to this screen: by web address in browsers, by "remembered" link in apps. */
    fun matches(): List<Entry> = when {
        f.pageUrl != null -> SiteMatch.forUrl(Session.entries, f.pageUrl)
        f.inBrowser -> emptyList()   // unknown page: nothing can vouch for it
        else -> Prefs(ctx).linkFor(f.packageName)?.let { id -> listOfNotNull(Session.entry(id)) } ?: emptyList()
    }

    /** Unlocked: one row per matching login, then "Pick a login…". */
    fun unlockedResponse(): FillResponse {
        val b = FillResponse.Builder()
        val found = matches().take(5)
        found.forEach {
            // A 2FA code expires within seconds, so it's worked out when you tap, not now.
            b.addDataset(if (f.otp.isNotEmpty() && Totp.parse(it.totp) != null) actionDataset(it.title, AuthActivity.MODE_FILL, false, it) else dataset(it))
        }
        b.addDataset(pickDataset(pinned = found.isNotEmpty()))
        return b.build()
    }

    /**
     * Locked: a single "Unlock ferrokey" row/chip. It's a dataset that needs authentication, so
     * whatever AuthActivity hands back is filled straight away, with no second tap.
     */
    fun lockedResponse(): FillResponse =
        FillResponse.Builder().addDataset(actionDataset(ctx.getString(R.string.af_unlock), AuthActivity.MODE_UNLOCK, pinned = false)).build()

    @Suppress("DEPRECATION")
    @SuppressLint("NewApi")
    fun dataset(e: Entry): Dataset {
        val title = e.title
        val sub = e.loginName.ifEmpty { null }
        val pres = row(title, sub)
        val chip = inlineChip(title, sub, pinned = false)
        val b = if (Build.VERSION.SDK_INT >= 30 && chip != null) Dataset.Builder(pres).setInlinePresentation(chip) else Dataset.Builder(pres)
        var any = false
        fun put(ids: List<android.view.autofill.AutofillId>, v: String) {
            if (v.isEmpty()) return
            ids.forEach { b.setValue(it, AutofillValue.forText(v)); any = true }
        }
        put(f.username, e.loginName)
        put(f.password, e.password)
        if (f.otp.isNotEmpty()) put(f.otp, Totp.code(e.totp) ?: "")
        if (!any) f.all.forEach { b.setValue(it, null) }   // nothing to put here; still a valid row
        return b.build()
    }

    /**
     * "Pick a login…": opens the list. Pinned next to real logins (MysteGUI Keyboard puts it first,
     * Gboard at the edge); a normal chip when it's alone, since a strip of only pinned chips isn't shown.
     */
    private fun pickDataset(pinned: Boolean) = actionDataset(ctx.getString(R.string.af_pick), AuthActivity.MODE_PICK, pinned)

    @Suppress("DEPRECATION")
    @SuppressLint("NewApi")
    private fun actionDataset(title: String, mode: String, pinned: Boolean, e: Entry? = null): Dataset {
        val sub = e?.loginName?.ifEmpty { null }
        val chip = inlineChip(title, sub, pinned)
        val b = if (Build.VERSION.SDK_INT >= 30 && chip != null) Dataset.Builder(row(title, sub)).setInlinePresentation(chip)
        else Dataset.Builder(row(title, sub))
        f.all.forEach { b.setValue(it, null) }
        b.setAuthentication(authSender(mode, e?.id))
        return b.build()
    }

    private fun row(title: String, sub: String?) = RemoteViews(ctx.packageName, R.layout.af_item).apply {
        setTextViewText(R.id.af_title, title)
        if (sub == null) setViewVisibility(R.id.af_sub, android.view.View.GONE) else setTextViewText(R.id.af_sub, sub)
    }

    private fun authSender(mode: String, entryId: String?): IntentSender {
        val i = Intent(ctx, AuthActivity::class.java).putExtra(AuthActivity.EXTRA_MODE, mode).putExtra(AuthActivity.EXTRA_ENTRY, entryId)
        if (Build.VERSION.SDK_INT >= 30 && inline != null) i.putExtra(AuthActivity.EXTRA_INLINE, inline as android.os.Parcelable)
        val code = nextCode.incrementAndGet()
        return PendingIntent.getActivity(ctx, code, i, PendingIntent.FLAG_CANCEL_CURRENT or PendingIntent.FLAG_MUTABLE).intentSender
    }

    /** The chip inside the keyboard, sized and styled the way the keyboard asked. Android 11+. */
    private fun inlineChip(title: String, sub: String?, pinned: Boolean): InlinePresentation? {
        if (Build.VERSION.SDK_INT < 30 || inline == null) return null
        return chip30(title, sub, pinned)
    }

    @TargetApi(30)
    @SuppressLint("RestrictedApi")
    private fun chip30(title: String, sub: String?, pinned: Boolean): InlinePresentation? {
        val specs = inline!!.inlinePresentationSpecs
        if (specs.isEmpty() || inlineIndex >= inline.maxSuggestionCount) return null
        val spec = specs[minOf(inlineIndex, specs.size - 1)]
        if (!UiVersions.getVersions(spec.style).contains(UiVersions.INLINE_UI_VERSION_1)) return null
        inlineIndex++
        // Long-pressing a chip opens ferrokey (Android requires somewhere to go).
        val attribution = PendingIntent.getActivity(ctx, 0, Intent(ctx, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val content = InlineSuggestionUi.newContentBuilder(attribution)
            .setTitle(title)
            .setStartIcon(Icon.createWithResource(ctx, R.drawable.ic_key))
            .setContentDescription(listOfNotNull(title, sub).joinToString(", "))
        if (sub != null) content.setSubtitle(sub)
        return InlinePresentation(content.build().slice, spec, pinned)
    }
}
