// A page without a window. Holds the frames in which YouTube's player runs unseen.
"use strict";
const frames = new Map();
chrome.runtime.onMessage.addListener((m, sender) => {
  if (sender.id !== chrome.runtime.id || m.to !== "hidden") return;
  frames.get(m.token)?.remove();
  frames.delete(m.token);
  if (m.t !== "open") return;
  const frame = document.createElement("iframe");
  frame.allow = "autoplay; encrypted-media";
  frame.width = 1280;
  frame.height = 720;
  frame.src = m.url;
  document.body.append(frame);
  frames.set(m.token, frame);
});
