package com.mystegui.ferrokey.autofill

import android.os.Build
import android.os.CancellationSignal
import android.service.autofill.AutofillService
import android.service.autofill.FillCallback
import android.service.autofill.FillRequest
import android.service.autofill.SaveCallback
import android.service.autofill.SaveRequest
import com.mystegui.ferrokey.Session

/** Android's autofill hook: offers ferrokey logins on login screens in apps and browsers. */
class FerroAutofillService : AutofillService() {
    override fun onFillRequest(req: FillRequest, cancel: CancellationSignal, cb: FillCallback) {
        val structure = req.fillContexts.lastOrNull()?.structure ?: return cb.onSuccess(null)
        val f = Fields.parse(structure)
        // Nothing to fill, or it's our own screen.
        if (f.isEmpty || f.packageName == packageName) return cb.onSuccess(null)
        val inline = if (Build.VERSION.SDK_INT >= 30) req.inlineSuggestionsRequest else null
        Session.reloadIfChanged(this)   // the PC may have synced a new password
        val b = FillBuilder(this, f, inline)
        cb.onSuccess(if (Session.unlocked) b.unlockedResponse() else b.lockedResponse())
    }

    // Logins are added in the app itself; autofill doesn't offer to save them.
    override fun onSaveRequest(req: SaveRequest, cb: SaveCallback) = cb.onSuccess()
}
