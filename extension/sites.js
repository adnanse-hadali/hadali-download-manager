// Runs on every website except YouTube. Puts the download button on each video that is large enough to be watched.
(() => {
  "use strict";
  if (globalThis.hdmSites) return;
  globalThis.hdmSites = true;
  const api = globalThis.browser ?? chrome;
  const SMALLEST = [200, 110];
  const seats = new Map(); // video -> its button
  const crossed = new WeakMap(); // video -> what it was showing when its button was closed
  let allowed = true, known = false, timer = 0;

  // Many players hide their video inside elements of their own.
  const inner = (e) => e.openOrClosedShadowRoot ?? (globalThis.chrome?.dom?.openOrClosedShadowRoot?.(e) || e.shadowRoot);
  function search(root, what = "video", found = []) {
    found.push(...root.querySelectorAll(what));
    for (const e of [root, ...root.querySelectorAll("*")]) {
      const inside = e.localName?.includes("-") && inner(e);
      if (inside) search(inside, what, found);
    }
    return found;
  }
  const web = (url) => /^https?:/.test(url ?? "");
  const large = (box) => box.width >= SMALLEST[0] && box.height >= SMALLEST[1];
  // Copy-protected videos have keys. Without an address of its own a video counts once the page has loaded a list or a file.
  // Some players hand over an object in place of an address. Cameras and calls do that too: they are streams, not videos.
  const camera = (v) => typeof MediaStream === "function" && v.srcObject instanceof MediaStream;
  const usable = (v) => !v.mediaKeys && !camera(v) && (web(v.currentSrc) || (v.currentSrc || v.readyState > 0) && known);
  const source = (v) => v.currentSrc || v.srcObject;

  function sit(video, it) {
    const box = video.getBoundingClientRect(), full = document.fullscreenElement;
    const visible = large(box) && box.bottom > 40 && box.right > 60 && box.top < innerHeight - 20 && box.left < innerWidth - 20
      && getComputedStyle(video).visibility !== "hidden" && (!full || (full !== video && full.contains(video)));
    it.host.style.display = visible ? "block" : "none";
    if (!visible) return;
    // In full screen only what lies inside the enlarged element can be seen.
    const seat = full ?? document.documentElement;
    if (it.host.parentNode !== seat) seat.append(it.host);
    // At the left, because players and other download programs have their own things at the right.
    it.host.style.top = `${Math.max(box.top, 0) + 12}px`;
    it.host.style.left = `${Math.max(box.left, 0) + 12}px`;
  }
  const move = () => seats.forEach((it, video) => sit(video, it));

  function remove(video) {
    const it = seats.get(video);
    seats.delete(video);
    it?.host.remove();
  }
  function add(video) {
    const it = hdmButton("Download this video");
    it.host.style.cssText = "all:initial;position:fixed;z-index:2147483647;display:none";
    it.hide = () => { crossed.set(video, source(video)); remove(video); };
    it.press = async () => {
      if (it.busy) return;
      it.wait("Reading…", 40000);
      const error = await ask({ t: "site", video: describe(video) });
      if (error) it.wait(error, 7000); else it.done();
    };
    seats.set(video, it);
  }
  async function ask(message) {
    try { return (await api.runtime.sendMessage(message))?.error; } catch { stop(); return "Please load this page again."; }
  }

  function describe(video) {
    // Several addresses of one video are its qualities, if they are of the kind that is playing.
    const kind = (s) => (s.type || "").split(";")[0].trim();
    const all = [...video.querySelectorAll("source")].filter((s) => web(s.src));
    const now = all.find((s) => s.src === video.currentSrc);
    const alike = now ? all.filter((s) => s === now || (kind(s) === kind(now) && (s.dataset.res || s.title || s.getAttribute("label") || s.getAttribute("size") || s.getAttribute("res")))) : [];
    const label = (s) => { const text = s.getAttribute("label") || s.title || s.getAttribute("size") || s.getAttribute("res") || s.dataset.res || ""; return /^\d+$/.test(text) ? `${text}p` : text; };
    const named = alike.length > 1 && alike.every(label) ? alike.map((s) => ({ url: s.src, mime: kind(s), label: label(s) }))
      : web(video.currentSrc) ? [{ url: video.currentSrc, mime: now ? kind(now) : "", label: "" }] : [];
    return { named, duration: Number.isFinite(video.duration) ? video.duration : 0, height: video.videoHeight, title: title(video) };
  }
  // Several videos on one page: the heading that stands with this one, seen from the video outwards until the next video begins.
  function heading(video, others = "video") {
    const here = video.getBoundingClientRect();
    // A second video at the same place belongs to the same player, for adverts.
    const another = (v) => { const box = v.getBoundingClientRect(); return large(box) && Math.abs(box.top - here.top) + Math.abs(box.left - here.left) > 40; };
    for (let e = video.parentElement ?? video.getRootNode().host; e; e = e.parentElement ?? e.getRootNode().host) {
      if (search(e, others).some(another)) return "";
      for (const h of search(e, "h1,h2,h3,h4,h5,[role=heading]")) {
        const box = h.getBoundingClientRect(), text = h.textContent.replace(/\s+/g, " ").trim();
        if (box.width > 1 && box.height > 1 && text.length > 4 && text.length < 200) return text;
      }
    }
    return "";
  }
  function title(video) {
    const meta = (name) => document.querySelector(`meta[property="${name}"],meta[name="${name}"]`)?.content?.trim();
    const own = video.title || video.getAttribute("aria-label");
    // Inside a frame the title belongs to the player. The extension then takes the one of the tab, if this one says nothing.
    if (own && own.length > 5 && !/^video$|\bplayer$/i.test(own)) return own;
    const tab = document.title.trim(), alone = search(document).filter((v) => large(v.getBoundingClientRect())).length === 1, page = alone && meta("og:title");
    const near = !alone && heading(video);
    if (near) return near;
    // "My film | Website" with a mark that says only "Website": then the tab knows more.
    const rest = page && tab.length > page.length && tab.endsWith(page) ? tab.slice(0, -page.length).replace(/[\s|\-–—·:•]+$/, "") : "";
    return rest || page || tab;
  }

  // A player in a frame knows only its own name. The page around it knows what it shows.
  function besideFrame(url) {
    const place = (address) => { try { const u = new URL(address); return [u.href, u.origin + u.pathname, u.origin]; } catch { return []; } };
    const wanted = place(url), frames = search(document, "iframe").filter((f) => large(f.getBoundingClientRect()));
    for (const i of [0, 1, 2]) {
      const same = frames.filter((f) => wanted[i] && place(f.src)[i] === wanted[i]);
      if (same.length === 1) return heading(same[0], "video,iframe");
    }
    return "";
  }
  if (window === top) api.runtime.onMessage.addListener((message, _, answer) => { if (message?.t === "beside-frame") answer(besideFrame(message.url)); });

  let round = 0;
  async function look() {
    if (!api.runtime?.id) return stop(); // cut off, because the extension was updated or taken out
    if (document.hidden) return;
    const videos = allowed ? search(document) : [];
    for (const video of seats.keys()) if (!video.isConnected || !videos.includes(video)) remove(video);
    // An address on its way: has the page loaded something for this video?
    if (!known && videos.some((v) => !web(v.currentSrc) && v.readyState > 0) && round++ % 2 === 0) {
      try { known = (await api.runtime.sendMessage({ t: "site-known" })) === true; } catch { return stop(); }
    }
    for (const video of videos) {
      const closed = crossed.has(video) && crossed.get(video) === source(video);
      if (closed || !usable(video) || !large(video.getBoundingClientRect())) { if (!seats.get(video)?.busy) remove(video); } else if (!seats.has(video)) add(video);
    }
    move();
  }
  // The extension was updated or switched off: this old copy takes its buttons along.
  function stop() {
    clearInterval(timer);
    [...seats.keys()].forEach(remove);
    globalThis.hdmSites = false;
  }

  let planned = false;
  const soon = () => { if (!planned && seats.size) { planned = true; requestAnimationFrame(() => { planned = false; move(); }); } };
  addEventListener("scroll", soon, { capture: true, passive: true });
  addEventListener("resize", soon, { passive: true });
  document.addEventListener("fullscreenchange", soon);
  document.addEventListener("loadedmetadata", () => look(), true);
  const read = () => api.storage.local.get(["settings", "resting"]).then((s) => { allowed = !s.resting && s.settings?.button_sites !== false; look(); }, stop);
  read();
  api.storage.onChanged.addListener(read);
  timer = setInterval(look, 1200);
})();
