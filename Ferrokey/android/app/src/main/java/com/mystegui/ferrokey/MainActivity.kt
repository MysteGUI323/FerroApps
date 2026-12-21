package com.mystegui.ferrokey

import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.Gravity
import android.view.autofill.AutofillManager
import android.widget.LinearLayout
import com.mystegui.ferrokey.vault.VaultFile

/** Waits for the first sync, then unlock screen <-> entry list. */
class MainActivity : VaultActivity() {
    private lateinit var unlockView: UnlockView
    private lateinit var listView: EntryListView
    private lateinit var listScreen: LinearLayout
    private lateinit var autofillBanner: LinearLayout
    private lateinit var newButton: android.widget.Button
    private val main = Handler(Looper.getMainLooper())

    /** While the app is open, show what the PC syncs as soon as it arrives. */
    private val watch = object : Runnable {
        override fun run() {
            if (waiting) { if (Session.hasVault(this@MainActivity)) show(autoBio = true) }
            else if (Session.reloadIfChanged(this@MainActivity)) show()
            main.postDelayed(this, 2000)
        }
    }
    private var waiting = false

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        getExternalFilesDir(null)   // creates the folder the PC puts the vault in
        unlockView = UnlockView(this, onUnlocked = { show() }, onPickFile = { pickFile() })
        listView = EntryListView(this) { e ->
            startActivity(Intent(this, EntryActivity::class.java).putExtra(EntryActivity.EXTRA_ID, e.id))
        }
        autofillBanner = column(14).apply {
            background = box(Ink.PANEL, Ink.BLUE)
            add(label(getString(R.string.autofill_off), 15f, Ink.WHITE))
            add(button(getString(R.string.turn_on_autofill), primary = true) { enableAutofill() }, 10)
        }
        listScreen = column(16).apply {
            val top = row()
            top.add(label("ferrokey", 26f, Ink.WHITE, bold = true), weight = 1f)
            top.add(button(getString(R.string.settings)) { settings() }, width = LinearLayout.LayoutParams.WRAP_CONTENT)
            top.add(button(getString(R.string.lock)) { Session.lock(); show() }, width = LinearLayout.LayoutParams.WRAP_CONTENT)
                .also { (it.layoutParams as LinearLayout.LayoutParams).marginStart = dpi(8) }
            add(top)
            add(autofillBanner, 12)
            addView(listView, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f).apply { topMargin = dpi(12) })
            newButton = button(getString(R.string.new_login), primary = true) {
                startActivity(Intent(this@MainActivity, EditActivity::class.java))
            }
            add(newButton, 12)
        }
    }

    override fun onResume() {
        super.onResume()
        // Pick up changes from the PC. A file in a cloud folder may need a download first, so not on this thread.
        if (Session.unlocked) {
            if (Session.canEdit(this)) Session.reload(this)
            else Thread { Session.reload(this); main.post { if (!isFinishing && Session.unlocked) listView.refresh() } }.start()
        }
        show(autoBio = true)
        main.postDelayed(watch, 2000)
    }

    override fun onLocked() = show()

    override fun onPause() {
        super.onPause()
        main.removeCallbacks(watch)
    }

    private fun show(autoBio: Boolean = false) {
        waiting = !Session.hasVault(this)
        when {
            waiting -> setScreen(welcome())
            !Session.unlocked -> {
                setScreen(unlockView); unlockView.refresh()
                if (autoBio) unlockView.autoBio()
            }
            else -> {
                setScreen(listScreen)
                newButton.visibility = if (Session.canEdit(this)) android.view.View.VISIBLE else android.view.View.GONE
                autofillBanner.visibility = if (autofillOn()) android.view.View.GONE else android.view.View.VISIBLE
                listView.refresh()
                offerFingerprintOnce()
            }
        }
    }

    private fun welcome() = column(24).apply {
        gravity = Gravity.CENTER_VERTICAL
        add(label("ferrokey", 34f, Ink.WHITE, bold = true))
        add(label(getString(R.string.welcome), 16f, Ink.TEXT_SOFT), 12)
        add(button(getString(R.string.pick_vault)) { pickFile() }, 28)
    }

    private fun pickFile() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE); type = "*/*"
        }, REQ_PICK)
    }

    @Deprecated("Activity result API needs androidx; this app has no androidx activity dependency")
    override fun onActivityResult(req: Int, res: Int, data: Intent?) {
        super.onActivityResult(req, res, data)
        val uri: Uri = data?.data ?: return
        if (req != REQ_PICK || res != RESULT_OK) return
        // Check it's really a vault before remembering it.
        val ok = runCatching { contentResolver.openInputStream(uri)!!.use { VaultFile.header(ByteArray(128).let { b -> b.copyOf(maxOf(0, readUpTo(it, b))) }) } }
        if (ok.isFailure) {
            AlertDialog.Builder(this).setMessage(ok.exceptionOrNull()?.message ?: getString(R.string.err_cant_read))
                .setPositiveButton(android.R.string.ok, null).show()
            return
        }
        runCatching { contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
        Session.lock()
        BioKey.forget(Prefs(this))
        Prefs(this).vaultUri = uri
        show(autoBio = true)
    }

    private fun autofillOn() = getSystemService(AutofillManager::class.java)?.hasEnabledAutofillServices() == true

    private fun enableAutofill() {
        runCatching {
            startActivity(Intent(Settings.ACTION_REQUEST_SET_AUTOFILL_SERVICE).setData(Uri.parse("package:$packageName")))
        }.onFailure { startActivity(Intent(Settings.ACTION_SETTINGS)) }
    }

    private var offeredBio = false
    private fun offerFingerprintOnce() {
        val p = Prefs(this)
        if (offeredBio || p.bioBlob != null || !BioKey.available(this) || getPreferences(MODE_PRIVATE).getBoolean("bioAsked", false)) return
        offeredBio = true
        AlertDialog.Builder(this).setTitle(R.string.bio_offer_title).setMessage(R.string.bio_offer_text)
            .setPositiveButton(R.string.turn_on) { _, _ -> enableBio() }
            .setNegativeButton(R.string.not_now) { _, _ -> getPreferences(MODE_PRIVATE).edit().putBoolean("bioAsked", true).apply() }
            .show()
    }

    private fun enableBio() {
        val key = Session.vaultKey ?: return
        BioKey.enable(this, key) { ok, err ->
            if (!ok && err != null) AlertDialog.Builder(this).setMessage(err).setPositiveButton(android.R.string.ok, null).show()
        }
    }

    private fun settings() {
        Session.touch()
        val p = Prefs(this)
        val bioOn = p.bioBlob != null
        val picked = p.vaultUri != null
        val items = arrayOf(
            getString(if (bioOn) R.string.bio_turn_off else R.string.bio_turn_on),
            resources.getQuantityString(R.plurals.lock_after, p.lockMinutes, p.lockMinutes),
            getString(if (picked) R.string.use_synced else R.string.change_vault),
            getString(R.string.forget_links),
            getString(R.string.autofill_settings),
        )
        AlertDialog.Builder(this).setTitle(R.string.settings).setItems(items) { _, which ->
            when (which) {
                0 -> if (bioOn) BioKey.forget(p) else if (BioKey.available(this)) enableBio()
                    else AlertDialog.Builder(this).setMessage(R.string.bio_none).setPositiveButton(android.R.string.ok, null).show()
                1 -> pickLockTime()
                2 -> if (picked) { Session.lock(); p.vaultUri = null; show() } else pickFile()
                3 -> p.forgetLinks()
                4 -> enableAutofill()
            }
        }.show()
    }

    private fun pickLockTime() {
        val mins = intArrayOf(1, 5, 15, 60)
        AlertDialog.Builder(this).setTitle(R.string.lock_after_title)
            .setItems(mins.map { resources.getQuantityString(R.plurals.minutes, it, it) }.toTypedArray()) { _, i ->
                Prefs(this).lockMinutes = mins[i]
                Session.reload(this)   // applies the new time
            }.show()
    }

    private fun readUpTo(input: java.io.InputStream, b: ByteArray): Int {
        var n = 0
        while (n < b.size) { val r = input.read(b, n, b.size - n); if (r < 0) break; n += r }
        return n
    }

    companion object { private const val REQ_PICK = 1 }
}
