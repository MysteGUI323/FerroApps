// A small headless-browser driver (Chrome DevTools Protocol, no dependencies) that runs the real
// extension scripts: content.js in an isolated world of each page, background.js here in Node.
// The ferrokey app is a stand-in, so a real vault is never involved.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import vm from "node:vm";

const EXT = new URL("../../extension/", import.meta.url);
const read = (f) => readFileSync(new URL(f, EXT), "utf8");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function until(what, fn, ms = 6000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() > end) throw new Error("gave up waiting for: " + what);
    await sleep(60);
  }
}

function findBrowser() {
  const { LOCALAPPDATA: l = "", PROGRAMFILES: p = "", "PROGRAMFILES(X86)": x = "" } = process.env;
  const found = [
    process.env.FERROKEY_TEST_BROWSER,
    join(l, "imput/Helium/Application/chrome.exe"),
    join(p, "Google/Chrome/Application/chrome.exe"),
    join(l, "Google/Chrome/Application/chrome.exe"),
    join(x, "Microsoft/Edge/Application/msedge.exe"),
    "/usr/bin/chromium",
    "/usr/bin/google-chrome",
  ].find((f) => f && existsSync(f));
  if (!found) throw new Error("No Chromium browser found; set FERROKEY_TEST_BROWSER to one.");
  return found;
}

/** Same answers as src/bin/ferrokey-gui/agent.rs, for one user and exact hosts. */
export class FakeApp {
  constructor(opts = {}) {
    Object.assign(this, { locked: false, undo: true, entries: [], seen: [] }, opts);
  }
  answer(q) {
    this.seen.push(q.type);
    if (q.type === "hello") return { paired: true, locked: this.locked, undo: this.undo || undefined };
    if (q.type === "unlock") return { locked: this.locked, opening: true };
    if (this.locked) return { error: "locked" };
    const host = new URL(q.url || "http://none").host;
    const known = this.entries.find((e) => e.host === host && e.username === q.username);
    switch (q.type) {
      case "logins":
        return { items: [] };
      case "check":
        if (!known) return { state: "new" };
        return known.password === q.password ? { state: "same" } : { state: "changed", title: host };
      case "save": {
        if (known && q.only_new) return { result: "exists" };
        if (known) return (known.password = q.password), { result: "updated" };
        const id = String(this.entries.length + 1);
        this.entries.push({ id, host, username: q.username, password: q.password });
        return { result: "added", entry: id };
      }
      case "undo":
        this.entries = this.entries.filter((e) => e.id !== q.entry);
        return { result: "undone" };
    }
    return { error: "unknown_request" };
  }
}

const event = () => {
  const l = [];
  return { addListener: (f) => l.push(f), fire: (...a) => l.forEach((f) => f(...a)), l };
};
const area = () => {
  const m = new Map();
  return {
    m,
    get: async (k) => (k === null ? Object.fromEntries(m) : m.has(k) ? { [k]: structuredClone(m.get(k)) } : {}),
    set: async (o) => void Object.entries(o).forEach(([k, v]) => m.set(k, structuredClone(v))),
    remove: async (k) => void m.delete(k),
  };
};

// Runs before content.js: a chrome.runtime bridged to Node, and a way for tests to see ferrokey's own box.
const PREAMBLE = `(() => {
  const attach = Element.prototype.attachShadow;
  Element.prototype.attachShadow = function (o) {
    const r = attach.call(this, o);
    if (this.localName === "ferrokey-ui") globalThis.__root = r;
    return r;
  };
  const waiting = {}, listeners = [];
  let n = 0;
  Object.defineProperty(globalThis, "chrome", { configurable: true, value: { runtime: { id: "x",
    sendMessage: (m) => new Promise((r) => { waiting[++n] = r; __send(JSON.stringify({ n, m, url: location.href })); }),
    onMessage: { addListener: (f) => listeners.push(f) } } } });
  globalThis.__reply = (n, v) => waiting[n](v);
  globalThis.__deliver = (m) => listeners.forEach((f) => f(m, {}, () => {}));
})();`;

export async function launch(pages) {
  const server = createServer((q, r) => {
    const { pathname } = new URL(q.url, "http://x");
    const page = pages[pathname];
    r.writeHead(page ? 200 : 404, { "content-type": "text/html" });
    const html = "<!doctype html><meta charset=utf-8><style>input,button,a{display:block;margin:6px;height:30px;width:260px}</style>";
    q.resume().on("end", () => setTimeout(() => r.end(html + (page || "")), 80));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const profile = mkdtempSync(join(tmpdir(), "fk-ext-"));
  const proc = spawn(
    findBrowser(),
    ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--disable-extensions",
      "--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable", "--window-size=1000,800",
      `--host-resolver-rules=MAP *.test 127.0.0.1:${server.address().port}, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1`, "about:blank"],
    { stdio: "ignore" }
  );
  const portFile = join(profile, "DevToolsActivePort");
  const [port, path] = await until("the browser to start", () => existsSync(portFile) && readFileSync(portFile, "utf8").split("\n")[1] && readFileSync(portFile, "utf8").split("\n"), 20000);
  const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
  await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)));
  let id = 0;
  const waiting = new Map();
  const sessions = new Map();
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    if (m.id) {
      const w = waiting.get(m.id);
      waiting.delete(m.id);
      m.error ? w.reject(new Error(m.error.message)) : w.resolve(m.result);
    } else sessions.get(m.sessionId)?.(m.method, m.params);
  };
  const cdp = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      waiting.set(++id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params, sessionId }));
    });
  return {
    tab: (app, settings) => openTab(cdp, sessions, app, settings),
    async close() {
      const gone = new Promise((r) => proc.once("exit", r));
      await cdp("Browser.close").catch(() => {});
      await Promise.race([gone, sleep(5000)]);
      ws.close();
      server.close();
      server.closeAllConnections();
      try {
        rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
      } catch {}
    },
  };
}

async function openTab(cdp, sessions, app, settings = {}) {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
  const s = (m, p) => cdp(m, p, sessionId);
  const worlds = new Map(); // context id -> frame id, for content script worlds
  const onMessage = event();
  const onRemoved = event();
  const local = area();
  const session = area();
  await local.set({ token: "t", ...settings });
  let top = null;
  const inWorld = (contextId, expression) =>
    s("Runtime.evaluate", { expression, contextId, returnByValue: true, awaitPromise: true }).then((r) => {
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
      return r.result.value;
    });
  const topWorld = () => [...worlds].findLast(([, f]) => f === top)?.[0];

  sessions.set(sessionId, (method, p) => {
    if (method === "Runtime.executionContextCreated" && p.context.name === "fk") worlds.set(p.context.id, p.context.auxData.frameId);
    if (method === "Runtime.executionContextDestroyed") worlds.delete(p.executionContextId);
    if (method === "Runtime.executionContextsCleared") worlds.clear();
    if (method === "Runtime.bindingCalled") {
      const { n, m, url } = JSON.parse(p.payload);
      const sender = { id: "x", tab: { id: 1 }, frameId: worlds.get(p.executionContextId) === top ? 0 : 7, url };
      onMessage.fire(m, sender, (v) => inWorld(p.executionContextId, `__reply(${n}, ${JSON.stringify(v ?? null)})`).catch(() => {}));
    }
  });

  const chrome = {
    runtime: {
      id: "x",
      getURL: (f) => "chrome-extension://x/" + f,
      onMessage,
      connectNative() {
        const back = event();
        return { onMessage: back, onDisconnect: event(), postMessage: (q) => setTimeout(() => back.fire({ ...app.answer(q), id: q.id }), 5) };
      },
    },
    storage: { local, session },
    action: {},
    commands: { onCommand: event() },
    tabs: {
      onUpdated: event(),
      onRemoved,
      sendMessage: async (_tab, m) => inWorld(topWorld(), `__deliver(${JSON.stringify(m)})`),
    },
  };
  const bg = vm.createContext({ chrome, crypto, URL, setTimeout, clearTimeout, console });
  bg.importScripts = () => vm.runInContext(read("shared.js"), bg);
  vm.runInContext(read("background.js"), bg);

  await s("Page.enable");
  top = (await s("Page.getFrameTree")).frameTree.frame.id;
  await s("Runtime.enable");
  await s("Runtime.addBinding", { name: "__send", executionContextName: "fk" });
  const start = `if (location.protocol === "http:") { ${PREAMBLE}
    addEventListener("DOMContentLoaded", () => { ${read("shared.js")}\n${read("content.js")}\n globalThis.__ready = true; }); }`;
  await s("Page.addScriptToEvaluateOnNewDocument", { source: start, worldName: "fk" });

  const page = (expression) => s("Runtime.evaluate", { expression, returnByValue: true }).then((r) => r.result.value);
  const clickAt = async ([x, y]) => {
    for (const type of ["mousePressed", "mouseReleased"]) await s("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
  };
  const middle = (el) => `(() => { const r = (${el}).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()`;
  const inBox = (expr) => {
    const w = topWorld();
    return w ? inWorld(w, `(() => { const box = globalThis.__root && __root.querySelector(".bar"); if (!box || box.hidden) return null; return ${expr}; })()`).catch(() => null) : null;
  };
  return {
    app,
    session,
    local,
    page,
    async open(url) {
      // Right after starting, the browser sometimes aborts a navigation.
      await until("navigation to " + url, async () => !(await s("Page.navigate", { url })).errorText);
      await until(url, () => topWorld() && inWorld(topWorld(), `!!globalThis.__ready && location.href === ${JSON.stringify(url)}`).catch(() => false));
    },
    /** `find` is a JS expression for the element, or a CSS selector. */
    async click(find) {
      await clickAt(await page(middle(/^[#.a-z]+$/i.test(find) ? `document.querySelector("${find}")` : find)));
    },
    async type(find, text) {
      await this.click(find);
      await s("Input.insertText", { text });
    },
    async enter() {
      const k = { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 };
      await s("Input.dispatchKeyEvent", { type: "keyDown", text: "\r", ...k });
      await s("Input.dispatchKeyEvent", { type: "keyUp", ...k });
    },
    /** Text of ferrokey's box in the corner, or null when it isn't shown. */
    box: () => inBox("box.innerText"),
    async clickBox(label) {
      const at = await inBox(middle(`[...box.querySelectorAll("button")].find((b) => b.textContent === ${JSON.stringify(label)})`));
      if (!at) throw new Error(`no "${label}" button in the box`);
      await clickAt(at);
    },
    /** PNG, for having a look while working on the box. */
    screenshot: async () => Buffer.from((await s("Page.captureScreenshot")).data, "base64"),
    async close() {
      onRemoved.fire(1);
      await cdp("Target.closeTarget", { targetId });
    },
  };
}
