// Where YouTube's player runs unseen in Chrome, Edge, Helium and their relatives. Firefox has the same functions in its own system.js.
"use strict";
const SIGN_IN = " Open youtube.com in a tab, sign in there, leave the tab open and press Resume.";
// The hidden page has its own cookies, so a video that needs the user's sign-in is played, unseen, inside an open YouTube tab.
const borrowsTabs = true;

// Videos play in "hidden.html", a page of this extension that has no window at all. It holds one frame with YouTube's own page
// for each player. YouTube forbids frames for its pages, so that one answer header is taken out, for this hidden page only.
const RULE = {
  id: 1,
  action: { type: "modifyHeaders", responseHeaders: ["x-frame-options", "content-security-policy"].map((header) => ({ header, operation: "remove" })) },
  condition: { initiatorDomains: [chrome.runtime.id], requestDomains: ["www.youtube.com"], resourceTypes: ["sub_frame"] },
};
let making = null;
function hidden() {
  making ??= (async () => {
    await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: [RULE.id], addRules: [RULE] });
    if (!(await chrome.offscreen.hasDocument())) {
      await chrome.offscreen.createDocument({ url: "hidden.html", reasons: ["IFRAME_SCRIPTING"], justification: "Loads the videos that the user asked for." });
    }
  })().finally(() => { making = null; });
  return making;
}
// `wanted` is asked again after each wait: the frame may have been given up meanwhile.
async function openFrame(token, url, wanted) {
  await hidden();
  if (wanted()) await chrome.runtime.sendMessage({ to: "hidden", t: "open", token, url }).catch(() => {});
}
function closeFrame(token, more) {
  chrome.runtime.sendMessage({ to: "hidden", t: "close", token }).catch(() => {});
  if (!more()) setTimeout(() => { if (!more()) chrome.offscreen.closeDocument().catch(() => {}); }, 5000);
}
