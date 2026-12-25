// ferrokey toolbar popup.
const $ = (id) => document.getElementById(id);
const send = (msg) => chrome.runtime.sendMessage(msg);

let tabUrl = "";
let siteItems = [];
let shown = [];
let sel = -1;
let confirmOther = null; // entry id waiting for "fill on a different site" confirmation

function view(name) {
  for (const v of ["noapp", "pair", "locked", "main"]) $("v-" + v).hidden = v !== name;
  $("lock").hidden = name !== "main";
  const st = $("state");
  st.textContent = { noapp: "offline", pair: "not connected", locked: "locked", main: "unlocked" }[name];
  st.classList.toggle("on", name === "main");
}

let toastTimer;
function toast(text) {
  const t = $("toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 3500);
}

async function refresh() {
  const st = await send({ type: "p:status" });
  if (st.state === "no_app" || st.state === "error") {
    view("noapp");
    $("noapp-detail").textContent = st.detail || "";
  } else if (st.state === "unpaired") {
    view("pair");
    if (st.pairCode) showCode(st.pairCode);
  } else if (st.state === "locked") {
    view("locked");
  } else {
    view("main");
    await loadMain();
  }
  return st.state;
}

function showCode(code) {
  $("code").textContent = code;
  $("code").hidden = false;
  $("pair-msg").textContent = "Answer the ferrokey dialog. This popup may close; that's fine.";
  $("pair").disabled = true;
}

// ---------------------------------------------------------------- list

function render(items, label) {
  shown = items;
  sel = items.length ? 0 : -1;
  $("site-label").textContent = label;
  const list = $("list");
  list.replaceChildren();
  if (!items.length) {
    const e = document.createElement("div");
    e.className = "empty";
    e.textContent = $("q").value ? "Nothing found" : "No logins for this site. Type to search.";
    list.append(e);
    return;
  }
  items.forEach((it, i) => {
    const row = document.createElement("div");
    row.className = "item" + (i === sel ? " sel" : "");
    const txt = document.createElement("div");
    txt.className = "txt";
    txt.title = "Fill on this page";
    const t = document.createElement("div");
    t.className = "t";
    t.textContent = it.title;
    const s = document.createElement("div");
    s.className = "s";
    s.textContent = it.username || FK.hostOf(it.url || "") || "";
    txt.append(t, s);
    txt.addEventListener("click", () => fillItem(it));
    row.append(txt);
    const btn = (label, title, fn) => {
      const b = document.createElement("button");
      b.className = "small-btn";
      b.textContent = label;
      b.title = title;
      b.addEventListener("click", fn);
      row.append(b);
    };
    if (it.username) btn("User", "Copy username", () => copy(it, "username"));
    btn("Pass", "Copy password", () => copy(it, "password"));
    if (it.has_totp) btn("Code", "Copy 2FA code", () => copy(it, "totp"));
    list.append(row);
  });
}

function highlight(i) {
  sel = i;
  [...$("list").querySelectorAll(".item")].forEach((r, j) => {
    r.classList.toggle("sel", j === i);
    if (j === i) r.scrollIntoView({ block: "nearest" });
  });
}

async function loadMain() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  tabUrl = (tab && tab.url) || "";
  const r = await send({ type: "p:logins" });
  siteItems = r.items || [];
  if (siteItems.length) render(siteItems, `This site · ${r.site}`);
  else {
    const all = await send({ type: "p:search", q: "" });
    render(all.items || [], r.site ? `No logins for ${r.site} · all logins` : "All logins");
  }
  $("q").focus();
}

let searchTimer;
$("q").addEventListener("input", () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(async () => {
    const q = $("q").value.trim();
    if (!q && siteItems.length) return render(siteItems, `This site · ${FK.hostOf(tabUrl)}`);
    const r = await send({ type: "p:search", q });
    render(r.items || [], q ? "Results" : "All logins");
  }, 120);
});

$("q").addEventListener("keydown", (e) => {
  if (e.key === "ArrowDown" && shown.length) {
    highlight(Math.min(sel + 1, shown.length - 1));
    e.preventDefault();
  } else if (e.key === "ArrowUp" && shown.length) {
    highlight(Math.max(sel - 1, 0));
    e.preventDefault();
  } else if (e.key === "Enter" && shown[sel]) {
    fillItem(shown[sel]);
    e.preventDefault();
  }
});

// ---------------------------------------------------------------- actions

async function fillItem(it) {
  const otherSite = it.url && tabUrl && !FK.sameSite(tabUrl, it.url);
  if (otherSite && confirmOther !== it.id) {
    confirmOther = it.id;
    toast(`"${it.title}" is for ${FK.hostOf(it.url.includes("://") ? it.url : "https://" + it.url)}, not this site. Click again to fill anyway.`);
    return;
  }
  const r = await send({ type: "p:fill", id: it.id, entryUrl: it.url, allowOtherSite: !!otherSite });
  if (r.error === "no_form") toast("No login form found on this page.");
  else if (r.error) toast("Couldn't fill: " + r.error);
  else window.close();
}

async function copy(it, field) {
  const r = await send({ type: "p:copy", id: it.id, field });
  if (r.error || r.value == null) return toast("Couldn't copy: " + (r.error || "no answer"));
  await navigator.clipboard.writeText(r.value);
  const what = { username: "Username", password: "Password", totp: "2FA code" }[field];
  toast(field !== "username" && r.clear_secs ? `${what} copied · clears in ${r.clear_secs}s` : `${what} copied`);
}

$("retry").addEventListener("click", refresh);
$("lock").addEventListener("click", async () => {
  await send({ type: "p:lock" });
  refresh();
});

$("pair").addEventListener("click", async () => {
  $("pair").disabled = true;
  const done = send({ type: "p:pair" });
  for (let i = 0; i < 25; i++) {
    const st = await send({ type: "p:status" });
    if (st.pairCode) {
      showCode(st.pairCode);
      break;
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  const r = await done;
  if (r.paired) refresh();
  else {
    $("pair").disabled = false;
    $("code").hidden = true;
    $("pair-msg").textContent = r.error ? "Error: " + r.error : "Not allowed. Try again if that was a mistake.";
  }
});

$("unlock").addEventListener("click", async () => {
  await send({ type: "p:unlock" });
  $("unlock-msg").textContent = "Unlock in the ferrokey window…";
  for (let i = 0; i < 120; i++) {
    await new Promise((r) => setTimeout(r, 1000));
    if ((await send({ type: "p:status" })).state !== "locked") return refresh();
  }
});

// ---------------------------------------------------------------- saving new accounts

chrome.storage.local.get("autosave").then((s) => ($("autosave").checked = s.autosave !== false));
$("autosave").addEventListener("change", () => chrome.storage.local.set({ autosave: $("autosave").checked }));

// ---------------------------------------------------------------- generator

function regen() {
  const len = +$("gen-len").value;
  $("gen-len-v").textContent = len;
  $("gen-out").textContent = FK.generatePassword(len, $("gen-sym").checked);
}
$("gen").addEventListener("toggle", () => $("gen").open && regen());
$("gen-new").addEventListener("click", regen);
$("gen-len").addEventListener("input", regen);
$("gen-sym").addEventListener("change", regen);
$("gen-copy").addEventListener("click", async () => {
  await navigator.clipboard.writeText($("gen-out").textContent);
  toast("Password copied");
});

refresh();
