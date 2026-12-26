// What only Firefox needs. Chrome and its relatives have their own file with the same functions.
"use strict";
const BROWSER = "Firefox";
const button = browser.browserAction;
const SIGN_IN = " Sign in to YouTube in this Firefox, then press Resume.";
const borrowsTabs = false; // the hidden tabs have the user's sign-in already

function renew() {} // Firefox updates add-ons itself

// Mozilla does not allow add-ons to take protections out of a site's answers, so there are no frames here. Instead a video plays in
// a tab that is not shown in the tab bar, with the function that Firefox has for this. Firefox tells the user the first time.
const tabs = new Map(); // secret -> number of the tab
async function openFrame(token, url, wanted) {
  const windows = await browser.windows.getAll({ windowTypes: ["normal"] });
  const home = windows.find((w) => w.focused && !w.incognito) ?? windows.find((w) => !w.incognito);
  if (!home || !wanted()) return;
  const tab = await browser.tabs.create({ url, active: false, windowId: home.id });
  await Promise.allSettled([browser.tabs.hide(tab.id), browser.tabs.update(tab.id, { muted: true, autoDiscardable: false })]);
  if (wanted()) tabs.set(token, tab.id);
  else remove(tab.id);
}
function closeFrame(token) {
  const tab = tabs.get(token);
  tabs.delete(token);
  if (tab !== undefined) remove(tab);
}
// Our pages shall not turn up in the user's history or under "recently closed tabs".
const ours = (url) => /^https:\/\/www\.youtube\.com\/[^#]*#hdm=/.test(url ?? "");
async function remove(id) {
  const tab = await browser.tabs.get(id).catch(() => null);
  await browser.tabs.remove(id).catch(() => {});
  if (ours(tab?.url)) await browser.history.deleteUrl({ url: tab.url }).catch(() => {});
  await sleep(300);
  for (const { tab } of await browser.sessions.getRecentlyClosed().catch(() => [])) {
    if (ours(tab?.url)) await browser.sessions.forgetClosedTab(tab.windowId, tab.sessionId).catch(() => {});
  }
}
// Firefox brings hidden tabs back after a restart. Those of us have no job any more.
browser.tabs.query({ hidden: true, url: "https://www.youtube.com/*" }).then((old) => {
  for (const tab of old) if (ours(tab.url) && ![...tabs.values()].includes(tab.id)) remove(tab.id);
});
// Firefox slows down clocks in tabs that nobody sees. The beat therefore comes from here.
setInterval(() => { for (const frame of frames.values()) if (frame.job) frame.port?.postMessage({ t: "beat" }); }, 250);

// ---- downloads ----
// Firefox shows these itself. Everything else that a click leads to becomes a download.
const SHOWN = /^(text\/|image\/|audio\/|video\/|font\/|multipart\/|application\/((xhtml\+|rss\+|atom\+|mathml\+)?xml|json|ld\+json|pdf|x-javascript|javascript|ecmascript|ogg|x-shockwave-flash|x-xpinstall)\b)/i;
function fileName(disposition, url) {
  const long = /filename\*\s*=\s*(?:utf-8|iso-8859-1)''([^;]+)/i.exec(disposition)?.[1];
  try { if (long) return decodeURIComponent(long); } catch { /* wrongly written */ }
  const short = /filename\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^;]+))/i.exec(disposition);
  if (short) return (short[1] ?? short[2]).trim();
  try { return decodeURIComponent(new URL(url).pathname.split("/").pop()); } catch { return ""; }
}
const asked = new Map(); // addresses the app has just been asked about
function first(url) {
  const now = Date.now();
  for (const [old, time] of asked) if (now - time > 20000) asked.delete(old);
  if (asked.has(url)) return false;
  asked.set(url, now);
  return true;
}

function watchDownloads(offer) {
  // Firefox waits here for our answer. What the app takes never becomes a download of the browser.
  browser.webRequest.onHeadersReceived.addListener(async (r) => {
    const head = (name) => r.responseHeaders.find((h) => h.name.toLowerCase() === name)?.value ?? "";
    const disposition = head("content-disposition"), mime = head("content-type").split(";")[0].trim();
    if (r.statusCode !== 200 || r.method !== "GET" || !(/^\s*attachment/i.test(disposition) || (mime && !SHOWN.test(mime)))) return {};
    if (!first(r.url)) return {};
    const taken = await offer({ url: r.url, first: r.url, name: fileName(disposition, r.url), guessed: true, size: Number(head("content-length")), mime, referrer: r.originUrl, store: r.cookieStoreId, secret: r.incognito }).catch(() => false);
    if (!taken) return {};
    // A link that opened a new tab for its file leaves an empty one behind.
    if (r.type === "main_frame") setTimeout(async () => {
      const tab = await browser.tabs.get(r.tabId).catch(() => null);
      if (tab?.url === "about:blank" && tab.openerTabId !== undefined) browser.tabs.remove(tab.id).catch(() => {});
    }, 300);
    return { cancel: true };
  }, { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame"] }, ["blocking", "responseHeaders"]);

  // The rest, for example files that a page saves with a script or "Save link as".
  browser.downloads.onCreated.addListener(async (item) => {
    if (!first(item.url)) return;
    const taken = await offer({ url: item.url, first: item.url, name: (item.filename || "").split(/[\\/]/).pop(), size: item.totalBytes, mime: item.mime, referrer: item.referrer, store: item.cookieStoreId, own: item.byExtensionId === browser.runtime.id, secret: item.incognito }).catch(() => false);
    if (!taken) return;
    await browser.downloads.cancel(item.id).catch(() => {});
    const [now] = await browser.downloads.search({ id: item.id });
    if (now?.state === "complete") await browser.downloads.removeFile(item.id).catch(() => {});
    await browser.downloads.erase({ id: item.id }).catch(() => {});
  });
}
