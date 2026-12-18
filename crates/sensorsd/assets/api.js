// The API, as it answers: pick an endpoint, see its live response, copy it.

import { $, el, meta, ago, bytes, giveUpAfter, TIMEOUT_S, state, period } from "./util.js";

const LASTS = ["15m", "1h", "24h", "7d"];
const ENDPOINTS = [
  { key: "readings", label: "Readings", path: () => "/api/readings", every: () => period() },
  { key: "health", label: "Health", path: () => "/api/health", every: () => 5 },
  { key: "calibration", label: "Calibration", path: () => "/api/calibration", every: () => 30,
    note: "Answering this, the box asks each circuit for its calibration, so it's refreshed less often." },
  { key: "history", label: "History", path: (s, last) => "/api/history/" + s + "?last=" + last + "&limit=100", every: () => period(), probe: true,
    note: "Raw readings, oldest first, 100 at most here. The API also takes from, to and a limit up to 10000." },
  { key: "buckets", label: "Buckets", path: (s, last) => "/api/history/" + s + "/buckets?last=" + last + "&buckets=24", every: () => period(), probe: true,
    note: "The span cut into 24 equal buckets here, as the charts use it. The API takes 1 to 2000." },
];
const view = { key: "readings", paused: false, asked: 0, at: 0, asking: false, text: "", shown: null };

function apiPath() {
  const e = ENDPOINTS.find((e) => e.key === view.key);
  return e.path($("api-sensor").value || "ph", $("api-last").value || "1h");
}

// JSON as the box sent it, set out and coloured by kind.
function pretty(text) {
  let laid;
  try { laid = JSON.stringify(JSON.parse(text), null, 2); } catch (e) { return [text]; }
  const out = [], token = /("(?:[^"\\]|\\.)*")(\s*:)?|\b(true|false|null)\b|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  let from = 0, m;
  while ((m = token.exec(laid))) {
    if (m.index > from) out.push(el("span", { class: "p", text: laid.slice(from, m.index) }));
    if (m[1]) { out.push(el("span", { class: m[2] ? "k" : "s", text: m[1] })); if (m[2]) out.push(el("span", { class: "p", text: m[2] })); }
    else out.push(el("span", { class: m[3] ? "b" : "n", text: m[0] }));
    from = token.lastIndex;
  }
  if (from < laid.length) out.push(el("span", { class: "p", text: laid.slice(from) }));
  return out;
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
  view.result = { ...result, ms: Math.round(performance.now() - began), bytes: result.text.length, at: performance.now() };
  if (result.status != null && (result.text !== view.text || view.shown !== path)) {
    // Kept where it was scrolled to, unless it is another endpoint's answer.
    const body = $("api-json"), top = view.shown === path ? body.scrollTop : 0;
    view.text = result.text;
    view.shown = path;
    body.replaceChildren(...pretty(result.text));
    body.scrollTop = top;
  }
  showApiStatus();
}

function showApiStatus() {
  const r = view.result, e = ENDPOINTS.find((e) => e.key === view.key), status = $("api-status");
  if (!r) return;
  status.className = "mono" + (r.ok ? "" : " bad");
  const how = view.paused ? "paused" : "every " + e.every() + " s";
  status.textContent = r.status == null ? "no answer · trying again · " + how
    : [r.status, r.ms + " ms", bytes(r.bytes), "asked " + ago((performance.now() - r.at) / 1000), how].join(" · ");
}

export function showApi() {
  const e = ENDPOINTS.find((e) => e.key === view.key), path = apiPath();
  for (const b of $("api-picks").children) b.setAttribute("aria-pressed", String(b.dataset.key === view.key));
  $("api-opts").hidden = !e.probe;
  $("api-url").textContent = location.origin + path;
  $("api-open").href = path;
  $("api-note").textContent = e.note || "";
  $("api-note").hidden = !e.note;
  view.asked++;
  loadApi();
}

// The clipboard API needs https or localhost, and the box is plain http on a LAN.
async function copy(text, button) {
  let done = false;
  try { await navigator.clipboard.writeText(text); done = true; } catch (e) {
    const area = el("textarea", { readonly: true, class: "mono" });
    area.value = text;
    document.body.append(area);
    area.select();
    try { done = document.execCommand("copy"); } catch (e2) { /* told below */ }
    area.remove();
  }
  const words = button.textContent;
  button.textContent = done ? "Copied" : "Couldn't copy";
  setTimeout(() => { button.textContent = words; }, 1500);
}

export function buildApi() {
  for (const e of ENDPOINTS) {
    $("api-picks").append(el("button", { type: "button", "data-key": e.key, text: e.label, "aria-pressed": "false",
      onclick: () => { view.key = e.key; showApi(); } }));
  }
  for (const last of LASTS) $("api-last").append(el("option", { value: last, text: "last " + last }));
  $("api-last").value = "1h";
  $("api-sensor").addEventListener("change", showApi);
  $("api-last").addEventListener("change", showApi);
  $("api-copy").addEventListener("click", (event) => copy($("api-url").textContent, event.currentTarget));
  $("api-copy-json").addEventListener("click", (event) => copy($("api-json").textContent, event.currentTarget));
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
  const every = ENDPOINTS.find((e) => e.key === view.key).every();
  if (!view.paused && performance.now() - view.at >= every * 1000 - 100) loadApi();
  showApiStatus();
}
