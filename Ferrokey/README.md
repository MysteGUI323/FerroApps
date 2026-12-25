# ferrokey

A small local password manager in Rust that types your logins for you and knows
which password belongs to which program.

- Encrypted vault: Argon2id (64 MiB) + XChaCha20-Poly1305, one file, nothing online
- Proton Pass import (unencrypted ZIP, `data.json`, or CSV); re-importing updates instead of duplicating
- Global hotkey (default **Ctrl+Alt+A**) that detects the focused program and types
  `username → Tab → password → Enter`
- Per-entry rules linking a password to a program (`Discord.exe`) and/or window title
- Browser tabs are matched from the entry's URL automatically (always asks before typing a guess)
- TOTP codes (`{TOTP}`), custom sequences, auto-lock after idle time

Windows is the main target. Vault, import and `type` also work on Linux/macOS; the
hotkey daemon and window detection are Windows-only for now.

## Desktop app

`ferrokey-gui.exe` is the window version; it uses the same vault as the command line.

- **Unlock screen** (or "Create vault" the first time)
- **Left:** your entries, with search (`Ctrl+F`)
- **Right:** edit the selected entry: show/copy/generate password, live TOTP code,
  auto-type sequence, and linked programs
- **Top bar:** `+ New` (`Ctrl+N`), `Import…` (Proton Pass), `Settings`, `Lock` (`Ctrl+L`), `Quit`. `Ctrl+S` saves, `Ctrl+W` closes to the tray.

The hotkey (Ctrl+Alt+A) works while the app is open, even minimized:
- If the focused program is linked to an entry, ferrokey types it straight away.
- Otherwise the window pops up with a picker. Use the arrow keys and Enter, type to search,
  or press Esc to cancel. Keep "Remember for <program>" ticked to link it for next time.
- To link a program by hand, click **Link a program…** on an entry, switch to the program and
  press the hotkey.

Copied passwords are cleared from the clipboard after 20 seconds and kept out of Win+V
history. The vault locks after 15 idle minutes. You can change both in Settings, along with
the hotkey and master password.

### System tray

ferrokey keeps running in the tray when you close the window (X or `Ctrl+W`):

- **Left-click** the tray icon to open the window. **Right-click** for Open / Lock / Quit.
- The hotkey keeps working. Linked programs are typed straight from the tray. If it needs
  you to pick, a small window pops up and closes again after typing.
- **Quit** (tray menu, or the Quit button in the window) stops ferrokey completely.
- **Settings → Start with Windows** starts it in the tray when you sign in.
- Launching ferrokey again while it's running just opens the window.

How it stays light: the tray part is its own small process (a few MB) that never loads
graphics. The window is a separate process that starts when you open it and exits when you
close it, so its memory goes back to Windows. The unlocked vault key is passed between the
two through a private pipe, so you don't retype your password each time.

## Browser extension (Helium, and other Chromium browsers)

The `extension` folder is a browser extension that fills and saves logins straight from
the ferrokey app. Nothing is stored in the browser: it asks the app each time.

**Set up once**
1. Run `ferrokey-gui.exe` once. It registers its browser helper (`ferrokey-host.exe`, which
   must sit next to it) for Helium, Chromium, Chrome, Brave and Edge, in your user's registry only.
2. In Helium open `helium://extensions` (or `chrome://extensions`), turn on **Developer mode**,
   click **Load unpacked** and pick the `extension` folder.
3. Click the ferrokey icon in the toolbar, then **Connect**. ferrokey shows a dialog with a
   code; click **Yes** if it matches the code in the popup.

**Using it**
- Click into a login field: a small ferrokey menu lists the logins for that site. Click one,
  or use the arrow keys and Enter, to fill. A 2FA code is filled too if the page has a code box.
- On sign-up forms the menu offers **Use a strong password** (fills both boxes).
- **New accounts are saved for you** once the sign-up looks successful, with a note that has
  **Undo**. If ferrokey can't tell whether it worked, it asks instead. Turn this off with
  **Save new accounts automatically** in the toolbar popup.
- After you sign in with a login ferrokey doesn't know, or change a password, it asks
  **Save / Update**. Saves happen in the app, even if its window is open.
- Signed up while ferrokey was locked? Click **Unlock** in the note and it's saved after you unlock.
  Until then it's kept in the browser's memory only, for at most 10 minutes.
- Toolbar popup: search everything, fill, copy username/password/2FA code (copied secrets
  are wiped from the clipboard after 20 seconds), password generator, Lock.
- `Ctrl+Shift+L` fills the login for the current site when there's exactly one.
- If ferrokey is locked, "Unlock" opens the ferrokey window; your master password is never
  typed into the browser.

**Safety**
- The browser starts `ferrokey-host.exe`, which talks to the app over a named pipe that only
  your Windows account can open and that refuses network connections. The app also checks
  that the program connecting is the `ferrokey-host.exe` next to it.
- Only this extension's ID may use the helper, and only after you approve pairing once.
  To remove pairings, use **Settings → Forget paired browsers**.
- Lists sent to the browser contain titles and usernames only. A password is sent only when
  you fill or copy, and an automatic fill only works on the site the login belongs to.
  Look-alike domains don't match, a login saved for `https://` never fills on plain `http://`,
  and on shared hosting (`*.github.io`, `*.vercel.app`, `*.web.app`, ...) each subdomain is its
  own site. Filling another site's login needs you to pick it in the popup and confirm.
- Automatic saves only add logins, never change one. **Undo** can only remove a login the browser
  added in the last 10 minutes and that you haven't edited since.
- The helper only talks to the real `ferrokey-gui.exe` next to it, so a program pretending to
  be ferrokey gets nothing. Embedded frames re-check their site before filling, and the fill
  menu ignores clicks if a page tries to hide or cover it.

## Android app

The `android` folder is a phone app with the same vault. It fills logins through Android Autofill,
including as chips in MysteGUI Keyboard, and you can add, edit and delete logins there too.
See [android/README.md](android/README.md).

### Phone sync

Plug the phone in with ferrokey unlocked on the PC, and both sides end up with the same logins.
While it stays plugged in, changes here go over within seconds and changes on the phone are
picked up every 20 seconds.

- **Needs** USB debugging on the phone (allowed for this PC), `adb` on the PC (Android platform-tools)
  and the phone app opened at least once.
- **Newest edit wins**, per login. Deletions sync too. If you changed the same login on both sides since
  the last sync, the newer one wins and the other is kept as "Name (PC copy)" or "Name (phone copy)".
  Linked programs and auto-type sequences always come from the PC.
- **Settings → Phone** turns it off, syncs now, and shows the last result. With a login half-edited in the
  window, sync waits until you save or revert. Command line: `ferrokey sync`.
- **Changed the master password?** The phone needs the new one after the next sync. Edits made on the
  phone before that still come over.
- **Safety:** only the encrypted file crosses the cable, and merging happens on the PC. A phone holding a
  different vault is never overwritten. Any PC you allow USB debugging for can copy the encrypted file
  off the phone, so a strong master password matters.

## Build

```powershell
cargo build --release
# -> target\release\ferrokey.exe      (command line)
# -> target\release\ferrokey-gui.exe  (desktop app)
# -> target\release\ferrokey-host.exe (browser helper, keep it next to ferrokey-gui.exe)
```

## Moving over from Proton Pass

1. In Proton Pass (browser extension, web app or Windows app): **Settings → Export**.
2. Pick the **unencrypted ZIP** (or CSV). If you only have the PGP export, decrypt it with
   Gpg4win first (right-click `data.pgp` → Decrypt) and import the `.json`.
3. Import:
   ```powershell
   ferrokey init
   ferrokey import protonpass "C:\Users\you\Downloads\Proton Pass_export.zip"
   ```
4. **Delete the export file and empty the Recycle Bin.** It has every password in plain text.

What gets imported: all login items from every Proton vault (the vault name becomes the
group), username + email, password, URLs, notes, TOTP, and custom fields (added to the notes).
Trashed items are skipped unless you pass `--include-trash`. Notes, aliases, cards and
identities are counted and skipped.

You can export again later and re-import; entries update in place and keep your rules.

## Linking passwords to programs

```powershell
ferrokey probe                 # focus the login window within 3s, prints its exe and title
ferrokey rule add discord --exe Discord.exe
ferrokey rule add "riot" --exe RiotClientUx.exe
ferrokey rule add steam --exe steamwebhelper.exe --title "Sign in to Steam"   # both must match
ferrokey rule add bank --title "re:^MyBank .* Login$"                         # regex
ferrokey match --exe Discord.exe --title "Discord"   # test what would be typed
ferrokey rule list
```

Easiest way: just run the daemon. When nothing is linked yet it lets you search, then
offers to **link the entry to that program** so next time it types immediately.

## Auto-type

```powershell
ferrokey run                       # Ctrl+Alt+A, locks after 15 idle minutes
ferrokey run --hotkey ctrl+shift+f9 --lock-after 5
```

Press the hotkey with the cursor in the login field:

| Situation | What happens |
|---|---|
| One entry linked to this program by a rule | Types right away |
| Several fit, or only a URL/title guess | The ferrokey window shows a list; pick a number (Enter = first) |
| Nothing fits | Search all entries, then optionally link it |

Custom sequence for multi-step logins:

```powershell
ferrokey seq google "{USERNAME}{ENTER}{DELAY 1500}{PASSWORD}{ENTER}"
ferrokey seq steam  "{USERNAME}{TAB}{PASSWORD}{ENTER}{DELAY 2000}{TOTP}"
ferrokey seq google            # reset to default
```

Placeholders: `{USERNAME}` (falls back to email) `{EMAIL}` `{PASSWORD}` `{TOTP}` `{TITLE}` `{URL}`
`{TAB}` `{ENTER}` `{SPACE}` `{BACKSPACE}` `{ESC}` `{CLEARFIELD}` `{DELAY ms}` `{LEFTBRACE}` `{RIGHTBRACE}`.

One-off without the daemon: `ferrokey type discord` (3 second countdown).

## Other commands

```
ferrokey list [search]       ferrokey show <entry> [--reveal]
ferrokey add <title> -u name --url https://... [--generate 24]
ferrokey rm <entry>          ferrokey gen [length] [--no-symbols]
ferrokey passwd              ferrokey sync [--device <serial>]
```

`<entry>` is the 8-character id from `list` or the exact title.
Vault location: `%APPDATA%\ferrokey\vault.fkv` (change with `--vault` or `FERROKEY_VAULT`).
A `.bak` of the previous save sits next to it. Back the vault file up somewhere safe.

## Safety notes / known limits

- Before typing it waits for you to release Ctrl/Alt, and refuses to type if focus moved
  to another window.
- Windows blocks typing into programs running **as administrator** unless ferrokey also
  runs as administrator.
- Some games with anti-cheat ignore simulated keystrokes.
- If the pick list doesn't pop up in front (Windows Terminal sometimes refuses focus),
  click the ferrokey window, answer, and it switches back and types. Running it under
  classic console (`conhost ferrokey run`) avoids this.
- Lose the master password = lose the vault. There is no recovery.

## Code layout

| File | Purpose |
|---|---|
| `vault.rs` | file format, encryption, atomic save |
| `entry.rs` | entry + match rule types |
| `import/protonpass.rs` | Proton Pass JSON/ZIP/CSV parser |
| `matcher.rs` | scoring entries against the focused window |
| `sequence.rs` | auto-type sequence parser |
| `autotype.rs` | TOTP + sending keystrokes (enigo) |
| `window.rs` | Win32 foreground window, exe path, focus |
| `daemon.rs` | CLI hotkey loop, picker, auto-lock |
| `hotkey.rs` | global hotkey thread (used by the desktop app) |
| `config.rs` | settings file (hotkey, lock time, clipboard clear) |
| `bin/ferrokey-gui/main.rs` | the window (egui) |
| `bin/ferrokey-gui/agent.rs` | background process: tray, hotkey, auto-lock, clipboard wipe |
| `bin/ferrokey-gui/core.rs` | window-side state, talks to the background process |
| `bin/ferrokey-gui/ipc.rs` | messages between the two processes |
| `bin/ferrokey-gui/tray.rs` | tray icon, single instance, start with Windows, pairing dialog |
| `bin/ferrokey-host.rs` | browser helper (native messaging relay) |
| `bridge.rs` | named pipe + browser registration |
| `browser.rs` | matching logins to websites, save/update logic |
| `sync.rs` | phone sync: merging two vaults, what was synced last |
| `adb.rs` | reading and replacing the phone's vault over USB |
| `bin/ferrokey-gui/phone.rs` | notices the phone being plugged in |
| `extension/` | the browser extension (Manifest V3) |

`cargo test` runs the tests for crypto, import, matching, sequences, TOTP and browser saves.
`node tests/extension/run.mjs` tests saving in the extension: it runs the real scripts in a headless
Chromium browser (Helium, Chrome or Edge) with a throwaway profile and a stand-in for the app.

## Ideas for next steps

Windows Hello unlock, KeePass/Bitwarden importers, Linux X11 window detection.
