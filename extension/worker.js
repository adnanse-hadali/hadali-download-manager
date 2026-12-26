"use strict";
importScripts("system.js", "frames.js", "youtube.js", "background.js");
// The edition from a browser's store asks whether this one is here. If so, it leaves the work to this one.
chrome.runtime.onMessageExternal.addListener((message, _, answer) => { if (message === "hdm") answer(true); });
