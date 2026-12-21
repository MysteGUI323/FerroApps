# Ferronote

A lightweight Notepad alternative written in Rust (eframe/egui), with a few code-editor conveniences.

## Run it

Download `Ferronote.exe` from the [Releases page](../../../releases) of the FerroApps repo. Double-click it, or open a file with it: `Ferronote.exe notes.txt` (this also works with "Open with" in Explorer, and you can drag a file onto the window).

## Build it yourself

```
cargo build --release
```

The exe ends up in `target\release\ferronote.exe` and runs on any Windows PC without extra installs
(`.cargo/config.toml` links the C runtime in). Run the tests with `cargo test`.

`restore-new-text-document.reg` puts "New > Text Document" back in Explorer's right-click menu if it
ever goes missing: double-click it and accept the prompt.

## Features

**Notepad basics**
- New, New Window, Open, Open Recent, Save, Save As, with a "save changes?" prompt before anything is thrown away
- Undo/redo, cut/copy/paste/delete, Select All, Time/Date (F5)
- Find, Find Next/Previous, Replace, Replace All (match case, wrap around), Go To line
- Word wrap, font picker (reads Consolas, Cascadia, Segoe UI etc. from your Windows fonts, or any .ttf/.otf file), font size
- Zoom (Ctrl +/−/0 or Ctrl + mouse wheel), status bar, optional line numbers, light/dark/system theme
- Encodings: UTF-8, UTF-8 with BOM, UTF-16 LE/BE, ANSI. Line endings: CRLF, LF, CR. Both are detected on open, kept on save and can be changed from the status bar
- Saves go to a temporary file first and are then swapped in, so a crash mid-save can't leave a half-written file
- Settings and recent files are remembered in `%APPDATA%\Ferronote`

**Code editing** (each can be switched off in the Format menu)
- Auto-closing `()`, `[]`, `{}`, `""`, `''` and backticks
- Typing a closer that is already there just steps over it
- Backspace between an empty pair removes both
- Selecting text and typing `(` or `"` wraps the selection
- `'` isn't doubled inside words, so "don't" types normally
- Enter keeps the indentation; Enter between `{}` opens an indented block
- Tab / Shift+Tab indent and outdent the selected lines; spaces or tabs, width 2/4/8

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+N / Ctrl+Shift+N | New / New Window |
| Ctrl+O | Open |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+F / Ctrl+H | Find / Replace |
| F3 / Shift+F3 | Find Next / Find Previous |
| Ctrl+G | Go To line |
| F5 | Insert time and date |
| Ctrl+D | Duplicate line |
| Alt+Up / Alt+Down | Move line up / down |
| Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Zoom in / out / reset |

## Code layout

- `src/editing.rs`: all text operations (pairing, indent, find/replace, line moves), with unit tests
- `src/document.rs`: file loading/saving, encodings and line endings, with unit tests
- `src/fonts.rs`: loading the editor font from the Windows font folders
- `src/app.rs`: the window, menus, dialogs and status bar
- `build.rs`: embeds `assets/icon.ico` into the exe
