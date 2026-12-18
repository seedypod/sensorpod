// Settings: what the box says about itself, and the build it runs.

import { $, el, api, post, meta, fmt, span, bytes, moment, state, rowline, panel, flag } from "./util.js";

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
  root.replaceChildren(box, software(), probes, history, publishers, sources, config);
}

// ---- software: the build this box runs, and updating it -----------------------

// The page only asks. A root helper on the box downloads the configured channel's
// official build, checks it, swaps it in and puts the old one back if the new one
// doesn't answer; what it reports is shown here as it happens.
const UPDATE_STEPS = ["queued", "downloading", "verifying", "swapping", "starting", "health"];
const UPDATE_WORDS = {
  queued: "Waiting for the update helper…", downloading: "Downloading the new build…",
  verifying: "Checking the download…", swapping: "Putting the new build in place…",
  starting: "Restarting sensorsd…", health: "Waiting for the new build to answer…",
  "rolling-back": "The new build didn't come up. Putting the previous one back…",
};
const CHANNEL = { stable: "Follows the stable channel: releases.", dev: "Follows the dev channel: the newest build of the dev branch." };
const up = { info: null, build: null, busy: false, gone: false, error: null, note: null, asked: undefined, panel: null };
export const updating = () => up.busy || !!(up.info && up.info.running);
export const watching = () => updating() || !!(up.info && up.info.check.running);
const buildOf = (b) => !b || !b.version ? "another build" : b.version + (b.commit ? "+" + b.commit.slice(0, 7) : "");

// How the last run ended: a tone and the words.
function outcome(last) {
  const why = last.message ? last.message.charAt(0).toUpperCase() + last.message.slice(1) + "." : "";
  if (last.state === "done") return ["ok", "Updated to " + buildOf(last.to) + " on " + moment(last.at) + "."];
  if (last.state === "refused") return ["hint", last.code === "up_to_date" ? "Already on the newest build (" + moment(last.at) + ")." : "Nothing was changed on " + moment(last.at) + ". " + why];
  if (last.state === "rolled-back") return ["alert", "The update to " + buildOf(last.to) + " on " + moment(last.at) + " was undone. " + why];
  if (last.state === "rollback-failed") return ["alert", "The update to " + buildOf(last.to) + " on " + moment(last.at) + " failed. " + why];
  return ["alert", why || "The last update didn't finish."];
}

function software() {
  const sec = up.panel || (up.panel = el("section", { class: "card panel", "aria-labelledby": "software-title" }));
  const u = up.info;
  const held = sec.contains(document.activeElement) ? document.activeElement.dataset.act : null;
  const head = (...buttons) => el("div", { class: "panel-head" },
    el("div", null, el("h2", { id: "software-title", text: "Software" }), el("p", { class: "hint", text: "The build this box runs, and updating it." })),
    el("div", { class: "row" }, buttons));
  if (!u) {
    sec.replaceChildren(head(), el("div", { class: "rowline" }, el("p", { class: "hint", text: "Asking the box…" })));
    return sec;
  }
  const working = updating();
  const check = el("button", { type: "button", class: "btn quiet", "data-act": "check", text: u.check.running ? "Checking…" : "Check now",
    disabled: !u.available || working || u.check.running, onclick: askCheck });
  const install = u.update_available || working ? el("button", { type: "button", class: "btn", "data-act": "install",
    text: working ? "Updating…" : "Install update", disabled: !u.available || working, onclick: askInstall }) : null;
  const rows = [rowline("Installed", u.current.build, (CHANNEL[u.channel] || "") + (u.auto ? " Updates install by themselves." : ""))];
  const checked = u.check.running ? "Checking now…"
    : u.check.error ? "The last check, on " + moment(u.check.at) + ", didn't get through: " + u.check.error + "."
    : u.latest ? "Checked " + moment(u.latest.checked) + "."
    : u.check_interval_h ? "The box looks every " + span(u.check_interval_h * 3600) + " when it is online." : "The box only looks when asked.";
  rows.push(el("div", { class: "rowline" },
    el("div", { class: "rowtext" }, "Newest on the " + u.channel + " channel", el("p", { class: "hint", text: checked })),
    el("div", { class: "rowval soft", text: u.latest ? u.latest.build : "Not checked yet" }),
    !u.latest ? null : u.update_available ? flag("warn", "update available") : flag("", "up to date")));
  if (working) {
    const step = UPDATE_STEPS.indexOf(u.state);
    const words = up.gone ? "The box is restarting. This page carries on when it answers…"
      : (UPDATE_WORDS[u.state] || "Starting…") + (step < 0 ? "" : " Step " + (step + 1) + " of " + UPDATE_STEPS.length + ".");
    rows.push(el("div", { class: "rowline" }, el("p", { class: "working", role: "status", id: "update-progress", text: words }),
      el("p", { class: "hint", text: "Readings pause for a few seconds while sensorsd restarts. If the new build doesn't answer, the box goes back to the one it has now." })));
  } else if (u.last) {
    const [tone, words] = outcome(u.last);
    rows.push(el("div", { class: "rowline" }, el("p", { class: tone, id: "update-outcome", role: tone === "alert" ? "alert" : "status", text: words })));
  }
  if (up.error) rows.push(el("div", { class: "rowline" }, el("p", { class: "alert", role: "alert", text: up.error })));
  if (up.note) rows.push(el("div", { class: "rowline" }, el("p", { class: "hint", text: up.note })));
  if (u.problem) rows.push(el("div", { class: "rowline" }, el("p", { class: "alert", text: u.problem.charAt(0).toUpperCase() + u.problem.slice(1) + "." })));
  if (!u.available) {
    rows.push(el("div", { class: "rowline" }, el("p", { class: "hint" }, "This box can't update itself yet: the update helper isn't installed. Run ",
      el("code", { class: "mono", text: "scripts/install" }), " on it once more; after that, updates are installed from here.")));
  }
  sec.replaceChildren(head(check, install), ...rows);
  const again = held && sec.querySelector('[data-act="' + held + '"]');
  if (again && !again.disabled) again.focus();
  return sec;
}

function showUpdate(info) {
  // A different build answering means this page's scripts are the old build's.
  if (up.build && info.current.build !== up.build) { location.reload(); return; }
  up.build = info.current.build;
  up.gone = false;
  if (!info.running) up.busy = false;
  if (up.asked !== undefined && !info.check.running) {
    up.note = info.check.at === up.asked ? "The update helper didn't answer the check. Is sensorsd-update.path enabled on the box?" : null;
    up.asked = undefined;
  }
  up.info = info;
  software();
}

export async function loadUpdate() {
  try {
    showUpdate(await api("/api/update", null, 5));
  } catch (e) {
    // sensorsd restarts in the middle of an update; that silence is expected.
    if (e.network && updating() && !up.gone) { up.gone = true; software(); }
  }
}

async function askCheck() {
  up.error = up.note = null;
  up.asked = up.info ? up.info.check.at : null;
  try { showUpdate(await post("/api/update/check")); } catch (e) { up.asked = undefined; up.error = e.message; software(); }
}

async function askInstall() {
  up.error = up.note = null;
  up.busy = true;
  software();
  try { showUpdate(await post("/api/update/start")); } catch (e) { up.busy = false; up.error = e.message; software(); }
}
