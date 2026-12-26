// Runs inside YouTube's page. In an invisible frame that HDM opened it plays one video and keeps a copy of the picture and sound
// data the player hands to the browser. In a normal tab it only answers when the user presses a button.
(() => {
  "use strict";
  // #hdm=secret.job.lane.height.codec.second
  // Chrome and its relatives: a frame. Firefox: a tab that is not shown.
  const inTab = window === top && /Firefox\//.test(navigator.userAgent);
  const wanted = window === top && !inTab ? null : /^#hdm=([\w-]+)\.(\d+)\.(\d+)\.(\d+)\.(best|mp4|sound)\.([\d.]+)$/.exec(location.hash);
  if (window !== top && !wanted) return; // a YouTube frame on some other page
  // Private line to our own script outside the page, set up before any script of the page runs.
  const { port1: line, port2 } = new MessageChannel();
  window.postMessage("hdm-line", location.origin, [port2]);

  const player = () => document.getElementById("movie_player");
  const names = { 144: "tiny", 240: "small", 360: "medium", 480: "large", 720: "hd720", 1080: "hd1080", 1440: "hd1440", 2160: "hd2160", 2880: "hd2880", 4320: "highres" };

  // ---- reading what the page knows about a video ----
  function describe(r) {
    const d = r?.videoDetails, s = r?.streamingData, p = r?.playabilityStatus;
    const video = { id: d?.videoId ?? "", title: d?.title ?? "", channel: d?.author ?? "", duration: Number(d?.lengthSeconds ?? 0), live: !!d?.isLive, formats: [], error: null };
    for (const f of s?.adaptiveFormats ?? []) {
      video.formats.push({ itag: f.itag, label: f.qualityLabel ?? "", height: f.qualityLabel ? parseInt(f.qualityLabel) : 0, fps: f.fps ?? 0, mime: f.mimeType, bitrate: f.averageBitrate ?? f.bitrate ?? 0, bytes: Number(f.contentLength ?? 0), drc: !!f.isDrc });
      if (f.approxDurationMs) video.duration = Math.max(video.duration, f.approxDurationMs / 1000);
    }
    if (p && p.status !== "OK") video.error = p.reason || p.messages?.[0] || p.status;
    return video;
  }

  // The JSON that YouTube writes into its pages: "var name = {...};"
  function cut(html, name) {
    const at = html.search(new RegExp(`(?:var |window\\["|)${name}(?:"\\])? = \\{`));
    if (at < 0) return null;
    const start = html.indexOf("{", at);
    let depth = 0, text = false;
    for (let i = start; i < html.length; i++) {
      const c = html[i];
      if (text) { if (c === "\\") i++; else if (c === '"') text = false; }
      else if (c === '"') text = true;
      else if (c === "{") depth++;
      else if (c === "}" && --depth === 0) return JSON.parse(html.slice(start, i + 1));
    }
    return null;
  }

  async function readVideo(id) {
    const page = await fetch(`/watch?v=${encodeURIComponent(id)}`, { credentials: "same-origin" });
    const r = cut(await page.text(), "ytInitialPlayerResponse");
    return r ? { ...describe(r), id } : { id, error: `YouTube answered with ${page.status}` };
  }

  function* walk(value) {
    if (!value || typeof value !== "object") return;
    yield value;
    for (const v of Array.isArray(value) ? value : Object.values(value)) yield* walk(v);
  }
  const plain = (t) => t?.simpleText ?? t?.content ?? t?.runs?.map((r) => r.text).join("") ?? "";
  const seconds = (t) => (/^[\d:]+$/.test(t ?? "") ? t.split(":").reduce((n, p) => n * 60 + Number(p), 0) : 0);

  // Entries of a playlist in both forms YouTube uses, plus the token for the next part.
  function entries(data, into) {
    let next = null;
    for (const o of walk(data)) {
      const v = o.playlistVideoRenderer, l = o.lockupViewModel;
      if (v?.videoId) into.set(v.videoId, { id: v.videoId, title: plain(v.title), channel: plain(v.shortBylineText), duration: Number(v.lengthSeconds ?? 0), error: v.isPlayable === false ? "Not available" : null });
      else if (l?.contentType === "LOCKUP_CONTENT_TYPE_VIDEO") {
        let time = 0, channel = "";
        for (const p of walk(l)) {
          if (!time && typeof p.text === "string") time = seconds(p.text);
          if (!channel && p.metadataParts) channel = plain(p.metadataParts[0]?.text);
        }
        into.set(l.contentId, { id: l.contentId, title: plain(l.metadata?.lockupMetadataViewModel?.title), channel, duration: time, error: null });
      }
      const token = o.continuationItemRenderer?.continuationEndpoint;
      if (token) for (const c of walk(token)) if (c.continuationCommand?.token) next = c.continuationCommand.token;
    }
    return next;
  }

  async function readPlaylist(list, send) {
    const page = await (await fetch(`/playlist?list=${encodeURIComponent(list)}`, { credentials: "same-origin" })).text();
    const data = cut(page, "ytInitialData");
    if (!data) throw new Error("YouTube did not send the playlist");
    let title = "";
    for (const o of walk(data)) { title = o.playlistMetadataRenderer?.title ?? ""; if (title) break; }
    const alert = [...walk(data)].find((o) => o.alertRenderer?.type === "ERROR")?.alertRenderer;
    const all = new Map();
    let next = entries(data.contents ?? data, all), sent = 0;
    const report = (last, error = null) => { send({ t: "playlist", list, title, videos: [...all.values()].slice(sent), last, error }); sent = all.size; };
    if (!all.size) return report(true, alert ? plain(alert.text) : "This playlist has no videos that can be shown.");
    report(!next);
    const key = /"INNERTUBE_API_KEY":"([^"]+)"/.exec(page)?.[1], context = cut(page.replace('"INNERTUBE_CONTEXT":', "INNERTUBE_CONTEXT = "), "INNERTUBE_CONTEXT");
    while (next) {
      const more = await (await fetch(`/youtubei/v1/browse?key=${key}&prettyPrint=false`, { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ context, continuation: next }) })).json();
      const before = all.size;
      next = entries(more, all);
      if (all.size === before) next = null;
      report(!next);
    }
  }

  line.onmessage = async ({ data: m }) => {
    if (m.t === "read-video") line.postMessage({ t: "video-read", video: await readVideo(m.id).catch((e) => ({ id: m.id, error: String(e.message ?? e) })) });
    if (m.t === "read-playlist") await readPlaylist(m.list, (x) => line.postMessage(x)).catch((e) => line.postMessage({ t: "playlist", list: m.list, title: "", videos: [], last: true, error: String(e.message ?? e) }));
    if (m.t === "pressed") {
      // The open video is known already. For a preview its page is read first.
      const now = player()?.getPlayerResponse?.();
      const known = now?.videoDetails?.videoId === m.id && now.streamingData ? describe(now) : null;
      line.postMessage({ t: "video", video: known ?? (await readVideo(m.id).catch((e) => ({ id: m.id, error: String(e.message ?? e) }))) });
    }
    if (m.t === "seek") capture?.seek(m.at);
    if (m.t === "take") capture?.take(m);
    if (m.t === "rest") capture?.rest();
    if (m.t === "hold") capture?.hold(m.hold);
    if (m.t === "beat") capture?.beat();
  };

  // ---- keeping a video ----
  let capture = null;
  if (!wanted || wanted[2] === "0") return; // 0: this frame only reads lists
  let [, , job, lane, height, codec, from] = wanted;
  [job, lane, from] = [job, lane, from].map(Number);
  let video = new URLSearchParams(location.search).get("v");
  let loaded = 0, sent = 0, held = false, faults = 0, rough = -1;
  // Anybody can write such an address into a link. Only the beat from our own extension makes a tab of the user's one of ours.
  let ours = !inTab;
  const send = (m) => line.postMessage({ ...m, job, lane });
  // Messages between parts of an extension are text, so the data is written as base64.
  function encode(bytes) {
    if (bytes.toBase64) return bytes.toBase64();
    let text = "";
    for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(text);
  }
  if (inTab) {
    // The tab shares YouTube's memory with the user's tabs. Muted sound and the like must not end up there.
    const { setItem } = Storage.prototype;
    Storage.prototype.setItem = function (key, value) { if (this !== localStorage || !String(key).startsWith("yt-player")) setItem.call(this, key, value); };
  }

  if (codec !== "best") {
    // Same as a browser that can only play H.264 and AAC: YouTube then sends exactly those.
    const only = (type) => !/vp0?9|vp8|av01|opus|vorbis|webm/i.test(type ?? "");
    const can = MediaSource.isTypeSupported.bind(MediaSource);
    MediaSource.isTypeSupported = (type) => only(type) && can(type);
    const play = HTMLMediaElement.prototype.canPlayType;
    HTMLMediaElement.prototype.canPlayType = function (type) { return only(type) ? play.call(this, type) : ""; };
    const info = navigator.mediaCapabilities.decodingInfo.bind(navigator.mediaCapabilities);
    navigator.mediaCapabilities.decodingInfo = (c) => (only(c.video?.contentType) && only(c.audio?.contentType) ? info(c) : Promise.resolve({ supported: false, smooth: false, powerEfficient: false, configuration: c }));
  }

  // The player reads its quality from here before it loads the first byte. This storage belongs to the hidden page. A frame in the
  // user's own tab shares it with that tab, so there the choice stays as it is and the player is only told later.
  const own = !location.ancestorOrigins?.contains("https://www.youtube.com");
  function prefer() {
    if (!own) return;
    const now = Date.now(), data = JSON.stringify({ quality: Number(height) || 4320, previousQuality: Number(height) || 4320 });
    sessionStorage.setItem("yt-player-quality", JSON.stringify({ data, expiration: now + 864e5, creation: now }));
  }
  prefer();

  let count = Math.floor(performance.timeOrigin / 1000) % 1e6 * 1000;
  const streams = new WeakMap(); // buffer of the player -> { number, job, mime }
  const { addSourceBuffer } = MediaSource.prototype, { appendBuffer, abort, changeType } = SourceBuffer.prototype;
  function open(buffer, mime) {
    const stream = { number: ++count, job, mime };
    streams.set(buffer, stream);
    if (job) send({ t: "cap-open", stream: stream.number, mime });
    return stream;
  }
  // The first bytes of a new WebM or MP4 stream.
  const begins = (b) => (b[0] === 0x1a && b[1] === 0x45 && b[2] === 0xdf && b[3] === 0xa3) || (b[4] === 0x66 && b[5] === 0x74 && b[6] === 0x79 && b[7] === 0x70);
  MediaSource.prototype.addSourceBuffer = function (mime) {
    const buffer = addSourceBuffer.call(this, mime);
    open(buffer, mime);
    return buffer;
  };
  SourceBuffer.prototype.appendBuffer = function (data) {
    let stream = streams.get(this);
    if (stream && job) {
      const bytes = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data);
      // The player may keep a buffer from the video before. It counts again once a new stream begins in it.
      if (stream.job !== job && begins(bytes)) stream = open(this, stream.mime);
      if (stream.job === job) {
        const copy = bytes.slice();
        // First to the browser: what it refuses, the player brings again later, and then we would have it twice.
        appendBuffer.call(this, data);
        send({ t: "cap-data", stream: stream.number, d: encode(copy) });
        return;
      }
    }
    return appendBuffer.call(this, data);
  };
  SourceBuffer.prototype.abort = function () {
    const stream = streams.get(this);
    if (stream && job && stream.job === job) send({ t: "cap-abort", stream: stream.number });
    return abort.call(this);
  };
  SourceBuffer.prototype.changeType = function (mime) {
    if (streams.has(this)) open(this, mime);
    return changeType.call(this, mime);
  };

  // A fresh stream, so that nothing left over in another quality is used.
  function load(at) {
    const p = player(), quality = names[height] ?? "highres";
    p.setDrcUserPreference?.(0); // the original sound, not the levelled one
    p.loadVideoById({ videoId: video, startSeconds: Math.max(0, at - 1) });
    p.setPlaybackQualityRange?.(quality, quality);
    loaded = Date.now();
  }
  capture = {
    seek(at) { faults = 0; rough = -1; load(at); },
    // The next video for this frame.
    take(m) {
      job = m.job; lane = m.lane; video = m.video; height = String(m.height); from = m.at; held = false; faults = 0; rough = -1;
      prefer();
      load(from);
    },
    beat() { ours = true; steer(); },
    rest() { job = 0; player()?.stopVideo?.(); },
    hold(wait) {
      held = wait;
      if (wait) player()?.pauseVideo?.();
    },
  };
  let ready = false;
  const steer = () => {
    const p = player(), v = p?.querySelector("video");
    if (!ours || !p?.getPlayerState || !v || !job) return;
    const advert = p.classList.contains("ad-showing");
    if (!ready) {
      load(from);
      ready = true;
    }
    const settled = Date.now() - loaded > 2500; // right after loading, the player still tells about the video before
    if (!advert && settled && p.getVideoData?.().video_id && p.getVideoData().video_id !== video) load(0); // the next video started by itself
    v.muted = true;
    // Adverts play at their normal speed. The video itself may load as fast as the line allows.
    v.playbackRate = advert ? 1 : 16;
    const s = p.getPlayerState();
    // What is loaded need not be played: go on near its end, so that the player asks for the next part at once.
    let at = v.currentTime;
    if (!advert && settled) {
      for (let i = 0; i < v.buffered.length; i++) {
        const end = v.buffered.end(i);
        if (v.buffered.start(i) > v.currentTime + 0.3 || end <= at) continue;
        at = end;
        if (!held && !v.seeking && v.currentTime > rough && end - v.currentTime > 8 && end < v.duration - 0.5) p.seekTo(end - 3, true);
      }
    }
    if (!held && (s === 2 || s === 5 || (s === -1 && !advert))) p.playVideo();
    // Some browsers cannot start H.264 at every place, only play through it. So we begin earlier and do not jump until it is behind us.
    let failure = null;
    if (v.error && !advert && Date.now() - loaded > 700) {
      rough = Math.max(rough, v.currentTime + 3);
      if (++faults <= 8) return load(rough - 3 - 6 * faults);
      failure = "The browser cannot play this part of the video.";
    } else if (v.currentTime > rough) faults = 0;
    // Still on the way through such a place: what counts is where it is going, or the app would call it away.
    if (faults && v.currentTime <= rough) at = Math.max(at, rough - 3);
    const why = settled ? p.getPlayerResponse?.()?.playabilityStatus : null;
    let error = why && why.status !== "OK" ? why.reason || why.status : null;
    // The player's own message over the picture, such as "Something went wrong".
    const sign = settled && !advert && !error ? p.querySelector(".ytp-error") : null;
    let broken = sign?.offsetParent ? (sign.querySelector(".ytp-error-content-wrap-reason") ?? sign).textContent.trim().slice(0, 200) || "unknown reason" : null;
    broken ??= failure;
    if (/sign in|not a bot/i.test(broken ?? "")) [error, broken] = [broken, null]; // only the user can answer that, so no second try
    if (error || Date.now() - sent > 480) {
      sent = Date.now();
      send({ t: "cap-state", at, ad: advert, ended: s === 0 && !advert && settled, broken, error });
    }
  };
  setInterval(steer, 250);
  // Be there as early as possible the first time.
  const early = setInterval(() => (ready ? clearInterval(early) : steer()), 15);
})();
