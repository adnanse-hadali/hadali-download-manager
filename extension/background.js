// Connects the browser with the Hadali Download Manager app.
"use strict";
const tube = typeof TUBE === "undefined" ? null : TUBE; // the edition for the browsers' stores leaves YouTube out
const rests = typeof otherCopy === "undefined" ? async () => false : otherCopy;
const api = globalThis.browser ?? chrome;
const HOST = "hadali.hdm.helper";
let app = null, connected = false, settings = null, retry = 1000;
let resting = null; // true while another copy of this extension does the work
let absent = false; // the app is not installed on this computer
const waiting = new Map(); // request number -> answer function
let request = Date.now() % 1e9;

// The helper answers with the settings as soon as the app is open. Until then it waits.
function connect() {
  if (app || resting) return;
  const port = chrome.runtime.connectNative(HOST);
  app = port;
  port.onMessage.addListener((m) => { retry = 1000; absent = false; receive(m); });
  port.onDisconnect.addListener(() => {
    absent = /not found|no such|forbidden/i.test((port.error ?? chrome.runtime.lastError)?.message ?? "");
    if (app === port) app = null;
    waiting.forEach((answer) => answer(false));
    waiting.clear();
    connected = false;
    tube?.lost();
    setTimeout(connect, retry);
    retry = Math.min(retry * 2, 15000);
  });
  port.postMessage({ t: "hello", browser: BROWSER, version: chrome.runtime.getManifest().version, youtube: !!tube });
}
const tell = (m) => { try { app?.postMessage(m); } catch { /* just closed */ } };

async function receive(m) {
  if (m.t === "settings") { settings = m; connected = true; api.storage.local.set({ settings }); tube?.settings(); }
  if (m.t === "take") { waiting.get(m.req)?.(m.take); waiting.delete(m.req); }
  if (m.t === "found") { waiting.get(m.req)?.({ error: m.error }); waiting.delete(m.req); }
  tube?.receive(m);
  if (m.t === "renew") renew(m.version);
}

// True when the app answers. Starts it if needed.
async function wake() {
  if (await check()) return false;
  if (connected) return true;
  absent = false;
  connect();
  tell({ t: "start" });
  for (let i = 0; i < 80 && !connected && !absent; i++) await sleep(100);
  return connected;
}

// Two copies in one browser would take everything twice, so one of them rests.
async function check() {
  const now = await rests();
  if (now === resting) return now;
  resting = now;
  api.storage.local.set({ resting });
  chrome.contextMenus.removeAll(() => { if (!resting) chrome.contextMenus.create({ id: "link", title: "Download with HDM", contexts: ["link", "video", "audio", "image"] }); });
  if (resting) {
    app?.disconnect();
    app = null;
    connected = false;
  } else connect();
  return resting;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- videos of all other websites ----
// Remembers, only in memory, which videos and lists of video parts a tab has loaded. The app gets them when the button is pressed.
const seen = new Map(); // tab -> [{ url, kind, mime, size, frame, origin, script }], the newest first
const servers = new Map(); // tab -> Map(server -> an address there), whose cookies belong to the video too
const NOWHERE = -1; // loaded by a worker of the website, which belongs to no tab
const origin = (url) => { try { return new URL(url).origin; } catch { return ""; } };
const path = (url) => { try { return new URL(url).pathname.toLowerCase(); } catch { return ""; } };
// Some players write into the address which slice of the file they want. Without that it is the address of the whole file.
const slice = /^byte(start|end)=\d+$/;
function whole(url) {
  const [place, query = ""] = url.split("?"), parts = query.split("&");
  return parts.filter((p) => slice.test(p)).length === 2 ? `${place}?${parts.filter((p) => !slice.test(p)).join("&")}` : url;
}
function kindOf(r, head) {
  const mime = head("content-type").split(";")[0].trim().toLowerCase(), name = path(r.url);
  if (/mpegurl/.test(mime) || /\.m3u8?$/.test(name)) return ["hls", mime];
  if (/dash\+xml/.test(mime) || /\.mpd$/.test(name)) return ["dash", mime];
  const film = /^(video|audio)\//.test(mime) && !/mp2t|iso\.segment|mpeg-?ts/.test(mime) || /\.(mp4|webm|m4v|mov|m4a)$/.test(name) && /octet-stream|^$/.test(mime);
  if (!film) return ["", mime];
  // Loaded by a script: only sections of a complete file count, everything else is a part of a stream.
  if (r.type !== "media" && !/^bytes \d+-\d+\/\d+$/.test(head("content-range")) && whole(r.url) === r.url) return ["", mime];
  return ["file", mime || (/m4a$/.test(name) ? "audio/mp4" : "video/mp4")];
}
api.webRequest.onResponseStarted.addListener((r) => {
  const head = (name) => r.responseHeaders?.find((h) => h.name.toLowerCase() === name)?.value ?? "";
  if (r.statusCode !== 200 && r.statusCode !== 206) return;
  // A new page. (A click on a file comes by here too, but the page stays.)
  if (r.type === "main_frame") { if (/html/.test(head("content-type"))) { seen.delete(r.tabId); servers.delete(r.tabId); } return; }
  const from = origin(r.initiator ?? r.originUrl ?? r.documentUrl);
  if (/(^|\.)(youtube|youtube-nocookie)\.com$/.test(new URL(from || "https://x").hostname) || from === location.origin) return;
  const [kind, mime] = kindOf(r, head);
  if (kind || /mp2t|octet-stream|^video|^audio|segment/.test(mime)) {
    const hosts = servers.get(r.tabId) ?? new Map();
    servers.set(r.tabId, hosts.set(new URL(r.url).hostname, r.url));
  }
  if (!kind) return;
  const url = whole(r.url);
  const total = url === r.url ? Number(/\/(\d+)$/.exec(head("content-range"))?.[1] ?? head("content-length")) || null : null;
  const list = seen.get(r.tabId) ?? [], old = list.findIndex((s) => s.url === url);
  if (old >= 0) list.splice(old, 1);
  list.unshift({ url, kind, mime, size: kind === "file" ? total : null, frame: r.frameId, origin: from, script: r.type !== "media" });
  list.length = Math.min(list.length, 200);
  seen.set(r.tabId, list);
}, { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "media", "xmlhttprequest", "other"] }, ["responseHeaders"]);
api.tabs.onRemoved.addListener((tab) => { seen.delete(tab); servers.delete(tab); });

// What belongs to this frame, else to its tab, else to a worker of the same website. A file that a video element has loaded by
// itself belongs to that element, so only lists and files that a script has fetched are of interest here.
function belongs(sender) {
  const fetched = (tab) => (seen.get(tab) ?? []).filter((s) => s.kind !== "file" || s.script);
  const tab = fetched(sender.tab.id), from = origin(sender.url);
  const best = [tab.filter((s) => s.frame === sender.frameId), tab, fetched(NOWHERE).filter((s) => s.origin === from)];
  return best.find((list) => list.some((s) => s.kind !== "file")) ?? best.find((list) => list.length) ?? [];
}
async function site(video, sender) {
  if (!(await wake())) return { error: "The HDM app cannot be reached." };
  if (settings.button_sites === undefined) return { error: "This needs a newer version of the HDM app." };
  const store = sender.tab.cookieStoreId, address = sender.url;
  const named = video.named.map((n) => ({ ...n, kind: kindOf({ url: n.url, type: "media" }, (h) => (h === "content-type" ? n.mime || "video/mp4" : ""))[0] || "file", named: true, size: null }));
  const files = [...named, ...belongs(sender).filter((s) => !named.some((n) => n.url === s.url))];
  // The browser has seen the size of the file that is playing.
  for (const file of named) { const same = (seen.get(sender.tab.id) ?? []).find((s) => s.url === file.url); if (same) Object.assign(file, { size: same.size, mime: same.mime || file.mime, kind: same.kind }); }
  const hosts = new Map([...(servers.get(sender.tab.id) ?? []), ...(servers.get(NOWHERE) ?? []), ...files.map((f) => [new URL(f.url).hostname, f.url])]);
  const cookies = [];
  for (const [host, url] of hosts) {
    const cookie = (await details(url, "", store)).find(([name]) => name === "Cookie")?.[1];
    if (cookie) cookies.push([host, cookie]);
  }
  const headers = (await details(address, address, store)).filter(([name]) => name !== "Cookie" && name !== "Referer");
  // Browsers tell other servers only the name of the website, not the page.
  headers.push(["Referer", `${origin(address)}/`]);
  if (files.some((f) => !f.named)) headers.push(["Origin", origin(address)]);
  const words = video.title.trim();
  let title = words;
  if (sender.frameId && (words.length < 4 || /\bplayer$/i.test(words))) {
    title = (await api.tabs.sendMessage(sender.tab.id, { t: "beside-frame", url: address }, { frameId: 0 }).catch(() => "")) || sender.tab.title || "";
  }
  const page = { title, url: sender.tab.url ?? address, duration: video.duration, height: video.height, pass: { headers, cookies } };
  page.seen = files.map(({ url, kind, mime, size, named, label }) => ({ url, kind, mime, size, named: !!named, label: label ?? "" }));
  return (await ask({ t: "site", page }, 60000)) || { error: "The HDM app did not answer." };
}
chrome.runtime.onMessage.addListener((m, sender, answer) => {
  if (!sender.tab) return;
  if (m.t === "site-known") { answer(belongs(sender).length > 0); return; }
  if (m.t !== "site") return;
  site(m.video, sender).then(answer, () => answer({ error: "This did not work. Please load the page again." }));
  return true;
});

// ---- ordinary downloads ----
const posted = new Map(); // addresses that were reached by sending a form; those cannot be repeated
chrome.webRequest.onBeforeRequest.addListener((r) => {
  if (r.method !== "GET") { posted.set(r.url, Date.now()); if (posted.size > 200) posted.delete(posted.keys().next().value); }
}, { urls: ["<all_urls>"], types: ["main_frame", "sub_frame", "other"] });

async function details(url, referrer, storeId) {
  const headers = [["User-Agent", navigator.userAgent], ["Accept", "*/*"], ["Accept-Language", navigator.languages.join(",")]];
  if (/^https?:/.test(referrer ?? "")) headers.push(["Referer", referrer]);
  const cookies = await api.cookies.getAll({ url, ...(storeId ? { storeId } : {}) }).catch(() => []);
  if (cookies.length) headers.push(["Cookie", cookies.map((c) => `${c.name}=${c.value}`).join("; ")]);
  return headers;
}

function ask(m, time) {
  return new Promise((answer) => {
    const req = ++request;
    waiting.set(req, answer);
    tell({ ...m, req });
    setTimeout(() => { waiting.delete(req); answer(false); }, time);
  });
}

async function offer(item) {
  if (await check()) return false;
  const { url, name } = item, size = item.size > 0 ? item.size : null;
  if (!/^https?:/.test(url) || item.own || item.secret) return false;
  if (posted.has(url) || posted.has(item.first)) return false;
  const wanted = (s) => s.catch && !s.skip.includes(name.split(".").pop().toLowerCase()) && !(size && size < s.min_size);
  settings ??= (await api.storage.local.get("settings")).settings ?? null;
  // Without settings the app has never talked to this browser yet. Then it is asked, which starts it.
  if (settings && !wanted(settings)) return false;
  if (!(await wake()) || !wanted(settings)) return false;
  // A name that is only guessed is left to the app, which asks the server itself.
  return ask({ t: "file", url, name: item.guessed ? "" : name, mime: item.mime || "", size, headers: await details(url, item.referrer, item.store) }, 12000);
}

watchDownloads(offer);

button.onClicked.addListener(async () => { if (await wake()) tell({ t: "show" }); else if (typeof help === "function") help(); });
// Tabs that are already open get the button without a reload.
const put = (tab, files, world, allFrames) => api.scripting.executeScript({ target: { tabId: tab.id, allFrames }, files, world });
chrome.runtime.onInstalled.addListener(async () => {
  for (const tab of await api.tabs.query({ url: ["http://*/*", "https://*/*"] })) {
    if (!/^https:\/\/([\w-]+\.)*youtube\.com\//.test(tab.url ?? "")) put(tab, ["button.js", "sites.js"], "ISOLATED", true).catch(() => {});
  }
});
chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const url = info.linkUrl || info.srcUrl;
  if (/^https?:/.test(url ?? "") && (await wake())) await ask({ t: "file", url, headers: await details(url, info.pageUrl) }, 12000);
});
chrome.runtime.onStartup.addListener(check);
check();
