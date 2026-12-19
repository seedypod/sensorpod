// The charts on WebGL, through three.js: an orthographic camera in CSS pixels,
// one scene per chart, rendered once whenever the data, the size or the theme
// changes. There is no animation loop. It draws what chart.js laid out and
// decides nothing itself. WebGL's own lines are one pixel wide whatever is
// asked of them, so every stroke here is a strip of triangles.

import * as THREE from "./vendor/three/three.module.min.js";

const LINE = 1.75, DASH = [6, 4], EDGE_DASH = [4, 4], SPAN_DASH = [2, 3];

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

// Rectangles [x0, y0, x1, y1], as one geometry.
function quads(list) {
  const positions = [], index = [];
  list.forEach(([x0, y0, x1, y1], i) => {
    positions.push(x0, y0, 0, x1, y0, 0, x0, y1, 0, x1, y1, 0);
    index.push(4 * i, 4 * i + 2, 4 * i + 1, 4 * i + 1, 4 * i + 2, 4 * i + 3);
  });
  return mesh(positions, index);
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

// A line of the given width through the points, mitred at the joins.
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

// The pieces of a line that a dash pattern leaves drawn.
function dashes(points, [on, off]) {
  const out = [];
  let piece = [points[0]], left = on, drawing = true;
  for (let i = 1; i < points.length; i++) {
    let a = points[i - 1];
    const b = points[i];
    let len = Math.hypot(b[0] - a[0], b[1] - a[1]);
    while (len > left) {
      const f = left / len, cut = [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];
      if (drawing) { piece.push(cut); out.push(piece); }
      drawing = !drawing;
      piece = [cut];
      a = cut; len -= left; left = drawing ? on : off;
    }
    left -= len;
    if (drawing) piece.push(b);
  }
  if (drawing && piece.length > 1) out.push(piece);
  return out;
}

export class GlPlot {
  // `lost()` is called when the context is gone for good, so the chart can be drawn another way.
  constructor(host, lost) {
    this.engine = "webgl";
    this.node = this.canvas = document.createElement("canvas");
    this.canvas.className = "plot";
    this.canvas.setAttribute("aria-hidden", "true");
    this.renderer = new THREE.WebGLRenderer({ canvas: this.canvas, antialias: true, alpha: true, powerPreference: "low-power" });
    this.renderer.setClearColor(0x000000, 0);
    this.scene = new THREE.Scene();
    // Pixels, with y running down like the layout's.
    this.camera = new THREE.OrthographicCamera(0, 1, 0, 1, -1, 1);
    this.drawn = new THREE.Group();
    this.picked = new THREE.Group();
    this.scene.add(this.drawn, this.picked);
    this.canvas.addEventListener("webglcontextlost", (event) => { event.preventDefault(); lost(); });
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

  disc(group, x, y, r, tone, opacity, order, inner) {
    const geometry = inner ? new THREE.RingGeometry(inner / r, 1, 32) : new THREE.CircleGeometry(1, 32);
    const made = this.add(group, geometry, tone, opacity, order);
    made.position.set(x, y, 0);
    made.scale.set(r, r, 1);
    return made;
  }

  rule(group, y, x0, x1, tone, opacity, order, pattern) {
    const at = Math.round(y) + 0.5;
    const spans = pattern ? dashes([[x0, at], [x1, at]], pattern).map((d) => [d[0][0], d[d.length - 1][0]]) : [[x0, x1]];
    this.add(group, quads(spans.map(([a, b]) => [a, at - 0.5, b, at + 0.5])), tone, opacity, order);
  }

  draw(plot, look) {
    const { W, H, x0, x1, y0, y1 } = plot, g = this.drawn;
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    this.renderer.setSize(W, H, false);
    this.camera.right = W; this.camera.bottom = H;
    this.camera.updateProjectionMatrix();
    this.empty(g);
    const series = colour(look.series), grid = colour(look.grid), doubt = colour(look.doubt), quiet = colour(look.quiet), lane = colour(look.lane);
    for (const e of plot.events) this.add(g, quads([[e.x0, e.y0, e.x1, e.y1]]), lane, e.kind === "light" ? 0.3 * (0.35 + 0.65 * e.level) : 1, 1);
    for (const s of plot.spans) {
      this.add(g, quads([[s.x0, y0, s.x1, y1]]), doubt, 0.1, 0);
      for (const at of [s.x0, s.x1]) {
        const x = Math.round(at) + 0.5;
        this.add(g, quads(dashes([[x, y0], [x, y1]], SPAN_DASH).map((d) => [x - 0.5, d[0][1], x + 0.5, d[d.length - 1][1]])), doubt, 0.6, 1);
      }
    }
    if (plot.band) this.add(g, quads([[x0, plot.band.y0, x1, plot.band.y1]]), series, 0.1, 2);
    for (const r of plot.rules) {
      if (r.kind === "grid") this.rule(g, r.y, x0, x1, grid, 1, 3);
      else this.rule(g, r.y, x0, x1, series, 0.55, 4, EDGE_DASH);
    }
    for (const band of plot.envelopes) this.add(g, strip(band.map((p) => [p.x, p.top]), band.map((p) => [p.x, p.bottom])), series, 0.22, 5);
    for (const line of plot.lines) {
      for (const piece of line.dashed ? dashes(line.pts, DASH) : [line.pts]) this.add(g, ribbon(piece, LINE), series, 1, 6);
    }
    for (const p of plot.singles) this.disc(g, p.x, p.y, 1.75, series, 1, 6);
    for (const gap of plot.gaps) {
      const a = gap.x0 + 2, b = gap.x1 - 2, y = gap.y;
      this.add(g, quads([[a, y - 5, a + 1, y], [a, y - 1, b, y], [b - 1, y - 5, b, y]]), quiet, 1, 7);
    }
    for (const p of plot.doubts) {
      if (p.where === "on") { this.disc(g, p.x, p.y, 4.2, doubt, 1, 8, 2.8); continue; }
      // An arrow at the edge the reading lies beyond: a triangle's outline, its point on the edge.
      const d = p.where === "above" ? 7 : -7, tip = [p.x, p.y], right = [p.x + 4.5, p.y + d], left = [p.x - 4.5, p.y + d];
      this.add(g, ribbon([tip, right, left, tip, right], 1.5), doubt, 1, 8);
    }
    const at = plot.newest;
    if (at) {
      this.rule(g, at.y - 0.5, at.x + 6, x1 + 4, series, 0.6, 9);
      if (at.live) this.disc(g, at.x, at.y, 8, series, 0.2, 9);
      if (at.hollow) { this.disc(g, at.x, at.y, 4.2, colour(look.surface), 1, 10); this.disc(g, at.x, at.y, 4.2, series, 1, 11, 2.6); }
      else this.disc(g, at.x, at.y, 4, series, 1, 10);
    }
    this.pick(plot, look, look.picked);
  }

  pick(plot, look, index) {
    this.empty(this.picked);
    const p = plot.pts[index];
    if (p) {
      const x = Math.round(p.x) + 0.5;
      this.add(this.picked, quads([[x - 0.5, plot.y0, x + 0.5, plot.y1]]), colour(look.cross), 1, 12);
      this.disc(this.picked, p.x, p.y, 6, colour(look.surface), 1, 13);
      this.disc(this.picked, p.x, p.y, 4, colour(p.doubt ? look.doubt : look.series), 1, 14);
    }
    this.renderer.render(this.scene, this.camera);
  }

  dispose() {
    this.empty(this.drawn);
    this.empty(this.picked);
    this.renderer.dispose();
    this.canvas.remove();
  }
}
