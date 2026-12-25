# Saving new accounts automatically

**Status:** approved in conversation, 2026-12-25.

## Why
After signing up somewhere, the login should end up in ferrokey without extra clicks. The "Save login?" box
that should have caught this often never appeared, for reasons reproduced on test pages:

- ferrokey was locked: the login was dropped without a word;
- the page had no `<form>` and its button wasn't in a short list of exact labels;
- the password had been made visible (its box is then an ordinary text field);
- the fields were inside a web component (shadow DOM);
- email and password on separate pages: the email was lost.

## Behaviour
- **Sign-ups save themselves** once they look successful: the form goes away, or the next page isn't the
  sign-up form again. A note says what was saved and has **Undo**.
- **When unsure, ask:** form still there after 15 s, fields marked invalid, no username found, or the form is
  in an embedded frame.
- **Never overwrite silently.** Changed passwords and ordinary sign-ins still ask.
- **Locked:** "Unlock to save this login". Kept in the browser's memory only, for at most 10 minutes.
- **Switch** in the toolbar popup, on by default.
- **Undo** only removes a login the browser added in the last 10 minutes and that wasn't edited since,
  so the extension can't be used to delete other logins.
- With an older desktop app (no Undo) the extension asks instead of saving by itself.

## Approaches considered
1. Save when the button is pressed. Simple, but also saves rejected sign-ups.
2. **Chosen:** wait for signs of success, otherwise ask. Can still be wrong now and then, hence Undo.
3. Watch the site's network answers. More certain, but needs far broader browser permissions.

## Not included
Android, closed shadow roots, and sign-up buttons without a form in languages other than English.

## Plan
1. App: `save` returns the new entry's id and honours `only_new`; `undo` request; `hello` reports `undo`.
2. Tests: `tests/extension/run.mjs` drives a headless browser with the real extension scripts and a fake app.
3. `content.js`: find fields and buttons reliably, carry the username over, judge success.
4. `background.js`: offers are `ask`, `auto`, `locked` or `saved`.
5. Popup switch, README.
