// Demo only. Stands the made-up box (sim.js) where the page expects sensorsd: every
// request to /api/ is answered here, in the browser, and nothing is sent anywhere. Runs
// before the page's own script, which is served exactly as the box serves it.

import { createSim } from "./sim.js";
import { BUILD } from "./build.js";

const REPO = "https://github.com/seedypod/sensorpod";
const sim = createSim({ build: BUILD });
const ask = window.fetch.bind(window);
// About what the box takes: a circuit's export is slow, the rest is a LAN round trip.
const waitFor = (path) => (path === "/api/backup" || path.endsWith("/restore") ? 900 : 60);

function ours(input) {
  const url = new URL(typeof input === "string" ? input : input.url, location.href);
  return url.origin === location.origin && url.pathname.startsWith("/api/") ? url : null;
}

window.fetch = async (input, options = {}) => {
  const url = ours(input);
  if (!url) return ask(input, options);
  await new Promise((resolve) => setTimeout(resolve, waitFor(url.pathname)));
  if (options.signal && options.signal.aborted) throw new DOMException("The request was given up.", "AbortError");
  let body = null, answer;
  try { body = options.body ? JSON.parse(options.body) : null; } catch (e) { answer = { status: 400, body: { error: "bad_request", message: "the body isn't JSON" } }; }
  answer = answer || sim.handle(options.method || "GET", url.pathname + url.search, body);
  return new Response(JSON.stringify(answer.body), { status: answer.status, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });
};

// The API view's Open link names a path only the box has: show the made-up answer instead.
document.addEventListener("click", (event) => {
  const link = event.target.closest && event.target.closest("a[href^='/api/']");
  if (!link) return;
  event.preventDefault();
  const answer = sim.handle("GET", link.getAttribute("href"), null);
  window.open(URL.createObjectURL(new Blob([JSON.stringify(answer.body, null, 2)], { type: "application/json" })), "_blank", "noopener");
});

const note = document.createElement("aside");
note.className = "demo-note";
note.setAttribute("aria-label", "About this demo");
const strong = document.createElement("strong");
strong.textContent = "Demo";
const link = document.createElement("a");
link.href = REPO;
link.textContent = "sensorpod on GitHub";
note.append(strong, " A made-up tank with simulated readings. Nothing here is measured, and what you change is gone when you reload. ", link);
document.body.prepend(note);
