// The charts as SVG, for a browser without WebGL or when three.js can't be
// loaded. It draws what chart.js laid out and decides nothing itself; colours
// come from the stylesheet through classes.

function sv(tag, attrs) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, v);
  return node;
}
const n = (v) => v.toFixed(1);

export class SvgPlot {
  constructor() {
    this.engine = "svg";
    this.node = this.svg = sv("svg", { class: "plot", "aria-hidden": "true" });
  }

  draw(plot, look) {
    const { W, x0, x1, y0, y1 } = plot, svg = this.svg, made = [];
    const add = (tag, attrs) => made.push(sv(tag, attrs));
    svg.setAttribute("viewBox", "0 0 " + W + " " + plot.H);
    svg.style.setProperty("--series", look.series);
    for (const e of plot.events) {
      if (e.kind === "light") add("rect", { class: "event light", x: n(e.x0), y: y0, width: n(e.x1 - e.x0), height: y1 - y0, opacity: n(0.35 + 0.65 * e.level) });
      else add("rect", { class: "event " + e.kind, x: n(e.x0), y: y1 - 5, width: n(e.x1 - e.x0), height: 5 });
    }
    if (plot.band) add("rect", { class: "band", x: x0, y: n(plot.band.y0), width: x1 - x0, height: n(plot.band.y1 - plot.band.y0) });
    for (const r of plot.rules) add("line", { class: r.kind, x1: x0, x2: x1, y1: n(r.y), y2: n(r.y) });
    for (const band of plot.envelopes) {
      const top = band.map((p) => n(p.x) + "," + n(p.top)), bottom = band.slice().reverse().map((p) => n(p.x) + "," + n(p.bottom));
      add("path", { class: "envelope", d: "M" + top.join("L") + "L" + bottom.join("L") + "Z" });
    }
    for (const line of plot.lines) add("polyline", { class: "line" + (line.dashed ? " dashed" : ""), points: line.pts.map((p) => n(p[0]) + "," + n(p[1])).join(" ") });
    for (const p of plot.singles) add("circle", { class: "dot", cx: n(p.x), cy: n(p.y), r: 1.75 });
    for (const g of plot.gaps) add("path", { class: "gap", d: "M" + n(g.x0 + 2) + "," + (g.y - 5) + "V" + g.y + "H" + n(g.x1 - 2) + "V" + (g.y - 5) });
    for (const p of plot.doubts) add("circle", { class: "doubt", cx: n(p.x), cy: n(p.y), r: 3 });
    const at = plot.newest;
    if (at) {
      add("line", { class: "leader", x1: n(at.x + 6), x2: x1 + 4, y1: n(at.y), y2: n(at.y) });
      if (at.live) add("circle", { class: "halo", cx: n(at.x), cy: n(at.y), r: 8 });
      add("circle", { class: at.hollow ? "newest hollow" : "newest", cx: n(at.x), cy: n(at.y), r: at.hollow ? 3.5 : 4 });
    }
    this.cross = sv("line", { class: "cross", y1: y0, y2: y1, visibility: "hidden" });
    this.mark = sv("circle", { class: "mark", r: 4, visibility: "hidden" });
    made.push(this.cross, this.mark);
    svg.replaceChildren(...made);
    this.pick(plot, look, look.picked);
  }

  pick(plot, look, index) {
    const p = plot.pts[index];
    this.cross.setAttribute("visibility", p ? "visible" : "hidden");
    this.mark.setAttribute("visibility", p ? "visible" : "hidden");
    if (!p) return;
    this.cross.setAttribute("x1", n(p.x)); this.cross.setAttribute("x2", n(p.x));
    this.mark.setAttribute("cx", n(p.x)); this.mark.setAttribute("cy", n(p.y));
    this.mark.setAttribute("class", p.doubt ? "mark doubted" : "mark");
  }

  dispose() { this.svg.remove(); }
}
