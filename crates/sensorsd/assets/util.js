// What every view of the page shares: the probes' names, small DOM and time
// helpers, the one way to ask the box, and the page's state.

export const SENSORS = {
  ph: { name: "pH", short: "pH", circuit: "EZO-pH", probe: "pH probe", digits: 2, minSpan: 0.5, series: "--chart-ph" },
  ec: { name: "Conductivity (EC)", short: "EC", circuit: "EZO-EC", probe: "Conductivity probe", digits: 2, minSpan: 0.2, series: "--chart-ec" },
  water_temp: { name: "Water temperature", short: "Water", circuit: "EZO-RTD", probe: "Temperature probe", digits: 1, minSpan: 2, series: "--chart-water" },
};
export const meta = (sensor) => SENSORS[sensor] || { name: sensor, short: sensor, circuit: sensor, probe: sensor, digits: 2, minSpan: 1, series: "--lp-fg-2" };

// Every threshold the page judges by, in one place. They are the design's
// proposals, to be tuned on the real probes; values are in the box's units
// (pH, mS/cm, °C).
export const LIMITS = {
  // A change over an hour smaller than this reads as "steady".
  trend: { ph: 0.05, ec: 0.025, water_temp: 0.5 },
  // No trend is shown until the box has this many minutes of readings.
  trendAfterMin: 15,
  // A range with more readings than this is asked for as buckets.
  chartPoints: 500,
  // Polls that may go unanswered before the page says it has lost the box, and how often it then retries.
  lostAfterMisses: 2,
  retryLostS: 5,
  // Calibration. A reading is steady when the highest and lowest of the last `windowS` seconds
  // differ by less than `ph`, or for conductivity by less than `ecFraction` of the reading
  // (never less than `ecFloor`, so a dry probe at zero can be steady too).
  steady: { windowS: 10, keepS: 30, ph: 0.02, ecFraction: 0.01, ecFloor: 0.005 },
  // A step that hasn't been steady for this long ends with advice.
  giveUpS: 120,
  // A steady reading further than this from its solution asks "is this the right cup?":
  // pH units, a fraction of the solution's conductivity, and mS/cm for a dry probe.
  rightCup: { ph: 1.0, ecFraction: 0.3, dry: 0.5 },
};

// Why the box doubts a reading (`flag` in the API), as the end of "… because".
const WHY = {
  calibration: "it was taken while the probe was being calibrated or handled",
  out_of_range: "the value is outside what the probe can measure",
  uncompensated: "it was read without the water temperature",
  clock_unset: "the box's clock wasn't set yet",
};
export const why = (flag) => WHY[flag] || "the box doesn't say why";

export const $ = (id) => document.getElementById(id);
export function el(tag, props, ...kids) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === "class") node.className = v;
    else if (k === "text") node.textContent = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else if (v !== false && v != null) node.setAttribute(k, v === true ? "" : v);
  }
  for (const kid of kids.flat(Infinity)) if (kid != null) node.append(kid);
  return node;
}
export function sv(tag, attrs, text) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, v);
  if (text != null) node.textContent = text;
  return node;
}
// A different shape per status, so it never rests on colour alone.
export function icon(status) {
  const svg = sv("svg", { viewBox: "0 0 16 16", "aria-hidden": "true", fill: "none", stroke: "currentColor",
    "stroke-width": "1.6", "stroke-linecap": "round", "stroke-linejoin": "round" });
  const shapes = {
    good: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M4.8 8.2l2.2 2.2l4.3-4.6"],
    suspect: ["M8 2L14.8 14H1.2z", "M8 6.5v3.5", "M8 12v.2"],
    stale: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M8 4.5V8l2.6 1.6"],
    error: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M5.6 5.6l4.8 4.8", "M10.4 5.6l-4.8 4.8"],
    waiting: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M5 8h.1", "M8 8h.1", "M11 8h.1"],
    // A link with its middle missing: the page has lost the box.
    lost: ["M6.6 9.4L5.1 10.9a2.1 2.1 0 0 1-3-3L3.9 6.1", "M9.4 6.6l1.5-1.5a2.1 2.1 0 0 1 3 3L12.1 9.9", "M5.2 2.2v1.6", "M2.2 5.2h1.6", "M10.8 13.8v-1.6", "M13.8 10.8h-1.6"],
    check: ["M2.8 8.6l3.4 3.4l7-7.6"],
    // Which way a reading is heading.
    steady: ["M2 8h12", "M10 4l4 4-4 4"],
    up: ["M3.5 12.5l9-9", "M6 3.5h6.5V10"],
    down: ["M3.5 3.5l9 9", "M6 12.5h6.5V6"],
    cross: ["M3.5 3.5l9 9", "M12.5 3.5l-9 9"],
    // Something worth knowing, not a fault.
    info: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M8 7.2v4", "M8 4.8v.2"],
    // The measurements: a drop for pH, a bolt for conductivity, a thermometer for temperature.
    ph: ["M8 1.8C6 4.6 3.8 7 3.8 9.8a4.2 4.2 0 0 0 8.4 0C12.2 7 10 4.6 8 1.8z", "M6.3 10.2a1.8 1.8 0 0 0 1.5 1.6"],
    ec: ["M9.2 1.5L3.6 9h4l-.8 5.5L12.4 7h-4z"],
    water_temp: ["M8 1.8a1.6 1.6 0 0 0-1.6 1.6v5.4a3 3 0 1 0 3.2 0V3.4A1.6 1.6 0 0 0 8 1.8z", "M8 6v5"],
  };
  for (const d of shapes[status] || shapes.waiting) svg.append(sv("path", { d }));
  return svg;
}

// A request the box doesn't answer in time counts as not reaching it. The
// box itself gives up waiting for the probes after 10 s and says so.
export const TIMEOUT_S = 20;
export function giveUpAfter(seconds) {
  if (typeof AbortSignal !== "undefined" && AbortSignal.timeout) return AbortSignal.timeout(seconds * 1000);
  const stop = new AbortController();
  setTimeout(() => stop.abort(), seconds * 1000);
  return stop.signal;
}
export async function api(path, options, seconds) {
  const unreachable = { network: true, message: "Can't reach the box." };
  let response;
  try {
    response = await fetch(path, { ...options, signal: giveUpAfter(seconds || TIMEOUT_S) });
  } catch (e) {
    throw unreachable;
  }
  let body = null;
  try { body = await response.json(); } catch (e) {
    // Cut off mid-answer is out of reach too; anything else isn't JSON and is handled below.
    if (e && (e.name === "TimeoutError" || e.name === "AbortError")) throw unreachable;
  }
  if (!response.ok || body == null) {
    throw { status: response.status, code: body && body.error, body,
      message: (body && body.message) || "The box gave an answer this page can't read (" + response.status + ")." };
  }
  return body;
}
export const post = (path, body, seconds) => api(path, {
  method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body || {}),
}, seconds);

export function fmt(sensor, value) {
  return value == null ? "–" : value.toFixed(meta(sensor).digits);
}
export function ago(seconds) {
  if (seconds < 5) return "just now";
  if (seconds < 90) return Math.round(seconds) + " s ago";
  if (seconds < 5400) return Math.round(seconds / 60) + " min ago";
  if (seconds < 129600) return Math.round(seconds / 3600) + " h ago";
  return Math.round(seconds / 86400) + " days ago";
}
export function span(seconds) {
  if (seconds < 90) return Math.max(1, Math.round(seconds)) + " s";
  if (seconds < 5400) return Math.round(seconds / 60) + " min";
  if (seconds < 129600) return Math.round(seconds / 3600) + " h";
  return Math.round(seconds / 86400) + " days";
}
export function bytes(n) {
  if (n < 1024) return n + " B";
  if (n < 1048576) return (n / 1024).toFixed(0) + " kB";
  return (n / 1048576).toFixed(1) + " MB";
}
export const day = (t) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short" });
export const clock = (t) => new Date(t).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
export const date = (t) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
export const moment = (t) => date(t) + ", " + clock(t);

export const TABS = ["readings", "calibration", "settings", "api"];
export const state = { tab: "readings", range: "24h", cards: {}, readings: null, fetchedAt: 0, interval: 60, unitOf: {}, online: null,
  asking: false, askedAt: 0, nextAsk: 0, misses: 0, answeredAt: null, trends: 0, health: null, calibration: null, webgl: false };

export const rowline = (label, value, hint, soft) => el("div", { class: "rowline" },
  el("div", { class: "rowtext" }, label, hint ? el("p", { class: "hint", text: hint }) : null),
  el("div", { class: "rowval" + (soft ? " soft" : "") }, value));

export function panel(title, hint, ...rows) {
  return el("section", { class: "card panel" },
    el("div", { class: "panel-head" }, el("div", null, el("h2", { text: title }), hint ? el("p", { class: "hint", text: hint }) : null)), rows);
}
export const flag = (tone, words) => el("span", { class: "status" }, el("span", { class: "dot " + tone }), words);

// One view telling the others that something they show has changed.
const heard = {};
export function on(name, fn) { (heard[name] || (heard[name] = [])).push(fn); }
export function emit(name, ...args) { for (const fn of heard[name] || []) fn(...args); }
