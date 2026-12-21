package com.mystegui.ferrokey

import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.text.method.LinkMovementMethod
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.mystegui.ferrokey.vault.Entry
import com.mystegui.ferrokey.vault.Totp

/** One login: username, password (hidden until tapped), live 2FA code, copy buttons, and Edit. */
class EntryActivity : VaultActivity() {
    private val main = Handler(Looper.getMainLooper())
    private var ticker: Runnable? = null

    override fun onResume() {
        super.onResume()
        val e = Session.entry(intent.getStringExtra(EXTRA_ID) ?: "")
        if (e == null) { finish(); return }   // locked or deleted meanwhile
        setScreen(ScrollView(this).apply { setBackgroundColor(Ink.BLACK); addView(build(e)) })
    }

    override fun onPause() {
        super.onPause()
        ticker?.let(main::removeCallbacks)
    }

    private fun build(e: Entry) = column(20).apply {
        add(label(e.title, 26f, Ink.WHITE, bold = true))
        if (e.group.isNotEmpty()) add(label(e.group, 14f, Ink.TEXT_FAINT), 2)

        if (e.username.isNotEmpty()) add(field(getString(R.string.username), e.username, false), 20)
        if (e.email.isNotEmpty()) add(field(getString(R.string.email), e.email, false), 14)
        if (e.password.isNotEmpty()) add(passwordField(e.password), 14)
        if (Totp.parse(e.totp) != null) add(totpField(e.totp), 14)
        if (e.urls.isNotEmpty()) {
            add(label(getString(R.string.websites), 13f, Ink.TEXT_FAINT), 20)
            e.urls.forEach { u ->
                add(label(u, 15f, Ink.BLUE_LIGHT).apply {
                    setOnClickListener { runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(if ("://" in u) u else "https://$u"))) } }
                }, 4)
            }
        }
        if (e.notes.isNotEmpty()) {
            add(label(getString(R.string.notes), 13f, Ink.TEXT_FAINT), 20)
            add(label(e.notes, 15f, Ink.TEXT_SOFT).apply { setTextIsSelectable(true); movementMethod = LinkMovementMethod.getInstance() }, 4)
        }
        if (Session.canEdit(this@EntryActivity)) add(button(getString(R.string.edit)) {
            startActivity(Intent(this@EntryActivity, EditActivity::class.java).putExtra(EditActivity.EXTRA_ID, e.id))
        }, 28)
        else add(label(getString(R.string.read_only_note), 13f, Ink.TEXT_FAINT), 28)
    }

    private fun card(title: String, value: TextView, vararg buttons: android.view.View) = column(14).apply {
        background = box(Ink.PANEL, Ink.DIVIDER)
        add(label(title, 13f, Ink.TEXT_FAINT))
        val r = row()
        r.add(value, weight = 1f)
        buttons.forEach { b -> r.add(b, width = LinearLayout.LayoutParams.WRAP_CONTENT).also { (it.layoutParams as LinearLayout.LayoutParams).marginStart = dpi(8) } }
        add(r, 6)
    }

    private fun field(title: String, value: String, secret: Boolean) =
        card(title, label(value, 17f, Ink.WHITE).apply { setTextIsSelectable(true) },
            button(getString(R.string.copy)) { Session.touch(); Clip.copy(this, value, secret, title.lowercase()) })

    private fun passwordField(pw: String): android.view.View {
        val dots = "•".repeat(minOf(pw.length, 16))
        val v = label(dots, 17f, Ink.WHITE).apply { typeface = android.graphics.Typeface.MONOSPACE }
        lateinit var show: android.widget.Button
        show = button(getString(R.string.show)) {
            Session.touch()
            val hidden = v.text == dots
            v.text = if (hidden) pw else dots
            show.text = getString(if (hidden) R.string.hide else R.string.show)
        }
        return card(getString(R.string.password), v, show,
            button(getString(R.string.copy)) { Session.touch(); Clip.copy(this, pw, true, getString(R.string.password).lowercase()) })
    }

    private fun totpField(spec: String): android.view.View {
        val parsed = Totp.parse(spec)!!
        val v = label("", 22f, Ink.WHITE, bold = true).apply { typeface = android.graphics.Typeface.MONOSPACE }
        val left = label("", 13f, Ink.TEXT_FAINT)
        val tick = object : Runnable {
            override fun run() {
                val now = System.currentTimeMillis() / 1000
                val c = Totp.code(parsed, now)
                v.text = c.chunked(3).joinToString(" ")
                left.text = getString(R.string.seconds_left, parsed.period - (now % parsed.period).toInt())
                main.postDelayed(this, 1000)
            }
        }
        ticker = tick; tick.run()
        return card(getString(R.string.totp), v,
            button(getString(R.string.copy)) {
                Session.touch(); Clip.copy(this, Totp.code(parsed, System.currentTimeMillis() / 1000), true, getString(R.string.totp_short))
            }).apply { add(left, 4) }
    }

    companion object { const val EXTRA_ID = "id" }
}
