package com.mystegui.ferrokey

import android.app.Activity
import android.view.Gravity
import android.view.KeyEvent
import android.view.inputmethod.EditorInfo
import android.widget.LinearLayout
import com.mystegui.ferrokey.vault.NotAVault
import com.mystegui.ferrokey.vault.WrongPassword
import java.util.concurrent.Executors

/** Master password box + fingerprint button. Used by the app and by autofill's unlock screen. */
class UnlockView(private val a: Activity, private val onUnlocked: () -> Unit, onPickFile: () -> Unit) : LinearLayout(a) {
    private val pw = a.field(a.getString(R.string.master_password), password = true)
    private val status = a.label("", 14f, Ink.RED)
    private val unlockBtn = a.button(a.getString(R.string.unlock), primary = true) { unlock() }
    private val bioBtn = a.button(a.getString(R.string.use_fingerprint)) { bio() }

    init {
        orientation = VERTICAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(a.dpi(24), a.dpi(24), a.dpi(24), a.dpi(24))
        setBackgroundColor(Ink.BLACK)
        add(a.label("ferrokey", 34f, Ink.WHITE, bold = true))
        add(a.label(a.getString(R.string.unlock_hint), 15f, Ink.TEXT_FAINT), 6)
        add(pw, 28)
        add(unlockBtn, 12)
        add(bioBtn, 10)
        add(status, 14)
        add(a.button(a.getString(R.string.pick_again)) { onPickFile() }, 28)
        pw.imeOptions = EditorInfo.IME_ACTION_DONE
        pw.setOnEditorActionListener { _, id, ev ->
            if (id == EditorInfo.IME_ACTION_DONE || ev?.keyCode == KeyEvent.KEYCODE_ENTER) { unlock(); true } else false
        }
        refresh()
    }

    fun refresh() {
        bioBtn.visibility = if (Prefs(a).bioBlob != null && BioKey.available(a)) VISIBLE else GONE
    }

    /** Offer the fingerprint straight away when it's set up. */
    fun autoBio() { if (bioBtn.visibility == VISIBLE) bio() else pw.requestFocus() }

    private fun busy(on: Boolean) {
        unlockBtn.isEnabled = !on; bioBtn.isEnabled = !on; pw.isEnabled = !on
        unlockBtn.text = a.getString(if (on) R.string.unlocking else R.string.unlock)
    }

    private fun unlock() {
        val chars = CharArray(pw.text.length).also { pw.text.getChars(0, it.size, it, 0) }
        if (chars.isEmpty()) return
        busy(true); status.text = ""
        Executors.newSingleThreadExecutor().execute {
            val err = try { Session.unlockWithPassword(a, chars); null } catch (e: WrongPassword) {
                a.getString(R.string.err_wrong_password)
            } catch (e: NotAVault) { e.message } catch (e: Session.CantRead) { e.message } catch (e: OutOfMemoryError) {
                a.getString(R.string.err_memory)
            } finally { chars.fill('\u0000') }
            a.runOnUiThread {
                busy(false)
                if (err == null) { pw.text.clear(); onUnlocked() } else status.text = err
            }
        }
    }

    private fun bio() {
        status.text = ""
        BioKey.unlock(a) { key, err ->
            if (key == null) { if (err != null) status.text = err; refresh(); pw.requestFocus(); return@unlock }
            busy(true)
            Executors.newSingleThreadExecutor().execute {
                val e2 = try { Session.unlockWithKey(a, key); null } catch (e: WrongPassword) {
                    // Master password was changed on the PC: the saved fingerprint key is stale.
                    BioKey.forget(Prefs(a)); a.getString(R.string.err_password_changed)
                } catch (e: Exception) { e.message }
                a.runOnUiThread { busy(false); refresh(); if (e2 == null) onUnlocked() else status.text = e2 }
            }
        }
    }
}
