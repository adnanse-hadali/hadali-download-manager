// A YouTube player inside another website. Its button asks for the same window as the one on YouTube itself.
(() => {
  "use strict";
  if (window === top) return;
  const api = globalThis.browser ?? chrome;
  const id = () => /^\/embed\/([\w-]{11})/.exec(location.pathname)?.[1];
  if (!id()) return;
  const it = hdmButton("Download this video");
  // Below the title, which YouTube shows at the top.
  it.host.style.cssText = "all:initial;position:fixed;z-index:2147483647;top:76px;left:12px;display:none";
  it.hide = () => it.host.remove();
  it.press = async () => {
    if (it.busy) return;
    it.wait("Reading…", 40000);
    const answer = await api.runtime.sendMessage({ t: "embed", id: id() }).catch(() => ({ error: "Please load this page again." }));
    if (answer?.error) it.wait(answer.error, 7000); else it.done();
  };
  document.documentElement.append(it.host);
  const show = async () => {
    const { settings } = await api.storage.local.get("settings");
    it.host.style.display = settings?.button_sites !== false && innerWidth >= 300 && innerHeight >= 170 ? "block" : "none";
  };
  show();
  addEventListener("resize", show, { passive: true });
  api.storage.onChanged.addListener(show);
})();
