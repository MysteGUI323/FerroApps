// Tests for saving logins from the browser extension.   node tests/extension/run.mjs [name filter]
import assert from "node:assert/strict";
import { FakeApp, launch, sleep, until } from "./browser.mjs";

const EMAIL = `<input id=e type=email name=email>`;
const PASS = `<input id=p type=password name=password>`;
const done = `document.body.innerHTML = '<h1>Welcome</h1>'`;
const spa = (inner) => `<form onsubmit="event.preventDefault(); ${done}">${inner}</form>`;
const bare = (label, attrs = "") => `<div>${EMAIL}${PASS}<button id=b ${attrs} onclick="${done}">${label}</button></div>`;
const PAGES = {
  "/join/spa": spa(`${EMAIL}${PASS}<button id=b>Create account</button>`),
  "/join/post": `<form method=post action=/welcome>${EMAIL}${PASS}<button id=b>Create account</button></form>`,
  "/join/taken": `<form method=post action=/join/taken>${EMAIL}${PASS}<button id=b>Create account</button></form>`,
  "/join/tologin": `<form method=post action=/login>${EMAIL}${PASS}<button id=b>Create account</button></form>`,
  "/join/stuck": `<form onsubmit="event.preventDefault()">${EMAIL}${PASS}<button id=b>Create account</button></form>`,
  "/join/busy": `<form onsubmit="event.preventDefault(); p.disabled = true; setTimeout(() => { p.disabled = false; e.setAttribute('aria-invalid', 'true') }, 2500)">${EMAIL}${PASS}<button id=b>Create account</button></form>`,
  "/join/loginlink": `${EMAIL}${PASS}<a id=b href=/login>Already have an account? Log in</a>`,
  "/join/eye": spa(`${EMAIL}${PASS}<button type=button id=eye aria-label="Show password" onclick="p.type='text'">o</button><button id=b>Create account</button>`),
  "/join/shadow": `<x-f></x-f><script>{ const r = document.querySelector("x-f").attachShadow({ mode: "open" });
     r.innerHTML = \`<style>input,button{display:block;height:30px;width:260px}</style><form>${EMAIL}${PASS}<button id=b>Create account</button></form>\`;
     r.querySelector("form").onsubmit = (e) => { e.preventDefault(); ${done} } }</script>`,
  "/join/parts": `<form onsubmit="event.preventDefault(); ${done}"><x-i t=email></x-i><x-i t=password></x-i><button id=b>Create account</button></form>
     <script>for (const h of document.querySelectorAll("x-i")) h.attachShadow({ mode: "open" }).innerHTML = "<input style='height:30px;width:260px' name=" + h.getAttribute("t") + " type=" + h.getAttribute("t") + ">"</script>`,
  "/join/frame": `<iframe onload="frameLoaded = true" src=/join/spa width=500 height=400 style="position:fixed;left:0;top:0;border:0"></iframe>`,
  "/step/email": `<form method=post action=/step/password>${EMAIL}<button id=b>Next</button></form>`,
  "/step/password": spa(`<input id=p type=password name=password autocomplete=new-password><button id=b>Create account</button>`),
  "/acct/my": bare("Create my account"),
  "/acct/free": bare("Sign up for free"),
  "/acct/now": bare("Join now"),
  "/acct/typed": `<form onsubmit="return false">${EMAIL}${PASS}<button type=button id=b onclick="${done}">Join now</button></form>`,
  "/admin": spa(`${EMAIL}${PASS}<button id=b>Create user</button>`),
  "/login": spa(`${EMAIL}${PASS}<button id=b>Sign in</button>`),
  "/welcome": `<h1>Welcome</h1>`,
};
const SITE = "http://shop.test";
const ME = "new@example.com";
const PW = "Correct-horse-9";
const saved = [{ host: "shop.test", username: ME, password: PW }];
const plain = (app) => app.entries.map(({ host, username, password }) => ({ host, username, password }));

async function signUp(t, path) {
  await t.open(SITE + path);
  await t.type("#e", ME);
  await t.type("#p", PW);
  await t.click("#b");
}
const boxSays = (t, re, ms) => until(`a box saying ${re}`, async () => re.test((await t.box()) || ""), ms);
const autoSaves = (path) => async (t) => {
  await signUp(t, path);
  await boxSays(t, /Saved login for shop\.test[^]*new@example\.com/);
  assert.deepEqual(plain(t.app), saved);
};

const TESTS = {
  "saves: form handled by the page": autoSaves("/join/spa"),
  "saves: form that loads a new page": autoSaves("/join/post"),
  "saves: next page is a login form": autoSaves("/join/tologin"),
  "saves: no form, 'Create my account'": autoSaves("/acct/my"),
  "saves: no form, 'Sign up for free'": autoSaves("/acct/free"),
  "saves: no form, 'Join now'": autoSaves("/acct/now"),
  "saves: button that isn't a submit button": autoSaves("/acct/typed"),
  "saves: password made visible": async (t) => {
    await t.open(SITE + "/join/eye");
    await t.type("#e", ME);
    await t.type("#p", PW);
    await t.click("#eye");
    await t.click("#b");
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "saves: Enter key": async (t) => {
    await t.open(SITE + "/join/spa");
    await t.type("#e", ME);
    await t.type("#p", PW);
    await t.enter();
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "saves: whole form in a web component": async (t) => {
    const $ = (id) => `document.querySelector("x-f").shadowRoot.querySelector("${id}")`;
    await t.open(SITE + "/join/shadow");
    await t.type($("#e"), ME);
    await t.type($("#p"), PW);
    await t.click($("#b"));
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "saves: each field in a web component": async (t) => {
    const $ = (i) => `document.querySelectorAll("x-i")[${i}].shadowRoot.querySelector("input")`;
    await t.open(SITE + "/join/parts");
    await t.type($(0), ME);
    await t.type($(1), PW);
    await t.click("#b");
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "saves: email on one page, password on the next": async (t) => {
    await t.open(SITE + "/step/email");
    await t.type("#e", ME);
    await t.click("#b");
    await until("page two", () => t.page("!!document.querySelector('#p')"));
    await sleep(400);
    await t.type("#p", PW);
    await t.click("#b");
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "undo removes it again": async (t) => {
    await autoSaves("/join/spa")(t);
    await t.clickBox("Undo");
    await until("the login to be gone", () => t.app.entries.length === 0);
  },
  "the password isn't kept after saving": async (t) => {
    await autoSaves("/join/spa")(t);
    assert.ok(!JSON.stringify([...t.session.m]).includes(PW));
  },
  "asks: sign-up page comes back (email taken)": async (t) => {
    await signUp(t, "/join/taken");
    await boxSays(t, /Save login for/);
    assert.deepEqual(plain(t.app), []);
    await t.clickBox("Save");
    await until("the save", () => t.app.entries.length === 1);
  },
  "asks: form stays": async (t) => {
    await signUp(t, "/join/stuck");
    await sleep(3000);
    assert.equal(await t.box(), null);
    await boxSays(t, /Save login for/, 16000);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: fields greyed out, then marked invalid": async (t) => {
    await signUp(t, "/join/busy");
    await boxSays(t, /Save login for/);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: form in an embedded frame": async (t) => {
    const $ = (id) => `document.querySelector("iframe").contentDocument.querySelector("${id}")`;
    await t.open(SITE + "/join/frame");
    // Not by looking into the frame: doing that while it loads keeps the content script out of it.
    await until("the frame", () => t.page("!!window.frameLoaded"));
    await t.type($("#e"), ME);
    await t.type($("#p"), PW);
    await t.click($("#b"));
    await boxSays(t, /Save login for/);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: ordinary sign-in": async (t) => {
    await signUp(t, "/login");
    await boxSays(t, /Save login for/);
    await sleep(2500);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: 'Create user' on an admin page": async (t) => {
    await signUp(t, "/admin");
    await boxSays(t, /Save login for/);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: changed password is never overwritten by itself": async (t) => {
    t.app.entries.push({ id: "9", host: "shop.test", username: ME, password: "old" });
    await signUp(t, "/join/spa");
    await boxSays(t, /Update password/);
    await sleep(2500);
    assert.equal(t.app.entries[0].password, "old");
  },
  "asks: switch is off": async (t) => {
    await t.local.set({ autosave: false });
    await signUp(t, "/join/spa");
    await boxSays(t, /Save login for/);
    await sleep(2500);
    assert.deepEqual(plain(t.app), []);
  },
  "asks: older app without undo": async (t) => {
    t.app.undo = false;
    await signUp(t, "/join/spa");
    await boxSays(t, /Save login for/);
    assert.deepEqual(plain(t.app), []);
  },
  "nothing: 'Already have an account? Log in' link": async (t) => {
    await signUp(t, "/join/loginlink");
    await sleep(2500);
    assert.equal(await t.box(), null);
    assert.deepEqual(plain(t.app), []);
  },
  "nothing: login already saved": async (t) => {
    t.app.entries.push({ id: "9", ...saved[0] });
    await signUp(t, "/login");
    await sleep(1500);
    assert.equal(await t.box(), null);
  },
  "locked: sign-up is kept and saved after Unlock": async (t) => {
    t.app.locked = true;
    await signUp(t, "/join/post");
    await until("the next page", () => t.page("location.pathname === '/welcome'"));
    await boxSays(t, /Unlock to save this login/);
    await t.clickBox("Unlock");
    await until("the unlock request", () => t.app.seen.includes("unlock"));
    t.app.locked = false;
    await boxSays(t, /Saved login/);
    assert.deepEqual(plain(t.app), saved);
  },
  "locked: 'Not now' forgets the password": async (t) => {
    t.app.locked = true;
    await signUp(t, "/join/spa");
    await boxSays(t, /Unlock to save this login/);
    await t.clickBox("Not now");
    await until("the password to be forgotten", () => !JSON.stringify([...t.session.m]).includes(PW));
    t.app.locked = false;
    await sleep(2500);
    assert.deepEqual(plain(t.app), []);
  },
  "locked: ordinary sign-in doesn't nag": async (t) => {
    t.app.locked = true;
    await signUp(t, "/login");
    await sleep(1500);
    assert.equal(await t.box(), null);
  },
  "closing the tab forgets a waiting login": async (t) => {
    t.app.locked = true;
    await signUp(t, "/join/spa");
    await boxSays(t, /Unlock to save this login/);
    await t.close();
    await until("the password to be forgotten", () => !JSON.stringify([...t.session.m]).includes(PW));
    return "closed";
  },
};

const filter = process.argv[2] || "";
const browser = await launch(PAGES);
let failed = 0;
try {
  for (const [name, fn] of Object.entries(TESTS)) {
    if (!name.includes(filter)) continue;
    const t = await browser.tab(new FakeApp());
    let closed;
    try {
      closed = await fn(t);
      console.log("ok    " + name);
    } catch (e) {
      failed++;
      console.log(`FAIL  ${name}\n      ${e.message.split("\n")[0]}`);
    }
    if (!closed) await t.close();
  }
} finally {
  await browser.close();
}
console.log(failed ? `${failed} failed` : "all passed");
process.exit(failed ? 1 : 0);
