# Ferrokey rebuild, stage 1: decisions made while building

Decisions Claude made without asking, what each costs if it's wrong, and what was left for later.
All are in the code on branch `ferrokey-rebuild`. The plan is
[2026-12-30-ferrokey-rebuild-1-core-and-service.md](2026-12-30-ferrokey-rebuild-1-core-and-service.md).

## Decisions you may notice

| No. | Decision | Why | Cost if wrong |
|---|---|---|---|
| R8 | The tray menu has Lock and Quit. Clicking the icon does nothing yet. | There's no window until stage 2. | None |
| R11 | The command line can't lock or unlock the tray. | The design says so. | None |
| R17 | Matching is a little stricter: odd links, blank rules and more browsers are refused. | Each could have given a login to the wrong site or program. Matching never got looser. | A login with an unusual link isn't offered |
| R18 | A login with a rule from a newer version is never typed without asking. | Its limits aren't understood here. | One extra question |
| R19, R36 | An import takes the export's version only if it's newer, and an empty field never replaces a filled one. Two rows that look alike both stay. | Losing a login is worse than an extra one. | An old export can't undo edits, and a field you emptied in Proton stays filled |
| R21 | An import fills in a missing password or 2FA secret whatever the dates. | This brings back 2FA secrets today's import drops. | A secret you removed on purpose comes back |
| R22 | Imported rows are paired with a login only when there's no doubt. | Same reason as R19. | A possible duplicate |
| R26 | A command left waiting loses its access after the auto-lock time. | Otherwise it keeps the vault open for ever. | Type the master password again |
| R28 | If the vault file goes missing while it's open, logins can still be read. | You may need to write something down. | None |
| R29, R30, R33 | Lists hide a name and password inside a link, and sometimes the whole link. | Lists must not show secrets. | Some harmless links with `@` look empty in lists |
| R35 | The trial refuses a vault outside its own folder. Replaces R6. | It must never touch the real vault. | The trial can't use a vault kept elsewhere |
| R37 | `show` hides notes and logins inside links unless you add `--reveal`. | Imports put spare 2FA secrets in the notes. | One more option to type |
| R38 | An invisible marker (byte order mark) at the start of piped input is dropped. | PowerShell can add it, and the password is then wrong. | None in practice |

## Technical decisions

| No. | Decision | Cost if wrong |
|---|---|---|
| R1 | `Fields::to_entry`, so the command line can build a typing plan | Easy to change |
| R2 | If the file was replaced by one our key doesn't open, lock and ask again; never overwrite | One extra unlock |
| R3 | A save without a "before" copy writes every field | Could overwrite another change, if a program leaves it out |
| R4 | Imports need a full path | None |
| R5 | Reads look at the file first; writes check it themselves and say "changed outside" | One small file read per request |
| R7 | Each connection has its own thread, at most 32 | None |
| R9 | The tray is started without the command line's output handles | None; otherwise scripts would hang |
| R10 | The crash test lives inside the service | None |
| R12 | Unknown fields are kept in rules and deletions too | None |
| R13, R15 | Extra wiping of secrets from memory; same formatting everywhere | None |
| R14 | Faster password hashing in test builds only | None |
| R16 | User name, email and typing sequence aren't wiped from memory | Readable in the program's memory after use |
| R20 | Zip imports support the usual compression only | An unusual zip is refused |
| R23 | Extra refusals when saving or creating (a backup is left, odd file names) | A clear error instead of a new vault |
| R24 | Damaged settings are kept under a new name, and the message says to restart first | An extra file |
| R25 | Only changed rules are checked when saving | An old broken rule stays until edited |
| R27 | Imports are read outside the vault's thread, so locking never waits | None |
| R31 | The `png` package is used while building only | None |
| R32 | Memory is judged on the optimised build: about 14.5 MB | None |
| R34 | The command line's end-to-end tests were written after the program | Less proof that each test can fail |

## Left for later

- Ctrl+Break at a password question can leave that console without visible typing. A new console fixes it.
- `init` asks for a password before refusing if another command still has a vault open whose file is gone.
- Some short-lived copies of text inside libraries (JSON, typing) aren't wiped from memory.
- `{DELAY abc123}` repeats what was typed in its error.
- If two copies disagree about a field this version doesn't know, the older value is dropped. Rules and links are
  replaced as whole lists.
- Part of the import code in the service is used by tests only.
- The end-to-end tests build the tray program themselves, and fail if that debug program is running.

## Not tried

Typing into a program that runs as administrator, with Caps Lock on, or with a Russian or Greek keyboard; a restart of
Explorer; starting with Windows; two Windows accounts at once; a really full disk; a power cut; a real Proton export.

## Notes for the next stages

- **Stage 2 (window and hotkey):** mockups first. Show clearly when the vault file is missing (`Status` with
  `exists: false, locked: false`) and when the vault was reloaded. Lock when Windows signs out (`WM_ENDSESSION`).
  `Open` can arrive several times per double click. Detect administrator windows before typing. Never install a
  debug-level logger: the typing library logs what it types.
- **Stage 3 (browser):** the page address must come from the browser itself (`sender.url`, `tab.url`). Fill the gaps in
  the list of shared domains (gob.mx, nhs.uk, sharepoint.com) before anything is filled in.
- **Stage 4 (phone):** the Android app doesn't clear the deletion mark when a login comes back, and old merge rules can
  drop the older version when there was no earlier sync.
