// Helpers shared by the background worker, content script and popup.
// Kept in sync with src/browser.rs on the desktop side.
var FK = (globalThis.FK = globalThis.FK || {});

/** Lower-case host of an http(s) URL, without "www.". */
FK.hostOf = function (url) {
  try {
    const u = new URL(url);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
    return u.hostname.toLowerCase().replace(/^www\./, "").replace(/^\[|\]$/g, "");
  } catch {
    return null;
  }
};

// Hosting domains where each subdomain is a different person's site. Same list as src/browser.rs.
FK.SHARED_HOSTING = [
  "github.io", "gitlab.io", "codeberg.page", "vercel.app", "netlify.app", "pages.dev", "workers.dev",
  "web.app", "firebaseapp.com", "herokuapp.com", "appspot.com", "blogspot.com", "azurewebsites.net",
  "cloudfront.net", "onrender.com", "glitch.me", "repl.co", "replit.app", "ngrok.io", "ngrok-free.app",
  "fly.dev", "railway.app", "surge.sh", "wordpress.com", "tumblr.com", "neocities.org", "itch.io",
  "carrd.co", "wixsite.com", "weebly.com", "myshopify.com", "notion.site", "s3.amazonaws.com",
  "translate.goog", "duckdns.org", "no-ip.org", "ddns.net",
];

/** "accounts.google.com" -> "google.com", "shop.example.com.ph" -> "example.com.ph", "alice.github.io" stays. */
FK.siteOf = function (host) {
  if (!host || !host.includes(".") || /^[\d.]+$/.test(host) || host.includes(":")) return host;
  const l = host.split(".");
  const n = l.length;
  const shared = FK.SHARED_HOSTING.find((s) => host === s || host.endsWith("." + s));
  const twoPart =
    n >= 3 && l[n - 1].length === 2 && ["co", "com", "net", "org", "edu", "gov", "ac", "or", "ne", "go"].includes(l[n - 2]);
  const keep = shared ? shared.split(".").length + 1 : twoPart ? 3 : 2;
  return l.slice(Math.max(0, n - keep)).join(".");
};

FK.sameSite = function (urlA, urlB) {
  const a = FK.hostOf(urlA);
  const b = FK.hostOf(urlB.includes("://") ? urlB : "https://" + urlB);
  return !!a && !!b && FK.siteOf(a) === FK.siteOf(b);
};

/** Random password; same character set as the desktop app. Rejection sampling keeps it unbiased. */
FK.generatePassword = function (length = 20, symbols = true) {
  let set = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
  if (symbols) set += "!@#$%^&*-_=+?";
  const limit = 256 - (256 % set.length);
  let out = "";
  while (out.length < length) {
    const buf = new Uint8Array(64);
    crypto.getRandomValues(buf);
    for (const b of buf) {
      if (b < limit && out.length < length) out += set[b % set.length];
    }
  }
  // Make sure each requested class appears at least once (some sites insist).
  const need = [/[A-Z]/, /[a-z]/, /[0-9]/];
  if (symbols) need.push(/[!@#$%^&*\-_=+?]/);
  return need.every((r) => r.test(out)) ? out : FK.generatePassword(length, symbols);
};
