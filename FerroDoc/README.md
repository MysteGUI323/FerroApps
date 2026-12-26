# FerroDoc

A lightweight word processor for Word documents, written in Rust (eframe/egui). It opens and saves `.docx`.

## Run it

Download `FerroDoc.exe` from the [Releases page](../../../releases) of the FerroApps repo. Double-click it, or open a file with it: `FerroDoc.exe letter.docx` (this also works with "Open with" in Explorer, and you can drag a file onto the window).

## Build it yourself

```
cargo build --release
```

The exe ends up in `target\release\ferrodoc.exe` and runs on any Windows PC without extra installs
(`.cargo/config.toml` links the C runtime in). Run the tests with `cargo test`.

## Features

**Writing**
- Real pages with page breaks, margins, headers, footers and page numbers
- All installed Windows fonts, sizes, bold, italic, underline, strikethrough, sub- and superscript, text colour, highlight
- Styles (Title, Heading 1 to 4, Quote and any the file brings along), alignment, line and paragraph spacing, indents
- Bulleted and numbered lists with levels; typing `- ` or `1. ` starts one
- Pictures you can resize, tables with adjustable columns, links, page breaks
- Spell check with the dictionaries installed in Windows: red underlines, suggestions on right-click, F7 to go through them
- Find and replace, undo and redo, word count, zoom, light/dark/system theme

**Files**
- `.docx` is the normal format; `.docm`, `.dotx`, `.dotm` and `.txt` open too and are saved as a new `.docx`
- Export as PDF (searchable text, links, headings as bookmarks) and print
- If a file holds something FerroDoc can't keep, it says so on opening, and asks again before saving over the original
- Saves go to a temporary file first and are then swapped in, so a crash mid-save can't leave a half-written file
- If another program changes the open file, the window shows the new version; if you have unsaved work, it asks first
- Unsaved work is copied to `%APPDATA%\FerroDoc\recovery` every 20 seconds and offered again after a crash

**Not there yet**
- Tracked changes, comments, equations, macros, mail merge, old `.doc` files
- Text pasted from other programs arrives without its formatting
- Pictures that float beside text in Word are placed in the line of text
- Arabic, Hebrew and other scripts that need joined or right-to-left letters aren't laid out properly

## Without a window

The same exe reads, writes and changes documents from the command line, so scripts and AI assistants can work with them.
A window that has the document open follows along.

```
ferrodoc read letter.docx                 show it as text, with paragraph numbers
ferrodoc edit letter.docx changes.txt     change it, or make it if it doesn't exist
ferrodoc pdf letter.docx                  save it as PDF
ferrodoc help                             everything a script can do
```

A script looks like this:

```
@replace 3
The gate is open from **10:00 to 16:00**.
@after 5
- bring gloves
- bring a friend
@sub "Saturday" "Sunday"
```

If any part of a script fails, nothing is saved. In PowerShell, add `| Out-Host` to wait for the output.

`test-documents` holds five documents made this way, for checking how other programs show FerroDoc's files. Their
scripts are in `test-documents\scripts`.

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+N / Ctrl+Shift+N | New / New Window |
| Ctrl+O | Open |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+P | Print |
| Ctrl+F / Ctrl+H | Find / Replace |
| F7 | Check spelling |
| Ctrl+B, I, U | Bold, italic, underline |
| Ctrl+L, E, R, J | Align left, centre, right, justify |
| Ctrl+Alt+1, 2, 3 | Heading 1, 2, 3 |
| Ctrl+K | Link |
| Ctrl+Enter | Page break |

The full list is under Help > Keyboard Shortcuts.

## Code layout

- `src/model.rs`: the document: paragraphs, styles, tables, lists, pictures
- `src/edit.rs`: every change to a document, selection and undo, with unit tests
- `src/fonts.rs`, `src/layout.rs`: finding fonts, and breaking text into lines and pages
- `src/docx/`: reading and writing Word files
- `src/draw.rs`: walks a laid-out page; `src/canvas.rs` (screen), `src/pdf.rs` and `src/print.rs` draw it
- `src/page_view.rs`, `src/toolbar.rs`, `src/dialogs.rs`, `src/app.rs`: the window
- `src/spell.rs`: asks Windows' spell checker, on its own thread
- `src/file.rs`, `src/recovery.rs`, `src/watch.rs`: safe saving, copies of unsaved work, noticing outside changes
- `src/cli.rs`, `src/markup.rs`: the command line, and documents as text
- `build.rs`: embeds `assets/icon.ico` into the exe
