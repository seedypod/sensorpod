// The trend charts. One layout turns a series and a size into a list of marks
// in pixels, and two renderers draw that list: three.js where WebGL works
// (chart-gl.js), SVG where it doesn't (chart-svg.js). Neither renderer decides
// where anything goes, so the two can't drift apart. All text is HTML laid over
// the plot either way, so it stays sharp and themed by the stylesheet.

import { SvgPlot } from "./chart-svg.js";

let gl = null;

// Whether the charts will be drawn with WebGL. three.js and its renderer are
// only fetched when the browser can give them a context.
export async function loadThree() {
  if (gl) return true;
  try {
    const probe = document.createElement("canvas").getContext("webgl2");
    if (!probe) return false;
    const lose = probe.getExtension("WEBGL_lose_context");
    if (lose) lose.loseContext();
    gl = await import("./chart-gl.js");
  } catch (e) {
    gl = null;
  }
  return gl != null;
}

// Room kept beside and under the plot: the scale and the newest value on the
// right, the times below.
const GUTTER = 54, FOOT = 30, HEAD = 12, LEFT = 4;
// What other systems did (the light, the pump) has a lane of its own under the
// baseline, so it never competes with the target band. Only when there is something to show.
const LANE = 14;
// Readings the box doubts are marked one per this many pixels, and a calibration's
// span says "calibrating" when it is at least this wide.
const DOUBT_EVERY_PX = 8, SPAN_PAD_PX = 6, SPAN_WORDS_PX = 64;
const HEIGHT_MIN = 140;
// Labels in the gutter closer than this would overprint each other.
const LABEL_ROOM = 13;
// A gap's bracket says "no data" when it is at least this wide.
const GAP_WORDS_PX = 56;
// Intervals narrower than this many pixels are drawn this wide, and ones that
// then touch are drawn as one.
const EVENT_MIN_PX = 1.5;
// A press that moves this far across the plot is a stretch to zoom to, not a pick;
// two fingers closer together than this aren't a pinch yet.
const DRAG_MIN_PX = 6, PINCH_MIN_PX = 12;
// The picked reading's label stands this far from its point.
const TIP_ROOM = 46;

function step(raw) {
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  return [1, 2, 5, 10].map((m) => m * pow).find((s) => s >= raw * 0.999);
}

// The scale: `lo` and `hi` moved out to whole steps, and the steps between.
function tidy(lo, hi, about) {
  const by = step((hi - lo) / about);
  const from = Math.floor(lo / by + 1e-9) * by, to = Math.ceil(hi / by - 1e-9) * by;
  const ticks = [];
  for (let v = from; v <= to + by * 1e-9; v += by) ticks.push(Math.abs(v) < by * 1e-9 ? 0 : v);
  return { lo: from, hi: to, ticks, digits: Math.max(0, -Math.floor(Math.log10(by) + 1e-9)) };
}

// The vertical scale for a model: wide enough for its target and its points,
// padded and tidied. `held` is the scale the chart had: it is kept while
// everything still fits, so the plot doesn't breathe with every reading.
export function scaleFor(model, held) {
  // A reading the box doubts (a probe sitting in a buffer, say) doesn't set the scale: it
  // would flatten the line the chart is for. It is drawn at the plot's edge instead.
  let lo = Infinity, hi = -Infinity;
  const within = model.pts.filter((p) => p.t >= model.from && p.t <= model.to);
  for (const p of within.some((p) => !p.doubt) ? within.filter((p) => !p.doubt) : within) {
    lo = Math.min(lo, p.lo); hi = Math.max(hi, p.hi);
  }
  if (model.target) { lo = Math.min(lo, model.target.low); hi = Math.max(hi, model.target.high); }
  if (lo > hi) return null;
  if (held && lo >= held.lo && hi <= held.hi) return held;
  if (held) { lo = Math.min(lo, held.lo); hi = Math.max(hi, held.hi); }
  const room = Math.max(hi - lo, model.minSpan);
  const mid = (hi + lo) / 2, pad = room * 0.12;
  let low = Math.min(lo, mid - room / 2) - pad;
  if (model.floor != null && lo >= model.floor) low = Math.max(model.floor, low);
  return tidy(low, Math.max(hi, mid + room / 2) + pad, 4);
}

// How far apart two readings taken around `t` may be before the line between
// them is a gap: three of the intervals the box was reading at then, or for
// buckets a bucket and a half if that is longer.
function gapAfter(model, t) {
  let s = model.interval;
  for (const change of model.intervals || []) if (change.from <= t) s = change.interval_s;
  return Math.max(s * 3000, (model.bucketMs || 0) * 1.5);
}

// Where everything goes, in CSS pixels from the top left.
//   model: { from, to (ms), pts [{ t, v, lo, hi, n, doubt, flag, of }] oldest first, target { low, high },
//            interval (s), intervals [{ from (ms), interval_s }], bucketMs, minSpan, floor,
//            calibrated, events [{ kind, start, end, level }], scale (from scaleFor),
//            current (the value the newest tag says, when it isn't the last point's own) }
export function layout(model, W, H) {
  const lane = (model.events || []).length > 0;
  const x0 = LEFT, x1 = W - GUTTER, y0 = HEAD, y1 = H - FOOT - (lane ? LANE : 0);
  const pts = model.pts.filter((p) => p.t >= model.from && p.t <= model.to);
  const scale = model.scale;
  const plot = { W, H, x0, x1, y0, y1, scale, pts: [], band: null, rules: [], envelopes: [], lines: [], singles: [],
    doubts: [], spans: [], gaps: [], events: [], newest: null, labels: [], stats: null,
    facts: { gaps: 0, doubts: 0, inside: null, calibrations: 0, since: null, beyond: false } };
  const x = plot.x = (t) => x0 + ((t - model.from) / (model.to - model.from)) * (x1 - x0);
  plot.t = (px) => model.from + ((px - x0) / (x1 - x0)) * (model.to - model.from);

  // What happened around the box, in the lane: a faint bar while the light was on, a block for each pump run.
  for (const kind of new Set((model.events || []).map((e) => e.kind))) {
    let last = null;
    const thin = kind === "light";
    for (const e of model.events.filter((e) => e.kind === kind)) {
      const a = Math.max(x0, x(e.start)), b = Math.min(x1, x(e.end == null ? model.to : e.end));
      if (b <= x0 || a >= x1 || b < a) continue;
      const mark = { kind, x0: a, x1: Math.max(b, a + EVENT_MIN_PX), level: e.level == null ? 1 : e.level, y0: y1 + (thin ? 8 : 5), y1: y1 + (thin ? 12 : 15) };
      if (last && mark.x0 - last.x1 < EVENT_MIN_PX) {
        last.level = Math.max(last.level, mark.level); last.x1 = Math.max(last.x1, mark.x1);
      } else plot.events.push(last = mark);
    }
  }

  const xs = W < 560 ? [0, 1 / 2, 1] : [0, 1 / 4, 1 / 2, 3 / 4, 1];
  for (const f of xs) {
    plot.labels.push({ kind: "x" + (f === 0 ? " start" : f === 1 ? " end" : " mid"), t: model.from + f * (model.to - model.from), x: x0 + f * (x1 - x0) });
  }
  if (!scale) return plot;
  const y = plot.y = (v) => y0 + (1 - (v - scale.lo) / (scale.hi - scale.lo)) * (y1 - y0);
  plot.pts = pts.map((p) => ({ ...p, x: x(p.t), y: Math.max(y0 + 4, Math.min(y1 - 4, y(p.v))) }));

  if (model.target) {
    const top = y(model.target.high), bottom = y(model.target.low);
    plot.band = { y0: top, y1: bottom };
    plot.rules.push({ kind: "edge", y: top }, { kind: "edge", y: bottom });
  }
  for (const v of scale.ticks) plot.rules.push({ kind: "grid", y: y(v) });

  // The line runs through the readings the box stands by; one it doubts is drawn apart from it.
  const good = plot.pts.filter((p) => !p.doubt);
  let run = null;
  for (const p of good) {
    if (run && p.t - run[run.length - 1].t <= gapAfter(model, run[run.length - 1].t)) run.push(p);
    else plot.lines.push(run = [p]);
  }
  plot.singles = plot.lines.filter((r) => r.length === 1).map((r) => ({ x: r[0].x, y: r[0].y }));
  plot.lines = plot.lines.filter((r) => r.length > 1).map((r) => ({ dashed: model.calibrated === false, pts: r.map((p) => [p.x, p.y]) }));
  if (model.bucketMs) {
    let band = null, before = null;
    for (const p of good) {
      if (band && p.t - before.t <= gapAfter(model, before.t)) band.push(p); else plot.envelopes.push(band = [p]);
      before = p;
    }
    plot.envelopes = plot.envelopes.filter((b) => b.length > 1).map((b) => b.map((p) => ({ x: p.x, top: y(p.hi), bottom: y(p.lo) })));
  }
  // A calibration is one shaded span, from its first doubted reading to its last, so the marks inside it explain themselves.
  let span = null;
  for (const p of plot.pts) {
    if (p.doubt && p.flag === "calibration") {
      if (span) span.to = p; else plot.spans.push(span = { from: p, to: p });
    } else if (!p.doubt) span = null;
  }
  plot.spans = plot.spans.map((s) => ({ x0: Math.max(x0, s.from.x - SPAN_PAD_PX), x1: Math.min(x1, s.to.x + SPAN_PAD_PX), from: s.from.t, to: s.to.t }));
  // A reading the box doubts stands apart from the line: where it read if that is on the scale,
  // an arrow at the edge it lies beyond if not. A run of them is thinned to one mark every few pixels.
  const edge = (p) => (p.v > scale.hi ? "above" : p.v < scale.lo ? "below" : "on");
  const kept = {};
  for (const p of plot.pts.filter((p) => p.doubt)) {
    const where = edge(p);
    if (kept[where] != null && p.x - kept[where] < DOUBT_EVERY_PX) continue;
    kept[where] = p.x;
    plot.doubts.push({ x: p.x, y: where === "above" ? y0 + 3 : where === "below" ? y1 - 3 : y(p.v), where });
  }
  // A gap is where the box has nothing at all, doubted readings included. Inside a
  // calibration the span already says what was going on.
  const calibrating = (p) => p.doubt && p.flag === "calibration";
  plot.pts.forEach((p, i) => {
    const next = plot.pts[i + 1];
    if (next && next.t - p.t > gapAfter(model, p.t) && !(calibrating(p) && calibrating(next))) plot.gaps.push({ x0: p.x, x1: next.x, y: y1 });
  });

  const last = good[good.length - 1];
  if (last) plot.newest = { x: last.x, y: last.y, hollow: model.calibrated === false, live: !!model.live };

  // The gutter: the newest value first, then the target's two, then whichever scale steps still have room.
  const taken = [];
  const gutter = (kind, value, at) => {
    if (at < y0 - 1 || at > y1 + 1 || taken.some((other) => Math.abs(other - at) < LABEL_ROOM)) return;
    taken.push(at);
    plot.labels.push({ kind, value, y: at });
  };
  if (plot.newest) gutter("now", model.current == null ? last.v : model.current, plot.newest.y);
  if (model.target) { gutter("target", model.target.high, plot.band.y0); gutter("target", model.target.low, plot.band.y1); }
  for (const v of scale.ticks) gutter("y", v, y(v));
  for (const gap of plot.gaps) if (gap.x1 - gap.x0 >= GAP_WORDS_PX) plot.labels.push({ kind: "gap", x: (gap.x0 + gap.x1) / 2, y: y1 - 13 });
  for (const s of plot.spans) if (s.x1 - s.x0 >= SPAN_WORDS_PX) plot.labels.push({ kind: "span", x: (s.x0 + s.x1) / 2, y: (y0 + y1) / 2 });

  // The figures are of the readings the box stands by, and of those since the last calibration
  // in the range if there was one: what came before it was read on another scale.
  const ended = plot.spans.length ? plot.spans[plot.spans.length - 1].to : null;
  const counted = ended == null ? good : good.filter((p) => p.t > ended);
  let sum = 0, count = 0, low = Infinity, high = -Infinity;
  for (const p of counted) { sum += p.v * p.n; count += p.n; low = Math.min(low, p.lo); high = Math.max(high, p.hi); }
  if (count) plot.stats = { low, high, avg: sum / count };
  plot.facts = {
    gaps: plot.gaps.length, doubts: plot.pts.reduce((n, p) => n + (p.doubts || 0), 0),
    inside: !count || !model.target ? null : low >= model.target.low && high <= model.target.high,
    calibrations: plot.spans.length, since: ended != null && counted.length ? counted[0].t : null,
    beyond: plot.doubts.some((d) => d.where !== "on"),
  };
  return plot;
}

// ---- the chart ----------------------------------------------------------------

const still = window.matchMedia("(prefers-reduced-motion: reduce)");

// `host` is an empty positioned box. `model` is as `layout` takes it, plus
// name, unit, range { key, words, dated }, format(value), day(t), clock(t), pending.
// `onReadout(text, plot)` gets the line for under the chart: empty, or the picked point.
// `onZoom(from, to)` is asked for another stretch of time (ms), or with nothing for the
// whole range again. The chart only asks: whoever gives it its model decides what it gets.
export class Chart {
  constructor(host, onReadout, onZoom) {
    this.host = host;
    this.onReadout = onReadout;
    this.onZoom = onZoom || (() => {});
    this.model = null;
    this.plot = null;
    this.scale = null;
    this.picked = -1;
    this.labels = document.createElement("div");
    this.ring = document.createElement("span");
    this.ring.className = "ping";
    // The picked reading's value, beside its point, and the stretch being dragged out.
    this.tip = document.createElement("span");
    this.tip.className = "tip";
    this.tip.hidden = true;
    this.brush = document.createElement("span");
    this.brush.className = "brush";
    this.brush.hidden = true;
    this.touches = new Map();
    this.pinch = null;
    this.drag = null;
    this.engine = null;
    this.mount();
    host.append(this.labels, this.ring, this.brush, this.tip);
    host.setAttribute("role", "img");
    host.setAttribute("tabindex", "0");
    host.addEventListener("keydown", (event) => this.step(event));
    host.addEventListener("pointermove", (event) => this.moved(event));
    host.addEventListener("pointerdown", (event) => this.pressed(event));
    host.addEventListener("pointerup", (event) => this.lifted(event, true));
    host.addEventListener("pointercancel", (event) => this.lifted(event, false));
    // A finger leaves as soon as it lifts; what it picked stays until the next tap.
    host.addEventListener("pointerleave", (event) => { if (event.pointerType === "mouse" && !this.drag) this.pick(-1); });
    host.addEventListener("dblclick", () => this.onZoom(null));
    // A pinch on a trackpad arrives as a wheel with Ctrl held. A plain scroll is the page's.
    host.addEventListener("wheel", (event) => {
      if (!this.plot || !(event.ctrlKey || event.metaKey)) return;
      event.preventDefault();
      this.zoomBy(Math.exp(Math.max(-50, Math.min(50, event.deltaY)) * 0.01), this.px(event.clientX));
    }, { passive: false });
    this.watch = new ResizeObserver(() => this.draw());
    this.watch.observe(host);
  }

  // Draw with WebGL when it can be had, and fall back to SVG for good if the context goes.
  mount() {
    if (this.paint) this.paint.dispose();
    this.paint = null;
    if (gl && !this.plain) {
      try {
        this.paint = new gl.GlPlot(this.host, () => { this.plain = true; this.mount(); this.draw(); });
      } catch (e) { this.paint = null; }
    }
    if (!this.paint) this.paint = new SvgPlot(this.host);
    this.engine = this.paint.engine;
    this.host.dataset.engine = this.engine;
    this.host.prepend(this.paint.node);
  }

  // three.js arrived after the chart was made.
  upgrade() { if (gl && !this.plain && this.engine !== "webgl") { this.mount(); this.draw(); } }

  // A new set of readings: `fresh` says the scale may start over (another range, another probe state).
  update(model, fresh) {
    if (fresh) this.scale = null;
    this.model = model;
    this.draw();
  }

  look() {
    const css = getComputedStyle(this.host), token = (name) => css.getPropertyValue(name).trim();
    return {
      series: this.model.series, grid: token("--lp-line-grid"), cross: token("--lp-fg-3"), surface: token("--lp-ink-1"),
      doubt: token("--lp-amber"), quiet: token("--lp-fg-3"), lane: token("--lp-fg-2"),
      picked: this.picked,
    };
  }

  draw() {
    const model = this.model, host = this.host;
    const W = Math.round(host.clientWidth), H = Math.max(HEIGHT_MIN, Math.round(host.clientHeight));
    // Not on screen (another view of the page is showing): drawn when it is.
    if (!model || W === 0) return;
    const was = this.picked >= 0 && this.plot ? this.plot.pts[this.picked] : null;
    this.scale = model.scale = scaleFor(model, this.scale);
    const plot = this.plot = layout(model, Math.max(220, W), H);
    this.picked = was ? plot.pts.findIndex((p) => p.t === was.t) : -1;
    this.paint.draw(plot, this.look());
    this.label(plot);
    this.describe();
  }

  label(plot) {
    const model = this.model, made = [];
    const text = (cls, words, place) => {
      const node = document.createElement("span");
      node.className = "tick " + cls;
      node.textContent = words;
      for (const [k, v] of Object.entries(place || {})) node.style.setProperty(k, v + "px");
      made.push(node);
    };
    if (!plot.pts.length) {
      text("empty", model.pending ? "Loading…" : "No readings in " + model.range.words + " yet");
    }
    const digits = plot.scale ? plot.scale.digits : 0;
    for (const l of plot.labels) {
      if (l.kind === "y") text("y", l.value.toFixed(digits), { "--y": l.y });
      else if (l.kind === "target") text("y aim", model.format(l.value).replace(/\.?0+$/, ""), { "--y": l.y });
      else if (l.kind === "now") text("y now", model.format(l.value), { "--y": l.y });
      else if (l.kind === "gap") text("gap", "no data", { "--x": l.x, "--y": l.y });
      else if (l.kind === "span") text("span", "calibrating", { "--x": l.x, "--y": l.y });
      else if (plot.pts.length || !model.pending) text(l.kind, (model.range.dated ? model.day : model.clock)(l.t), { "--x": l.x });
    }
    this.labels.replaceChildren(...made);
    const at = plot.newest;
    this.ring.hidden = !at || !at.live;
    if (at) { this.ring.style.setProperty("--x", at.x + "px"); this.ring.style.setProperty("--y", at.y + "px"); }
  }

  // A reading has just arrived: one ring out from the newest point.
  ping() {
    if (still.matches || this.ring.hidden) return;
    this.ring.classList.remove("go");
    void this.ring.offsetWidth;
    this.ring.classList.add("go");
  }

  describe() {
    const { model, plot } = this, f = model.format;
    let words = model.name + " over " + model.range.words + ": ";
    if (!plot.stats) words += model.pending ? "loading." : plot.pts.length ? "no reading the box stands by." : "no readings.";
    else {
      const s = plot.stats;
      words += "lowest " + f(s.low) + ", highest " + f(s.high) + ", average " + f(s.avg) + " " + model.unit + ". ";
      if (model.target) {
        words += (plot.facts.inside ? "Inside" : "Not always inside") + " the target of " + f(model.target.low) + " to " + f(model.target.high) + ". ";
      }
    }
    const { gaps, doubts } = plot.facts;
    if (gaps) words += gaps + (gaps === 1 ? " gap" : " gaps") + " with no data. ";
    const spans = plot.facts.calibrations;
    if (spans) words += (spans === 1 ? "A calibration is shaded" : spans + " calibrations are shaded") + ", the readings taken in it marked apart and left off the scale. ";
    if (doubts) words += doubts + (doubts === 1 ? " reading" : " readings") + " the box doubts, left out of the figures. ";
    if (model.calibrated === false) words += "The probe isn't calibrated. ";
    const events = new Set((model.events || []).map((e) => e.kind));
    if (events.size) words += "Under the axis, marked where " + [...events].map((k) => (k === "light" ? "the light was on" : k === "pump" ? "the pump ran" : k)).join(" and ") + ". ";
    if (plot.pts.length) words += "The left and right arrow keys step through it, plus and minus zoom in and out, and 0 shows the whole range.";
    this.host.setAttribute("aria-label", words.trim());
    this.say();
  }

  say() {
    const { model, plot } = this, p = plot.pts[this.picked];
    this.tip.hidden = !p;
    if (!p) return this.onReadout("", plot);
    const f = model.format;
    const spread = p.n > 1 && p.hi > p.lo ? " (" + f(p.lo) + " to " + f(p.hi) + ")" : "";
    // The value beside its point: on whichever side of it has the room.
    const value = document.createElement("b"), when = document.createElement("span");
    value.textContent = f(p.v) + " " + model.unit;
    when.textContent = (model.range.dated ? model.day(p.t) + ", " : "") + model.clock(p.t);
    this.tip.replaceChildren(value, ...(spread ? [Object.assign(document.createElement("span"), { textContent: spread.trim() })] : []), when);
    this.tip.style.setProperty("--x", p.x + "px");
    this.tip.style.setProperty("--y", p.y + "px");
    this.tip.classList.toggle("left", p.x > (plot.x0 + plot.x1) / 2);
    this.tip.classList.toggle("under", p.y < plot.y0 + TIP_ROOM);
    this.tip.classList.toggle("doubted", !!p.doubt);
    const doubt = !p.doubts ? "" : p.n > 1 ? ", " + (p.doubts === p.of ? "all" : p.doubts + " of " + p.of) + " doubted" : ", doubted: " + model.why(p.flag);
    this.onReadout(model.day(p.t) + ", " + model.clock(p.t) + ": " + f(p.v) + " " + model.unit + spread + doubt, plot);
  }

  pick(index) {
    if (!this.plot || index === this.picked) return;
    this.picked = index;
    this.paint.pick(this.plot, this.look(), index);
    this.say();
  }

  // Where across the plot a pointer is, in the layout's pixels and never outside it.
  px(clientX) {
    const plot = this.plot, box = this.host.getBoundingClientRect();
    return Math.max(plot.x0, Math.min(plot.x1, ((clientX - box.left) / box.width) * plot.W));
  }

  // A mouse pressed and moved across the plot drags out a stretch to zoom to; two fingers
  // pinch one. Anything less picks the nearest reading, as before.
  pressed(event) {
    if (!this.plot) return;
    if (event.pointerType === "touch") {
      this.touches.set(event.pointerId, event.clientX);
      if (this.touches.size === 2) {
        const [a, b] = [...this.touches.values()].map((x) => this.px(x));
        this.pinch = Math.abs(b - a) >= PINCH_MIN_PX ? { a: this.plot.t(a), b: this.plot.t(b) } : null;
        return this.pick(-1);
      }
    } else if (event.button === 0) {
      this.drag = { id: event.pointerId, from: this.px(event.clientX), to: null };
      try { this.host.setPointerCapture(event.pointerId); } catch (e) { /* the drag ends at the edge instead */ }
    }
    this.point(event);
  }

  moved(event) {
    const plot = this.plot;
    if (!plot) return;
    if (this.touches.has(event.pointerId)) {
      this.touches.set(event.pointerId, event.clientX);
      if (this.touches.size === 2) {
        // The two moments under the fingers when they came down stay under them.
        const [a, b] = [...this.touches.values()].map((x) => this.px(x));
        if (this.pinch && Math.abs(b - a) >= PINCH_MIN_PX) {
          const span = (this.pinch.b - this.pinch.a) / ((b - a) / (plot.x1 - plot.x0));
          const from = this.pinch.a - ((a - plot.x0) / (plot.x1 - plot.x0)) * span;
          this.onZoom(from, from + span);
        }
        return;
      }
    }
    const drag = this.drag;
    if (drag && drag.id === event.pointerId) {
      drag.to = this.px(event.clientX);
      const wide = Math.abs(drag.to - drag.from) >= DRAG_MIN_PX;
      this.brush.hidden = !wide;
      if (wide) {
        const place = { "--x": Math.min(drag.from, drag.to), "--w": Math.abs(drag.to - drag.from), "--y": plot.y0, "--h": plot.y1 - plot.y0 };
        for (const [k, v] of Object.entries(place)) this.brush.style.setProperty(k, v + "px");
        return this.pick(-1);
      }
    }
    this.point(event);
  }

  lifted(event, done) {
    this.touches.delete(event.pointerId);
    if (this.touches.size < 2) this.pinch = null;
    const drag = this.drag;
    if (!drag || drag.id !== event.pointerId) return;
    this.drag = null;
    this.brush.hidden = true;
    if (done && this.plot && drag.to != null && Math.abs(drag.to - drag.from) >= DRAG_MIN_PX) {
      this.onZoom(this.plot.t(Math.min(drag.from, drag.to)), this.plot.t(Math.max(drag.from, drag.to)));
    }
  }

  // `factor` times the stretch of time shown, keeping the moment at `px` where it is.
  zoomBy(factor, px) {
    const { model, plot } = this, at = plot.t(px), share = (at - model.from) / (model.to - model.from);
    const span = (model.to - model.from) * factor;
    this.onZoom(at - share * span, at + (1 - share) * span);
  }

  point(event) {
    const plot = this.plot;
    if (!plot || !plot.pts.length) return;
    const px = this.px(event.clientX);
    let best = 0;
    plot.pts.forEach((p, i) => { if (Math.abs(p.x - px) < Math.abs(plot.pts[best].x - px)) best = i; });
    this.pick(best);
  }

  // From the keyboard: arrows step a reading at a time from the newest, Home and End jump, Escape lets go.
  // Plus and minus zoom about the picked reading, or the middle without one; 0 is the whole range again.
  step(event) {
    const plot = this.plot;
    if (!plot) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const zoom = { "+": 0.5, "=": 0.5, "-": 2, "_": 2 }[event.key];
    if (zoom || event.key === "0") {
      const p = plot.pts[this.picked];
      if (zoom) this.zoomBy(zoom, p ? p.x : (plot.x0 + plot.x1) / 2); else this.onZoom(null);
      return event.preventDefault();
    }
    if (!plot.pts.length) return;
    const last = plot.pts.length - 1, picked = this.picked;
    const to = { ArrowLeft: picked < 0 ? last : Math.max(0, picked - 1), ArrowRight: picked < 0 ? last : Math.min(last, picked + 1), Home: 0, End: last }[event.key];
    if (to != null) { this.pick(to); event.preventDefault(); }
    else if (event.key === "Escape" && picked >= 0) this.pick(-1);
  }
}
