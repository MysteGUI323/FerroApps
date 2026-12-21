# Ferrokey for Android Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A read-only Android app that opens the PC's `vault.fkv`, shows entries, and fills them through Android Autofill (with inline chips for MysteGUI Keyboard).

**Architecture:** Plain-View Kotlin app in `android/`. A pure-JVM core (`vault/`) does the FKV1 format, crypto, JSON, site matching and TOTP, and is unit-tested on the JVM against a vault written by the Rust code. Android layers on top: a process-wide `Session` holding the unlocked entries, activities for setup/unlock/list/detail, and an `AutofillService`.

**Tech Stack:** AGP 9.5.3, Kotlin 2.2.21, Gradle 9.9.3, BouncyCastle `bcprov-jdk18on:1.80.2` (Argon2id, ChaCha20-Poly1305 for JVM tests), `androidx.autofill:autofill:1.1.0` (inline chip UI), JUnit 4.

**Spec:** `docs/superpowers/specs/2026-12-15-android-app-design.md`

## Global Constraints
- minSdk 28, compileSdk 36, targetSdk 35, package `com.mystegui.ferrokey`.
- Never write to the vault file. No INTERNET permission.
- FKV1 header: `"FKV1"`, version 1, m/t/p u32 LE, 16-byte salt, 24-byte nonce; whole 57-byte header is AAD. Refuse m>2 GiB-in-KiB (2097152), t>50, p==0 or p>64.
- Clipboard secrets: `ClipDescription.EXTRA_IS_SENSITIVE`, cleared after 20 s.
- Auto-lock: 5 idle minutes (app-local setting).

## Review Focus
- Wrong master password: shows "Wrong master password", never crashes. (VaultTest.wrongPassword)
- Look-alike / http-vs-https domains must not match. (SiteMatchTest)
- Vault file moved or permission revoked by the picker provider: unlock screen says so and offers "Pick vault again".
- Entries whose JSON lacks optional fields (old vaults): parse with defaults. (VaultTest.minimalJson)
- Autofill request while locked: offers a single "Unlock Ferrokey" dataset that opens the unlock screen, then returns the filled dataset.

---

### Task 1: Project + vault core
**Files:** `android/settings.gradle.kts`, `android/build.gradle.kts`, `android/gradle.properties`, `android/gradle/wrapper/*`, `android/app/build.gradle.kts`, `android/app/src/main/java/com/mystegui/ferrokey/vault/{XChaCha.kt,VaultFile.kt,Entry.kt}`, test `android/app/src/test/.../VaultTest.kt`, fixture `android/app/src/test/resources/test.fkv` (made with the Rust code, password `hunter2`, fast KDF).
**Produces:** `VaultFile.open(bytes: ByteArray, password: CharArray): Unlocked`, `VaultFile.openWithKey(bytes, key: ByteArray): List<Entry>`, `Unlocked(key: ByteArray, entries: List<Entry>)`, `class WrongPassword: Exception`, `data class Entry(id,title,username,email,password,urls,notes,totp,group)` with `loginName`.
- [ ] Tests: opens fixture, finds entry "Discord" with password "s3cret"; wrong password throws `WrongPassword`; flipped header byte throws; unsafe KDF throws; minimal JSON parses.
- [ ] XChaCha = HChaCha20(key, nonce[0..16]) subkey + ChaCha20-Poly1305 with nonce `0000 || nonce[16..24]`.
- [ ] `./gradlew :app:testDebugUnitTest` passes.

### Task 2: Site matching + TOTP
**Files:** `vault/SiteMatch.kt`, `vault/Totp.kt`, tests.
**Produces:** `SiteMatch.matches(entryUrl: String, pageUrl: String): Boolean`, `Totp.code(spec: String, nowSecs: Long): String`, `Totp.period(spec): Int`.
- [ ] Port of `browser.rs` rules (read it first): scheme must not downgrade, registrable domain must be equal, shared-hosting suffixes are their own site.
- [ ] TOTP RFC 6238 vector: secret `GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ`, t=59 → `287082`; otpauth `digits`/`period`/`algorithm` honoured.

### Task 3: Android app shell
**Files:** `AndroidManifest.xml`, `Session.kt`, `Prefs.kt`, `BioKey.kt`, `SetupActivity`/`UnlockActivity`/`MainActivity`/`EntryActivity`, `Clip.kt`, resources.
- [ ] Pick file with `ACTION_OPEN_DOCUMENT` + persistable permission; unlock (Argon2 on a background thread); fingerprint via Keystore-wrapped key; list + search; detail with copy + live TOTP; auto-lock; `FLAG_SECURE` on windows.
- [ ] `assembleDebug` succeeds; runs in emulator.

### Task 4: Autofill service
**Files:** `autofill/FerroAutofillService.kt`, `autofill/Fields.kt`, `autofill/AuthActivity.kt`, `res/xml/autofill_service.xml`.
- [ ] Parse structure for username/password fields and web domain; match entries by URL or remembered package link; build datasets with inline presentations when `inlineSuggestionsRequest` is present; locked → authentication dataset; picker → "Remember for this app".
- [ ] Manually verified in emulator with a test login form.
