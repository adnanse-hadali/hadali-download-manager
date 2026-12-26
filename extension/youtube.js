// Everything that only YouTube needs: its open tabs, the unseen players and the players inside other websites.
// The edition for the browsers' stores comes without this file.
"use strict";
const pages = new Set(); // ports of open YouTube tabs
const TUBE = {
  settings: () => showButtons(),
  // The app has ended, nobody collects these videos any more.
  lost: () => [...frames.keys()].forEach(drop),
  async receive(m) {
    if (m.t === "read-video") {
      const page = await youtube();
      if (page) page.postMessage(m); else tell({ t: "video-read", video: { id: m.id, error: "YouTube could not be reached." } });
    }
    if (m.t === "read-playlist") {
      const list = /[?&]list=([\w-]+)/.exec(m.url)?.[1];
      if (!list) return tell({ t: "playlist", list: "", title: "", videos: [], last: true, error: "This address has no playlist in it." });
      const page = await youtube();
      if (page) page.postMessage({ t: "read-playlist", list }); else tell({ t: "playlist", list, title: "", videos: [], last: true, error: "YouTube could not be reached." });
    }
    if (m.t === "capture") capture(m);
    if (m.t === "cap-seek") frames.get(key(m.job, m.lane))?.port?.postMessage({ t: "seek", at: m.at });
    if (m.t === "cap-stop") close(m.job, m.lane, m.reuse);
    if (m.t === "cap-pace") {
      m.hold ? paused.add(m.job) : paused.delete(m.job);
      for (const frame of frames.values()) if (frame.job === m.job) frame.port?.postMessage({ t: "hold", hold: m.hold });
    }
  },
};

const frames = new Map(); // secret of a frame -> { job, lane, port, best, video, height, spare, reader, tab }
const key = (job, lane) => [...frames].find(([, f]) => f.job === job && f.lane === lane)?.[0];
const paused = new Set(); // jobs that wait because of a speed limit

async function capture(m) {
  const old = key(m.job, m.lane);
  if (old) drop(old);
  const best = m.codec === "best";
  // A frame that has just finished another video can go on with this one, which saves loading the page.
  const spare = [...frames.values()].find((f) => f.spare && f.best === best && f.port);
  if (spare) {
    clearTimeout(spare.spare);
    Object.assign(spare, { job: m.job, lane: m.lane, video: m.video, height: m.height, spare: 0 });
    return spare.port.postMessage({ ...m, t: "take" });
  }
  const token = crypto.randomUUID();
  frames.set(token, { ...m, best, port: null, spare: 0 });
  await place(token, `watch?v=${encodeURIComponent(m.video)}#hdm=${token}.${m.job}.${m.lane}.${m.height}.${m.codec}.${m.at.toFixed(1)}`);
  // Something stands in the way of the page, for example a question about cookies. An open YouTube tab has that behind it.
  setTimeout(() => { const frame = frames.get(token); if (frame && !frame.port) inTab(token, frame); }, 15000);
}
async function place(token, path) {
  await openFrame(token, `https://www.youtube.com/${path}`, () => frames.has(token));
}
function drop(token) {
  const frame = frames.get(token);
  if (!frame) return;
  frames.delete(token);
  clearTimeout(frame.spare);
  if (frame.reader) opening = null; // the next question needs a new one
  if (frame.tab) [...pages].find((p) => p.sender.tab.id === frame.tab)?.postMessage({ t: "frame", token, close: true });
  closeFrame(token, () => frames.size > 0);
}
function close(job, lane, reuse) {
  if (lane == null) paused.delete(job);
  for (const [token, frame] of [...frames]) {
    if (frame.job !== job || (lane != null && frame.lane !== lane)) continue;
    if (reuse && frame.flows && frame.port && !frame.tab) {
      frame.port.postMessage({ t: "rest" });
      Object.assign(frame, { job: 0, flows: false, spare: setTimeout(() => drop(token), 15000) });
    } else drop(token);
  }
}

// YouTube wants a sign-in for some videos (age, members, private). The user may well be signed in in a normal tab, but the
// hidden page has its own cookies. So the same player is put, unseen, into a YouTube tab that the user has open.
function inTab(token, frame) {
  const tab = [...pages].find((p) => p.sender.tab);
  if (!borrowsTabs || !tab || frame.tab) return false;
  drop(token);
  const fresh = crypto.randomUUID();
  frames.set(fresh, { ...frame, port: null, spare: 0, flows: false, tab: tab.sender.tab.id });
  tab.postMessage({ t: "frame", token: fresh, url: `https://www.youtube.com/watch?v=${encodeURIComponent(frame.video)}#hdm=${fresh}.${frame.job}.${frame.lane}.${frame.height}.${frame.codec}.${frame.at.toFixed(1)}` });
  return true;
}

// Lists and video details are read by a YouTube tab if one is open, because it sees what the user may see. Otherwise by a hidden frame.
let opening = null;
async function youtube() {
  for (const port of pages) return port;
  if (opening) return opening;
  const mine = opening = (async () => {
    const token = crypto.randomUUID(), frame = { job: 0, lane: 0, reader: true, port: null, spare: 0 };
    frames.set(token, frame);
    // A tiny file of YouTube: the page need not load for this, only the address must be right.
    await place(token, `robots.txt#hdm=${token}.0.0.0.best.0`);
    for (let i = 0; i < 150 && !frame.port; i++) await sleep(100);
    if (!frame.port) { drop(token); return null; }
    frame.spare = setTimeout(() => drop(token), 60000);
    return frame.port;
  })().finally(() => { setTimeout(() => { if (opening === mine) opening = null; }, 45000); });
  return opening;
}

chrome.runtime.onConnect.addListener((port) => {
  const from = (() => { try { return new URL(port.sender.url).origin; } catch { return ""; } })();
  if (from !== "https://www.youtube.com") return;
  if (port.name === "youtube" && port.sender.frameId === 0 && port.sender.tab) {
    pages.add(port);
    if (settings) port.postMessage(buttons());
    port.onMessage.addListener((m) => {
      if (m.t === "video") wake().then((ok) => ok && tell({ t: "video", video: m.video }));
      else if (m.t === "list") wake().then((ok) => ok && tell({ t: "list", url: String(m.url) }));
      else if (m.t === "video-read" || m.t === "playlist") answered(m);
    });
    port.onDisconnect.addListener(() => {
      pages.delete(port);
      for (const [token, frame] of [...frames]) if (frame.tab && frame.tab === port.sender.tab.id) {
        frames.delete(token);
        tell({ t: "cap-state", job: frame.job, lane: frame.lane, error: "The YouTube tab with your sign-in was closed." });
      }
    });
    return;
  }
  // Only a frame that we opened ourselves knows its secret.
  const token = /^frame:(.+)$/.exec(port.name)?.[1], frame = frames.get(token);
  if (!frame) return port.disconnect();
  frame.port = port;
  if (frame.job && paused.has(frame.job)) port.postMessage({ t: "hold", hold: true });
  port.onMessage.addListener((m) => {
    if (m.t === "video-read" || m.t === "playlist") return void (frame.reader && answered(m));
    if (!m.t.startsWith("cap-") || !frame.job || m.job !== frame.job || m.lane !== frame.lane) return; // left over from the video before
    if (m.t === "cap-data") frame.flows = true;
    if (m.t === "cap-state") {
      frame.at = m.at || frame.at;
      if (m.error && /sign in|log in|\bage\b|members|private/i.test(m.error) && !/not a bot/i.test(m.error)) {
        if (inTab(token, frame)) return;
        if (!frame.tab) m.error += SIGN_IN;
      }
    }
    tell(m);
  });
  port.onDisconnect.addListener(() => {
    if (frame.port !== port) return;
    frame.port = null;
    if (frame.reader) opening = null;
  });
});

// ---- the buttons on YouTube ----
const buttons = () => ({ t: "buttons", player: settings?.button_player !== false, preview: settings?.button_preview !== false });
const showButtons = () => pages.forEach((port) => port.postMessage(buttons()));

// A YouTube video inside another website: the same window as on YouTube.
const embedded = new Set();
async function embed(id) {
  if (!(await wake())) return { error: "The HDM app cannot be reached." };
  const page = await youtube();
  if (!page) return { error: "YouTube could not be reached." };
  embedded.add(id);
  page.postMessage({ t: "read-video", id });
  return {};
}
function answered(m) {
  tell(m.t === "video-read" && embedded.delete(m.video.id) ? { t: "video", video: m.video } : m);
}
chrome.runtime.onMessage.addListener((m, sender, answer) => {
  if (!sender.tab || m.t !== "embed") return;
  embed(String(m.id)).then(answer, () => answer({ error: "This did not work. Please load the page again." }));
  return true;
});

// Tabs that are already open get the buttons without a reload. The bridge first, because the page's script calls for it.
chrome.runtime.onInstalled.addListener(async () => {
  for (const tab of await api.tabs.query({ url: "https://www.youtube.com/*" })) {
    await put(tab, ["button.js", "bridge.js"], "ISOLATED").then(() => put(tab, ["page.js"], "MAIN")).catch(() => {});
  }
});
