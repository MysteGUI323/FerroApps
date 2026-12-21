package com.mystegui.ferrokey

import android.app.Activity
import android.os.Bundle

/** A screen that can show logins: no screenshots, and it goes away when the vault locks itself. */
abstract class VaultActivity : Activity() {
    private val lockListener = { onLocked() }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        secure()
    }

    override fun onResume() {
        super.onResume()
        Session.onAutoLock += lockListener
    }

    override fun onPause() {
        super.onPause()
        Session.onAutoLock -= lockListener
    }

    /** The idle time ran out while this screen was open. */
    protected open fun onLocked() = finish()
}
