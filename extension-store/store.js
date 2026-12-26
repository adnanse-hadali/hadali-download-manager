// What only the edition for the browsers' stores needs.
"use strict";
// The HDM app can bring a copy of this extension along. If the browser has that one too, this one rests: otherwise each download
// would be taken twice.
const FROM_THE_APP = "gkgniefgipdjpaodpgjdinljmfolnikg";
const otherCopy = () => new Promise((answer) => {
  chrome.runtime.sendMessage(FROM_THE_APP, "hdm", (here) => { void chrome.runtime.lastError; answer(here === true); });
});
setInterval(() => check(), 60000); // the other copy can come and go while the browser is open

// Shows what the extension does, what it passes on, and whether the app is there.
const help = () => chrome.tabs.create({ url: "welcome.html" });
chrome.runtime.onInstalled.addListener(({ reason }) => { if (reason === "install") help(); });
chrome.runtime.onMessage.addListener((m, sender, answer) => {
  if (sender.id !== chrome.runtime.id || m.t !== "state") return;
  wake().then(() => answer({ connected, resting }));
  return true;
});
