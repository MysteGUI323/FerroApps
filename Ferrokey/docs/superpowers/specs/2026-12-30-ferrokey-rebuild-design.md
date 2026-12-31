# Ferrokey rebuild: design

**Status:** approach and design approved in conversation, 2026-12-30 ("Run with your design").
Points marked *(my call)* were filled in while writing this down.

## Why

Ferrokey is to be redone from the bottom up. The reason wasn't given, so this design goes after the
structural problems found in the current code:

- **Two owners of the vault.** With the window open, the window holds the key and writes the file; with it
  closed, the tray does. Browser saves, undo and phone merging each exist twice, plus messages to pass
  the work across ("save this for me", "I'm busy, ask later").
- **Two implementations.** The phone app re-implements the file format, site matching, 2FA codes and
  password rules in Kotlin. Every rule change has to be made in both.
- **Two hotkey loops and pickers**, one in the tray and one in the command line.

## Goals

1. One program part, the tray, opens and changes the vault. Everything else asks it.
2. One implementation of the vault rules, used by the PC and the phone.
3. Everything Ferrokey does today keeps working: hotkey typing, linked programs, tray, browser fill and
   save with undo, 2FA codes, Proton Pass import, auto-lock, clipboard clearing, phone app and USB sync.
4. A simpler window: list and detail, with settings on their own page.

**Non-goals:** new features, cloud sync, other importers, Windows Hello, a new file format.

**Anti-goals (failure even if it works):** losing or damaging a login; changing the vault you use today
before you choose to switch; a password reaching a program or site it wouldn't reach today; the tray
growing from a few MB to a graphics-loading process.

## Constraints

- **Same file, same password.** `FKV1` (Argon2id, XChaCha20-Poly1305, JSON body) stays byte-compatible,
  so the old and new versions, and the phone, can read each other's files.
- **The browser protocol stays as it is**, so the current extension and the new app work together.
- **Today's copy keeps running.** It runs from `Ferrokey/bin`, and Helium loads `Ferrokey/extension`
  directly. Neither folder may change before the switch.
- Rust 2024 edition, and egui like the other Ferro apps.

## Approaches

1. **One owner, shared core (picked).** Rebuild around a tray service and a core library, keeping the
   proven file format, merge rules and matching rules. Fixes the causes above. Costs an Android toolkit
   (NDK) install, and a phone app about 1 MB larger.
2. **Rebuild in the same shape.** Fresh code, same split. Quicker, but the double work comes back.
3. **One process for tray and window.** Also gives one owner and needs no messages, but graphics stay
   loaded, so the tray would use far more memory.

## Design

### Parts

| Part | What it is | Knows the key? |
|---|---|---|
| `ferrokey-core` | Rules only: file format, logins, editing, merging, matching, 2FA, import. No files, windows or network. | – |
| `ferrokey-service` | The vault's only owner: opens, locks, saves, answers requests, syncs the phone | Yes |
| `ferrokey-os` | Windows: hotkey, typing, clipboard, tray icon, pipe, registry | No |
| `ferrokey-gui.exe` | Runs the service in the tray. Starts itself with `--window` to show the window | Tray only |
| `ferrokey.exe` | Command line; asks the service | No |
| `ferrokey-host.exe` | Passes the browser's messages to the service | No |
| Phone app | Kotlin screens on top of `ferrokey-core` | Its own copy |

Program names don't change, so "Start with Windows" and the browser connection survive the switch *(my call)*.

### Talking to the service

- The window talks over the private pipes it gets when the tray starts it. The browser helper and command line
  use the named pipe that only your account can open, and the service checks which program is calling.
- **Lists never contain secrets.** A login's details are sent only when it's opened, and a password goes
  to the browser only on fill or copy, as today.
- **The window no longer gets the vault key.** It sends the typed master password to the service.
- **The command line asks for the master password on every command**, as today, even if the tray is
  unlocked. Otherwise any program could run `ferrokey show --reveal`. It never unlocks the tray.
  *(my call)*

### Changing logins

- An edit is sent as "before" and "after". Only the fields you changed are written onto the newest
  version, as the phone already does. So a browser save or phone sync never waits for the window and
  never undoes your edit. *(my call)*
- Every save writes a complete new file, flushes it to disk, then swaps it in, keeping the previous one as `.bak`.
- If another program changed the file since it was read, nothing is overwritten: the service reloads
  and reports it. *(my call)*
- Fields this version doesn't know are kept, so an older and newer version can share a vault. *(my call)*

### Dropped

- `ferrokey run`, the command line's own hotkey mode (agreed).
- `--vault` / `FERROKEY_VAULT` on the command line. The service owns one vault, whose location stays in
  the settings file. *(my call)*
- Running the desktop programs on Linux/macOS, which was partial and for development. The core still
  builds everywhere. *(my call)*

### Keeping your logins safe during the rebuild

- The new version lives in `Ferrokey/next` with its own build folder.
- It's built as a **trial**: its own data folder (`%APPDATA%\ferrokey-trial`), pipe, tray instance,
  hotkey (Ctrl+Alt+Shift+A), browser helper name and extension ID. A trial build never opens
  `%APPDATA%\ferrokey`, and phone sync is off in it, because the phone has only one vault.
- You try it on a copy of your vault, which you make yourself with one command.
- **The switch is its own step and your decision.** It copies the vault to
  `vault-before-rebuild.fkv`, swaps the programs, and keeps the old ones for going back.

### Errors

Errors reach you in plain words where you acted: the window's status line, the browser's note, the
terminal. A wrong password, a damaged file and a missing file are told apart as far as the encryption allows.
A crash in one request must not take the tray down.

## Stages

Each gets its own plan, written when the one before is finished, and ends with something that works.

1. **Core and tray service**, with the command line. Usable on a copy of the vault.
2. **Window and hotkey** (the hotkey needs a window to unlock and pick in). You'll see mockups before
   it's built.
3. **Browser:** helper and extension, against the unchanged protocol tests.
4. **Phone:** USB sync, and the shared core inside the Android app. Installs the NDK, after asking.
5. **Switch:** move `next` into place, update the READMEs and release script, retire the old code.

## Left to the builder

Names inside crates, threading inside the service, exact wording of messages, test layout.
