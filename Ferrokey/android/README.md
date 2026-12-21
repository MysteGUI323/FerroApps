# Ferrokey for Android

Your ferrokey logins on your phone. It has its own copy of the PC's vault, with the same
master password, and fills logins in apps and browsers through Android Autofill. On Android 11+ the
logins show up as chips above the keys in MysteGUI Keyboard (and Gboard, and other keyboards that support it).

Add, edit and delete logins on either side: plugging the phone into the PC syncs both.

## Set up

1. Install the app (Android Studio: open this `android` folder and press Run, or build the APK below)
   and open it once.
2. Turn on **USB debugging** on the phone (Settings → Developer options).
3. Plug the phone into the PC, allow USB debugging for it, and unlock ferrokey on the PC. The phone
   app shows the unlock screen as soon as the vault arrives.
4. Unlock with your master password. It offers fingerprint unlock after that.
5. Tap **Turn on autofill** and pick Ferrokey.
6. Chrome, Brave and Edge: in the browser's settings, under **Autofill services**, choose
   "Autofill using another service" so it uses Ferrokey.

## Using it

- **In a login screen:** tap the username box. MysteGUI Keyboard shows a chip with the login; tap it to
  fill. Locked? The chip says **Unlock ferrokey**. Unlock and it fills straight away.
- **Apps:** the first time, tap **Pick a login…**, pick one, and leave **Remember for <app>** ticked.
  Next time that app gets its login as a chip. (Settings → Forget remembered apps clears these.)
- **Websites:** matched by address, with the same rules as the PC browser extension. Look-alike
  domains never match, an `https://` login never fills on `http://`, and on shared hosting like
  `*.github.io` each subdomain is its own site. Filling a login on a site it isn't saved for asks first.
  Only real browsers are trusted for the address; a web page inside another app counts as that app.
  Keep the browser up to date: old Chrome versions (134 for one) don't say when a login box sits in a frame
  from another site, so there it's offered the main page's login. Titanium 158 does it right.
- **In the app:** search, then tap a login to see the username, the password (tap Show), the live
  2FA code and the websites. Copied passwords and codes are marked sensitive and cleared after
  20 seconds (up to about 35 if Android has put the app to sleep by then).
- **Changing logins:** **New login** at the bottom of the list, or **Edit** on a login. The PC gets it the next
  time the phone is plugged in. How merging works is in the [main README](../README.md#phone-sync).
- **No cable?** You can pick a `vault.fkv` from a cloud folder instead (Settings → Pick a different vault
  file). The phone only reads that one.

## Safety

- The vault key stays in memory only while unlocked. It locks after 5 idle minutes (Settings: 1, 5, 15 or 60),
  which also closes any login that's open. Android may close the app sooner to free memory; that locks it too.
- Fingerprint unlock stores the vault key (never the master password) encrypted by an Android Keystore
  key that only works right after a fingerprint check. Adding a fingerprint turns it off until you
  type the password again. So does changing the master password on the PC.
- The vault copy is in the app's own storage, encrypted. Other apps can't open it; a PC you allowed USB
  debugging for can copy the encrypted file. Uninstalling the app deletes it, so sync first.
- No internet permission. No backups of app data. Screens can't be screenshotted or shown in recent apps.
- Lists in autofill show titles and usernames only. A password is only handed over when you tap a login.

## Build

AGP 9.5.3 (with its built-in Kotlin, 2.2.10), Gradle 9.9.3 and Android Studio's Java.

```powershell
.\gradlew.bat testDebugUnitTest   # vault format, crypto, site matching, 2FA codes
.\gradlew.bat assembleRelease     # app\build\outputs\apk\release\app-release.apk
```

For your own release key, copy `keystore.properties` from MysteGUI Keyboard (same format).
Without it, the release APK is signed with the debug key: fine for your own phone, don't share it.

`app/src/test/resources/test.fkv` is a vault made by the PC app (`ferrokey init` + `ferrokey add`),
password `correct horse battery`, so the tests prove the phone reads what the PC writes.

## Code

| File | What it does |
|---|---|
| `vault/VaultFile.kt` | Reads and writes the FKV1 file: header checks, Argon2id, encryption |
| `vault/VaultEdit.kt` | Adding, changing and deleting logins without losing PC-only fields |
| `vault/XChaCha.kt` | XChaCha20-Poly1305 on top of Android's ChaCha20-Poly1305 |
| `vault/Entry.kt` | One login, parsed from the vault's JSON |
| `vault/SiteMatch.kt` | Which logins belong to a web address (port of `src/browser.rs`) |
| `vault/Totp.kt` | 2FA codes |
| `Session.kt` | The unlocked vault in memory, auto-lock, re-reading after PC changes |
| `BioKey.kt` | Fingerprint unlock |
| `MainActivity.kt` / `EntryActivity.kt` / `EditActivity.kt` | Unlock, list, login details, editing |
| `autofill/FerroAutofillService.kt` | Android's autofill entry point |
| `autofill/Fields.kt` | Finds the username/password/2FA boxes and whose screen it is |
| `autofill/FillBuilder.kt` | The drop-down rows and keyboard chips |
| `autofill/AuthActivity.kt` | Unlock / pick a login from a chip |
