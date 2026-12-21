# Ferrokey for Android: design

> **Changed the same day:** the phone can now edit logins, and the vault syncs both ways over USB instead of
> through a cloud folder. See "Phone sync" in the main README. The rest of this document still applies.

**Why:** have the logins from the PC's Ferrokey vault on the phone, filled into apps and sites,
and shown as chips in the MysteGUI Keyboard (which already displays Android inline autofill suggestions).

**Goals**
- Open the same `vault.fkv` (FKV1: Argon2id + XChaCha20-Poly1305, JSON body) with the same master password.
- The vault file comes from a synced folder (OneDrive / Drive / Syncthing), picked once via the system file picker.
- Unlock with the master password; fingerprint unlock afterwards.
- Searchable entry list; entry detail with username, hidden password, live TOTP, copy buttons;
  copied secrets cleared after 20 s and flagged sensitive.
- Autofill service: matches web pages by URL (same strict site rules as `browser.rs`), apps by
  remembered package links. Supports inline suggestions, so chips appear in MysteGUI Keyboard.
- Auto-lock after idle time.

**Non-goals (for now):** editing the vault, sync of its own, importing, a custom keyboard.

**Anti-goals:** writing to `vault.fkv` (would risk conflicts with the PC copy); any network access;
a password filling on a look-alike site.

**Approaches considered**
1. Native Kotlin, crypto reimplemented with BouncyCastle (Argon2) + platform ChaCha20-Poly1305 with an
   HChaCha20 subkey (XChaCha). Small, no NDK. **Picked.**
2. Reuse the Rust core via JNI: one crypto implementation, but needs the NDK and Android Rust targets,
   which this machine lacks, and the core pulls in Windows-only and GUI crates.
3. Flutter/React Native: extra runtime, and Autofill services still need native code.

**Decisions (my calls)**
- Lives in `android/` inside the Ferrokey repo. Same toolchain as MysteGUI Keyboard
  (AGP 9.5.3, Kotlin 2.2.21, Gradle 9.9.3), plain Views, no Compose. minSdk 28 (ChaCha20-Poly1305 and
  BiometricPrompt are built in from there). Package `com.mystegui.ferrokey`.
- "Remember for this app" links (package name -> entry id) are stored in the app's own private
  storage, not in the vault, so the vault stays read-only.
- Biometric unlock: the derived 32-byte vault key is wrapped by an Android Keystore key that requires
  biometric auth; the master password itself is never stored.
- Unlocked key lives in memory in the app process only; autofill asks for unlock (opens the app) when locked.
- Vault is re-read from the picked file on each unlock, so changes synced from the PC show up.
