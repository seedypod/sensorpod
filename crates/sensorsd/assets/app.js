// The page for the box's own API: a verdict on the water with live charts,
// calibration, what the box says about itself, and the API's answers as they come.
// No build step, nothing loaded from anywhere but this box.

import { Chart, loadThree } from "./chart.js";
import { $, el, sv, icon, api, post, meta, fmt, ago, span, day, clock, clockS, why, TABS, LIMITS, state, on } from "./util.js";
import { loadCalibration } from "./calibrate.js";
import { showSettings, buildSettings, leaveSettings } from "./settings.js";
import { loadUpdate, updating, watching } from "./update.js";
import { buildApi, showApi, fillApiSensors, tickApi } from "./api.js";

const RANGES = [
  { key: "1h", label: "1h", words: "the last hour", buckets: 240 },
  { key: "6h", label: "6h", words: "the last 6 hours", buckets: 360 },
  { key: "24h", label: "24h", words: "the last 24 hours", buckets: 288 },
  { key: "7d", label: "7d", words: "the last 7 days", buckets: 336, dated: true },
  { key: "30d", label: "30d", words: "the last 30 days", buckets: 360, dated: true },
];
const SPAN_MS = { h: 3600e3, d: 86400e3 };
const spanOf = (range) => parseInt(range.key, 10) * SPAN_MS[range.key.slice(-1)];
const HOUR = 3600e3;
// Zooming in stops at this much time, and a zoomed stretch with more readings than a chart draws comes as this many buckets.
const ZOOM_MIN_MS = 2 * 60e3, ZOOM_BUCKETS = 300;
// The stretches each card gives its change over, side by side as `uptime` gives its load averages. Each compares
// two averages of CHANGE_EVERY_MIN minutes, so one noisy reading moves none of them.
const CHANGES = [["1h", HOUR, "the last hour"], ["6h", 6 * HOUR, "6 hours"], ["24h", 24 * HOUR, "24 hours"], ["7d", 168 * HOUR, "7 days"]];
// One bucket more than the longest stretch, so the newest has its counterpart that long before.
const CHANGE_EVERY_MIN = 15, CHANGE_BUCKETS = (168 * 60) / CHANGE_EVERY_MIN + 1, CHANGE_LAST = CHANGE_BUCKETS * CHANGE_EVERY_MIN + "m";

// Rebuild what a node holds only when what it says has changed, so a link in it keeps
// its focus and a screen reader isn't told the same thing every second.
function once(node, said, build) {
  if (node.dataset.said === said) return;
  node.dataset.said = said;
  node.replaceChildren(...build());
}

// ---- where each probe stands -------------------------------------------------

// The box decides a reading's status; the page only lets it grow old between
// two answers, and puts the box's own facts in the order the verdict reads them.
function standing(r) {
  if (state.online === false) return "lost";
  if (r.status === "error" || r.status === "waiting") return r.status;
  if (r.status === "stale" || ageOf(r) > state.readings.stale_after_s) return "stale";
  if (r.calibrated === false) return "uncal";
  if (r.status === "suspect") return "suspect";
  if (r.position && r.position !== "within") return "off";
  return "good";
}
const ageOf = (r) => (r.age_s == null ? null : r.age_s + (performance.now() - state.fetchedAt) / 1000);

// The chip on a card: an icon and a word, never colour alone.
const CHIP = {
  good: ["good", "good", () => "Good"],
  off: ["warn", "suspect", (r) => (r.position === "above" ? "Above target" : "Below target")],
  suspect: ["warn", "suspect", () => "Doubted"],
  uncal: ["warn", "suspect", () => "Not calibrated"],
  stale: ["warn", "stale", () => "Stale"],
  error: ["bad", "error", () => "Not answering"],
  waiting: ["quiet", "waiting", () => "Waiting"],
  lost: ["quiet", "lost", () => "No contact"],
};

const range2 = (t) => String(t.low) + " to " + String(t.high);
const valued = (r) => fmt(r.sensor, r.value) + (r.sensor === "ph" ? "" : " " + r.unit);
// A figure inside the verdict's sentence, set apart as a chip: marked here, drawn by `chips`.
// `off` is for a value outside its target, and a pH carries its side of neutral.
const chip = (text, off, tone) => "\u0001" + (off ? "off " : "") + (tone || "") + "\u0002" + text + "\u0003";
const chips = (text) => text.split(/(\u0001[^\u0003]*\u0003)/).map((part) => {
  if (part[0] !== "\u0001") return part;
  const [cls, words] = part.slice(1, -1).split("\u0002");
  return el("span", { class: ("figure mono " + cls).trim(), text: words });
});
// Acid, neutral or base, in the colours of the 4, 7 and 10 calibration solutions: red, yellow, blue.
const phTone = (value) => (value == null ? "" : value < 6 ? "acid" : value > 8 ? "base" : "neutral");
// A reading as a chip, coloured when it is a pH.
const valueChip = (r, off) => chip(valued(r), off, r.sensor === "ph" ? phTone(r.value) : "");
// The numbers in a line of the box's advice, as chips: the range to get within, and how long to wait.
const figures = (text) => text.replace(/(\d+(?:\.\d+)? to \d+(?:\.\d+)?(?: mS\/cm| minutes)?)/g, (found) => chip(found));

// What a probe that isn't the headline gets said about it.
function aside(r, s) {
  const m = meta(r.sensor);
  return {
    good: m.short + " is " + valueChip(r) + ", inside its target",
    off: m.short + " is " + r.position + " target at " + valueChip(r, true),
    suspect: "the " + m.short + " reading is doubted",
    uncal: "the " + m.probe.toLowerCase() + " isn't calibrated",
    stale: "the " + m.short + " reading is stale",
    error: "the " + m.probe.toLowerCase() + " isn't answering",
    waiting: "there is no " + m.short + " reading yet",
  }[s];
}
// "pH" keeps its small p, even at the start of a sentence.
const sentence = (text) => (text.startsWith("pH") ? text : text.charAt(0).toUpperCase() + text.slice(1)) + ".";

// The verdict in two words, for the sidebar and the phone's tab.
const SHORT = { error: "Not answering", stale: "Stale", uncal: "Not calibrated", suspect: "Doubted" };

// One line on the water: the first rule that matches wins and names its probe;
// the rest of the sentence reports the others.
function verdict() {
  const data = state.readings;
  if (state.online === false) {
    // sensorsd restarts in the middle of an update; that silence is expected.
    if (updating()) return { tone: "quiet", icon: "waiting", short: "Restarting", title: "The box is restarting to finish an update", more: "This page carries on by itself when it answers." };
    const last = state.answeredAt ? "The last answer was at " + clock(state.answeredAt) + ", " + ago((Date.now() - state.answeredAt) / 1000) + ". " : "";
    return { tone: "quiet", icon: "lost", short: "No contact", title: "Lost contact with the box", more: last + "Trying again every " + LIMITS.retryLostS + " seconds." };
  }
  if (!data) return { tone: "quiet", icon: "waiting", short: "Waiting", title: "Waiting for the box…", more: "" };
  const all = data.readings.map((r) => ({ r, s: standing(r) }));
  const both = (hit) => hit.length > 1 && hit.length === all.length;
  const names = (hit, form) => hit.map(({ r }) => form(meta(r.sensor))).join(" and ");
  const rest = (hit) => all.filter((one) => !hit.includes(one)).map(({ r, s }) => sentence(aside(r, s))).join(" ");
  // "above" or "below" when every probe is off the same way.
  const side = (hit) => (hit.every(({ r }) => r.position === hit[0].r.position) ? hit[0].r.position : "off");
  // A probe's trend as the verdict says it.
  const heading = (c) => (c && trendOf(c)) || { words: "" };
  // A calibration in the hour is named with when it ended: when the last of the probes was done.
  const ended = (trends) => { const at = Math.max(0, ...trends.map((t) => t.ended || 0)); return at ? " ended at " + clock(at) : ""; };
  const rules = [
    ["error", "bad", "cross", (hit) => (both(hit) ? (hit.length === 2 ? "Neither probe is answering" : "None of the probes is answering")
      : "The " + names(hit, (m) => m.short) + (hit.length > 1 ? " probes aren't" : " probe isn't") + " answering"),
      (hit) => "The box says: " + hit[0].r.error + "."],
    ["stale", "warn", "suspect", null, (hit) => (hit.length > 1 ? "Their last readings are" : "Its last reading is") + " " + span(ageOf(hit[0].r)) + " old."],
    ["uncal", "warn", "suspect", null, (hit) => (hit.length > 1 ? "They haven't" : "It hasn't") + " been calibrated, so the value could be anything.", true],
    ["suspect", "warn", "suspect", null, (hit) => "The box doubts the last reading because " + why(hit[0].r.flag) + "."],
    ["off", "warn", "suspect", (hit) => (both(hit) ? "Both probes are " + side(hit) + " target" : hit.length > 1 ? names(hit, (m) => m.short) + " are " + side(hit) + " target"
      : meta(hit[0].r.sensor).short + " is " + hit[0].r.position + " target"),
      // Each value against its target, then the trend: once, when the probes share it.
      (hit) => {
        const said = hit.map(({ r }) => [meta(r.sensor).short + " " + valueChip(r, true) + " against " + chip(range2(r.target)), heading(state.cards[r.sensor])]);
        if (said.every(([, trend]) => trend.words === said[0][1].words)) {
          return sentence(said.slice(0, -1).map(([text]) => text).join(", ") + (said.length > 1 ? ", and " : "") + said[said.length - 1][0])
            + (said[0][1].words ? " " + rich(said[0][1]) + ended(said.map(([, trend]) => trend)) + "." : "");
        }
        return said.map(([text, trend]) => sentence(text + (trend.words ? ", " + rich(trend, true) + ended([trend]) : ""))).join(" ");
      }],
  ];
  // Water has just gone in and is still mixing: where the readings sit against their targets
  // says nothing yet, so nobody is sent to adjust the tank. A reading the page can't vouch for still comes first.
  const mixing = data.top_off && data.top_off.state === "settling" ? data.top_off : null;
  for (const [rule, tone, sign, title, more, calibrate] of rules) {
    const hit = all.filter((one) => one.s === rule);
    if (!hit.length || (mixing && rule === "off")) continue;
    const who = both(hit) ? (hit.length === 2 ? "either probe" : "any of the probes") : "the " + names(hit, (m) => m.short);
    const short = rule === "off" ? (side(hit) === "off" ? "Off target" : side(hit) === "above" ? "Above target" : "Below target") : SHORT[rule];
    return { tone, icon: sign, short, title: title ? title(hit) : "Can't vouch for " + who, more: (more(hit) + " " + rest(hit)).trim(), calibrate };
  }
  if (all.every((one) => one.s === "waiting")) return { tone: "quiet", icon: "waiting", short: "Waiting", title: "Waiting for the first reading", more: "" };
  if (mixing) {
    const now = all.filter((one) => one.s === "good" || one.s === "off").map(({ r, s }) => meta(r.sensor).short + " " + valueChip(r, s === "off")).join(" · ");
    return { tone: "quiet", icon: "waiting", short: "Settling", title: "Top-off detected, waiting for it to settle",
      more: "EC fell from " + chip(fmt("ec", mixing.before.ec) + " mS/cm") + " at " + clock(Date.parse(mixing.at)) + ", so water went in." + (now ? " Now " + now + ", still mixing." : "") + " Wait for it to settle before adjusting anything." };
  }
  return { tone: "good", icon: "check", short: "In target", title: "The water is fine",
    more: all.filter((one) => one.s === "good").map(({ r }) => meta(r.sensor).short + " " + valueChip(r)).join(" · ") + (all.length > 1 ? ", all inside target." : ", inside its target.") };
}

// Rewritten only when it changes, so a screen reader hears a change once and not every minute.
function showVerdict() {
  const v = verdict(), box = $("verdict-box");
  if ($("verdict").textContent !== v.title) {
    $("verdict").textContent = v.title;
    box.className = "verdict v-" + v.tone;
    $("verdict-icon").replaceChildren(icon(v.icon));
  }
  once($("verdict-more"), v.more + (v.calibrate ? "+" : ""), () => [...chips(v.more), ...(v.calibrate ? [" ", el("a", { href: "#calibration", text: "Calibrate" })] : [])]);
  // What to do next, in the box's own words and order. A settling top-off has said its one thing already.
  const data = state.readings, todo = data && state.online !== false && v.short !== "Settling" ? data.advice || [] : [];
  once($("advice"), todo.map((a) => a.text).join("|"), () => todo.map((a) => el("li", null, chips(figures(a.text)))));
  $("advice").hidden = todo.length === 0;
  return v;
}

// The same verdict on every view: a block in the sidebar, and on a phone a dot on the Readings tab.
function showOutside(v, rows) {
  const dot = { good: "", warn: " warn", bad: " bad", quiet: " off" }[v.tone];
  once($("glance"), v.tone + v.icon + v.short + rows.map((row) => row.map((part) => (part && part.way ? part.way + part.tone : part)).join()).join(), () => [
    el("span", { class: "glance-verdict s-" + v.tone }, icon(v.icon), v.short),
    ...rows.map(([cls, name, value, going, sensor, tone]) => {
      const arrow = going ? icon(going.way) : null;
      if (arrow) arrow.classList.add("trend-icon", going.tone);
      return el("span", { class: "glance-row " + cls }, el("span", null, icon(sensor), name), el("span", { class: tone ? "ph-" + tone : "", text: value }), arrow);
    })]);
  $("glance").setAttribute("aria-label", v.title + ". " + rows.map(([, name, value, going]) => name + " " + value + (going ? ", " + (going.way === "steady" ? "steady" : "going " + going.way) : "")).join(". ") + ".");
  $("glance").hidden = rows.length === 0;
  $("tab-dot").className = "dot" + dot;
  $("tab-dot").hidden = !state.readings && state.online !== false;
  $("tab-dot-words").textContent = ": " + v.title;
}

// ---- trend ---------------------------------------------------------------------

// A trend's words with its amount as a chip, for the verdict; `inside` is mid-sentence.
function rich(trend, inside) {
  const words = inside ? trend.words.toLowerCase() : trend.words;
  return trend.amount ? words.replace(trend.amount, chip(trend.amount)) : words;
}
// Which arrow, and what colour: green when the reading is heading back to its target, amber
// when it is leaving it or already outside and going further, and plain otherwise.
function heading2(trend, r) {
  const way = trend.change > 0 ? "up" : trend.change < 0 ? "down" : "steady";
  const back = (r.position === "above" && way === "down") || (r.position === "below" && way === "up");
  const away = (r.position === "above" && way === "up") || (r.position === "below" && way === "down");
  return { way, tone: back ? "t-good" : away ? "t-warn" : "t-plain" };
}
function trendIcon(trend, r) {
  const { way, tone } = heading2(trend, r);
  const svg = icon(way);
  svg.classList.add("trend-icon", tone);
  return svg;
}

// The newest reading against the one an hour before it, from the hour the page
// holds. Nothing until the box has a quarter of an hour of readings.
function trendOf(c) {
  const newest = c.hour[c.hour.length - 1];
  if (!newest) return null;
  // A calibration inside the hour: what was read before it is on another scale, so the
  // trend starts where it ended and reads "steady" until there is enough since to say otherwise.
  if (c.calEnd && newest.t > c.calEnd && newest.t - c.calEnd < HOUR) {
    const first = c.hour.find((p) => p.t > c.calEnd), change = newest.v - first.v;
    const settled = newest.t - first.t >= LIMITS.trendAfterMin * 60e3 && Math.abs(change) >= (LIMITS.trend[c.sensor] || 0);
    if (!settled) return { change: 0, words: "Steady since calibration", ended: c.calEnd };
    return { change, amount: fmt(c.sensor, Math.abs(change)), words: (change > 0 ? "Up " : "Down ") + fmt(c.sensor, Math.abs(change)) + " since calibration", ended: c.calEnd };
  }
  // A top-off is a step, not a drift: nothing is said across it. While the water mixes the
  // trend is that it is settling, and afterwards it counts from where it settled.
  const topOff = state.readings && state.readings.top_off;
  if (topOff && c.sensor !== "water_temp") {
    if (topOff.state === "settling") return { change: 0, words: "Settling after a top-off" };
    const rested = Date.parse(topOff.settled_at);
    if (newest.t >= rested && newest.t - rested < HOUR) {
      const first = c.hour.find((p) => p.t >= rested) || newest, change = newest.v - first.v;
      const moved = newest.t - first.t >= LIMITS.trendAfterMin * 60e3 && Math.abs(change) >= (LIMITS.trend[c.sensor] || 0);
      if (!moved) return { change: 0, words: "Steady since the top-off" };
      return { change, amount: fmt(c.sensor, Math.abs(change)), words: (change > 0 ? "Up " : "Down ") + fmt(c.sensor, Math.abs(change)) + " since the top-off" };
    }
  }
  const want = newest.t - HOUR;
  let then = null;
  for (const p of c.hour) {
    if (newest.t - p.t < LIMITS.trendAfterMin * 60e3) break;
    if (!then || Math.abs(p.t - want) < Math.abs(then.t - want)) then = p;
  }
  if (!then) return null;
  const change = newest.v - then.v, minutes = Math.round((newest.t - then.t) / 60e3);
  const over = minutes >= 55 ? "the last hour" : "the last " + minutes + " min";
  if (Math.abs(change) < (LIMITS.trend[c.sensor] || 0)) return { change: 0, words: "Steady over " + over };
  return { change, amount: fmt(c.sensor, Math.abs(change)), words: (change > 0 ? "Up " : "Down ") + fmt(c.sensor, Math.abs(change)) + " over " + over };
}

// How far the reading has moved over each of CHANGES: the newest quarter of an hour of good readings against
// the same quarter that long before. A stretch the box has no readings from the start of is left out, and one
// with a calibration in it says so: what was read before it is on another scale.
function changesOf(c) {
  const long = c.long;
  if (!long) return [];
  const newest = long.buckets[long.buckets.length - 1];
  if (!newest || long.to - newest.t > long.width * 3) return [];
  const out = [];
  for (const [label, ms, words] of CHANGES) {
    const then = long.buckets.find((b) => Math.abs(b.t - (newest.t - ms)) < long.width / 2);
    if (long.calibrated.some((t) => t > newest.t - ms)) out.push({ label, words, change: null });
    else if (then) out.push({ label, words, change: newest.v - then.v });
  }
  return out;
}
function showChanges(c) {
  const list = changesOf(c), signed = (v) => (v > 0 ? "+" : v < 0 ? "\u2212" : "") + fmt(c.sensor, Math.abs(v));
  const shown = list.map((x) => ({ ...x, text: x.change == null ? "\u2013" : fmt(c.sensor, Math.abs(x.change)) === fmt(c.sensor, 0) ? fmt(c.sensor, 0) : signed(x.change) }));
  once(c.changes, shown.map((x) => x.label + x.text).join(), () => (shown.length ? [el("span", { class: "over", text: "Change" }),
    ...shown.map((x) => el("span", { class: x.change == null ? "none" : "", title: x.change == null ? "Calibrated within " + x.words + ", so there is nothing to compare with" : "Over " + x.words },
      el("span", { class: "over", text: x.label + " " }), x.text))] : []));
  c.changes.setAttribute("aria-label", shown.length ? "Change " + shown.map((x) => "over " + x.words + ": " + (x.change == null ? "calibrated since" :
    x.text === fmt(c.sensor, 0) ? "none" : (x.change > 0 ? "up " : "down ") + fmt(c.sensor, Math.abs(x.change)))).join("; ") : "");
}

// ---- current readings ----------------------------------------------------

function card(sensor, unit) {
  const m = meta(sensor);
  const c = { sensor, unit, series: null, live: [], hour: [], state: null };
  c.status = el("span", { class: "status" });
  c.num = el("span", { text: "–" });
  c.value = el("p", { class: "value" }, c.num, " ", el("span", { class: "of", text: unit }));
  c.src = el("span", { class: "src", text: m.circuit });
  c.trend = el("span");
  c.target = el("span");
  c.changes = el("p", { class: "changes", title: "The average of the newest " + CHANGE_EVERY_MIN + " minutes of good readings against the same " + CHANGE_EVERY_MIN + " minutes that long ago" });
  c.note = el("p", { class: "note" });
  c.box = el("div", { class: "chart" });
  c.since = el("p", { class: "since" });
  c.low = el("dd", { text: "–" }); c.avg = el("dd", { text: "–" }); c.high = el("dd", { text: "–" });
  c.readout = el("p", { class: "readout", "aria-live": "polite" });
  c.root = el("section", { class: "card reading", "aria-labelledby": "h-" + sensor, "data-sensor": sensor },
    el("div", { class: "reading-head" }, el("h2", { id: "h-" + sensor, text: m.name }), c.src),
    el("div", { class: "reading-now" }, c.value, c.status),
    el("p", { class: "facts" }, c.trend, c.target),
    c.changes, c.note, c.box,
    el("div", { class: "figures" },
      el("dl", { class: "stats" }, el("div", null, el("dt", { text: "min" }), c.low), el("div", null, el("dt", { text: "avg" }), c.avg), el("div", null, el("dt", { text: "max" }), c.high)),
      c.since),
    c.readout);
  $("cards").append(c.root);
  c.chart = new Chart(c.box, (text, plot) => {
    c.readout.textContent = c.failed || text;
    const s = plot.stats;
    c.low.textContent = s ? fmt(sensor, s.low) : "–";
    c.avg.textContent = s ? fmt(sensor, s.avg) : "–";
    c.high.textContent = s ? fmt(sensor, s.high) : "–";
    c.facts = plot.facts;
    c.dated = !!(c.range && c.range.dated);
    showSince(c);
    showLegend();
  }, zoomTo);
  drawChart(c, true);
  return c;
}

// Beside the figures: what they leave out, and how old the calibration is.
function showSince(c) {
  const f = c.facts, said = [];
  if (f && f.calibrations) said.push(f.since ? "Since " + (c.dated ? day(f.since) + ", " : "") + clock(f.since) + ", calibration left out" : "Calibration left out");
  else if (f && f.doubts) said.push("Doubted readings left out");
  const held = state.calibration && state.calibration.sensors.find((s) => s.sensor === c.sensor);
  if (held && held.last_calibrated) said.push("calibrated " + ago((Date.now() - Date.parse(held.last_calibrated)) / 1000));
  const words = said.join(" · ");
  if (c.since.textContent !== words) c.since.textContent = words.charAt(0).toUpperCase() + words.slice(1);
}

// One legend under the charts, of what they are showing just now.
function showLegend() {
  const cards = Object.values(state.cards), any = (test) => cards.some(test);
  const swatch = (w, ...shapes) => { const svg = sv("svg", { viewBox: "0 0 " + w + " 16", width: w, height: 16, "aria-hidden": "true" }); svg.append(...shapes); return svg; };
  const light = any((c) => (c.events || []).some((e) => e.kind === "light")), pump = any((c) => (c.events || []).some((e) => e.kind === "pump"));
  const items = [
    [any((c) => c.facts && c.facts.calibrations), "Calibrating: readings are off the line, off the scale and out of the figures",
      () => swatch(16, sv("rect", { class: "l-span", x: 1, y: 2, width: 14, height: 12 }), sv("path", { class: "l-edge", d: "M1 2v12M15 2v12" }))],
    [any((c) => c.facts && c.facts.beyond), "Read above or below the axis",
      () => swatch(26, sv("path", { class: "l-doubt", d: "M6 4l4.5 7h-9z" }), sv("path", { class: "l-doubt", d: "M20 12l4.5-7h-9z" }))],
    [any((c) => c.facts && c.facts.doubts && !c.facts.calibrations), "A reading the box doubts", () => swatch(12, sv("circle", { class: "l-doubt", cx: 6, cy: 8, r: 3.5 }))],
    [any((c) => c.facts && c.facts.gaps), "No data", () => swatch(16, sv("path", { class: "l-gap", d: "M2 11V6M14 11V6M2 8.5h12" }))],
    [light || pump, [light && "light on", pump && "pump running"].filter(Boolean).join(", "),
      () => swatch(light && pump ? 34 : 16, ...(light ? [sv("rect", { class: "l-light", x: 0, y: 6, width: 16, height: 4, rx: 2 })] : []),
        ...(pump ? [sv("rect", { class: "l-pump", x: light ? 20 : 1, y: 3, width: 14, height: 10, rx: 2 })] : []))],
  ].filter(([show]) => show);
  once($("legend"), items.map(([, words]) => words).join(), () => items.map(([, words, draw]) => el("span", null, draw(), words.charAt(0).toUpperCase() + words.slice(1))));
  $("legend").hidden = items.length === 0;
}

function showReadings() {
  const data = state.readings;
  const v = showVerdict();
  if (!data) return showOutside(v, []);
  const glance = [];
  for (const r of data.readings) {
    const c = state.cards[r.sensor] || (state.cards[r.sensor] = card(r.sensor, r.unit));
    const s = standing(r), age = ageOf(r);
    const [tone, sign, words] = CHIP[s];
    const live = s === "good" || s === "off" || s === "suspect" || s === "uncal";
    once(c.status, s + words(r), () => { c.status.className = "status s-" + tone; return [icon(sign), words(r)]; });
    // One current value: a reading the box doubts doesn't take the headline from the last it stands by.
    const trusted = s === "suspect" ? c.hour[c.hour.length - 1] : null;
    c.current = trusted ? trusted.v : s === "good" || s === "off" ? r.value : null;
    c.num.textContent = fmt(r.sensor, trusted ? trusted.v : r.value);
    c.value.classList.toggle("dim", !live || s === "suspect");
    c.root.dataset.state = s;
    const read = age == null ? "" : "Read " + ago(age) + ".";
    const trend = live ? trendOf(c) : null;
    once(c.trend, trend ? trend.words + heading2(trend, r).tone : "", () => (trend ? [trendIcon(trend, r), trend.words] : []));
    showChanges(c);
    c.target.textContent = "Target " + range2(r.target) + (r.sensor === "ph" ? "" : " " + r.unit);
    let note = read, link = null;
    if (s === "lost") note = "No word from the box. " + (read && "This was read " + ago(age) + ".");
    else if (s === "error") note = "The probe isn't answering: " + r.error + ". " + (read && "Last value " + ago(age) + ".");
    else if (s === "stale") note = "No new reading for " + span(age) + ". Showing the last one.";
    else if (s === "uncal") { note = read + " Not calibrated, so don't rely on the value."; link = el("a", { href: "#calibration", text: "Calibrate" }); }
    // The verdict says why; the card only says what it is showing.
    else if (s === "suspect") note = trusted ? "Showing the last reading the box stands by, from " + ago(Math.max(0, (Date.parse(data.now) - trusted.t) / 1000 + (performance.now() - state.fetchedAt) / 1000)) + "." : read;
    else if (s === "waiting") note = "Waiting for the first reading.";
    once(c.note, note + (link ? "+" : ""), () => [note, ...(link ? [" ", link] : [])]);
    const look = live + "/" + r.calibrated + "/" + range2(r.target);
    c.r = r;
    if (c.look !== look) { const fresh = c.look != null && c.look.split("/")[2] !== range2(r.target); c.look = look; c.isLive = live; drawChart(c, fresh); }
    showSince(c);
    glance.push([live && s !== "suspect" ? "" : "old", meta(r.sensor).short, fmt(r.sensor, trusted ? trusted.v : r.value), trend ? heading2(trend, r) : null, r.sensor, r.sensor === "ph" ? phTone(trusted ? trusted.v : r.value) : ""]);
  }
  showOutside(v, glance);
  $("clock-note").hidden = data.clock_synchronized !== false;
  $("host").textContent = (data.name ? data.name + " · " : "") + location.host;
  showNext();
}

// "Next reading in 36 s", and a bar that runs down with it.
function showNext() {
  const data = state.readings, line = $("next");
  const newest = data && Math.max(0, ...data.readings.map((r) => (r.ts && r.status !== "error" ? Date.parse(r.ts) : 0)));
  line.hidden = !newest || state.online === false;
  if (line.hidden) return;
  const now = Date.parse(data.now) + (performance.now() - state.fetchedAt);
  const left = (newest + data.interval_s * 1000 - now) / 1000;
  const n = data.readings.length;
  $("next-text").textContent = left > 0.5 ? "next reading in " + span(left) : left > -data.interval_s ? "reading now…" : "no reading lately";
  $("next").title = n + (n === 1 ? " probe" : " probes") + ", read every " + span(data.interval_s) + (data.boost ? " until " + clock(Date.parse(data.boost.until)) + ", then at the regular interval" : "");
  $("next-bar").style.setProperty("--left", Math.max(0, Math.min(1, left / data.interval_s)).toFixed(3));
  // Live: asked for from here, it can be ended from here; the pump's or a top-off's run their course.
  const mine = !!data.boost && data.boost.reasons.some((r) => r.reason === "manual"), live = $("faster");
  live.hidden = false;
  live.setAttribute("aria-pressed", String(!!data.boost));
  live.disabled = !!data.boost && !mine;
  live.dataset.mine = mine ? "1" : "";
  $("faster-text").textContent = data.boost ? "Live until " + clock(Date.parse(data.boost.until)) : "Live";
  live.title = mine ? "Reading every " + span(data.interval_s) + ". Press to go back to the regular interval."
    : data.boost ? "Reading every " + span(data.interval_s) + " because " + data.boost.reasons.map((r) => WHY_FAST[r.reason] || r.reason).join(" and ") + "."
      : "Read every 10 seconds for ten minutes, to watch something as it happens.";
}
const WHY_FAST = { pump: "the pump is running", top_off: "a top-off is settling" };

// Ten minutes of fast readings, or the end of them.
async function readFaster() {
  try {
    await post("/api/boost", { reason: "manual", for_s: $("faster").dataset.mine ? 0 : 600 });
  } catch (e) { /* the line keeps saying what the box is doing */ }
  state.nextAsk = 0;
}

async function loadReadings() {
  if (state.asking) return;
  state.asking = true;
  state.askedAt = performance.now();
  try {
    const data = await api("/api/readings", null, 10);
    const before = state.readings ? state.readings.readings.map((r) => r.ts).join() : null;
    state.readings = data;
    state.fetchedAt = performance.now();
    state.answeredAt = Date.now();
    state.interval = data.interval_s;
    state.misses = 0;
    for (const r of data.readings) state.unitOf[r.sensor] = r.unit;
    $("ranges").hidden = false;
    const back = setOnline(true);
    const now = Date.parse(data.now);
    showReadings();
    for (const r of data.readings) arrived(state.cards[r.sensor], r, now);
    showReadings();
    if (back) { loadTrends(); loadHours(); loadChanges(); loadCalibration(); loadHealth(); loadUpdate(); }
    // One question per reading: ask again just after the box is due to have read, and
    // sooner only if this answer had nothing new in it.
    const newest = Math.max(0, ...data.readings.map((r) => (r.ts ? Date.parse(r.ts) : 0)));
    const due = newest + data.interval_s * 1000 + 1500 - now;
    const fresh = before !== data.readings.map((r) => r.ts).join();
    state.nextAsk = performance.now() + (fresh && due > 1000 ? Math.min(due, data.interval_s * 1000 + 1500) : Math.max(1000, Math.min(5000, data.interval_s * 250)));
  } catch (e) {
    state.misses++;
    state.nextAsk = performance.now() + LIMITS.retryLostS * 1000;
    if (state.misses >= LIMITS.lostAfterMisses || state.online == null) setOnline(false, e.message);
    showReadings();
  } finally {
    state.asking = false;
  }
}

// Returns whether the box has just come within reach (again).
function setOnline(online) {
  const back = online && state.online !== true;
  const changed = state.online !== online;
  state.online = online;
  showUnit();
  if (changed) for (const c of Object.values(state.cards)) { c.look = null; }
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

const rawPoint = (r) => {
  const doubt = r.quality === "suspect";
  return { t: Date.parse(r.ts), v: r.value, lo: r.value, hi: r.value, n: doubt ? 0 : 1, of: 1, doubt, doubts: doubt ? 1 : 0, flag: r.flag };
};

// A reading the box has taken since the series was loaded goes on the end of
// it, so the chart moves as the box reads. `now` is the box's clock.
function arrived(c, r, now) {
  if (!c) return;
  c.now = now;
  const t = r.ts == null || r.value == null ? null : Date.parse(r.ts);
  const newest = c.live.length ? c.live[c.live.length - 1].t : c.series ? c.series.to - 1 : null;
  let isNew = false;
  if (t != null && newest != null && t > newest) { c.live.push(rawPoint(r)); isNew = true; }
  if (t != null && r.status === "suspect" && r.flag === "calibration" && c.hourLoaded && !(c.calEnd > t)) c.calEnd = t;
  const held = c.hour[c.hour.length - 1];
  if (t != null && r.quality === "good" && c.hourLoaded && (!held || t > held.t)) {
    c.hour.push({ t, v: r.value });
    while (c.hour.length && t - c.hour[0].t > HOUR * 1.1) c.hour.shift();
  }
  drawChart(c);
  if (isNew && c.seen) c.chart.ping();
  c.seen = true;
}

// The box's clock as far as the page has heard it: the newest of what the cards hold.
const boxNow = () => Math.max(0, ...Object.values(state.cards).map((c) => Math.max(c.series ? c.series.to : 0, c.now || 0))) || Date.now();

// Another stretch of the range, for every chart at once as they share the range: never wider than
// the range nor later than now, and no closer than ZOOM_MIN_MS. Nothing, or all of it, is the range again.
// The charts are redrawn at once from what the page holds, and the stretch's own readings follow.
function zoomTo(from, to) {
  const range = RANGES.find((r) => r.key === state.range), full = spanOf(range), now = boxNow();
  let zoom = null;
  if (from != null && to > from) {
    const width = Math.max(ZOOM_MIN_MS, to - from), start = Math.max(now - full, Math.min(from - (width - (to - from)) / 2, now - width));
    // Up against now, it keeps up with the readings as they come.
    if (width < full * 0.98) zoom = { from: start, to: start + width, follow: start + width >= now - state.interval * 2000 };
  }
  if (!zoom && !state.zoom) return;
  state.zoom = zoom;
  clearTimeout(state.zoomTimer);
  if (zoom) state.zoomTimer = setTimeout(loadZoom, 250);
  showZoom();
  for (const c of Object.values(state.cards)) {
    if (!zoom) c.detail = null;
    drawChart(c, !zoom);
  }
}

// The stretch's own readings: reading by reading when there are few enough, as the range's are.
async function loadZoom() {
  const zoom = state.zoom;
  if (!zoom) return;
  const asked = ++state.zooms, iso = (t) => encodeURIComponent(new Date(Math.round(t)).toISOString());
  const to = zoom.follow ? boxNow() + 1 : zoom.to, from = to - (zoom.to - zoom.from);
  await Promise.all(Object.values(state.cards).map(async (c) => {
    try {
      const data = await series(c.sensor, to - from, "from=" + iso(from) + "&to=" + iso(to), ZOOM_BUCKETS);
      if (asked !== state.zooms || state.zoom !== zoom) return;
      c.detail = { ...data, from };
      drawChart(c, true);
    } catch (e) { /* the range's own readings stay on the chart */ }
  }));
}

// Beside the ranges while zoomed: the stretch shown, and the way back out.
function showZoom() {
  const zoom = state.zoom, button = $("zoom-out");
  button.hidden = !zoom;
  if (!zoom) return;
  const range = RANGES.find((r) => r.key === state.range), width = zoom.to - zoom.from, at = width <= 30 * 60e3 ? clockS : clock;
  const when = (t) => (width > 36 * HOUR || range.dated ? day(t) + ", " : "") + at(t);
  const words = zoom.follow ? "Last " + span(width / 1000) : when(zoom.from) + " \u2013 " + at(zoom.to);
  once(button, words, () => [words, icon("out")]);
  button.setAttribute("aria-label", "Showing " + (zoom.follow ? "the last " + span(width / 1000) : when(zoom.from) + " to " + when(zoom.to)) + ". Show all of " + range.words);
  button.title = "Show all of " + range.words;
}

function drawChart(c, fresh) {
  const range = c.range || RANGES.find((r) => r.key === state.range);
  const m = meta(c.sensor), r = c.r, zoom = state.zoom;
  // While the box is out of reach the chart stops where its last answer left it.
  const now = Math.max(c.series ? c.series.to : 0, c.now || Date.now());
  const to = !zoom ? now : zoom.follow ? Math.max(zoom.to, now) : zoom.to, from = zoom ? to - (zoom.to - zoom.from) : to - spanOf(range);
  // Zoomed, the stretch's own readings once they have come and while they still cover it; the range's until then.
  const detail = zoom && c.detail && c.detail.from <= from + 1 && (zoom.follow || c.detail.to >= to - 1) ? c.detail : null;
  const data = detail || c.series, fine = to - from <= 30 * 60e3;
  c.chart.update({
    name: m.name, unit: c.unit, range: zoom ? { key: "zoom", words: "this stretch", dated: to - from > 36 * HOUR } : range, from, to, pending: !data,
    pts: data ? data.pts.concat(c.live.filter((p) => p.t >= data.to)) : [], bucketMs: data ? data.bucketMs : 0, intervals: data ? data.intervals : [],
    interval: state.interval, target: r ? r.target : null, calibrated: r ? r.calibrated : null, minSpan: m.minSpan, floor: 0,
    // A stretch that ends before now has no newest reading to speak for: its last point is only its last.
    live: !!c.isLive && (!zoom || zoom.follow), events: c.events || [], current: zoom && !zoom.follow ? null : c.current,
    series: getComputedStyle(c.box).getPropertyValue(c.isLive === false ? "--lp-fg-3" : m.series).trim(),
    format: (v) => fmt(c.sensor, v), why, day, clock: zoom && fine ? clockS : clock,
  }, fresh);
}

// A range the box holds few enough readings for is drawn reading by reading;
// a longer one comes as buckets, each an average with its lowest and highest.
// `when` is the span as the API takes it: `last=24h`, or `from` and `to`.
async function series(sensor, spanMs, when, buckets) {
  const times = (list) => list.map((change) => ({ from: Date.parse(change.from), interval_s: change.interval_s }));
  if (spanMs / 1000 / state.interval <= LIMITS.chartPoints) {
    const raw = await api("/api/history/" + sensor + "?" + when + "&limit=" + LIMITS.chartPoints * 2);
    if (!raw.truncated) return { to: Date.parse(raw.to), bucketMs: 0, intervals: times(raw.intervals), pts: raw.readings.map(rawPoint) };
  }
  const data = await api("/api/history/" + sensor + "/buckets?" + when + "&buckets=" + buckets);
  const end = Date.parse(data.to), half = data.bucket_s * 500;
  return { to: end, bucketMs: data.bucket_s * 1000, intervals: times(data.intervals), pts: data.buckets.map((b) => {
    // The newest bucket is still filling: a reading stands where it was taken, not mid-bucket.
    const t = Math.min(Date.parse(b.start) + half, end);
    return b.good_mean == null
      ? { t, v: b.mean, lo: b.min, hi: b.max, n: 0, of: b.count, doubt: true, doubts: b.suspect, flag: b.calibration ? "calibration" : null }
      : { t, v: b.good_mean, lo: b.good_min, hi: b.good_max, n: b.count - b.suspect, of: b.count, doubt: false, doubts: b.suspect };
  }) };
}

// What the box can say happened around the tank over the range: when the light was on,
// when the pump ran. A box with no source for them, or one that is down, has nothing to
// say, and the charts are drawn without: it is never an error here.
const EVENTS = { light: "Light on", pump: "Pump running" };
async function loadEvents(range, asked) {
  let events = [];
  try {
    const reply = await api("/api/events?last=" + range.key);
    events = reply.events.filter((e) => EVENTS[e.kind]).map((e) => ({ kind: e.kind, start: Date.parse(e.start), end: e.end == null ? null : Date.parse(e.end), level: e.level }));
  } catch (e) { /* no shading */ }
  if (asked !== state.trends) return;
  for (const c of Object.values(state.cards)) {
    c.events = events;
    drawChart(c);
  }
}

async function loadTrends() {
  const range = RANGES.find((r) => r.key === state.range);
  // A reply that a newer request (another range, a refresh) has overtaken is dropped.
  const asked = ++state.trends;
  loadEvents(range, asked);
  await Promise.all(Object.values(state.cards).map(async (c) => {
    try {
      const data = await series(c.sensor, spanOf(range), "last=" + range.key, range.buckets);
      if (asked !== state.trends) return;
      const fresh = !c.range || c.range.key !== range.key;
      c.series = data;
      c.range = range;
      c.failed = "";
      c.live = c.live.filter((p) => p.t >= data.to);
      drawChart(c, fresh);
    } catch (e) {
      if (!e.network && asked === state.trends) { c.failed = "The chart couldn't be loaded: " + e.message; c.readout.textContent = c.failed; }
    }
  }));
}

// The last hour of readings the box stands by, for the trend on each card.
async function loadHours() {
  await Promise.all(Object.values(state.cards).map(async (c) => {
    try {
      const raw = await api("/api/history/" + c.sensor + "?last=65m&limit=1000");
      c.hour = raw.readings.filter((r) => r.quality === "good").map((r) => ({ t: Date.parse(r.ts), v: r.value }));
      // When the calibration the hour holds ended: the newest reading taken during one.
      c.calEnd = Math.max(0, ...raw.readings.filter((r) => r.flag === "calibration").map((r) => Date.parse(r.ts))) || null;
      c.hourLoaded = true;
    } catch (e) { /* the trend stays hidden */ }
  }));
  showReadings();
}

// A week in quarters of an hour, good readings only, for the change over each of CHANGES.
async function loadChanges() {
  await Promise.all(Object.values(state.cards).map(async (c) => {
    try {
      const data = await api("/api/history/" + c.sensor + "/buckets?last=" + CHANGE_LAST + "&buckets=" + CHANGE_BUCKETS);
      c.long = { to: Date.parse(data.to), width: data.bucket_s * 1000,
        buckets: data.buckets.filter((b) => b.good_mean != null).map((b) => ({ t: Date.parse(b.start), v: b.good_mean })),
        calibrated: data.buckets.filter((b) => b.calibration).map((b) => Date.parse(b.start)) };
    } catch (e) { /* the line stays as it was */ }
  }));
  showReadings();
}

function buildRanges() {
  const group = $("ranges");
  for (const r of RANGES) {
    group.append(el("button", { type: "button", "aria-pressed": String(r.key === state.range), text: r.label,
      "aria-label": "Show " + r.words, onclick: (event) => {
        state.range = r.key;
        for (const b of group.children) b.setAttribute("aria-pressed", String(b === event.currentTarget));
        zoomTo(null);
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
    showUnit();
    showSettings();
  } catch (e) { /* what it fills is a nicety */ }
}

// ---- tabs --------------------------------------------------------------------

// three.js is fetched the first time the charts are on screen, and only where WebGL works.
async function charts() {
  if (state.chartsAsked) return;
  state.chartsAsked = true;
  state.webgl = await loadThree();
  for (const c of Object.values(state.cards)) c.chart.upgrade();
  if (!state.webgl) {
    $("gl-note").textContent = "This browser has no WebGL, so the charts are drawn plainly. They show the same readings.";
    $("gl-note").hidden = false;
  }
}

function showTab() {
  const asked = location.hash.slice(1).split("/")[0];
  const tab = TABS.includes(asked) ? asked : "readings";
  // Leaving Settings with edits unsaved asks first; the address goes back until it is answered.
  if (state.tab === "settings" && tab !== "settings" && !leaveSettings(location.hash)) {
    history.replaceState(null, "", "#settings");
    return;
  }
  state.tab = tab;
  for (const name of TABS) $("tab-" + name).hidden = name !== tab;
  for (const link of document.querySelectorAll("[data-tab]")) {
    if (link.dataset.tab === tab) link.setAttribute("aria-current", "page"); else link.removeAttribute("aria-current");
  }
  document.title = (tab === "readings" ? "" : $(tab === "calibration" ? "cal-title" : tab + "-title").textContent + " · ") + "sensorpod";
  if (tab === "readings") charts().then(() => Object.values(state.cards).forEach((c) => c.chart.draw()));
  if (!state.online) return;
  if (tab === "calibration") loadCalibration();
  if (tab === "settings") { loadHealth(); loadUpdate(); }
  if (tab === "api") showApi();
}

// ---- go --------------------------------------------------------------------

async function go() {
  on("calibration", showReadings);
  on("recalibrated", loadReadings);
  on("forgotten", () => { loadTrends(); loadHours(); loadChanges(); });
  on("settings", loadReadings);
  on("restored", () => { loadReadings(); loadCalibration(); });
  buildSettings();
  buildRanges();
  $("faster").addEventListener("click", readFaster);
  $("zoom-out").addEventListener("click", () => zoomTo(null));
  buildApi();
  $("host").textContent = location.host;
  showTab();
  window.addEventListener("hashchange", showTab);
  if (state.tab === "readings") await charts();
  await loadReadings();
  // The loading screen goes with the box's first answer, but not so soon that it only flickers.
  setTimeout(() => $("splash").classList.add("gone"), Math.max(0, 700 - performance.now()));
  fillApiSensors();
  const seen = () => !document.hidden;
  setInterval(() => {
    if (!seen()) return;
    if (performance.now() >= state.nextAsk) loadReadings().then(fillApiSensors);
    showReadings();
    if (state.online && state.tab === "api") tickApi();
  }, 1000);
  setInterval(() => { if (seen() && state.online && state.tab === "settings") { loadHealth(); loadUpdate(); } }, 10000);
  setInterval(() => { if (seen() && state.online) { loadTrends(); loadChanges(); loadHealth(); loadUpdate(); if (state.zoom) loadZoom(); } }, 300000);
  // An update or a check in progress is followed closely, through the restart in the middle of it.
  setInterval(() => { if (seen() && watching()) loadUpdate(); }, 1000);
  document.addEventListener("visibilitychange", () => { if (seen()) { loadReadings(); if (state.online) loadTrends(); } });
  // The charts take their colours from the page's, which follow the system's light or dark.
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => Object.values(state.cards).forEach((c) => drawChart(c)));
}
go();
