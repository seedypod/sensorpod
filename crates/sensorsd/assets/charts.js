// The trend charts. One layout, two ways of drawing it: three.js on WebGL, and
// plain SVG for a browser without WebGL (or when three.js can't be loaded).
// The axis labels are HTML over the plot either way, so they stay sharp text.

let THREE = null;

// Whether the charts will be drawn with WebGL. three.js is only fetched when
// the browser can give it a context.
export async function loadThree() {
  try {
    const probe = document.createElement("canvas").getContext("webgl2");
    if (!probe) return false;
    const lose = probe.getExtension("WEBGL_lose_context");
    if (lose) lose.loseContext();
    THREE = await import("./vendor/three/three.module.min.js");
  } catch (e) {
    THREE = null;
  }
  return THREE != null;
}

const HEIGHT_MIN = 120;
const MARGIN = { l: 40, r: 10, t: 16, b: 22 };

function niceTicks(lo, hi, about) {
  const raw = (hi - lo) / about;
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  // The first round step that doesn't crowd the axis; a little over `about` lines is fine.
  const step = [1, 2, 5, 10].map((m) => m * pow).find((s) => s >= raw * 0.7);
  const ticks = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-9; v += step) ticks.push(v);
  return { ticks, digits: Math.max(0, -Math.floor(Math.log10(step) + 1e-9)) };
}

// Where everything goes, in CSS pixels from the top left.
function layout(model, W, H) {
  const m = MARGIN, t0 = model.from, t1 = model.to;
  const pts = model.pts.filter((p) => p.t >= t0 && p.t <= t1);
  const plot = { W, H, m, pts, t0, t1, ticks: [], digits: 0, runs: [] };
  if (!pts.length) return plot;
  const low = Math.min(...pts.map((p) => p.min)), high = Math.max(...pts.map((p) => p.max));
  let lo = low, hi = high;
  if (hi - lo < model.minSpan) { const mid = (hi + lo) / 2; lo = mid - model.minSpan / 2; hi = mid + model.minSpan / 2; }
  else { const pad = (hi - lo) * 0.08; lo -= pad; hi += pad; }
  plot.x = (t) => m.l + ((t - t0) / (t1 - t0)) * (W - m.l - m.r);
  plot.y = (v) => m.t + (1 - (v - lo) / (hi - lo)) * (H - m.t - m.b);
  Object.assign(plot, niceTicks(lo, hi, H < 180 ? 3 : 4));
  // A hole in the data is a hole in the line, never a straight line across it.
  for (const p of pts) {
    const run = plot.runs[plot.runs.length - 1];
    if (run && p.t - run[run.length - 1].t <= model.gapMs) run.push(p); else plot.runs.push([p]);
  }
  let sum = 0, count = 0;
  for (const p of pts) { sum += p.mean * p.count; count += p.count; }
  Object.assign(plot, { low, high, avg: sum / count });
  return plot;
}

// ---- WebGL ------------------------------------------------------------------

// Any CSS colour, oklch included, as three.js wants it.
const inkpot = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
function colour(css) {
  inkpot.clearRect(0, 0, 1, 1);
  inkpot.fillStyle = "#000";
  inkpot.fillStyle = css;
  inkpot.fillRect(0, 0, 1, 1);
  const [r, g, b] = inkpot.getImageData(0, 0, 1, 1).data;
  return new THREE.Color().setRGB(r / 255, g / 255, b / 255, THREE.SRGBColorSpace);
}

function mesh(positions, index) {
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
  if (index) geometry.setIndex(index);
  return geometry;
}

// A strip between two rows of points: `upper[i]` and `lower[i]` are [x, y].
function strip(upper, lower) {
  const positions = [], index = [];
  upper.forEach((u, i) => {
    positions.push(u[0], u[1], 0, lower[i][0], lower[i][1], 0);
    if (i) index.push(2 * i - 2, 2 * i - 1, 2 * i, 2 * i - 1, 2 * i + 1, 2 * i);
  });
  return mesh(positions, index);
}

// A line of the given width through the points, mitred at the joins. WebGL's
// own lines are one pixel wide whatever is asked of them.
function ribbon(points, width) {
  const upper = [], lower = [], half = width / 2;
  const normal = (a, b) => {
    const dx = b[0] - a[0], dy = b[1] - a[1], len = Math.hypot(dx, dy) || 1;
    return [-dy / len, dx / len];
  };
  points.forEach((p, i) => {
    const before = normal(points[Math.max(0, i - 1)], points[Math.max(1, i)]);
    const after = normal(points[Math.min(points.length - 2, i)], points[Math.min(points.length - 1, i + 1)]);
    let mx = before[0] + after[0], my = before[1] + after[1];
    const len = Math.hypot(mx, my) || 1;
    mx /= len; my /= len;
    const reach = half / Math.max(0.35, mx * before[0] + my * before[1]);
    upper.push([p[0] + mx * reach, p[1] + my * reach]);
    lower.push([p[0] - mx * reach, p[1] - my * reach]);
  });
  return strip(upper, lower);
}

class GlPlot {
  constructor(host) {
    this.canvas = document.createElement("canvas");
    this.canvas.className = "plot";
    this.canvas.setAttribute("aria-hidden", "true");
    this.renderer = new THREE.WebGLRenderer({ canvas: this.canvas, antialias: true, alpha: true, powerPreference: "low-power" });
    this.renderer.setClearColor(0x000000, 0);
    this.scene = new THREE.Scene();
    // Pixels, with y running down like the layout's.
    this.camera = new THREE.OrthographicCamera(0, 1, 0, 1, -1, 1);
    this.drawn = new THREE.Group();
    this.picked = new THREE.Group();
    this.pulse = null;
    this.scene.add(this.drawn, this.picked);
    this.canvas.addEventListener("webglcontextlost", (event) => event.preventDefault());
    this.canvas.addEventListener("webglcontextrestored", () => this.again && this.again());
    host.append(this.canvas);
  }

  add(group, geometry, tone, opacity, order) {
    const material = new THREE.MeshBasicMaterial({ color: tone, transparent: true, opacity, depthTest: false, depthWrite: false, side: THREE.DoubleSide });
    const made = new THREE.Mesh(geometry, material);
    made.renderOrder = order;
    group.add(made);
    return made;
  }

  empty(group) {
    for (const made of group.children) { made.geometry.dispose(); made.material.dispose(); }
    group.clear();
  }

  draw(plot, look) {
    const { W, H, m } = plot;
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 3));
    this.renderer.setSize(W, H, false);
    this.camera.right = W; this.camera.bottom = H;
    this.camera.updateProjectionMatrix();
    this.empty(this.drawn);
    this.pulse = null;
    if (plot.pts.length) {
      const grid = colour(look.grid), series = colour(look.series);
      for (const v of plot.ticks) {
        const y = Math.round(plot.y(v)) + 0.5;
        this.add(this.drawn, strip([[m.l, y - 0.5], [W - m.r, y - 0.5]], [[m.l, y + 0.5], [W - m.r, y + 0.5]]), grid, 1, 0);
      }
      for (const run of plot.runs) {
        if (run.length === 1) { this.disc(this.drawn, plot.x(run[0].t), plot.y(run[0].mean), 2, series, 1, 2); continue; }
        this.add(this.drawn, strip(run.map((p) => [plot.x(p.t), plot.y(p.max)]), run.map((p) => [plot.x(p.t), plot.y(p.min)])), series, 0.18, 1);
        this.add(this.drawn, ribbon(run.map((p) => [plot.x(p.t), plot.y(p.mean)]), 2), series, 1, 2);
      }
      const last = plot.pts[plot.pts.length - 1];
      if (look.live) {
        this.pulse = this.disc(this.drawn, plot.x(last.t), plot.y(last.mean), 1, series, 0, 3);
        this.disc(this.drawn, plot.x(last.t), plot.y(last.mean), 3.5, series, 1, 4);
      }
    }
    this.pick(plot, look, look.picked);
  }

  disc(group, x, y, r, tone, opacity, order) {
    const made = this.add(group, new THREE.CircleGeometry(1, 32), tone, opacity, order);
    made.position.set(x, y, 0);
    made.scale.set(r, r, 1);
    return made;
  }

  pick(plot, look, index) {
    this.empty(this.picked);
    const p = plot.pts[index];
    if (p) {
      const x = Math.round(plot.x(p.t)) + 0.5, { m, H } = plot;
      this.add(this.picked, strip([[x - 0.5, m.t], [x + 0.5, m.t]], [[x - 0.5, H - m.b], [x + 0.5, H - m.b]]), colour(look.cross), 1, 5);
      this.disc(this.picked, plot.x(p.t), plot.y(p.mean), 6, colour(look.surface), 1, 6);
      this.disc(this.picked, plot.x(p.t), plot.y(p.mean), 4, colour(look.series), 1, 7);
    }
    this.frame(performance.now());
  }

  // One frame. The ring around the newest reading breathes out every two seconds.
  frame(now) {
    if (this.pulse) {
      const beat = (now % 2000) / 2000;
      const r = 4 + beat * 9;
      this.pulse.scale.set(r, r, 1);
      this.pulse.material.opacity = 0.32 * (1 - beat);
    }
    this.renderer.render(this.scene, this.camera);
  }

  get moving() { return this.pulse != null; }

  dispose() {
    this.empty(this.drawn);
    this.empty(this.picked);
    this.renderer.dispose();
    this.canvas.remove();
  }
}

// ---- SVG --------------------------------------------------------------------

function sv(tag, attrs) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, v);
  return node;
}

class SvgPlot {
  constructor(host) {
    this.svg = sv("svg", { class: "plot", "aria-hidden": "true" });
    host.append(this.svg);
  }

  draw(plot, look) {
    const { W, H, m } = plot, svg = this.svg;
    svg.setAttribute("viewBox", "0 0 " + W + " " + H);
    svg.style.setProperty("--series", look.series);
    svg.replaceChildren();
    if (plot.pts.length) {
      for (const v of plot.ticks) svg.append(sv("line", { class: "grid", x1: m.l, x2: W - m.r, y1: plot.y(v), y2: plot.y(v) }));
      const at = (p, v) => plot.x(p.t).toFixed(1) + "," + plot.y(v).toFixed(1);
      for (const run of plot.runs) {
        if (run.length === 1) { svg.append(sv("circle", { class: "dot", cx: plot.x(run[0].t), cy: plot.y(run[0].mean), r: 2 })); continue; }
        const top = run.map((p) => at(p, p.max)), bottom = run.slice().reverse().map((p) => at(p, p.min));
        svg.append(sv("path", { class: "band", d: "M" + top.join("L") + "L" + bottom.join("L") + "Z" }));
        svg.append(sv("path", { class: "mean", d: "M" + run.map((p) => at(p, p.mean)).join("L") }));
      }
      const last = plot.pts[plot.pts.length - 1];
      if (look.live) svg.append(sv("circle", { class: "dot", cx: plot.x(last.t), cy: plot.y(last.mean), r: 3.5 }));
    }
    this.cross = sv("line", { class: "cross", y1: m.t, y2: H - m.b, visibility: "hidden" });
    this.mark = sv("circle", { class: "mark", r: 4, visibility: "hidden" });
    svg.append(this.cross, this.mark);
    this.pick(plot, look, look.picked);
  }

  pick(plot, look, index) {
    const p = plot.pts[index];
    this.cross.setAttribute("visibility", p ? "visible" : "hidden");
    this.mark.setAttribute("visibility", p ? "visible" : "hidden");
    if (!p) return;
    this.cross.setAttribute("x1", plot.x(p.t)); this.cross.setAttribute("x2", plot.x(p.t));
    this.mark.setAttribute("cx", plot.x(p.t)); this.mark.setAttribute("cy", plot.y(p.mean));
  }

  frame() {}
  get moving() { return false; }
  dispose() { this.svg.remove(); }
}

// ---- the chart ----------------------------------------------------------------

const still = window.matchMedia("(prefers-reduced-motion: reduce)");

// `host` is an empty positioned box. `model`, given to `update`:
//   name, unit, range { key, words }, from, to (ms), pts [{ t, mean, min, max, count, suspect }],
//   minSpan, gapMs, series (a CSS colour), live (mark the newest point), format(value),
//   day(t), clock(t).
// `onReadout(text)` gets the line for under the chart: the summary, or the picked point.
export class Chart {
  constructor(host, onReadout) {
    this.host = host;
    this.onReadout = onReadout;
    this.model = null;
    this.plot = null;
    this.picked = -1;
    this.labels = document.createElement("div");
    this.webgl = false;
    if (THREE) {
      try { this.paint = new GlPlot(host); this.webgl = true; } catch (e) { this.paint = null; }
    }
    if (!this.paint) this.paint = new SvgPlot(host);
    this.paint.again = () => this.draw();
    host.append(this.labels);
    host.setAttribute("role", "img");
    host.setAttribute("tabindex", "0");
    host.addEventListener("keydown", (event) => this.step(event));
    const point = (event) => this.point(event);
    host.addEventListener("pointermove", point);
    host.addEventListener("pointerdown", point);
    // A finger leaves as soon as it lifts; what it picked stays until the next tap.
    host.addEventListener("pointerleave", (event) => { if (event.pointerType === "mouse") this.pick(-1); });
    this.watch = new ResizeObserver(() => this.draw());
    this.watch.observe(host);
    this.tick = (now) => {
      this.raf = 0;
      if (!this.running()) return;
      this.paint.frame(now);
      this.raf = requestAnimationFrame(this.tick);
    };
    document.addEventListener("visibilitychange", () => this.run());
  }

  update(model) {
    this.model = model;
    this.draw();
  }

  running() {
    return this.paint.moving && !document.hidden && !still.matches && this.host.clientWidth > 0;
  }

  run() {
    if (!this.raf && this.running()) this.raf = requestAnimationFrame(this.tick);
  }

  look() {
    const css = getComputedStyle(this.host), token = (name) => css.getPropertyValue(name).trim();
    return {
      series: this.model.series, grid: token("--lp-line-grid"), cross: token("--lp-fg-3"), surface: token("--lp-ink-1"),
      live: this.model.live, picked: this.picked,
    };
  }

  draw() {
    const model = this.model, host = this.host;
    const W = Math.round(host.clientWidth), H = Math.max(HEIGHT_MIN, Math.round(host.clientHeight));
    // Not on screen (another tab of the page is showing): drawn when it is.
    if (!model || W === 0) return;
    const was = this.picked >= 0 && this.plot ? this.plot.pts[this.picked] : null;
    const plot = this.plot = layout(model, Math.max(220, W), H);
    this.picked = was ? plot.pts.findIndex((p) => p.t === was.t) : -1;
    this.paint.draw(plot, this.look());
    this.label(plot);
    this.describe();
    this.run();
  }

  label(plot) {
    const { W, H, m } = plot, model = this.model, made = [];
    const text = (cls, words, place) => {
      const node = document.createElement("span");
      node.className = cls;
      node.textContent = words;
      Object.assign(node.style, place);
      made.push(node);
    };
    if (!plot.pts.length) {
      text("empty", model.pending ? "Loading…" : "No readings in " + model.range.words + " yet", {});
    } else {
      text("tick of", model.unit, {});
      for (const v of plot.ticks) text("tick y", v.toFixed(plot.digits), { top: plot.y(v) + "px" });
      const words = model.range.dated ? model.day : model.clock;
      const stops = W < 560 ? [0, 1 / 2, 1] : [0, 1 / 4, 1 / 2, 3 / 4, 1];
      for (const f of stops) {
        const t = plot.t0 + f * (plot.t1 - plot.t0);
        text("tick x" + (f === 0 ? "" : f === 1 ? " end" : " mid"), words(t), { left: m.l + f * (W - m.l - m.r) + "px" });
      }
    }
    this.labels.replaceChildren(...made);
  }

  describe() {
    const { model, plot } = this, f = model.format;
    if (!plot.pts.length) {
      this.host.setAttribute("aria-label", model.name + " trend: " + (model.pending ? "loading" : "no readings in " + model.range.words));
      this.summary = "";
    } else {
      this.summary = "Over " + model.range.words + ". The band is each period's lowest and highest reading.";
      this.host.setAttribute("aria-label", model.name + " over " + model.range.words + ": latest " + f(plot.pts[plot.pts.length - 1].mean) +
        ", low " + f(plot.low) + ", high " + f(plot.high) + " " + model.unit + ". The left and right arrow keys step through it.");
    }
    this.say();
  }

  say() {
    const { model, plot } = this, p = plot.pts[this.picked];
    if (!p) return this.onReadout(this.summary, plot);
    const f = model.format;
    const spread = p.count > 1 ? " (" + f(p.min) + " to " + f(p.max) + ")" : "";
    const doubt = p.suspect ? ", " + (p.suspect === p.count ? "suspect" : p.suspect + " of " + p.count + " suspect") : "";
    this.onReadout(model.day(p.t) + ", " + model.clock(p.t) + ": " + f(p.mean) + " " + model.unit + spread + doubt, plot);
  }

  pick(index) {
    if (!this.plot || index === this.picked) return;
    this.picked = index;
    this.paint.pick(this.plot, this.look(), index);
    this.say();
  }

  point(event) {
    const plot = this.plot;
    if (!plot || !plot.pts.length) return;
    const box = this.host.getBoundingClientRect();
    const px = ((event.clientX - box.left) / box.width) * plot.W;
    let best = 0;
    plot.pts.forEach((p, i) => { if (Math.abs(plot.x(p.t) - px) < Math.abs(plot.x(plot.pts[best].t) - px)) best = i; });
    this.pick(best);
  }

  // From the keyboard: arrows step a period at a time from the newest, Home and End jump, Escape lets go.
  step(event) {
    const plot = this.plot;
    if (!plot || !plot.pts.length) return;
    const last = plot.pts.length - 1, picked = this.picked;
    const to = { ArrowLeft: picked < 0 ? last : Math.max(0, picked - 1), ArrowRight: picked < 0 ? last : Math.min(last, picked + 1), Home: 0, End: last }[event.key];
    if (to != null) { this.pick(to); event.preventDefault(); }
    else if (event.key === "Escape" && picked >= 0) this.pick(-1);
  }
}
