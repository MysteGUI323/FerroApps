package com.mystegui.ferrokey.vault

/** Which logins belong to a web page. Same rules as the PC app's `src/browser.rs`. */
object SiteMatch {
    /** Same list as browser.rs / extension/shared.js: every subdomain is a different person's site. */
    private val SHARED_HOSTING = listOf(
        "github.io", "gitlab.io", "codeberg.page", "vercel.app", "netlify.app", "pages.dev", "workers.dev",
        "web.app", "firebaseapp.com", "herokuapp.com", "appspot.com", "blogspot.com", "azurewebsites.net",
        "cloudfront.net", "onrender.com", "glitch.me", "repl.co", "replit.app", "ngrok.io", "ngrok-free.app",
        "fly.dev", "railway.app", "surge.sh", "wordpress.com", "tumblr.com", "neocities.org", "itch.io",
        "carrd.co", "wixsite.com", "weebly.com", "myshopify.com", "notion.site", "s3.amazonaws.com",
        "translate.goog", "duckdns.org", "no-ip.org", "ddns.net",
    )
    private val TWO_PART = setOf("co", "com", "net", "org", "edu", "gov", "ac", "or", "ne", "go")

    fun pageHost(url: String): String? {
        val i = url.indexOf("://"); if (i < 0) return null
        val scheme = url.substring(0, i).lowercase()
        if (scheme != "http" && scheme != "https") return null
        var auth = url.substring(i + 3).split('/', '?', '#').first()
        auth = auth.substringAfterLast('@')
        val host = (if (auth.startsWith("[")) auth.substringBefore(']').removePrefix("[") else auth.substringBefore(':'))
            .lowercase().removePrefix("www.")
        return host.ifEmpty { null }
    }

    private fun entryHost(url: String) = if ("://" in url) pageHost(url) else pageHost("https://$url")

    private fun isIp(h: String) = h.all { it.isDigit() || it == '.' } || ':' in h

    fun registrableDomain(host: String): String {
        if (isIp(host) || '.' !in host) return host
        val labels = host.split('.')
        val n = labels.size
        val shared = SHARED_HOSTING.firstOrNull { host == it || host.endsWith(".$it") }?.count { it == '.' }?.plus(1)
        val twoPart = n >= 3 && labels[n - 1].length == 2 && labels[n - 2] in TWO_PART
        val keep = when { shared != null -> shared + 1; twoPart -> 3; else -> 2 }
        return labels.drop(maxOf(0, n - keep)).joinToString(".")
    }

    /** 100 = same host, 60 = same site, 0 = no. A login saved for https:// never fills on http://. */
    fun score(entry: Entry, pageUrl: String): Int {
        val page = pageHost(pageUrl) ?: return 0
        val site = registrableDomain(page)
        val insecure = pageUrl.startsWith("http://", ignoreCase = true)
        return entry.urls.asSequence()
            .filterNot { insecure && it.startsWith("https://", ignoreCase = true) }
            .mapNotNull { entryHost(it) }
            .map { h -> if (h == page) 100 else if (registrableDomain(h) == site) 60 else 0 }
            .maxOrNull() ?: 0
    }

    fun forUrl(entries: List<Entry>, pageUrl: String): List<Entry> =
        entries.map { it to score(it, pageUrl) }.filter { it.second > 0 }
            .sortedWith(compareByDescending<Pair<Entry, Int>> { it.second }.thenBy { it.first.title.lowercase() })
            .map { it.first }
}
