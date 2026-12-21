package com.mystegui.ferrokey.autofill

import android.app.AlertDialog
import android.app.assist.AssistStructure
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.autofill.AutofillManager
import android.view.inputmethod.InlineSuggestionsRequest
import android.widget.CheckBox
import android.widget.LinearLayout
import com.mystegui.ferrokey.EntryListView
import com.mystegui.ferrokey.Ink
import com.mystegui.ferrokey.Prefs
import com.mystegui.ferrokey.R
import com.mystegui.ferrokey.Session
import com.mystegui.ferrokey.UnlockView
import com.mystegui.ferrokey.VaultActivity
import com.mystegui.ferrokey.add
import com.mystegui.ferrokey.column
import com.mystegui.ferrokey.label
import com.mystegui.ferrokey.setScreen
import com.mystegui.ferrokey.vault.Entry
import com.mystegui.ferrokey.vault.SiteMatch

/**
 * Opened from an autofill row/chip. Unlocks if needed, then hands back one login to fill:
 *  - unlock: the one login that fits this screen, or the list when it's not exactly one.
 *  - pick:   the list, with "Remember for this app".
 *  - fill:   one login you already tapped, with a 2FA code that's still fresh.
 */
class AuthActivity : VaultActivity() {
    private lateinit var fields: Fields
    private var inline: InlineSuggestionsRequest? = null
    private val mode get() = intent.getStringExtra(EXTRA_MODE) ?: MODE_UNLOCK

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val s = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(AutofillManager.EXTRA_ASSIST_STRUCTURE, AssistStructure::class.java)
        else @Suppress("DEPRECATION") intent.getParcelableExtra(AutofillManager.EXTRA_ASSIST_STRUCTURE)
        if (s == null) { finish(); return }
        fields = Fields.parse(s)
        inline = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(EXTRA_INLINE, InlineSuggestionsRequest::class.java)
        else if (Build.VERSION.SDK_INT >= 30) @Suppress("DEPRECATION") intent.getParcelableExtra(EXTRA_INLINE) else null
        setResult(RESULT_CANCELED)
        if (Session.unlocked) next() else {
            val u = UnlockView(this, onUnlocked = { next() }, onPickFile = {
                startActivity(Intent(this, com.mystegui.ferrokey.MainActivity::class.java)); finish()
            })
            setScreen(u)
            u.autoBio()
        }
    }

    private fun next() {
        if (mode == MODE_FILL) intent.getStringExtra(EXTRA_ENTRY)?.let { Session.entry(it) }?.let { return deliver(it) }
        val found = FillBuilder(this, fields, inline).matches()
        if (mode == MODE_UNLOCK && found.size == 1) deliver(found[0]) else showPicker(found.map { it.id }.toSet())
    }

    private fun showPicker(fitting: Set<String>) {
        val where = fields.pageUrl?.let { SiteMatch.pageHost(it) } ?: appName()
        val canRemember = fields.pageUrl == null && !fields.inBrowser
        val remember = CheckBox(this).apply {
            text = getString(R.string.remember_for, where); setTextColor(Ink.TEXT_SOFT); isChecked = true
            // Web pages are matched by address; remembering only applies to apps.
            visibility = if (canRemember) android.view.View.VISIBLE else android.view.View.GONE
        }
        val list = EntryListView(this) { e -> chosen(e, canRemember && remember.isChecked) }
        list.first = fitting
        setScreen(column(16).apply {
            add(label(getString(R.string.pick_for, where), 20f, Ink.WHITE, bold = true))
            add(remember, 8)
            addView(list, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f).apply { topMargin = 12 })
        })
        list.refresh()
        list.search.requestFocus()
    }

    private fun chosen(e: Entry, remember: Boolean) {
        val url = fields.pageUrl
        // A login saved for another website: say so first, like the PC browser extension does.
        if (url != null && SiteMatch.score(e, url) == 0) {
            AlertDialog.Builder(this).setTitle(R.string.other_site_title)
                .setMessage(getString(R.string.other_site_text, e.title, SiteMatch.pageHost(url)))
                .setPositiveButton(R.string.fill_anyway) { _, _ -> deliver(e) }
                .setNegativeButton(android.R.string.cancel, null).show()
            return
        }
        if (remember) Prefs(this).link(fields.packageName, e.id)
        deliver(e)
    }

    private fun deliver(e: Entry) {
        Session.touch()
        val ds = FillBuilder(this, fields, inline).dataset(e)
        setResult(RESULT_OK, Intent().putExtra(AutofillManager.EXTRA_AUTHENTICATION_RESULT, ds))
        finish()
    }

    private fun appName(): String = runCatching {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(fields.packageName, 0)).toString()
    }.getOrDefault(fields.packageName)

    companion object {
        const val EXTRA_MODE = "mode"
        const val EXTRA_INLINE = "inline"
        const val MODE_UNLOCK = "unlock"
        const val MODE_PICK = "pick"
        const val MODE_FILL = "fill"
        const val EXTRA_ENTRY = "entry"
    }
}
