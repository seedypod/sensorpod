// Settings: what the box says about itself.

import { $, el, meta, fmt, span, bytes, moment, state, rowline, panel, flag } from "./util.js";
import { softwarePanel } from "./update.js";

const PUBLISHER = {
  ok: ["", "Delivering"], backing_off: ["warn", "Retrying"], unauthorized: ["bad", "Token refused"],
  rejected: ["bad", "Turned down"], failed: ["bad", "Couldn't start"],
};

export function showSettings() {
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
  const sources = panel("Events", "Where the charts' shading comes from: when the light was on, when the pump ran.",
    (h.events || []).length === 0 ? rowline("None configured", "", "The charts are drawn without.") : h.events.map((s) => el("div", { class: "rowline" },
      el("div", { class: "rowtext" }, s.name,
        el("p", { class: "hint", text: s.last_success ? "last answered " + moment(s.last_success) : s.state === "idle" ? "not asked yet: it is asked when a chart is shown" : "hasn't answered yet" }),
        s.last_error ? el("p", { class: "hint", text: "Last error: " + s.last_error }) : null),
      flag(s.state === "failing" ? "warn" : s.state === "idle" ? "off" : "", s.state === "failing" ? "Not answering" : s.state === "idle" ? "Idle" : "Answering"))));
  const config = el("p", { class: "hint" }, "Apart from installing an update, nothing is changed from this page. The settings are in ",
    el("code", { class: "mono", text: "/etc/sensorsd/config.toml" }), " on the box, read when sensorsd starts.");
  root.replaceChildren(box, softwarePanel(), probes, history, publishers, sources, config);
}
