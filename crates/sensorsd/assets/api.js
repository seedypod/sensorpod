// The API view: a read-only browser for the box's own endpoints. Pick one, see
// its live response, copy it. It adds nothing to the API itself.

import { $, el, meta, bytes, giveUpAfter, TIMEOUT_S, state } from "./util.js";

// Seconds between refreshes while the view is showing.
const EVERY_S = 10;
const LASTS = ["15m", "1h", "24h", "7d"];
// The endpoints that read. `{sensor}` and the span are filled from the two pickers.
const ENDPOINTS = [
  { key: "readings", path: () => "/api/readings", says: "Where every probe stands now" },
  { key: "reading", path: (s) => "/api/readings/" + s, says: "One probe's entry from the above", probe: true },
  { key: "history", path: (s, last) => "/api/history/" + s + "?last=" + last + "&limit=100", says: "Raw readings in a time span", probe: true, span: true,
    note: "Oldest first, 100 at most here. The API also takes from, to and a limit up to 10000." },
  { key: "buckets", path: (s, last) => "/api/history/" + s + "/buckets?last=" + last + "&buckets=24", says: "The span as averages with their lows and highs", probe: true, span: true,
    note: "Cut into 24 equal buckets here, as the charts use them. The API takes 1 to 2000." },
  { key: "calibration", path: () => "/api/calibration", says: "What each circuit holds, and the box's record",
    note: "Answering this, the box asks each circuit for its calibration." },
  { key: "events", path: (s, last) => "/api/events?last=" + last, says: "When the light was on and the pump ran", span: true,
    note: "Pulled from the event sources in the box's config; empty without any. The API also takes from, to and kinds." },
  { key: "boost", path: () => "/api/boost", says: "Whether the box is reading faster than its interval, and why" },
  { key: "summary", path: () => "/api/summary", says: "The last 24 hours in words, as the daily message has them" },
  { key: "notify", path: () => "/api/notify", says: "Where the box's messages go and how delivery is doing; never the webhook's address" },
  { key: "health", path: () => "/api/health", says: "Version, uptime, probes, history, publishers" },
];
const view = { key: "readings", paused: false, asked: 0, at: 0, asking: false, text: "", shown: null, result: null };
const picked = () => ENDPOINTS.find((e) => e.key === view.key);

function apiPath() {
  return picked().path($("api-sensor").value || "ph", $("api-last").value || "1h");
}

// JSON as the box sent it, set out one line per element. The stylesheet numbers the
// lines; keys take the secondary colour and nothing else is coloured.
function lines(text) {
  let laid;
  try { laid = JSON.stringify(JSON.parse(text), null, 2); } catch (e) { laid = text; }
  return laid.split("\n").map((line) => {
    const key = /^(\s*)("(?:[^"\\]|\\.)*")(: )(.*)$/.exec(line);
    return el("span", { class: "ln" }, key ? [key[1], el("span", { class: "k", text: key[2] }), key[3] + key[4]] : line, "\n");
  });
}

async function loadApi() {
  if (view.asking) return;
  const path = apiPath(), asked = ++view.asked, began = performance.now();
  view.asking = true;
  view.at = began;
  let result;
  try {
    const response = await fetch(path, { signal: giveUpAfter(TIMEOUT_S) });
    result = { status: response.status, ok: response.ok, text: await response.text() };
  } catch (e) {
    result = { ok: false, text: "" };
  }
  view.asking = false;
  // The endpoint was changed while this was on its way.
  if (asked !== view.asked || path !== apiPath()) return loadApi();
  view.result = { ...result, bytes: new Blob([result.text]).size, at: performance.now() };
  if (result.status != null && (result.text !== view.text || view.shown !== path)) {
    // Kept where it was scrolled to, unless it is another endpoint's answer.
    const body = $("api-json"), top = view.shown === path ? body.scrollTop : 0;
    view.text = result.text;
    view.shown = path;
    body.replaceChildren(...lines(result.text));
    body.scrollTop = top;
  }
  showApiStatus();
}

// Response code, size, how long since the last refresh and how long to the next.
function showApiStatus() {
  const r = view.result, status = $("api-status");
  if (!r) return;
  const since = Math.round((performance.now() - r.at) / 1000), next = Math.max(0, EVERY_S - Math.round((performance.now() - view.at) / 1000));
  const when = view.paused ? "paused" : "next in " + next + " s";
  status.className = "mono" + (r.ok ? "" : " bad");
  status.textContent = r.status == null ? "no answer · " + (view.paused ? "paused" : "trying again in " + next + " s")
    : [r.status, bytes(r.bytes), "refreshed " + (since < 1 ? "just now" : since + " s ago"), when].join(" · ");
}

export function showApi() {
  // The endpoint is in the address, so a link opens the same one.
  const asked = location.hash.slice(1).split("/")[1];
  if (ENDPOINTS.some((e) => e.key === asked)) view.key = asked;
  const e = picked(), path = apiPath();
  for (const b of $("api-picks").children) {
    if (b.dataset.key === view.key) b.setAttribute("aria-current", "true"); else b.removeAttribute("aria-current");
  }
  $("api-sensor-pick").hidden = !e.probe;
  $("api-last-pick").hidden = !e.span;
  $("api-opts").hidden = !e.probe && !e.span;
  $("api-url").textContent = location.origin + path;
  $("api-curl").textContent = "curl " + (/[?&]/.test(path) ? "'" + location.origin + path + "'" : location.origin + path);
  $("api-open").href = path;
  $("api-note").textContent = e.note || "";
  $("api-note").hidden = !e.note;
  view.asked++;
  loadApi();
}

// The clipboard API needs https or localhost, and the box is plain http on a LAN:
// there, the text is selected in a textarea off screen and copied the old way.
async function copy(text, button) {
  let done = false;
  try { await navigator.clipboard.writeText(text); done = true; } catch (e) {
    const area = el("textarea", { readonly: true, class: "sr", "aria-hidden": "true", tabindex: "-1" });
    area.value = text;
    document.body.append(area);
    area.select();
    try { done = document.execCommand("copy"); } catch (e2) { /* told below */ }
    area.remove();
    button.focus();
  }
  const words = button.dataset.words || (button.dataset.words = button.textContent);
  button.textContent = done ? "Copied" : "Couldn't copy";
  $("api-said").textContent = done ? words.replace("Copy", "Copied the") : "Couldn't copy. Select the text and copy it by hand.";
  clearTimeout(button.timer);
  button.timer = setTimeout(() => { button.textContent = words; $("api-said").textContent = ""; }, 2000);
}

export function buildApi() {
  for (const e of ENDPOINTS) {
    $("api-picks").append(el("a", { href: "#api/" + e.key, "data-key": e.key },
      el("span", { class: "mono", text: e.path("{sensor}", "…").replace(/\?.*$/, "") }), el("span", { class: "hint", text: e.says })));
  }
  for (const last of LASTS) $("api-last").append(el("option", { value: last, text: "last " + last }));
  $("api-last").value = "1h";
  $("api-sensor").addEventListener("change", showApi);
  $("api-last").addEventListener("change", showApi);
  $("api-copy").addEventListener("click", (event) => copy($("api-url").textContent, event.currentTarget));
  $("api-copy-curl").addEventListener("click", (event) => copy($("api-curl").textContent, event.currentTarget));
  $("api-copy-json").addEventListener("click", (event) => {
    let text = view.text;
    try { text = JSON.stringify(JSON.parse(view.text), null, 2); } catch (e) { /* as it came */ }
    copy(text, event.currentTarget);
  });
  // Pause stops the refresh and keeps the text still, for selecting.
  $("api-pause").addEventListener("click", (event) => {
    view.paused = !view.paused;
    event.currentTarget.setAttribute("aria-pressed", String(view.paused));
    event.currentTarget.textContent = view.paused ? "Resume" : "Pause";
    if (!view.paused) loadApi();
    showApiStatus();
  });
}

// The probes this box has, once it has said.
export function fillApiSensors() {
  const select = $("api-sensor");
  if (select.options.length || !state.readings) return;
  for (const r of state.readings.readings) select.append(el("option", { value: r.sensor, text: meta(r.sensor).short }));
  if (state.tab === "api") showApi();
}

// Once a second while the API view shows: ask again when it's due.
export function tickApi() {
  if (!view.paused && performance.now() - view.at >= EVERY_S * 1000 - 100) loadApi();
  showApiStatus();
}
