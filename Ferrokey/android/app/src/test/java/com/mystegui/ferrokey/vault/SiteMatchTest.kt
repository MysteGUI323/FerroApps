package com.mystegui.ferrokey.vault

import org.junit.Assert.assertEquals
import org.junit.Test

class SiteMatchTest {
    private fun e(vararg urls: String) = Entry("i", "t", "", "", "", urls.toList(), "", "", "")

    @Test fun sameHostAndSubdomain() {
        assertEquals(100, SiteMatch.score(e("https://discord.com/login"), "https://www.discord.com/app"))
        assertEquals(60, SiteMatch.score(e("https://google.com"), "https://accounts.google.com/x"))
        assertEquals(60, SiteMatch.score(e("shop.example.co.uk"), "https://example.co.uk"))
    }

    @Test fun lookAlikesDontMatch() {
        assertEquals(0, SiteMatch.score(e("https://discord.com"), "https://discord.com.evil.net"))
        assertEquals(0, SiteMatch.score(e("https://discord.com"), "https://discordd.com"))
        assertEquals(0, SiteMatch.score(e("https://alice.github.io"), "https://bob.github.io"))
        assertEquals(0, SiteMatch.score(e("https://bank.co.uk"), "https://other.co.uk"))
    }

    @Test fun neverDowngradeToHttp() {
        assertEquals(0, SiteMatch.score(e("https://discord.com"), "http://discord.com"))
        assertEquals(100, SiteMatch.score(e("discord.com"), "http://discord.com"))
    }
}
