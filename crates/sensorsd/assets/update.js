// The Software card on the Settings tab: the build this box runs, and updating it
// (docs/adr/0011-self-update.md).

import { el, api, post, span, moment, rowline, flag } from "./util.js";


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

export function softwarePanel() {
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
  softwarePanel();
}

export async function loadUpdate() {
  try {
    showUpdate(await api("/api/update", null, 5));
  } catch (e) {
    // sensorsd restarts in the middle of an update; that silence is expected.
    if (e.network && updating() && !up.gone) { up.gone = true; softwarePanel(); }
  }
}

async function askCheck() {
  up.error = up.note = null;
  up.asked = up.info ? up.info.check.at : null;
  try { showUpdate(await post("/api/update/check")); } catch (e) { up.asked = undefined; up.error = e.message; softwarePanel(); }
}

async function askInstall() {
  up.error = up.note = null;
  up.busy = true;
  softwarePanel();
  try { showUpdate(await post("/api/update/start")); } catch (e) { up.busy = false; up.error = e.message; softwarePanel(); }
}
