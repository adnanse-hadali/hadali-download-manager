// The button that lies over videos. Belongs to the extension, the page cannot reach into it.
"use strict";
globalThis.hdmButton ??= (text) => {
  const SVG = "http://www.w3.org/2000/svg";
  const make = (name, more = {}, ...inside) => {
    const e = name === "svg" || name === "path" ? document.createElementNS(SVG, name) : document.createElement(name);
    for (const [key, value] of Object.entries(more)) e.setAttribute(key, value);
    e.append(...inside);
    return e;
  };
  const host = document.createElement("div"), root = host.attachShadow({ mode: "closed" });
  const css = `
    :host { all: initial }
    div { display: flex; border-radius: 8px; overflow: hidden; background: #2a54ee; box-shadow: 0 2px 10px #0007; font: 500 13px/1 system-ui, "Segoe UI", sans-serif; user-select: none }
    button { all: unset; display: flex; align-items: center; gap: 7px; color: #fff; cursor: pointer; padding: 8px 11px 8px 9px; white-space: nowrap }
    button:hover { background: #4169f5 } button:focus-visible { outline: 2px solid #ffb71b; outline-offset: -2px }
    .x { padding: 8px 9px; border-left: 1px solid #fff4 }
    .long { white-space: normal; max-width: min(360px, 70vw); line-height: 1.3 }`;
  // Strict websites forbid <style>, also for us in Firefox. A sheet made by a script is not affected.
  try {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(css);
    root.adoptedStyleSheets = [sheet];
  } catch {
    root.append(make("style", {}, css));
  }
  const logo = make("svg", { viewBox: "0 0 16 16", width: 16, height: 16, "aria-hidden": "true" },
    make("path", { d: "M3 3h2v4h4v2H5v4H3z", fill: "#fff" }), make("path", { d: "M10 3h2v6h2l-3 4-3-4h2z", fill: "#ffb71b" }));
  const label = make("span"), go = make("button", { type: "button", class: "go" }, logo, label);
  const x = make("button", { type: "button", class: "x", title: "Hide this button. HDM's settings can switch it off for good.", "aria-label": "Hide this button" }, "✕");
  root.append(make("div", {}, go, x));
  const it = {
    host, busy: 0, press() {}, hide() {},
    name(name) { text = name; if (!it.busy) label.textContent = name; },
    // Shows something else for so long, or until `done`.
    wait(words, time) { clearTimeout(it.busy); label.textContent = words; label.className = words.length > 30 ? "long" : ""; it.busy = setTimeout(it.done, time); },
    done() { clearTimeout(it.busy); it.busy = 0; label.textContent = text; label.className = ""; },
  };
  it.name(text);
  // Only real clicks: a page shall not be able to start downloads.
  for (const [e, run] of [[go, () => it.press()], [x, () => it.hide()]]) {
    e.addEventListener("click", (event) => { event.preventDefault(); event.stopPropagation(); if (event.isTrusted) run(); });
  }
  for (const kind of ["pointerdown", "mousedown", "pointerup", "mouseup", "dblclick"]) host.addEventListener(kind, (event) => event.stopPropagation());
  return it;
};
