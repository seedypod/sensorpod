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
// A different shape per status, so it never rests on colour alone. The shapes are
// Lucide's (ISC, docs/third-party.md), copied in: nothing is loaded from anywhere else.
// A string is a path; an array is a circle's cx, cy and r.
const SHAPES = {
  good: [[12, 12, 10], "m9 12 2 2 4-4"],
  suspect: ["m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3", "M12 9v4", "M12 17h.01"],
  stale: ["M12 6v6l4 2", [12, 12, 10]],
  error: [[12, 12, 10], "m15 9-6 6", "m9 9 6 6"],
  waiting: [[12, 12, 10], "M17 12h.01", "M12 12h.01", "M7 12h.01"],
  // A link with its middle missing: the page has lost the box.
  lost: ["m18.84 12.25 1.72-1.71h-.02a5.004 5.004 0 0 0-.12-7.07 5.006 5.006 0 0 0-6.95 0l-1.72 1.71",
    "m5.17 11.75-1.71 1.71a5.004 5.004 0 0 0 .12 7.07 5.006 5.006 0 0 0 6.95 0l1.71-1.71", "M8 2v3", "M2 8h3", "M16 19v3", "M19 16h3"],
  check: ["M20 6 9 17l-5-5"],
  // Which way a reading is heading.
  steady: ["M18 8L22 12L18 16", "M2 12H22"],
  up: ["M16 7h6v6", "m22 7-8.5 8.5-5-5L2 17"],
  down: ["M16 17h6v-6", "m22 17-8.5-8.5-5 5L2 7"],
  cross: ["M18 6 6 18", "m6 6 12 12"],
  // Back out to the whole range.
  out: ["M15 3h6v6", "m21 3-7 7", "M9 21H3v-6", "m3 21 7-7"],
  // Something worth knowing, not a fault.
  info: [[12, 12, 10], "M12 16v-4", "M12 8h.01"],
  // The measurements: a drop for pH, a bolt for conductivity, a thermometer for temperature.
  ph: ["M12 22a7 7 0 0 0 7-7c0-2-1-3.9-3-5.5s-3.5-4-4-6.5c-.5 2.5-2 4.9-4 6.5C6 11.1 5 13 5 15a7 7 0 0 0 7 7z"],
  ec: ["M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"],
  water_temp: ["M14 4v10.54a4 4 0 1 1-4 0V4a2 2 0 0 1 4 0Z"],
};
export function icon(status) {
  const svg = sv("svg", { viewBox: "0 0 24 24", "aria-hidden": "true", fill: "none", stroke: "currentColor",
    "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round" });
  for (const shape of SHAPES[status] || SHAPES.waiting) {
    svg.append(typeof shape === "string" ? sv("path", { d: shape }) : sv("circle", { cx: shape[0], cy: shape[1], r: shape[2] }));
  }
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
// To the second, for a stretch short enough that readings share a minute.
export const clockS = (t) => new Date(t).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
export const date = (t) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
export const moment = (t) => date(t) + ", " + clock(t);

export const TABS = ["readings", "calibration", "settings", "api"];
export const state = { tab: "readings", range: "24h", cards: {}, readings: null, fetchedAt: 0, interval: 60, unitOf: {}, online: null,
  asking: false, askedAt: 0, nextAsk: 0, misses: 0, answeredAt: null, trends: 0, health: null, calibration: null, webgl: false,
  // The stretch of the range the charts are zoomed to, { from, to (ms), follow }, or null for all of it.
  zoom: null, zooms: 0 };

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
