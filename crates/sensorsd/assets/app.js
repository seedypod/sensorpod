// The page for the box's own API: readings and live charts, calibration,
// what the box says about itself, and the API's answers as they come.
// No build step, nothing loaded from anywhere but this box.

import { Chart, loadThree } from "./charts.js";

const SENSORS = {
  ph: { name: "pH", short: "pH", circuit: "EZO-pH", probe: "pH probe", digits: 2, minSpan: 0.5, series: "--chart-ph" },
  ec: { name: "Conductivity (EC)", short: "EC", circuit: "EZO-EC", probe: "Conductivity probe", digits: 2, minSpan: 0.2, series: "--chart-ec" },
  water_temp: { name: "Water temperature", short: "Water", circuit: "EZO-RTD", probe: "Temperature probe", digits: 1, minSpan: 2, series: "--chart-water" },
};
const meta = (sensor) => SENSORS[sensor] || { name: sensor, short: sensor, circuit: sensor, probe: sensor, digits: 2, minSpan: 1, series: "--lp-fg-2" };
const RANGES = [
  { key: "1h", label: "1h", words: "the last hour", buckets: 60 },
  { key: "6h", label: "6h", words: "the last 6 hours", buckets: 180 },
  { key: "24h", label: "24h", words: "the last 24 hours", buckets: 240 },
  { key: "7d", label: "7d", words: "the last 7 days", buckets: 336, dated: true },
  { key: "30d", label: "30d", words: "the last 30 days", buckets: 360, dated: true },
];
const SPAN_MS = { h: 3600e3, d: 86400e3 };
const spanOf = (range) => parseInt(range.key, 10) * SPAN_MS[range.key.slice(-1)];
const STATUS = {
  good: "Good", suspect: "Suspect", stale: "Stale", error: "Not reading", waiting: "Waiting",
};
// How many live readings must agree, and how closely, before a point may be saved.
// Our own choice (the datasheets give none), to be tuned on the real probes.
const STEADY_COUNT = 6;
const STEADY = { ph: () => 0.02, ec: (mean) => Math.max(Math.abs(mean) * 0.01, 0.01) };
const GIVE_UP_WAITING_S = 90;

const WIZARDS = {
  ph: {
    title: "Calibrate the pH probe",
    intro: [
      "You need pH 7.00, 4.00 and 10.00 buffers at about room temperature, a cup of clean water for rinsing, and about ten minutes.",
      "The 7.00 step replaces any earlier calibration, so the other two must be done again after it. You can stop after any step: one or two points are a valid, narrower calibration.",
    ],
    steps: [
      { point: "mid", label: "pH 7.00 buffer", ref: 7.0, lo: 6, hi: 8, todo: [
        "Rinse the probe in clean water and shake off the drops.",
        "Stand it in the pH 7.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
      { point: "low", label: "pH 4.00 buffer", ref: 4.0, lo: 1, hi: 6, todo: [
        "Rinse the probe in clean water and shake off the drops, so no 7.00 buffer is carried over.",
        "Stand it in the pH 4.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
      { point: "high", label: "pH 10.00 buffer", ref: 10.0, lo: 8, hi: 13, todo: [
        "Rinse the probe in clean water and shake off the drops.",
        "Stand it in the pH 10.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
    ],
    refHint: "Buffers shift a little with temperature. If yours isn't near 25 °C, use the value from the table on the bottle.",
    done: "Rinse the probe and put it back in the tank. Keep the tip wet: store it in its soaker bottle whenever it's out of the water.",
  },
  ec: {
    title: "Calibrate the conductivity probe",
    intro: [
      "You need the two calibration solutions, 12,880 and 80,000 µS/cm, at about room temperature, clean water, and a paper towel.",
      "There are three steps, and they only count together: dry, then the low solution, then the high one.",
    ],
    steps: [
      { point: "dry", label: "Dry, in air", todo: [
        "Take the probe out of the water and dry it completely, between the two plates too.",
        "Hold it in the air, touching nothing." ],
        hint: "The reading should sit at or near zero." },
      { point: "low", label: "12,880 µS/cm solution", ref: 12.88, lo: 0, hi: 200, micro: true, todo: [
        "Stand the probe in the 12,880 µS/cm solution with the sensing area fully under the surface.",
        "Tap it lightly to free any air bubbles caught between the plates." ],
        hint: "Before calibration the reading can be far from the value on the pouch. Wait for it to hold steady, not for it to be right. It won't change after this step either: the low point takes effect together with the high one." },
      { point: "high", label: "80,000 µS/cm solution", ref: 80.0, lo: 0, hi: 200, micro: true, todo: [
        "Rinse the probe in clean water and dry it.",
        "Stand it in the 80,000 µS/cm solution, fully covered, and tap out any bubbles." ],
        hint: "Wait for the reading to hold steady, not for it to be right." },
    ],
    refHint: "If the solution is more than 5 °C away from 25 °C, use the value from the table on its packaging.",
    done: "Rinse the probe and put it back in the tank.",
  },
};

const $ = (id) => document.getElementById(id);
function el(tag, props, ...kids) {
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
function sv(tag, attrs, text) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, v);
  if (text != null) node.textContent = text;
  return node;
}
// A different shape per status, so it never rests on colour alone.
function icon(status) {
  const svg = sv("svg", { viewBox: "0 0 16 16", "aria-hidden": "true", fill: "none", stroke: "currentColor",
    "stroke-width": "1.6", "stroke-linecap": "round", "stroke-linejoin": "round" });
  const shapes = {
    good: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M4.8 8.2l2.2 2.2l4.3-4.6"],
    suspect: ["M8 2L14.8 14H1.2z", "M8 6.5v3.5", "M8 12v.2"],
    stale: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M8 4.5V8l2.6 1.6"],
    error: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M5.6 5.6l4.8 4.8", "M10.4 5.6l-4.8 4.8"],
    waiting: ["M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13z", "M5 8h.1", "M8 8h.1", "M11 8h.1"],
  };
  for (const d of shapes[status] || shapes.waiting) svg.append(sv("path", { d }));
  return svg;
}

// A request the box doesn't answer in time counts as not reaching it. The
// box itself gives up waiting for the probes after 10 s and says so.
const TIMEOUT_S = 20;
function giveUpAfter(seconds) {
  if (typeof AbortSignal !== "undefined" && AbortSignal.timeout) return AbortSignal.timeout(seconds * 1000);
  const stop = new AbortController();
  setTimeout(() => stop.abort(), seconds * 1000);
  return stop.signal;
}
async function api(path, options, seconds) {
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
    throw { status: response.status, code: body && body.error,
      message: (body && body.message) || "The box gave an answer this page can't read (" + response.status + ")." };
  }
  return body;
}
const post = (path, body, seconds) => api(path, {
  method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body || {}),
}, seconds);

function fmt(sensor, value) {
  return value == null ? "–" : value.toFixed(meta(sensor).digits);
}
function ago(seconds) {
  if (seconds < 5) return "just now";
  if (seconds < 90) return Math.round(seconds) + " s ago";
  if (seconds < 5400) return Math.round(seconds / 60) + " min ago";
  if (seconds < 129600) return Math.round(seconds / 3600) + " h ago";
  return Math.round(seconds / 86400) + " days ago";
}
function span(seconds) {
  if (seconds < 90) return Math.max(1, Math.round(seconds)) + " s";
  if (seconds < 5400) return Math.round(seconds / 60) + " min";
  if (seconds < 129600) return Math.round(seconds / 3600) + " h";
  return Math.round(seconds / 86400) + " days";
}
function bytes(n) {
  if (n < 1024) return n + " B";
  if (n < 1048576) return (n / 1024).toFixed(0) + " kB";
  return (n / 1048576).toFixed(1) + " MB";
}
const day = (t) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short" });
const clock = (t) => new Date(t).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
const date = (t) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
const moment = (t) => date(t) + ", " + clock(t);

const TABS = ["readings", "calibration", "settings", "api"];
const state = { tab: "readings", range: "24h", cards: {}, readings: null, fetchedAt: 0, interval: 60, unitOf: {}, online: null,
  asking: false, askedAt: 0, trends: 0, health: null, calibration: null, webgl: false };

// ---- current readings ----------------------------------------------------

function card(sensor, unit) {
  const m = meta(sensor);
  const c = { sensor, unit, trend: null, live: [] };
  c.status = el("span", { class: "status" });
  c.num = el("span", { text: "–" });
  c.value = el("p", { class: "value" }, c.num, " ", el("span", { class: "of", text: unit }));
  c.src = el("span", { class: "src", text: m.circuit });
  c.note = el("p", { class: "note" });
  c.box = el("div", { class: "chart" });
  c.low = el("span"); c.avg = el("span"); c.high = el("span");
  c.readout = el("p", { class: "readout", "aria-live": "polite" });
  c.root = el("section", { class: "card reading", "aria-labelledby": "h-" + sensor },
    el("div", { class: "reading-head" }, el("h2", { id: "h-" + sensor, text: m.name }), c.src),
    el("div", { class: "reading-now" }, c.value, c.status),
    c.note, c.box, el("div", { class: "stats" }, c.low, c.avg, c.high), c.readout);
  $("cards").append(c.root);
  c.chart = new Chart(c.box, (text, plot) => {
    c.readout.textContent = c.failed || text;
    const has = plot.pts.length > 0;
    c.low.textContent = "min " + (has ? fmt(sensor, plot.low) : "–");
    c.avg.textContent = "avg " + (has ? fmt(sensor, plot.avg) : "–");
    c.high.textContent = "max " + (has ? fmt(sensor, plot.high) : "–");
  });
  drawChart(c);
  return c;
}

// What a reading is called now: it grows old here too, whether or not the box
// has said so yet, and while the box is out of reach the last values stay, marked as old.
function standing(r, age) {
  const own = (r.status === "good" || r.status === "suspect") && age > state.readings.stale_after_s ? "stale" : r.status;
  return { own, status: state.online === false && own !== "error" ? "stale" : own };
}

function showReadings() {
  const data = state.readings;
  if (!data) return;
  const waited = (performance.now() - state.fetchedAt) / 1000;
  const glance = [];
  let off = 0;
  for (const r of data.readings) {
    const c = state.cards[r.sensor] || (state.cards[r.sensor] = card(r.sensor, r.unit));
    const age = r.age_s == null ? null : r.age_s + waited;
    const { own, status } = standing(r, age);
    const live = status === "good" || status === "suspect";
    if (status !== "good") off++;
    c.status.className = "status s-" + status;
    c.status.replaceChildren(icon(status), STATUS[status] || status);
    c.num.textContent = fmt(r.sensor, r.value);
    c.value.classList.toggle("dim", !live);
    const read = age == null ? "" : "Read " + ago(age) + ".";
    let note = read;
    if (own === "error") note = "The probe isn't answering: " + r.error + ". " + (read && "Last value " + ago(age) + ".");
    else if (own === "stale") note = "No new reading for " + span(age) + ". " + "Showing the last one.";
    else if (own === "suspect") note = read + " The box doubts this one: the value is outside what the probe can measure, or the box's clock isn't set yet.";
    else if (own === "waiting") note = "Waiting for the first reading.";
    const cal = state.calibration && state.calibration.sensors.find((s) => s.sensor === r.sensor);
    c.note.replaceChildren(note, ...(cal && cal.points === 0 ? [el("a", { href: "#calibration", text: "Not calibrated" })] : []));
    if (c.isLive !== live) { c.isLive = live; drawChart(c); }
    glance.push(el("div", { class: live ? "" : "old" }, el("span", { text: meta(r.sensor).short }),
      el("span", { text: fmt(r.sensor, r.value) + (r.sensor === "ph" ? "" : " " + r.unit) })));
  }
  $("glance").replaceChildren(...glance);
  $("glance").hidden = glance.length === 0;
  const n = data.readings.length;
  $("summary").textContent = [n + (n === 1 ? " probe" : " probes"), "read every " + span(data.interval_s),
    state.online === false ? "out of reach" : off === 0 ? "all good" : off === n && n > 1 ? "none good" : off + " of " + n + " not good"].join(" · ");
}

// How often the readings are asked for, in seconds: as often as the box
// reads, within 2 to 10.
const period = () => Math.max(2, Math.min(10, state.interval));

async function loadReadings() {
  if (state.asking) return;
  state.asking = true;
  state.askedAt = performance.now();
  try {
    const data = await api("/api/readings", null, 10);
    state.readings = data;
    state.fetchedAt = performance.now();
    state.interval = data.interval_s;
    for (const r of data.readings) state.unitOf[r.sensor] = r.unit;
    $("ranges").hidden = false;
    const back = setOnline(true);
    showReadings();
    for (const r of data.readings) arrived(state.cards[r.sensor], r, Date.parse(data.now));
    if (back) { loadTrends(); loadCalibration(); loadHealth(); }
  } catch (e) {
    setOnline(false, e.message);
    showReadings();
  } finally {
    state.asking = false;
  }
}

// Returns whether the box has just come within reach (again).
function setOnline(online, why) {
  const back = online && state.online !== true;
  state.online = online;
  showUnit();
  $("banner").hidden = online;
  if (!online) $("banner").textContent = (why || "Can't reach the box.") + " Check that it has power and that you're on the same network. Trying again…";
  return back;
}

// The line at the foot of the sidebar: is the page live, and against what.
function showUnit() {
  const h = state.health, online = state.online;
  const tone = online === false ? "bad" : online == null ? "off" : h && h.status !== "ok" ? "warn" : "";
  const words = online === false ? "offline" : online == null ? "Connecting…"
    : (h ? "sensorsd " + h.version + " · " : "") + "live";
  $("conn").replaceChildren(el("span", { class: "dot " + tone }), el("span", { text: words }));
}

// ---- trends ----------------------------------------------------------------

// A reading the box has taken since the trend was loaded goes on the end of
// it, so the chart moves as the box reads. `now` is the box's clock.
function arrived(c, r, now) {
  if (!c) return;
  c.now = now;
  const t = r.ts == null || r.value == null ? null : Date.parse(r.ts);
  const newest = c.live.length ? c.live[c.live.length - 1].t : c.trend ? Date.parse(c.trend.to) - 1 : null;
  if (t != null && newest != null && t > newest) {
    c.live.push({ t, mean: r.value, min: r.value, max: r.value, count: 1, suspect: r.quality === "suspect" ? 1 : 0 });
  }
  drawChart(c);
}

function drawChart(c) {
  const range = c.range || RANGES.find((r) => r.key === state.range);
  const data = c.trend;
  let pts = [], to = c.now || Date.now(), gapMs = 0;
  if (data) {
    const half = data.bucket_s * 500;
    pts = data.buckets.map((b) => ({ t: Date.parse(b.start) + half, mean: b.mean, min: b.min, max: b.max, count: b.count, suspect: b.suspect }));
    // The newest bucket is still filling: a reading stands where it was taken, not mid-bucket.
    const end = Date.parse(data.to);
    for (const p of pts) if (p.t > end) p.t = end;
    pts = pts.concat(c.live);
    to = Math.max(end, c.now || 0);
    gapMs = Math.max(data.bucket_s, state.interval) * 2500;
  }
  c.chart.update({
    name: meta(c.sensor).name, unit: c.unit, range, from: to - spanOf(range), to, pts, gapMs, pending: !data,
    minSpan: meta(c.sensor).minSpan, live: !!c.isLive,
    series: getComputedStyle(c.box).getPropertyValue(c.isLive === false ? "--lp-fg-3" : meta(c.sensor).series).trim(),
    format: (v) => fmt(c.sensor, v), day, clock,
  });
}

async function loadTrends() {
  const range = RANGES.find((r) => r.key === state.range);
  // A reply that a newer request (another range, a refresh) has overtaken is dropped.
  const asked = ++state.trends;
  await Promise.all(Object.values(state.cards).map(async (c) => {
    try {
      const trend = await api("/api/history/" + c.sensor + "/buckets?last=" + range.key + "&buckets=" + range.buckets);
      if (asked !== state.trends) return;
      c.trend = trend;
      c.range = range;
      c.failed = "";
      const end = Date.parse(trend.to);
      c.live = c.live.filter((p) => p.t >= end);
      drawChart(c);
    } catch (e) {
      if (!e.network && asked === state.trends) { c.failed = "The trend couldn't be loaded: " + e.message; c.readout.textContent = c.failed; }
    }
  }));
}

function buildRanges() {
  const group = $("ranges");
  for (const r of RANGES) {
    group.append(el("button", { type: "button", "aria-pressed": String(r.key === state.range), text: r.label,
      "aria-label": "Show " + r.words, onclick: (event) => {
        state.range = r.key;
        for (const b of group.children) b.setAttribute("aria-pressed", String(b === event.currentTarget));
        loadTrends();
      } }));
  }
}

// ---- calibration state ---------------------------------------------------

function nudge(s) {
  if (s.error) return ["bad", "The box can't ask the circuit right now: " + s.error];
  if (s.points === 0) return ["act", "Not calibrated. Don't rely on these readings until it is."];
  if (s.slope && s.slope.health === "check") return ["act", "The probe's response is off. It may be ageing, or a buffer was contaminated: calibrate again with fresh buffers, and replace the probe if this stays."];
  if (s.sensor === "ph" && s.points < s.max_points) return ["", "Calibrated at " + s.points + " of 3 points: accurate near those, less so across the whole range."];
  if (s.sensor === "ec" && s.points < s.max_points) return ["", "Calibrated with a single solution: accurate near it, less so across the whole range."];
  if (s.last_calibrated == null) return ["", "Calibrated, but this box has no record of when. Calibrating again will start one."];
  if (s.recalibrate_after_days != null && s.age_days > s.recalibrate_after_days) return ["act", "Last calibrated over a year ago. It's time to calibrate again."];
  return ["", "Nothing to do."];
}

const rowline = (label, value, hint, soft) => el("div", { class: "rowline" },
  el("div", { class: "rowtext" }, label, hint ? el("p", { class: "hint", text: hint }) : null),
  el("div", { class: "rowval" + (soft ? " soft" : "") }, value));

function showCalibration(data) {
  state.calibration = data;
  const root = $("cal");
  root.replaceChildren();
  let act = false;
  for (const s of data.sensors) {
    const name = s.sensor === "ph" ? "pH probe" : "Conductivity probe";
    const rows = [];
    rows.push(rowline("Points stored", s.points == null ? "Unknown" : s.points + " of " + s.max_points));
    if (s.slope && s.slope.health) {
      const offset = s.slope.zero_mv == null ? "" : ", offset " + s.slope.zero_mv.toFixed(1) + " mV";
      rows.push(rowline("Probe response", s.slope.health === "good" ? "Good" : "Needs a look",
        "Acid side " + s.slope.acid_pct.toFixed(1) + " %, base side " + s.slope.base_pct.toFixed(1) + " %" + offset));
    }
    rows.push(rowline("Last calibrated", s.last_calibrated == null ? "No record" : date(s.last_calibrated),
      s.last_calibrated == null ? null : s.age_days === 0 ? "Today" : s.age_days + (s.age_days === 1 ? " day ago" : " days ago")));
    const [tone, words] = nudge(s);
    act = act || tone !== "";
    const open = el("button", { type: "button", class: "btn", text: "Calibrate…", "data-calibrate": s.sensor, onclick: () => openWizard(s.sensor, open) });
    const clear = el("button", { type: "button", class: "btn quiet", text: "Clear…", onclick: () => askClear(s.sensor, name, clear) });
    root.append(el("section", { class: "card panel", "aria-labelledby": "cal-" + s.sensor },
      el("div", { class: "panel-head" },
        el("div", null, el("h2", { id: "cal-" + s.sensor, text: name })), el("div", { class: "row" }, clear, open)),
      rows, el("p", { class: "nudge " + tone }, el("span", { class: "dot" }), el("span", { text: words }))));
  }
  if (data.sensors.length === 0) root.append(el("p", { class: "hint", text: "This box has no probe that is calibrated here." }));
  $("cal-dot").hidden = !act;
  $("cal-dot").className = "dot warn";
  showReadings();
}

async function loadCalibration() {
  try {
    showCalibration(await api("/api/calibration"));
  } catch (e) {
    if (!e.network) $("cal").replaceChildren(el("p", { class: "alert", text: "Calibration state couldn't be loaded: " + e.message }));
  }
}

// ---- settings: what the box says about itself --------------------------------

const PUBLISHER = {
  ok: ["", "Delivering"], backing_off: ["warn", "Retrying"], unauthorized: ["bad", "Token refused"],
  rejected: ["bad", "Turned down"], failed: ["bad", "Couldn't start"],
};

function panel(title, hint, ...rows) {
  return el("section", { class: "card panel" },
    el("div", { class: "panel-head" }, el("div", null, el("h2", { text: title }), hint ? el("p", { class: "hint", text: hint }) : null)), rows);
}
const flag = (tone, words) => el("span", { class: "status" }, el("span", { class: "dot " + tone }), words);

function showSettings() {
  const h = state.health;
  if (!h) return;
  const root = $("settings");
  $("settings-sub").textContent = location.host + " · sensorsd " + h.version;
  const reading = (sensor) => {
    const r = state.readings && state.readings.readings.find((r) => r.sensor === sensor);
    return r && r.value != null ? fmt(sensor, r.value) + " " + r.unit : "–";
  };
  const box = panel("Box", null,
    rowline("Status", flag(h.status === "ok" ? "" : "warn", h.status === "ok" ? "ok" : h.status), h.status === "ok" ? null : "A probe missed its last round, or the history can't be read."),
    rowline("Reads every", span(h.interval_s)),
    rowline("Running for", span(h.uptime_s)),
    rowline("Clock", h.clock_synchronized ? "Set from the network" : "Not set yet",
      h.clock_synchronized ? null : "Until the clock is set, times may be wrong and new readings are marked suspect."),
    rowline("Address", location.origin, "Where this page and the API are served.", true));
  const probes = panel("Probes", null, h.probes.map((p) => el("div", { class: "rowline" },
    el("div", { class: "rowtext" }, meta(p.sensor).probe,
      el("p", { class: "hint mono", text: meta(p.sensor).circuit + " · I²C 0x" + p.address.toString(16) }),
      p.error ? el("p", { class: "hint", text: p.error }) : null),
    el("div", { class: "rowval soft", text: reading(p.sensor) }),
    flag(p.ok ? "" : "bad", p.ok ? "ready" : "not reading"))));
  const hist = h.history;
  const history = hist.error
    ? panel("History", "Readings kept on the box.", rowline("State", flag("bad", "can't be read"), hist.error))
    : panel("History", "Readings kept on the box.",
      rowline("Readings kept", hist.rows.toLocaleString()),
      rowline("Oldest", hist.oldest ? moment(hist.oldest) : "–", null, true),
      rowline("Newest", hist.newest ? moment(hist.newest) : "–", null, true),
      rowline("Size", bytes(hist.size_bytes)));
  const publishers = panel("Publishers", "Where the box sends its readings. It reads and keeps history without any.",
    h.publishers.length === 0 ? rowline("None configured", "", "Readings stay on this box and its API.") : h.publishers.map((p) => {
      const [tone, words] = PUBLISHER[p.state] || ["off", p.state || "unknown"];
      const facts = [p.last_success ? "last delivered " + moment(p.last_success) : "nothing delivered yet"];
      if (p.lag != null) facts.push(p.lag + " waiting");
      for (const k of ["delivered", "refused", "dropped", "lost"]) if (p[k]) facts.push(p[k] + " " + k);
      return el("div", { class: "rowline" },
        el("div", { class: "rowtext" }, p.name || "publisher",
          el("p", { class: "hint", text: facts.join(" · ") }),
          p.last_error ? el("p", { class: "hint", text: "Last error: " + p.last_error }) : null,
          p.last_refusal ? el("p", { class: "hint", text: "Last refusal: " + p.last_refusal }) : null),
        p.kind ? el("span", { class: "pill", text: p.kind }) : null, flag(tone, words));
    }));
  const config = el("p", { class: "hint" }, "Nothing is changed from this page. The settings are in ",
    el("code", { class: "mono", text: "/etc/sensorsd/config.toml" }), " on the box, read when sensorsd starts.");
  root.replaceChildren(box, probes, history, publishers, config);
}

async function loadHealth() {
  try {
    state.health = await api("/api/health");
    for (const p of state.health.probes) {
      const c = state.cards[p.sensor];
      if (c) c.src.textContent = meta(p.sensor).circuit + " · 0x" + p.address.toString(16);
    }
    $("clock-note").hidden = state.health.clock_synchronized;
    $("host").textContent = location.host;
    showUnit();
    showSettings();
  } catch (e) { /* what it fills is a nicety */ }
}

// ---- the API, as it answers ------------------------------------------------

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

function showApi() {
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

function buildApi() {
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
function fillApiSensors() {
  const select = $("api-sensor");
  if (select.options.length || !state.readings) return;
  for (const r of state.readings.readings) select.append(el("option", { value: r.sensor, text: meta(r.sensor).short }));
  if (state.tab === "api") showApi();
}

// ---- clearing --------------------------------------------------------------

let clearing = null;
function askClear(sensor, name, opener) {
  clearing = { sensor, opener };
  $("confirm-title").textContent = "Clear the " + name.toLowerCase() + "'s calibration?";
  $("confirm-text").textContent = "The circuit forgets every stored point, and readings are uncalibrated until you calibrate again. This can't be undone.";
  $("confirm-msg").textContent = ""; $("confirm-msg").className = "";
  $("confirm-yes").disabled = false;
  $("confirm").showModal();
}
$("confirm-no").addEventListener("click", () => $("confirm").close());
$("confirm").addEventListener("close", () => { if (clearing && clearing.opener.isConnected) clearing.opener.focus(); });
$("confirm-yes").addEventListener("click", async () => {
  $("confirm-yes").disabled = true;
  try {
    await post("/api/calibration/" + clearing.sensor + "/clear");
    $("confirm").close();
    loadCalibration();
  } catch (e) {
    $("confirm-msg").className = "alert";
    $("confirm-msg").textContent = e.message;
    $("confirm-yes").disabled = false;
  }
});

// ---- the calibration wizard ----------------------------------------------

// `at`: -1 the introduction, 0.. a step, steps.length the end.
let wiz = null;
// Counts every change of step, across wizards, so a reading loop knows when it has been left behind.
let runs = 0;

function openWizard(sensor, opener) {
  wiz = { sensor, plan: WIZARDS[sensor], at: -1, samples: [], saved: [], opener, busy: false };
  showStep();
  $("wizard").showModal();
  $("wiz-title").focus();
}

function closeWizard() {
  if (!wiz) return;
  runs++;
  const { opener, sensor } = wiz;
  wiz = null;
  // The calibration cards are drawn again, so the button that opened this is a new one.
  loadCalibration().then(() => {
    const again = opener.isConnected ? opener : document.querySelector('[data-calibrate="' + sensor + '"]');
    if (again) again.focus();
  });
  loadReadings();
}
$("wiz-close").addEventListener("click", () => $("wizard").close());
// Not while a point is being saved: the box finishes the step either way, and the page should show how it went.
$("wizard").addEventListener("cancel", (event) => { if (wiz && wiz.busy) event.preventDefault(); });
$("wizard").addEventListener("close", closeWizard);
$("wiz-go").addEventListener("click", () => wiz && wiz.go && wiz.go());

function message(kind, text) {
  $("wiz-msg").className = kind;
  $("wiz-msg").textContent = text || "";
}

function showStep() {
  const { plan, at, sensor } = wiz;
  const body = $("wiz-body"), go = $("wiz-go");
  runs++;
  wiz.samples = [];
  wiz.missed = 0;
  wiz.liveError = null;
  body.replaceChildren();
  $("wiz-title").textContent = plan.title;
  go.disabled = false;

  if (at < 0) {
    $("wiz-sub").textContent = "Before you start";
    for (const text of plan.intro) body.append(el("p", { text, class: "gap" }));
    go.textContent = "Start";
    wiz.go = () => { wiz.at = 0; message(""); showStep(); };
    return;
  }
  if (at >= plan.steps.length || wiz.finished) {
    $("wiz-sub").textContent = "Finished";
    body.append(el("p", { class: "ok", text: "Saved: " + wiz.saved.join(", ") + "." }));
    body.append(el("p", { text: plan.done, class: "gap" }));
    go.textContent = "Done";
    wiz.go = () => $("wizard").close();
    return;
  }

  const step = plan.steps[at];
  const unit = state.unitOf[sensor] || "";
  $("wiz-sub").textContent = "Step " + (at + 1) + " of " + plan.steps.length + ": " + step.label;
  body.append(el("ol", null, step.todo.map((text) => el("li", { text }))));
  if (step.hint) body.append(el("p", { class: "hint", text: step.hint }));

  wiz.liveNum = el("span", { text: "–" });
  wiz.liveState = el("p", { class: "status s-waiting" });
  wiz.liveNote = el("p", { class: "hint" });
  body.append(el("div", { class: "live", role: "group", "aria-label": "Live reading" },
    el("p", { class: "label", text: "Live reading" }),
    el("p", { class: "value" }, wiz.liveNum, " ", el("span", { class: "of", text: unit })),
    wiz.liveState, wiz.liveNote));
  steady();

  wiz.input = null;
  if (step.ref != null) {
    const shown = step.micro ? String(Math.round(step.ref * 1000)) : step.ref.toFixed(2);
    wiz.input = el("input", { id: "wiz-ref", type: "number", inputmode: "decimal", step: step.micro ? "1" : "0.01", value: shown, "aria-describedby": "wiz-ref-hint" });
    body.append(el("div", { class: "field" },
      el("label", { for: "wiz-ref", text: step.micro ? "Solution value, µS/cm" : "Buffer value, pH" }), wiz.input,
      el("p", { id: "wiz-ref-hint", class: "hint", text: plan.refHint })));
  }
  if (wiz.saved.length && sensor === "ph") {
    body.append(el("p", null, el("button", { type: "button", class: "btn quiet", text: "Finish with " + wiz.saved.length + (wiz.saved.length === 1 ? " point" : " points"),
      onclick: () => { wiz.finished = true; message(""); showStep(); } })));
  }
  go.textContent = "Save this point";
  go.disabled = true;
  wiz.go = save;
  wiz.since = performance.now();
  poll(runs);
}

// Whether the last readings agree closely enough to calibrate on.
function steady() {
  const s = wiz.samples, need = STEADY_COUNT;
  const set = (status, words, note) => {
    wiz.liveState.className = "status s-" + status;
    wiz.liveState.replaceChildren(icon(status), words);
    wiz.liveNote.textContent = note;
  };
  let ok = false, dead = false;
  if (wiz.liveError) set("error", "Not reading", wiz.liveError);
  else if (s.length < need) set("waiting", "Settling", "Watching the reading: " + s.length + " of " + need + " so far.");
  else {
    const recent = s.slice(-need), mean = recent.reduce((a, b) => a + b, 0) / need;
    const spread = Math.max(...recent) - Math.min(...recent);
    // Zero is right in air and nowhere else: in a solution it means the probe isn't measuring it.
    dead = wiz.sensor === "ec" && wiz.plan.steps[wiz.at].ref != null && mean <= 0;
    ok = !dead && spread <= STEADY[wiz.sensor](mean);
    if (dead) set("error", "No signal", "The probe reads zero, so it isn't measuring the solution. Check that it's plugged in, that the sensing area is under the surface, and that no air is caught between the plates.");
    else if (ok) set("good", "Steady", "The last " + need + " readings agree. You can save this point.");
    else set("waiting", "Settling", "Still moving (the last " + need + " readings differ by " + fmt(wiz.sensor, spread) + "). Give it a moment.");
  }
  const waited = (performance.now() - (wiz.since || performance.now())) / 1000;
  const go = $("wiz-go");
  if (wiz.busy) return;
  if (ok) { go.disabled = false; go.textContent = "Save this point"; }
  else if (!wiz.liveError && !dead && s.length >= need && waited > GIVE_UP_WAITING_S) {
    // A person can see what the page can't; after a fair wait the choice is theirs.
    go.disabled = false; go.textContent = "Save anyway";
    wiz.liveNote.textContent += " If it won't settle, stir, check for bubbles, and look at the probe; you can save anyway, but a point saved on a moving reading drifts.";
  } else { go.disabled = true; go.textContent = "Save this point"; }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Keep asking for fresh readings while this step is showing. One request at
// a time; `wiz.reading` lets a save wait for the one in flight.
async function poll(run) {
  while (wiz && runs === run) {
    let pause = 600;
    wiz.reading = post("/api/readings/" + wiz.sensor + "/read").then((r) => ({ r }), (e) => ({ e }));
    const { r, e } = await wiz.reading;
    if (!wiz || runs !== run) return;
    if (r) {
      wiz.liveError = null;
      wiz.missed = 0;
      wiz.samples.push(r.value);
      wiz.liveNum.textContent = fmt(wiz.sensor, r.value);
    } else if (e.code !== "busy") {
      wiz.liveError = e.message;
      wiz.samples = [];
      pause = 3000;
    } else if (++wiz.missed >= 2) {
      // Twice in a row without a turn at the probe: what was seen before is too old to call steady.
      wiz.samples = [];
    }
    steady();
    await sleep(pause);
    while (wiz && runs === run && wiz.busy) await sleep(200);
  }
}

async function save() {
  // This wizard and its sensor, held from here on: by the time the reading in
  // flight returns, `wiz` may be another probe's.
  const mine = wiz, sensor = mine.sensor, step = mine.plan.steps[mine.at], go = $("wiz-go"), run = runs;
  let body = {};
  if (mine.input) {
    const typed = Number(mine.input.value);
    const value = step.micro ? typed / 1000 : typed;
    // As the box checks it: a pH buffer may sit on either bound, a conductivity must be above zero.
    const low = step.micro ? value <= step.lo : value < step.lo;
    if (mine.input.value.trim() === "" || !Number.isFinite(value) || low || value > step.hi) {
      message("alert", step.micro ? "Enter the solution's value in µS/cm, as printed on it (for example 12880)."
        : "Enter the buffer's pH, between " + step.lo + " and " + step.hi + ".");
      mine.input.focus();
      return;
    }
    body = { reference: value };
  }
  const current = () => wiz === mine && runs === run;
  mine.busy = true;
  go.disabled = true; go.textContent = "Saving…";
  $("wiz-close").disabled = true;
  message("");
  try {
    await mine.reading;
    if (!current()) return;
    const result = await post("/api/calibration/" + sensor + "/" + step.point, body, 40);
    if (!current()) return;
    mine.busy = false;
    mine.saved.push(step.label);
    mine.at++;
    showStep();
    message("ok", "Saved: " + step.label + "." + (result.warnings.length ? " " + result.warnings.join(" ") : ""));
    $("wiz-title").focus();
  } catch (e) {
    if (!current()) return;
    mine.busy = false;
    message("alert", e.message);
    steady();
  } finally {
    mine.busy = false;
    $("wiz-close").disabled = false;
  }
}

// ---- tabs --------------------------------------------------------------------

function showTab() {
  const asked = location.hash.slice(1);
  const tab = state.tab = TABS.includes(asked) ? asked : "readings";
  for (const name of TABS) $("tab-" + name).hidden = name !== tab;
  for (const link of document.querySelectorAll("[data-tab]")) {
    if (link.dataset.tab === tab) link.setAttribute("aria-current", "page"); else link.removeAttribute("aria-current");
  }
  document.title = (tab === "readings" ? "" : $(tab === "calibration" ? "cal-title" : tab + "-title").textContent + " · ") + "Water sensors";
  if (!state.online) return;
  if (tab === "calibration") loadCalibration();
  if (tab === "settings") loadHealth();
  if (tab === "api") showApi();
}

// ---- go --------------------------------------------------------------------

async function go() {
  buildRanges();
  buildApi();
  $("host").textContent = location.host;
  showTab();
  window.addEventListener("hashchange", showTab);
  state.webgl = await loadThree();
  if (!state.webgl) {
    $("gl-note").textContent = "This browser has no WebGL, so the charts are drawn plainly. They show the same readings.";
    $("gl-note").hidden = false;
  }
  await loadReadings();
  fillApiSensors();
  const seen = () => !document.hidden;
  setInterval(() => { if (seen() && performance.now() - state.askedAt >= period() * 1000 - 100) loadReadings().then(fillApiSensors); }, 1000);
  setInterval(() => {
    if (!seen() || !state.online) return;
    showReadings();
    if (state.tab !== "api") return;
    const every = ENDPOINTS.find((e) => e.key === view.key).every();
    if (!view.paused && performance.now() - view.at >= every * 1000 - 100) loadApi();
    showApiStatus();
  }, 1000);
  setInterval(() => { if (seen() && state.online && state.tab === "settings") loadHealth(); }, 10000);
  setInterval(() => { if (seen() && state.online) { loadTrends(); loadHealth(); } }, 300000);
  document.addEventListener("visibilitychange", () => { if (seen()) { loadReadings(); if (state.online) loadTrends(); } });
  // The charts take their colours from the page's, which follow the system's light or dark.
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => Object.values(state.cards).forEach(drawChart));
}
go();
