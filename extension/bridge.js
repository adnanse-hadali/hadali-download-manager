// Runs beside YouTube's page, invisible to it. Passes messages on and shows the download buttons.
(() => {
  "use strict";
  // Our own YouTube pages are frames, in Firefox hidden tabs.
  const inTabs = chrome.runtime.getURL("").startsWith("moz-");
  const token = window === top && !inTabs ? null : /^#hdm=([\w-]+)\./.exec(location.hash)?.[1];
  if (window !== top && !token) return; // a YouTube frame on some other page
  let port = null, line = null, waiting = [], gone = () => {}, show = () => {};
  const toPage = (m) => (line ? line.postMessage(m) : waiting.push(m));

  addEventListener("message", (e) => {
    if (line || e.source !== window || e.data !== "hdm-line" || !e.ports[0]) return;
    e.stopImmediatePropagation();
    line = e.ports[0];
    line.onmessage = ({ data }) => {
      if (data.t === "video") show({ t: "answered" });
      try { port.postMessage(data); } catch { /* the extension was reloaded */ }
    };
    waiting.forEach((m) => line.postMessage(m));
    waiting = [];
  }, true);
  function connect() {
    try {
      port = chrome.runtime.connect({ name: token ? `frame:${token}` : "youtube" });
    } catch {
      return gone(); // The extension was updated or switched off: this old copy is cut off for good and takes its buttons along.
    }
    port.onMessage.addListener((m) => {
      if (m.t === "buttons") show(m);
      else if (m.t === "frame") put(m);
      else toPage(m);
    });
    port.onDisconnect.addListener(() => { drop(); if (!token) setTimeout(connect, 500); });
  }
  // A video that needs the user's sign-in plays in here, unseen. Goes away together with the port or on demand.
  const frames = new Map();
  function put({ token, url, close }) {
    frames.get(token)?.remove();
    frames.delete(token);
    if (close) return;
    const frame = document.createElement("iframe");
    frame.allow = "autoplay; encrypted-media";
    frame.tabIndex = -1;
    frame.setAttribute("aria-hidden", "true");
    frame.style.cssText = "position:fixed;left:0;top:0;width:1280px;height:720px;opacity:0.001;pointer-events:none;border:0;z-index:-1";
    frame.src = url;
    document.documentElement.append(frame);
    frames.set(token, frame);
  }
  function drop() { frames.forEach((f) => f.remove()); frames.clear(); }
  connect();

  if (token) return;

  // ---- the buttons ----
  function button(text) {
    const it = hdmButton(text);
    Object.assign(it, { id: "", list: "", press() {
      if (it.busy || !it.id) return;
      if (it.list) return void port.postMessage({ t: "list", url: `https://www.youtube.com/playlist?list=${it.list}` });
      it.wait("Reading…", 15000);
      toPage({ t: "pressed", id: it.id });
    } });
    return it;
  }
  const idOf = (address) => {
    try {
      const url = new URL(address, location.href);
      return url.hostname.endsWith("youtube.com") ? url.searchParams.get("v") ?? /^\/shorts\/([\w-]{11})/.exec(url.pathname)?.[1] ?? "" : "";
    } catch { return ""; }
  };
  let allowed = { player: true, preview: true };
  const crossed = new Set(); // videos whose button was closed on this page

  // Over the video that is open.
  const big = button("Download this video");
  big.host.style.cssText = "position:absolute;z-index:60;display:none";
  big.hide = () => { crossed.add(`open ${big.id}`); look(); };
  function look() {
    const short = location.pathname.startsWith("/shorts/");
    const player = document.getElementById(short ? "shorts-player" : "movie_player");
    big.id = short || location.pathname === "/watch" ? idOf(location.href) : "";
    const visible = allowed.player && big.id && !crossed.has(`open ${big.id}`) && player && !player.classList.contains("ad-showing");
    // When YouTube refuses to play, its message lies over the player. HDM can still be asked: it waits and tries again.
    const wall = short ? null : document.getElementById("error-screen"), seat = wall?.offsetHeight ? wall : player;
    if (visible && big.host.parentElement !== seat) seat.append(big.host);
    // At the left, because IDM puts its button at the right. Full screen has the title there, and Shorts have their own buttons there.
    const [top, side, other] = short ? ["12px", "right", "left"] : [player?.classList.contains("ytp-fullscreen") ? "76px" : "12px", "left", "right"];
    Object.assign(big.host.style, { display: visible ? "block" : "none", top, [side]: "12px", [other]: "auto" });
  }
  const timer = setInterval(look, 700);

  // Above the preview under the mouse, on the home page, in lists and in search results.
  const small = button("Download");
  small.host.style.cssText = "position:fixed;z-index:2100;display:none";
  const CARDS = "ytd-rich-item-renderer,ytd-video-renderer,ytd-compact-video-renderer,ytd-grid-video-renderer,ytd-playlist-video-renderer,ytd-playlist-panel-video-renderer,yt-lockup-view-model,ytm-shorts-lockup-view-model,ytd-reel-item-renderer";
  const LINK = 'a[href*="/watch?v="],a[href^="/shorts/"]';
  let card = null, leaving = 0;
  function away() {
    clearTimeout(leaving);
    leaving = 0;
    if (!small.busy) { card = null; small.host.style.display = "none"; }
    else leaving = setTimeout(away, 300);
  }
  small.hide = () => { crossed.add(small.id); small.done(); away(); };
  function sit() {
    const picture = card?.isConnected && [...card.querySelectorAll(`ytd-thumbnail,yt-thumbnail-view-model,${LINK}`)].find((e) => e.getBoundingClientRect().height > 50);
    if (!picture) return away();
    const at = picture.getBoundingClientRect(), box = small.host.getBoundingClientRect();
    // On the upper edge at the left: YouTube has its own buttons at the right, and IDM puts its button there too.
    const top = Math.max(at.top - box.height * 0.6, 60);
    if (at.bottom < 80 || at.top > innerHeight) return away();
    small.host.style.top = `${top}px`;
    small.host.style.left = `${Math.max(at.left + 8, 8)}px`;
  }
  function over(e) {
    const spot = e.target instanceof Element ? e.target : null;
    if (!spot) return;
    if (spot === small.host || spot.closest("ytd-video-preview,#video-preview")) { clearTimeout(leaving); leaving = 0; return; }
    const next = allowed.preview ? spot.closest(CARDS) : null;
    const id = next ? idOf(next.querySelector(LINK)?.href ?? "") : "";
    if (!id || crossed.has(id)) { if (card && !leaving) leaving = setTimeout(away, 250); return; }
    clearTimeout(leaving);
    leaving = 0;
    if (next === card && id === small.id) return;
    if (small.busy) small.done();
    card = next;
    small.id = id;
    // A card with a whole playlist behind it. (Mixes, RD…, have no end and count as their first video.)
    const list = /[?&]list=((?!RD)[\w-]+)/.exec(next.querySelector(LINK).href)?.[1];
    small.list = list && next.querySelector("yt-collection-thumbnail-view-model,yt-collections-stack,ytd-playlist-thumbnail") ? list : "";
    small.name(small.list ? "Download playlist" : "Download");
    if (!small.host.isConnected) document.documentElement.append(small.host);
    small.host.style.display = "block";
    sit();
  }
  const out = () => { if (card && !leaving) leaving = setTimeout(away, 250); };
  const moved = () => { if (card) sit(); };
  document.addEventListener("pointerover", over, { capture: true, passive: true });
  document.documentElement.addEventListener("pointerleave", out);
  addEventListener("scroll", moved, { capture: true, passive: true });
  addEventListener("resize", moved, { passive: true });
  document.addEventListener("yt-navigate-start", away);

  show = (m) => {
    if (m.t === "answered") { big.done(); small.done(); return; }
    allowed = m;
    look();
    if (!m.preview) away();
  };
  gone = () => {
    clearInterval(timer);
    drop();
    document.removeEventListener("pointerover", over, { capture: true });
    removeEventListener("scroll", moved, { capture: true });
    big.host.remove();
    small.host.remove();
  };
})();
