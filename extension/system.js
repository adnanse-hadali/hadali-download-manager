// What only Chrome, Edge, Helium and their relatives need. Firefox has its own file with the same functions.
"use strict";
const BROWSER = navigator.userAgentData?.brands.map((b) => b.brand).find((b) => !/Not|Chromium/.test(b)) ?? "Chromium";
const button = chrome.action;

// The app was updated and brought a new extension along. Tried once per version, in case this copy lies elsewhere.
async function renew(version) {
  if (chrome.runtime.getManifest().update_url) return; // a copy from a store is updated by the browser
  const { renewed } = await chrome.storage.local.get("renewed");
  if (renewed === version) return;
  await chrome.storage.local.set({ renewed: version });
  chrome.runtime.reload();
}

// The browser waits for our answer here, so the file is not saved twice.
function watchDownloads(offer) {
  chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
    offer({ url: item.finalUrl || item.url, first: item.url, name: (item.filename || "").split(/[\\/]/).pop(), size: item.fileSize > 0 ? item.fileSize : item.totalBytes, mime: item.mime, referrer: item.referrer, own: item.byExtensionId === chrome.runtime.id, secret: item.incognito })
      .catch(() => false).then(async (taken) => {
        suggest();
        if (!taken) return;
        await chrome.downloads.cancel(item.id).catch(() => {});
        const [now] = await chrome.downloads.search({ id: item.id });
        if (now?.state === "complete") await chrome.downloads.removeFile(item.id).catch(() => {}); // a tiny file was faster than us
        await chrome.downloads.erase({ id: item.id }).catch(() => {});
      });
    return true;
  });
}
