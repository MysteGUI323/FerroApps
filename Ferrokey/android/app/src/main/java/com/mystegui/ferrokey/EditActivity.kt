package com.mystegui.ferrokey

import android.app.AlertDialog
import android.os.Bundle
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import com.mystegui.ferrokey.vault.Entry
import com.mystegui.ferrokey.vault.Totp
import com.mystegui.ferrokey.vault.VaultEdit
import java.util.UUID

/** Add a login, or change or delete one. The PC picks the change up at the next USB sync. */
class EditActivity : VaultActivity() {
    private var old: Entry? = null
    private lateinit var id: String
    private lateinit var title: EditText
    private lateinit var username: EditText
    private lateinit var email: EditText
    private lateinit var password: EditText
    private lateinit var totp: EditText
    private lateinit var urls: EditText
    private lateinit var group: EditText
    private lateinit var notes: EditText
    private var start: Map<String, Any> = emptyMap()

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val wanted = intent.getStringExtra(EXTRA_ID)
        old = wanted?.let { Session.entry(it) }
        if (!Session.unlocked || (wanted != null && old == null)) { finish(); return }
        id = old?.id ?: UUID.randomUUID().toString()
        setScreen(ScrollView(this).apply { setBackgroundColor(Ink.BLACK); addView(build()) })
        start = VaultEdit.fields(typed())
    }

    override fun onResume() {
        super.onResume()
        if (!Session.unlocked) finish()   // locked meanwhile: don't leave a password on screen
    }

    private fun build() = column(20).apply {
        val e = old
        add(label(getString(if (e == null) R.string.new_login else R.string.edit_login), 26f, Ink.WHITE, bold = true))
        title = input(R.string.title, e?.title)
        username = input(R.string.username, e?.username)
        email = input(R.string.email, e?.email, InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS)

        val visible = InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        val hidden = InputType.TYPE_TEXT_VARIATION_PASSWORD
        password = input(R.string.password, e?.password, if (e == null) visible else hidden)
        lateinit var show: android.widget.Button
        fun reveal(on: Boolean) {
            val at = password.selectionEnd
            password.inputType = InputType.TYPE_CLASS_TEXT or (if (on) visible else hidden)
            password.setSelection(at.coerceIn(0, password.length()))
            show.text = getString(if (on) R.string.hide else R.string.show)
        }
        show = button(getString(if (e == null) R.string.hide else R.string.show)) {
            reveal(password.inputType and InputType.TYPE_MASK_VARIATION == hidden)
        }
        add(row().apply {
            add(show, weight = 1f)
            add(button(getString(R.string.generate)) { password.setText(VaultEdit.generatePassword()); reveal(true) }, weight = 1f)
                .also { (it.layoutParams as LinearLayout.LayoutParams).marginStart = dpi(8) }
        }, 8)

        totp = input(R.string.totp_setup, e?.totp, hidden)
        urls = input(R.string.websites_one_per_line, e?.urls?.joinToString("\n"), InputType.TYPE_TEXT_VARIATION_URI, lines = 2)
        group = input(R.string.group, e?.group)
        notes = input(R.string.notes, e?.notes, InputType.TYPE_TEXT_FLAG_CAP_SENTENCES, lines = 3)

        add(button(getString(R.string.save), primary = true) { save() }, 24)
        if (e != null) add(button(getString(R.string.delete)) { confirmDelete(e) }, 10)
        add(label(getString(R.string.syncs_note), 13f, Ink.TEXT_FAINT), 16)
    }

    private fun LinearLayout.input(name: Int, value: String?, kind: Int = InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS, lines: Int = 1): EditText {
        add(label(getString(name), 13f, Ink.TEXT_FAINT), 16)
        val f = field("").apply {
            inputType = InputType.TYPE_CLASS_TEXT or kind or (if (lines > 1) InputType.TYPE_TEXT_FLAG_MULTI_LINE else 0)
            contentDescription = getString(name)
            if (lines > 1) { isSingleLine = false; minLines = lines; gravity = android.view.Gravity.TOP }
            setText(value ?: "")
            addTextChangedListener(object : TextWatcher {
                override fun afterTextChanged(s: Editable?) = Session.touch()
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            })
        }
        add(f, 4)
        return f
    }

    private fun typed() = Entry(
        id = id,
        title = title.text.toString().trim(),
        username = username.text.toString().trim(),
        email = email.text.toString().trim(),
        password = password.text.toString(),
        urls = urls.text.lines().map { it.trim() }.filter { it.isNotEmpty() },
        notes = notes.text.toString(),
        totp = totp.text.toString().trim(),
        group = group.text.toString().trim(),
    )

    private fun save() {
        val e = typed()
        if (e.title.isEmpty()) { title.error = getString(R.string.err_title); title.requestFocus(); return }
        if (e.totp.isNotEmpty() && Totp.parse(e.totp) == null) { totp.error = getString(R.string.err_totp); totp.requestFocus(); return }
        if (old != null && VaultEdit.fields(e) == start) { finish(); return }
        write { v, now -> VaultEdit.put(v, e, old, now) }
    }

    private fun confirmDelete(e: Entry) {
        AlertDialog.Builder(this).setMessage(getString(R.string.delete_question, e.title))
            .setPositiveButton(R.string.delete) { _, _ -> write { v, now -> VaultEdit.delete(v, e.id, now) } }
            .setNegativeButton(android.R.string.cancel, null).show()
    }

    private fun write(change: (org.json.JSONObject, Long) -> Unit) {
        val err = try { Session.edit(this, change); null } catch (e: Exception) { e.message ?: e.toString() }
        if (err == null) finish()
        else AlertDialog.Builder(this).setMessage(getString(R.string.err_save, err)).setPositiveButton(android.R.string.ok, null).show()
    }

    @Deprecated("Still called: the app doesn't opt in to predictive back")
    @android.annotation.SuppressLint("GestureBackNavigation")
    override fun onBackPressed() {
        if (start.isEmpty() || VaultEdit.fields(typed()) == start) { finish(); return }
        AlertDialog.Builder(this).setMessage(R.string.discard_question)
            .setPositiveButton(R.string.discard) { _, _ -> finish() }
            .setNegativeButton(R.string.keep_editing, null).show()
    }

    companion object { const val EXTRA_ID = "id" }
}
