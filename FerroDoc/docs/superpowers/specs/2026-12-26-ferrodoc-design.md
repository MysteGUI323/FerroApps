# FerroDoc design

Approved in conversation on 2026-12-26.

## Intent

A small, fast Windows word processor that replaces Microsoft Word for everyday documents: no account,
no subscription, one exe. It joins the other Ferro apps and lives in `FerroApps/FerroDoc`.

## Goals (version one)

- **Window:** white pages on grey with real page breaks; menus, a one-row toolbar, a status bar with page,
  word count and zoom; light and dark themes; orange Ferro icon.
- **Writing:** installed Windows fonts, size, bold/italic/underline/strikethrough, text colour, highlight,
  Title and Heading styles, alignment, line spacing, indents, bulleted and numbered lists, undo/redo,
  find and replace, Word's usual shortcuts.
- **On the page:** resizable pictures, simple tables, links, page breaks, headers, footers, page numbers,
  paper size and margins.
- **Files:** `.docx` is the native format. PDF export and printing.
- **Safety:** before saving over a file with content FerroDoc cannot keep, say what would be lost and suggest
  saving a copy. Unsaved work is recovered after a crash. Saves are atomic.

## Non-goals

Tracked changes, comments, mail merge, macros, equations, `.doc`, live co-editing. Spell check comes next,
not now. Right-to-left and complex scripts are kept in the file but not shaped on screen.

## Anti-goals

- Silently losing part of somebody's Word file.
- A PDF or printout that breaks lines or pages differently from the screen.

## Approaches considered

1. **Own page layout, drawn with egui (chosen).** One layout feeds the screen, the PDF and the printer, so all
   three match. Same toolkit as the other apps. Most work.
2. **Web editor in a webview.** Rich text comes free, but page breaks and print fidelity are poor, and it is not
   the kind of app the other Ferro apps are.
3. **Stretching Ferronote's text box.** Cheapest, but it cannot show pages, pictures or tables.

## Decisions left to the builder (my calls)

- Unshaped, unkerned text (Word's own default), so line breaks land close to Word's.
- Floating pictures become in-line pictures, with a warning.
- Pasting from other apps brings plain text or a picture; copying inside FerroDoc keeps formatting.
