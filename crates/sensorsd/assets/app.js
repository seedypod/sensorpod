// The page for the box's own API: readings and live charts, calibration,
// what the box says about itself, and the API's answers as they come.
// No build step, nothing loaded from anywhere but this box.

import { Chart, loadThree } from "./charts.js";
import { $, el, icon, api, meta, fmt, ago, span, day, clock, TABS, state, period, on } from "./util.js";
import { loadCalibration } from "./calibrate.js";
import { showSettings } from "./settings.js";
import { buildApi, showApi, fillApiSensors, tickApi } from "./api.js";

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
  on("calibration", showReadings);
  on("recalibrated", loadReadings);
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
    tickApi();
  }, 1000);
  setInterval(() => { if (seen() && state.online && state.tab === "settings") loadHealth(); }, 10000);
  setInterval(() => { if (seen() && state.online) { loadTrends(); loadHealth(); } }, 300000);
  document.addEventListener("visibilitychange", () => { if (seen()) { loadReadings(); if (state.online) loadTrends(); } });
  // The charts take their colours from the page's, which follow the system's light or dark.
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => Object.values(state.cards).forEach(drawChart));
}
go();
