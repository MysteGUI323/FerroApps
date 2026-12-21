// ferrokey content script: shows a small fill menu on login fields, fills logins you
// pick, offers strong passwords on sign-up forms, and asks to save logins after you sign in.
// It never fills anything on its own: every fill starts with your click or key press.
(() => {
  if (window.__ferrokeyLoaded) return;
  window.__ferrokeyLoaded = true;
  const isTop = window.top === window;
  const send = (msg) => chrome.runtime.sendMessage(msg).catch(() => null);

  // ------------------------------------------------------------ field detection
  const USER_RE = /user|email|e-mail|login|account|phone|mobile|identifier|uname|signin/i;
  const OTP_RE = /otp|totp|2fa|mfa|one.?time|verif|auth.?code|security.?code|passcode/i;
  const TEXTISH = new Set(["text", "email", "tel", ""]);

  const visible = (el) => {
    if (!el.isConnected || el.disabled || el.readOnly) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const cs = getComputedStyle(el);
    return cs.visibility !== "hidden" && cs.display !== "none" && cs.opacity !== "0";
  };
  const attrs = (el) =>
    [el.name, el.id, el.autocomplete, el.placeholder, el.getAttribute("aria-label")].filter(Boolean).join(" ");
  const isInput = (el) => el instanceof HTMLInputElement;
  const isPassword = (el) => isInput(el) && el.type === "password";
  const isOtp = (el) => {
    if (!isInput(el) || (!TEXTISH.has(el.type) && el.type !== "number")) return false;
    if ((el.autocomplete || "").toLowerCase() === "one-time-code") return true;
    return OTP_RE.test(attrs(el)) && ((el.maxLength > 0 && el.maxLength <= 10) || el.inputMode === "numeric");
  };
  const isUser = (el) => {
    if (!isInput(el) || !TEXTISH.has(el.type)) return false;
    const ac = (el.autocomplete || "").toLowerCase();
    if (ac.includes("username") || ac === "email") return true;
    if (isOtp(el) || /search|query|coupon|promo/i.test(attrs(el))) return false;
    return el.type === "email" || USER_RE.test(attrs(el));
  };
  const scopeOf = (el) => (el && (el.form || el.closest("form"))) || document;
  const visibleInputs = (s) => [...s.querySelectorAll("input")].filter(visible);
  const before = (a, b) => !!(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);

  function fieldsNear(el) {
    let s = scopeOf(el);
    let inputs = visibleInputs(s);
    if (s !== document && !inputs.some((i) => isPassword(i) || isUser(i) || isOtp(i))) {
      s = document;
      inputs = visibleInputs(s);
    }
    const passwords = inputs.filter(isPassword);
    const first = passwords[0];
    let users = inputs.filter(isUser);
    if (first) {
      const prior = users.filter((u) => before(u, first));
      users = prior.length ? prior : inputs.filter((i) => TEXTISH.has(i.type) && !isOtp(i) && before(i, first));
    }
    const user = first ? users[users.length - 1] : users[0];
    const isNew =
      passwords.length >= 2 || passwords.some((p) => (p.autocomplete || "").toLowerCase().includes("new-password"));
    return { scope: s, user: user || null, passwords, otp: inputs.find(isOtp) || null, isNew };
  }
  const isLoginField = (el) => isPassword(el) || isUser(el) || isOtp(el);

  // Tell the background which frames have login forms (so popup fills go to the right frame).
  let reported = "";
  function reportForms() {
    if (reported === location.href) return;
    if ([...document.querySelectorAll("input")].some((i) => visible(i) && (isPassword(i) || isUser(i)))) {
      reported = location.href;
      send({ type: "cs:hasForm" });
    }
  }

  // ------------------------------------------------------------ filling
  const valueSetter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
  function setValue(el, v) {
    el.focus({ preventScroll: true });
    valueSetter.call(el, v);
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }

  let lastFilled = null;
  let filling = false;
  function fill(creds, near) {
    filling = true;
    try {
      return fillNow(creds, near);
    } finally {
      filling = false;
      hideMenu();
    }
  }
  function fillNow(creds, near) {
    const anchorEl =
      near ||
      (isInput(document.activeElement) && isLoginField(document.activeElement) ? document.activeElement : null) ||
      [...document.querySelectorAll("input")].find((i) => visible(i) && (isPassword(i) || isUser(i)));
    if (!anchorEl) return false;
    const f = fieldsNear(anchorEl);
    let did = false;
    if (f.user && creds.username) {
      setValue(f.user, creds.username);
      did = true;
    }
    if (f.passwords[0] && creds.password && !f.isNew) {
      setValue(f.passwords[0], creds.password);
      did = true;
    } else if (f.passwords[0] && creds.password && f.isNew && f.passwords.length >= 3) {
      setValue(f.passwords[0], creds.password); // change-password form: current password goes first
      did = true;
    }
    if (f.otp && creds.totp) {
      setValue(f.otp, creds.totp);
      did = true;
    }
    if (did) lastFilled = { username: creds.username || "", password: creds.password || "" };
    return did;
  }

  // ------------------------------------------------------------ UI (in a closed shadow root, so pages can't read it)
  let ui = null;
  function getUI() {
    if (ui) return ui;
    const host = document.createElement("ferrokey-ui");
    // !important so page CSS can't hide or restyle the menu (to trick you into clicking it).
    for (const [k, v] of Object.entries({
      all: "initial", position: "fixed", top: "0", left: "0", width: "0", height: "0",
      "z-index": "2147483647", display: "block", visibility: "visible", opacity: "1",
      transform: "none", filter: "none", "clip-path": "none", "pointer-events": "auto",
    }))
      host.style.setProperty(k, v, "important");
    const root = host.attachShadow({ mode: "closed" });
    root.innerHTML = `<style>
      :host{all:initial}
      *{box-sizing:border-box;font:13px/1.35 system-ui,-apple-system,"Segoe UI",sans-serif}
      .menu,.bar{position:fixed;background:#1f1f22;color:#eee;border:1px solid #3a3a40;border-radius:9px;
        box-shadow:0 8px 28px rgba(0,0,0,.35);overflow:hidden}
      .menu{min-width:240px;max-width:380px;max-height:320px;overflow-y:auto;padding:4px}
      .head{display:flex;align-items:center;gap:6px;padding:6px 8px 4px;color:#aaa;font-size:11.5px}
      .logo{width:14px;height:14px;border-radius:4px;background:#e8782a;display:inline-block}
      .row{display:flex;flex-direction:column;width:100%;text-align:left;background:none;border:0;color:inherit;
        padding:7px 9px;border-radius:6px;cursor:pointer}
      .row:hover,.row.sel{background:#2f2f35}
      .row .t{font-weight:600}
      .row .s{color:#aaa;font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
      .row .s.mono{font-family:ui-monospace,Consolas,monospace}
      .muted{color:#999;padding:7px 9px}
      .bar{top:14px;right:14px;width:320px;padding:12px 14px}
      .bar .title{font-weight:600;margin:0 22px 4px 0}
      .bar .sub{color:#aaa;margin-bottom:10px;word-break:break-all}
      .btns{display:flex;gap:8px}
      button.b{border:0;border-radius:7px;padding:7px 12px;cursor:pointer;background:#34343b;color:#eee}
      button.b.primary{background:#e8782a;color:#111;font-weight:600}
      .x{position:absolute;top:8px;right:8px;background:none;border:0;color:#999;font-size:16px;cursor:pointer}
      @media (prefers-color-scheme: light){
        .menu,.bar{background:#fff;color:#222;border-color:#ddd}
        .row:hover,.row.sel{background:#f1f1f4} .row .s,.head,.bar .sub,.muted{color:#666}
        button.b{background:#eee;color:#222}
      }
    </style><div class="menu" hidden></div><div class="bar" hidden></div>`;
    document.documentElement.appendChild(host);
    ui = { host, menu: root.querySelector(".menu"), bar: root.querySelector(".bar") };
    return ui;
  }

  /** True only if our UI is genuinely visible and on top where you clicked. */
  function reallyVisible(e) {
    if (!ui || !ui.host.isConnected) return false;
    if (document.elementFromPoint(e.clientX, e.clientY) !== ui.host) return false;
    for (let n = ui.host; n && n.nodeType === 1; n = n.parentElement) {
      const cs = getComputedStyle(n);
      if (cs.opacity !== "1" || cs.visibility !== "visible") return false;
    }
    return true;
  }

  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  };

  // ---- fill menu
  let anchor = null;
  let rows = [];
  let sel = -1;
  let openedAt = 0;

  function placeMenu() {
    if (!anchor || !ui) return;
    const r = anchor.getBoundingClientRect();
    const m = ui.menu;
    m.style.minWidth = Math.max(240, Math.min(r.width, 380)) + "px";
    const below = r.bottom + 4;
    const h = m.offsetHeight || 120;
    m.style.top = (below + h > innerHeight && r.top - h - 4 > 0 ? r.top - h - 4 : below) + "px";
    m.style.left = Math.max(4, Math.min(r.left, innerWidth - m.offsetWidth - 4)) + "px";
  }

  function hideMenu() {
    if (ui) ui.menu.hidden = true;
    anchor = null;
    rows = [];
    sel = -1;
  }

  function renderMenu(parts) {
    const m = getUI().menu;
    m.replaceChildren();
    const head = el("div", "head");
    head.append(el("span", "logo"), el("span", null, "ferrokey"));
    m.append(head);
    rows = [];
    for (const p of parts) {
      if (p.muted) {
        m.append(el("div", "muted", p.muted));
        continue;
      }
      const b = el("button", "row");
      b.append(el("span", "t", p.title));
      if (p.sub) b.append(el("span", "s" + (p.mono ? " mono" : ""), p.sub));
      b.addEventListener("mousedown", (e) => e.preventDefault()); // keep focus in the field
      b.addEventListener("click", (e) => {
        if (e.isTrusted && reallyVisible(e)) p.action();
      });
      rows.push({ b, action: p.action });
      m.append(b);
    }
    m.hidden = false;
    placeMenu();
  }

  function setSel(i) {
    rows.forEach((r, j) => r.b.classList.toggle("sel", j === i));
    sel = i;
    if (rows[i]) rows[i].b.scrollIntoView({ block: "nearest" });
  }

  async function openMenu(field) {
    anchor = field;
    const stamp = (openedAt = Date.now());
    const f = fieldsNear(field);
    const wantsNew = isPassword(field) && (f.isNew || (field.autocomplete || "").includes("new-password"));
    const resp = await send({ type: "cs:logins" });
    if (stamp !== openedAt || anchor !== field || document.activeElement !== field) return;
    const parts = [];
    if (resp && resp.state === "locked") {
      parts.push({
        title: "Unlock ferrokey",
        sub: "Opens the ferrokey window",
        action: async () => {
          await send({ type: "cs:unlock" });
          renderMenu([{ muted: "Waiting for you to unlock…" }]);
          for (let i = 0; i < 60 && anchor === field; i++) {
            await new Promise((r) => setTimeout(r, 1000));
            const r = await send({ type: "cs:logins" });
            if (r && r.state === "unlocked") {
              if (anchor === field) openMenu(field);
              return;
            }
          }
        },
      });
    } else if (resp && resp.state === "unlocked") {
      for (const it of resp.items || []) {
        parts.push({
          title: it.title,
          sub: it.username || "(no username)",
          action: async () => {
            const creds = await send({ type: "cs:fill", id: it.id });
            hideMenu();
            if (creds && !creds.error) fill(creds, field);
          },
        });
      }
    }
    if (wantsNew) {
      const pw = FK.generatePassword(20, true);
      parts.push({
        title: "Use a strong password",
        sub: pw,
        mono: true,
        action: () => {
          // Sign-up: fill both boxes. Change-password (current, new, repeat): fill only the new two.
          const ps = fieldsNear(field).passwords;
          const targets = ps.length >= 3 ? ps.slice(-2) : ps.length === 2 ? ps : [field];
          for (const p of targets) setValue(p, pw);
          hideMenu();
        },
      });
    }
    if (!parts.length) {
      hideMenu();
      return;
    }
    renderMenu(parts);
  }

  // Opens by itself only on empty fields; click a filled field to bring it back.
  document.addEventListener(
    "focusin",
    (e) => {
      const t = e.target;
      if (filling || !e.isTrusted || !isInput(t) || !visible(t)) return;
      if (isLoginField(t) && !t.value) openMenu(t);
      else if (anchor) hideMenu();
    },
    true
  );
  document.addEventListener(
    "click",
    (e) => {
      const t = e.target;
      if (e.isTrusted && isInput(t) && isLoginField(t) && anchor !== t && visible(t)) openMenu(t);
    },
    true
  );
  // Typing means you don't need the menu (and it shouldn't cover the Sign in button).
  document.addEventListener(
    "input",
    (e) => {
      if (e.isTrusted && anchor && e.target === anchor) hideMenu();
    },
    true
  );
  document.addEventListener(
    "focusout",
    () => {
      setTimeout(() => {
        if (anchor && document.activeElement !== anchor) hideMenu();
      }, 150);
    },
    true
  );
  document.addEventListener(
    "keydown",
    (e) => {
      if (!e.isTrusted || !anchor || !ui || ui.menu.hidden || document.activeElement !== anchor) return;
      if (e.key === "ArrowDown" && rows.length) {
        setSel((sel + 1) % rows.length);
        e.preventDefault();
      } else if (e.key === "ArrowUp" && rows.length) {
        setSel(sel <= 0 ? rows.length - 1 : sel - 1);
        e.preventDefault();
      } else if (e.key === "Enter" && sel >= 0) {
        // Enter only picks after you moved into the menu, so normal form submits still work.
        e.preventDefault();
        e.stopPropagation();
        rows[sel].action();
      } else if (e.key === "Escape") {
        hideMenu();
      }
    },
    true
  );
  addEventListener("scroll", placeMenu, true);
  addEventListener("resize", placeMenu);

  // ------------------------------------------------------------ save offers
  let lastUser = ""; // remembers the username across two-step logins (username page, then password page)
  let lastSent = { key: "", at: 0 };

  function capture(from) {
    const f = fieldsNear(from);
    const filled = f.passwords.filter((p) => p.value);
    if (f.user && f.user.value) lastUser = f.user.value.trim();
    if (!filled.length) return;
    let password;
    if (filled.length >= 2) {
      // Sign-up or change-password form: the new password is the one typed twice (or the last one).
      const v = filled.map((p) => p.value);
      password = v.find((x, i) => v.indexOf(x) !== i) || v[v.length - 1];
    } else {
      password = filled[0].value;
    }
    const username = (f.user && f.user.value.trim()) || lastUser;
    if (lastFilled && lastFilled.password === password && lastFilled.username === username) return;
    const key = username + "\u0000" + password;
    if (key === lastSent.key && Date.now() - lastSent.at < 4000) return;
    lastSent = { key, at: Date.now() };
    send({ type: "cs:submitted", username, password });
  }

  document.addEventListener(
    "submit",
    (e) => {
      if (e.isTrusted) capture(e.target.querySelector("input[type=password]") || e.target);
    },
    true
  );
  document.addEventListener(
    "click",
    (e) => {
      if (!e.isTrusted) return;
      const b = e.target.closest && e.target.closest("button, input[type=submit], input[type=button], [role=button], a");
      if (!b) return;
      const text = (b.textContent || b.value || b.getAttribute("aria-label") || "").trim();
      const isSubmit =
        (b.tagName === "BUTTON" && (b.type === "submit" || !b.getAttribute("type")) && b.form) ||
        (b.tagName === "INPUT" && b.type === "submit") ||
        /^(log ?in|sign ?in|sign ?up|register|create( an)? account|continue|next|submit|save|change password|update)$/i.test(text);
      if (!isSubmit) return;
      const pw = (b.form || b.closest("form") || document).querySelector("input[type=password]");
      const user = !pw && [...(b.form || document).querySelectorAll("input")].find((i) => visible(i) && isUser(i));
      if (user && user.value) lastUser = user.value.trim();
      if (pw) capture(pw);
    },
    true
  );
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.isTrusted && e.key === "Enter" && isInput(e.target) && (!anchor || sel < 0)) {
        if (isPassword(e.target)) capture(e.target);
        else if (isUser(e.target) && e.target.value) lastUser = e.target.value.trim();
      }
    },
    true
  );

  function showOffer(o) {
    if (!isTop || !o) return;
    const bar = getUI().bar;
    bar.replaceChildren();
    const update = o.state === "changed";
    const x = el("button", "x", "×");
    x.title = "Not now";
    bar.append(x, el("div", "title", update ? `Update password for ${o.title || o.site}?` : `Save login for ${o.site}?`));
    bar.append(el("div", "sub", o.username ? `as ${o.username}` : "No username on this form"));
    const btns = el("div", "btns");
    const yes = el("button", "b primary", update ? "Update" : "Save");
    const no = el("button", "b", "Not now");
    btns.append(yes, no);
    bar.append(btns);
    const close = () => {
      bar.hidden = true;
    };
    yes.addEventListener("click", async (e) => {
      if (!e.isTrusted || !reallyVisible(e)) return;
      yes.disabled = no.disabled = true;
      const r = await send({ type: "cs:saveOffer" });
      bar.replaceChildren(
        el("div", "title", r && !r.error ? "Saved to ferrokey" : "Couldn't save: " + ((r && r.error) || "no answer"))
      );
      setTimeout(close, 2200);
    });
    for (const b of [no, x])
      b.addEventListener("click", (e) => {
        if (!e.isTrusted) return;
        send({ type: "cs:dismissOffer" });
        close();
      });
    bar.hidden = false;
  }

  // ------------------------------------------------------------ messages from the background
  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg.type === "fill") {
      const here = FK.siteOf(FK.hostOf(location.href));
      sendResponse({ ok: !!msg.site && here === msg.site && fill(msg.creds) });
    }
    else if (msg.type === "offer") {
      showOffer(msg.offer);
      sendResponse({ ok: true });
    }
  });

  // ------------------------------------------------------------ start
  reportForms();
  new MutationObserver(() => {
    clearTimeout(reportForms.t);
    reportForms.t = setTimeout(reportForms, 400);
  }).observe(document.documentElement, { childList: true, subtree: true });
  if (isTop) send({ type: "cs:pendingOffer" }).then(showOffer);
})();
