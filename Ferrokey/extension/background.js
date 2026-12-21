// ferrokey background worker: talks to the desktop app through native messaging.
// Passwords are fetched only when you fill or copy, and never stored by the extension.
importScripts("shared.js");

const HOST = "com.ferrokey.host";
let port = null;
let nextId = 1;
const pending = new Map();

function connect() {
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener((m) => {
    const p = pending.get(m.id);
    if (p) {
      pending.delete(m.id);
      clearTimeout(p.timer);
      p.resolve(m);
    }
  });
  port.onDisconnect.addListener(() => {
    const detail = chrome.runtime.lastError ? chrome.runtime.lastError.message : "";
    for (const p of pending.values()) {
      clearTimeout(p.timer);
      p.resolve({ error: "host_missing", detail });
    }
    pending.clear();
    port = null;
  });
}

async function getToken() {
  const { token } = await chrome.storage.local.get("token");
  return token || null;
}

/** Send one request to the desktop app and wait for its answer. */
async function call(type, data = {}, timeoutMs = 15000) {
  if (!port) {
    try {
      connect();
    } catch (e) {
      return { error: "host_missing", detail: String(e) };
    }
  }
  const id = nextId++;
  const token = await getToken();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      resolve({ error: "timeout" });
    }, timeoutMs);
    pending.set(id, { resolve, timer });
    try {
      port.postMessage({ ...data, id, type, token });
    } catch (e) {
      clearTimeout(timer);
      pending.delete(id);
      resolve({ error: "host_missing", detail: String(e) });
    }
  });
}

async function status() {
  const r = await call("hello");
  if (r.error) return { state: r.error === "host_missing" || r.error === "app_unavailable" ? "no_app" : "error", detail: r.detail || r.error };
  if (!r.paired) return { state: "unpaired" };
  return { state: r.locked ? "locked" : "unlocked" };
}

async function pair() {
  // A short code shown both in the extension and in ferrokey's dialog, so you can check it's really this browser.
  const code = Array.from(crypto.getRandomValues(new Uint8Array(3)), (b) => b.toString(16).padStart(2, "0"))
    .join("")
    .toUpperCase();
  await chrome.storage.session.set({ pairCode: code });
  const r = await call("pair", { code }, 190000);
  await chrome.storage.session.remove("pairCode");
  if (r.paired && r.token) await chrome.storage.local.set({ token: r.token });
  return { paired: !!r.paired, error: r.error };
}

// ---------------------------------------------------------------- login forms per tab

/** Frames that reported a login form: tabId -> [{frameId, url}] */
const formFrames = new Map();

function rememberFormFrame(tabId, frameId, url) {
  // A frame shows one page at a time: replace what it reported before.
  const list = (formFrames.get(tabId) || []).filter((f) => f.frameId !== frameId);
  list.push({ frameId, url });
  formFrames.set(tabId, list.slice(-20));
}
// When the whole tab navigates, its old frames are gone.
chrome.tabs.onUpdated.addListener((tabId, info) => {
  if (info.status === "loading" && info.url) formFrames.delete(tabId);
});
chrome.tabs.onRemoved.addListener((id) => formFrames.delete(id));

/** Send login details only to frames that belong to the entry's site (or this page, if you said so). */
async function fillTab(tab, creds, entryUrl, allowOtherSite) {
  const frames = formFrames.get(tab.id) || [];
  let match = frames.filter((f) => !entryUrl || FK.sameSite(f.url, entryUrl));
  if (!match.length && (allowOtherSite || !entryUrl)) match = frames.filter((f) => FK.sameSite(f.url, tab.url));
  let targets = match.map((f) => ({ frameId: f.frameId, url: f.url }));
  if (!targets.length && (allowOtherSite || !entryUrl || FK.sameSite(tab.url, entryUrl))) targets = [{ frameId: 0, url: tab.url }];
  let filled = false;
  for (const t of targets) {
    // The frame checks it's still on this site before filling (it may have navigated since).
    const site = FK.siteOf(FK.hostOf(t.url));
    try {
      const r = await chrome.tabs.sendMessage(tab.id, { type: "fill", creds, site }, { frameId: t.frameId });
      if (r && r.ok) filled = true;
    } catch {}
  }
  return filled || targets.length > 0;
}

// ---------------------------------------------------------------- save offers

async function setOffer(tabId, offer) {
  await chrome.storage.session.set({ ["offer_" + tabId]: offer });
}
async function getOffer(tabId) {
  const k = "offer_" + tabId;
  const o = (await chrome.storage.session.get(k))[k];
  if (o && Date.now() - o.at < 3 * 60 * 1000) return o;
  if (o) await chrome.storage.session.remove(k);
  return null;
}
async function clearOffer(tabId) {
  await chrome.storage.session.remove("offer_" + tabId);
}

async function offerToShow(o) {
  return { url: o.url, username: o.username, state: o.state, title: o.title, site: FK.hostOf(o.url) };
}

// ---------------------------------------------------------------- messages

// Only the extension's own popup page can have this URL.
const fromPopup = (sender) => sender.id === chrome.runtime.id && !!sender.url && sender.url.startsWith(chrome.runtime.getURL("popup.html"));

async function handle(msg, sender) {
  // ---- from content scripts (always about their own frame's URL)
  if (sender.tab && sender.id === chrome.runtime.id && !fromPopup(sender) && FK.hostOf(sender.url || "")) {
    const tabId = sender.tab.id;
    const url = sender.url;
    switch (msg.type) {
      case "cs:hasForm":
        rememberFormFrame(tabId, sender.frameId, url);
        return { ok: true };
      case "cs:logins": {
        const st = await status();
        if (st.state !== "unlocked") return st;
        const r = await call("logins", { url });
        return { state: "unlocked", items: r.items || [] };
      }
      case "cs:fill":
        return call("fill", { entry: msg.id, url, picked: false });
      case "cs:unlock":
        return call("unlock");
      case "cs:submitted": {
        if (!msg.password) return { show: false };
        const r = await call("check", { url, username: msg.username || "", password: msg.password });
        if (r.state !== "new" && r.state !== "changed") return { show: false };
        const offer = { url, username: msg.username || "", password: msg.password, state: r.state, title: r.title, at: Date.now() };
        await setOffer(tabId, offer);
        // Show the prompt in the top frame; if the page navigates, the next page shows it.
        try {
          await chrome.tabs.sendMessage(tabId, { type: "offer", offer: await offerToShow(offer) }, { frameId: 0 });
        } catch {}
        return { show: true };
      }
      case "cs:pendingOffer": {
        if (sender.frameId !== 0) return null;
        const o = await getOffer(tabId);
        return o ? offerToShow(o) : null;
      }
      case "cs:saveOffer": {
        const o = await getOffer(tabId);
        if (!o) return { error: "expired" };
        await clearOffer(tabId);
        return call("save", { url: o.url, username: o.username, password: o.password });
      }
      case "cs:dismissOffer":
        await clearOffer(tabId);
        return { ok: true };
    }
    return { error: "unknown" };
  }

  // ---- from the toolbar popup
  if (fromPopup(sender)) {
    switch (msg.type) {
      case "p:status":
        return { ...(await status()), pairCode: (await chrome.storage.session.get("pairCode")).pairCode };
      case "p:pair":
        return pair();
      case "p:unpair":
        await chrome.storage.local.remove("token");
        return { ok: true };
      case "p:unlock":
        return call("unlock");
      case "p:lock":
        return call("lock");
      case "p:logins": {
        const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
        if (!tab || !FK.hostOf(tab.url || "")) return { items: [], site: null };
        const r = await call("logins", { url: tab.url });
        return { items: r.items || [], site: FK.hostOf(tab.url), error: r.error };
      }
      case "p:search":
        return call("search", { q: msg.q || "" });
      case "p:fill": {
        const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
        if (!tab) return { error: "no_tab" };
        const creds = await call("fill", { entry: msg.id, url: tab.url, picked: true });
        if (creds.error) return creds;
        const ok = await fillTab(tab, creds, msg.entryUrl, !!msg.allowOtherSite);
        return ok ? { ok: true } : { error: "no_form" };
      }
      case "p:copy":
        return call("secret", { entry: msg.id, field: msg.field });
    }
    return { error: "unknown" };
  }
  return { error: "denied" };
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  handle(msg, sender).then(sendResponse, (e) => sendResponse({ error: String(e) }));
  return true;
});

// Ctrl+Shift+L: fill the best login for this site (only when there's exactly one).
chrome.commands.onCommand.addListener(async (cmd) => {
  if (cmd !== "fill-login") return;
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab || !FK.hostOf(tab.url || "")) return;
  const st = await status();
  if (st.state === "locked") {
    await call("unlock");
    return;
  }
  if (st.state !== "unlocked") return;
  const r = await call("logins", { url: tab.url });
  const items = r.items || [];
  if (items.length === 1) {
    const creds = await call("fill", { entry: items[0].id, url: tab.url, picked: false });
    if (!creds.error) await fillTab(tab, creds, items[0].url, false);
  } else if (chrome.action.openPopup) {
    try {
      await chrome.action.openPopup();
    } catch {}
  }
});
