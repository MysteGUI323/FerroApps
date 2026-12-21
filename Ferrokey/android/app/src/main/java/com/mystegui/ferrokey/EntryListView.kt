package com.mystegui.ferrokey

import android.app.Activity
import android.text.Editable
import android.text.TextWatcher
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.LinearLayout
import android.widget.ListView
import com.mystegui.ferrokey.vault.Entry

/** Search box + list of entries. Tapping one calls [onPick]. */
class EntryListView(private val a: Activity, private val onPick: (Entry) -> Unit) : LinearLayout(a) {
    private var shown: List<Entry> = emptyList()
    /** Entry ids to list first (the logins that fit the screen being filled). */
    var first: Set<String> = emptySet()
    val search = a.field(a.getString(R.string.search))
    private val empty = a.label("", 15f, Ink.TEXT_FAINT)
    private val adapter = object : BaseAdapter() {
        override fun getCount() = shown.size
        override fun getItem(p: Int) = shown[p]
        override fun getItemId(p: Int) = p.toLong()
        override fun getView(p: Int, convert: View?, parent: ViewGroup): View {
            val e = shown[p]
            val v = (convert as? LinearLayout) ?: a.column(0).apply {
                setPadding(a.dpi(4), a.dpi(12), a.dpi(4), a.dpi(12))
                add(a.label("", 17f, Ink.WHITE)); add(a.label("", 14f, Ink.TEXT_FAINT), 2)
            }
            (v.getChildAt(0) as android.widget.TextView).text = e.title
            (v.getChildAt(1) as android.widget.TextView).text = listOf(e.loginName, e.group).filter { it.isNotEmpty() }.joinToString("  ·  ")
            return v
        }
    }

    init {
        orientation = VERTICAL
        add(search)
        add(empty, 16)
        val list = ListView(a).apply {
            this.adapter = this@EntryListView.adapter
            divider = android.graphics.drawable.ColorDrawable(Ink.DIVIDER); dividerHeight = 1
            setOnItemClickListener { _, _, p, _ -> Session.touch(); onPick(shown[p]) }
        }
        addView(list, LayoutParams(LayoutParams.MATCH_PARENT, 0, 1f).apply { topMargin = a.dpi(8) })
        search.addTextChangedListener(object : TextWatcher {
            override fun afterTextChanged(s: Editable?) { Session.touch(); refresh() }
            override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
        })
    }

    fun refresh() {
        val q = search.text.toString().trim().lowercase()
        shown = Session.entries.sortedBy { if (it.id in first) 0 else 1 }.filter {
            q.isEmpty() || it.title.lowercase().contains(q) || it.loginName.lowercase().contains(q) ||
                it.urls.any { u -> u.lowercase().contains(q) } || it.group.lowercase().contains(q)
        }
        empty.text = when {
            Session.entries.isEmpty() -> a.getString(R.string.vault_empty)
            shown.isEmpty() -> a.getString(R.string.no_results)
            else -> ""
        }
        empty.visibility = if (empty.text.isEmpty()) GONE else VISIBLE
        adapter.notifyDataSetChanged()
    }
}
