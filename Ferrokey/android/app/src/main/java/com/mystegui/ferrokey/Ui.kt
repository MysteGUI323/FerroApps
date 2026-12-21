package com.mystegui.ferrokey

import android.app.Activity
import android.content.Context
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/** Same colours as MysteGUI Keyboard: pure black, MysteGUI blue, white outlines. */
object Ink {
    const val BLACK = 0xFF000000.toInt()
    const val PANEL = 0xFF0D1018.toInt()
    const val LINE = 0xD9F4F7FC.toInt()
    const val WHITE = 0xFFFFFFFF.toInt()
    const val BLUE = 0xFF1F6FE0.toInt()
    const val BLUE_LIGHT = 0xFF7FB6FF.toInt()
    const val TEXT_SOFT = 0xFFD3DBE8.toInt()
    const val TEXT_FAINT = 0xFF8F9BB0.toInt()
    const val RED = 0xFFFF8A8D.toInt()
    const val DIVIDER = 0x26FFFFFF
}

fun Context.dpi(v: Int): Int = (v * resources.displayMetrics.density + 0.5f).toInt()

/** No screenshots, no previews in the recent-apps list. */
fun Activity.secure() = window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)

fun Context.box(fill: Int, stroke: Int = Ink.LINE, radius: Int = 12) = GradientDrawable().apply {
    setColor(fill); cornerRadius = dpi(radius).toFloat(); setStroke(dpi(1), stroke)
}

fun Context.column(pad: Int = 20) = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    setPadding(dpi(pad), dpi(pad), dpi(pad), dpi(pad))
    setBackgroundColor(Ink.BLACK)
}

fun Context.row() = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }

fun Context.label(text: CharSequence, size: Float = 15f, color: Int = Ink.TEXT_SOFT, bold: Boolean = false) =
    TextView(this).apply {
        this.text = text; setTextColor(color); setTextSize(TypedValue.COMPLEX_UNIT_SP, size)
        if (bold) typeface = Typeface.DEFAULT_BOLD
    }

fun Context.button(text: String, primary: Boolean = false, onClick: () -> Unit) = Button(this).apply {
    this.text = text; isAllCaps = false
    setTextColor(Ink.WHITE); setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
    background = box(if (primary) Ink.BLUE else Ink.PANEL, if (primary) Ink.BLUE else Ink.LINE)
    stateListAnimator = null
    minHeight = dpi(46)
    setPadding(dpi(16), 0, dpi(16), 0)
    setOnClickListener { onClick() }
}

fun Context.field(hint: String, password: Boolean = false) = EditText(this).apply {
    this.hint = hint; setHintTextColor(Ink.TEXT_FAINT); setTextColor(Ink.WHITE)
    background = box(Ink.PANEL, Ink.DIVIDER)
    setPadding(dpi(14), dpi(12), dpi(14), dpi(12))
    isSingleLine = true
    inputType = if (password) InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
    else InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
    // The vault screens fill nothing themselves: keep other autofill apps (and us) out.
    importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
}

fun LinearLayout.add(v: View, topMargin: Int = 0, weight: Float = 0f, width: Int = LinearLayout.LayoutParams.MATCH_PARENT): View {
    addView(v, LinearLayout.LayoutParams(if (weight > 0) 0 else width, LinearLayout.LayoutParams.WRAP_CONTENT, weight).apply {
        this.topMargin = context.dpi(topMargin)
    })
    return v
}

/**
 * setContentView, padded so nothing hides under the status bar, navigation bar or keyboard
 * (Android 15 draws apps edge to edge).
 */
fun Activity.setScreen(v: View) {
    (v.parent as? android.view.ViewGroup)?.removeView(v)
    val frame = android.widget.FrameLayout(this).apply { setBackgroundColor(Ink.BLACK) }
    frame.addView(v, android.widget.FrameLayout.LayoutParams(-1, -1))
    frame.setOnApplyWindowInsetsListener { f, insets ->
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            val i = insets.getInsets(android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.ime() or android.view.WindowInsets.Type.displayCutout())
            f.setPadding(i.left, i.top, i.right, i.bottom)
        } else @Suppress("DEPRECATION") f.setPadding(insets.systemWindowInsetLeft, insets.systemWindowInsetTop, insets.systemWindowInsetRight, insets.systemWindowInsetBottom)
        insets
    }
    setContentView(frame)
}
