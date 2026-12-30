# ferrokey trial

This is the new Ferrokey, rebuilt from the ground up. For now it's a trial that runs beside the Ferrokey you use
every day, on a copy of your vault.

It never touches your real vault. It has its own folder (`%APPDATA%\ferrokey-trial`) and refuses to open a vault
anywhere else. Your own Ferrokey can keep running.

## What works

- The tray icon, called "ferrokey trial", with **Lock** and **Quit** in its menu
- The command line, with the same commands as before except `run`, `sync` and `--vault`

Not yet:

- The window: clicking the tray icon does nothing
- The hotkey (`ferrokey type` does work)
- The browser extension
- The phone app and USB sync

## Build it

In this folder:

```powershell
cargo build --release
```

This makes `ferrokey.exe` and `ferrokey-gui.exe` in `target\release`. Keep the two together. If you build again
later, quit the trial first: Windows won't replace a program that's running.

## Try it on a copy of your vault

Run this in your own terminal, not through the Claude app. A folder the Claude app creates in `%APPDATA%` is visible
only to that app, so the trial wouldn't find your copy.

```powershell
New-Item -ItemType Directory -Force "$env:APPDATA\ferrokey-trial" | Out-Null; Copy-Item "$env:APPDATA\ferrokey\vault.fkv" "$env:APPDATA\ferrokey-trial\vault.fkv"
```

Copy only `vault.fkv`, not `config.json`: your settings may name the place of your real vault, and then the trial won't
start.

If you moved your vault somewhere else, this command doesn't find it, or copies an old one that was left behind. Copy
the vault you use to `%APPDATA%\ferrokey-trial\vault.fkv` yourself.

Then, in this folder:

```powershell
.\target\release\ferrokey.exe list
```

It asks for your master password, which is the same as for your real vault. The tray program starts by itself.

In these examples, type `.\target\release\ferrokey.exe` for `ferrokey`. Just `ferrokey` could start your everyday one,
with your real vault.

| Command | What it does |
|---|---|
| `ferrokey list disc` | List the logins with "disc" in the title, name, group or link |
| `ferrokey show Discord` | Show one login, with its password, 2FA code, notes and any password in a link hidden |
| `ferrokey show Discord --reveal` | Show all of it |
| `ferrokey add Example -u alice -g 24` | Add a login with a new 24-character password |
| `ferrokey type Discord` | Type a login into the window you click within 3 seconds |
| `ferrokey --help` | Show all commands |

Every command that uses the vault asks for the master password. What you change here stays in the copy: your real vault
doesn't get it.

To start with an empty vault instead of a copy, run `ferrokey init`.

## Stop and remove it

1. Right-click the "ferrokey trial" icon in the tray and choose **Quit**.
2. Delete its folder. It holds a copy of all your passwords, so don't leave it behind when you're done:

```powershell
Remove-Item -Recurse "$env:APPDATA\ferrokey-trial"
```

Your real Ferrokey stays as it was.
