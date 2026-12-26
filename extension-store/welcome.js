"use strict";
const box = document.getElementById("state"), text = box.querySelector("span"), again = box.querySelector("button");
async function look() {
  again.hidden = true;
  text.textContent = "Looking for the HDM app…";
  box.className = "";
  const state = await chrome.runtime.sendMessage({ t: "state" }).catch(() => null);
  box.className = state?.connected || state?.resting ? "yes" : "no";
  text.textContent = state?.resting ? "The copy of this extension that came with the HDM app is already at work here. This one rests, so nothing is taken twice."
    : state?.connected ? "The HDM app is connected. Everything is ready."
    : "The HDM app was not found. Install and start it on this computer, then look again.";
  again.hidden = box.className === "yes";
}
again.addEventListener("click", look);
look();
