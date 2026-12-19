// The Backup card on the Settings tab (docs/adr/0012-backup.md): one file holding what
// this page has changed and each probe's calibration, read off its circuit, and the way
// to put such a file back. The box checks a whole file before it changes anything.

import { $, el, api, post, meta, date, moment, emit } from "./util.js";

// Reading two circuits' calibration is some thirty commands; putting it back restarts them.
const EXPORT_S = 40, RESTORE_S = 60;
const bk = { panel: null, busy: null, said: [], picked: null, opener: null };
const points = (n) => (n == null ? "" : n === 1 ? "1 point" : n + " points");
// A label in the middle of a sentence; "pH" keeps its capital.
const lower = (label) => label.charAt(0).toLowerCase() + label.slice(1);
const PART = (part) => (part === "settings" ? "settings" : lower(meta(part.split(".")[1]).probe) + " calibration");
const say = (tone, text) => ({ tone, text });

export function backupPanel() {
  const sec = bk.panel || (bk.panel = el("section", { class: "card panel", "aria-labelledby": "backup-title" }));
  const held = sec.contains(document.activeElement) ? document.activeElement.dataset.act : null;
  const pick = el("input", { type: "file", accept: ".json,application/json", hidden: true, "aria-hidden": "true", tabindex: "-1" });
  pick.addEventListener("change", () => { if (pick.files[0]) opened(pick.files[0]); });
  const restore = el("button", { type: "button", class: "btn quiet", "data-act": "restore", text: "Restore from a file…", disabled: !!bk.busy, onclick: () => pick.click() });
  const download = el("button", { type: "button", class: "btn", "data-act": "download", text: bk.busy === "download" ? "Reading the circuits…" : "Download backup", disabled: !!bk.busy, onclick: makeBackup });
  sec.replaceChildren(...[
    el("div", { class: "panel-head" },
      el("div", null, el("h2", { id: "backup-title", text: "Backup" }),
        el("p", { class: "hint", text: "What this page has changed and each probe's calibration, read off its circuit, as one file. Keep it for a circuit that loses its calibration, or a box that is set up again." }))),
    el("div", { class: "rowline" }, el("div", { class: "row backup-acts" }, download, restore), pick),
    bk.busy === "restore" ? el("div", { class: "rowline" }, el("p", { class: "working", role: "status", text: "Restoring. The circuits restart on what they are given; leave the probes where they are…" })) : null,
    ...bk.said.map((s) => el("div", { class: "rowline" }, el("p", { class: s.tone, role: s.tone === "alert" ? "alert" : "status", text: s.text }))),
    el("div", { class: "rowline" }, el("p", { class: "hint", text: "Making a backup changes nothing on the box. Readings wait a few seconds while the circuits are asked. The config file, the history and publisher tokens aren't in it." })),
  ].filter(Boolean));
  const again = held && sec.querySelector('[data-act="' + held + '"]');
  if (again && !again.disabled) again.focus();
  return sec;
}

// What a document carries, part by part: [key, label, what restoring it replaces, whether it starts ticked].
function carried(doc) {
  const parts = [];
  if (doc.settings) parts.push(["settings", "Settings", "Replaces everything changed on this page: the name, the reading interval and the targets.", true]);
  for (const probe of doc.calibration || []) {
    if (!probe.strings) continue;
    const made = probe.record && probe.record.length ? ", calibrated " + date(probe.record[0].at) : "";
    // A circuit that was uncalibrated when backed up: putting that back clears it, so it isn't ticked for you.
    const empty = probe.points === 0;
    parts.push(["calibration." + probe.sensor, meta(probe.sensor).probe + " calibration" + (probe.points == null ? "" : " (" + points(probe.points) + made + ")"),
      (empty ? "The circuit wasn't calibrated when this backup was made: restoring it clears the calibration the " : "Replaces the calibration the ") + meta(probe.sensor).circuit + " circuit holds now. That one can't be had back, unless it is in a backup too.", !empty]);
  }
  return parts;
}

async function makeBackup() {
  bk.busy = "download"; bk.said = [];
  backupPanel();
  try {
    const doc = await api("/api/backup", null, EXPORT_S);
    const name = "sensors-backup-" + new Date(doc.made_at).toLocaleDateString("sv") + ".json";
    const url = URL.createObjectURL(new Blob([JSON.stringify(doc, null, 2) + "\n"], { type: "application/json" }));
    const link = el("a", { href: url, download: name, hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    bk.said = [say("ok", "Saved as " + name + ": " + carried(doc).map(([, label]) => lower(label)).join(", ") + ".")];
    for (const probe of doc.calibration) {
      if (!probe.strings) bk.said.push(say("alert", "The " + meta(probe.sensor).circuit + " circuit couldn't be read, so this backup doesn't hold its calibration: " + probe.error));
    }
  } catch (e) {
    bk.said = [say("alert", "No backup was made. " + e.message)];
  }
  bk.busy = null;
  backupPanel();
}

async function opened(file) {
  bk.said = [];
  let doc = null;
  try { doc = JSON.parse(await file.text()); } catch (e) { /* said below */ }
  const parts = doc && doc.kind === "sensorsd-backup" ? carried(doc) : [];
  if (parts.length === 0) {
    bk.said = [say("alert", doc && doc.kind === "sensorsd-backup" ? file.name + " holds nothing to restore." : file.name + " isn't a backup made by this page.")];
    backupPanel();
    return;
  }
  bk.picked = { doc, parts };
  bk.opener = document.activeElement;
  $("restore-text").textContent = file.name + (doc.made_at ? ", made " + moment(doc.made_at) : "") + (doc.name ? " on “" + doc.name + "”" : "") + (doc.build ? " (sensorsd " + doc.build + ")" : "") + ". Choose what to put back:";
  $("restore-parts").replaceChildren(...parts.map(([key, label, replaces, ticked], i) => el("label", { class: "part", for: "restore-part-" + i },
    el("input", { type: "checkbox", id: "restore-part-" + i, value: key, checked: ticked, onchange: choose }),
    el("span", null, label, el("span", { class: "hint", text: replaces })))));
  choose();
  $("restore").showModal();
}

const chosen = () => [...$("restore-parts").querySelectorAll("input:checked")].map((box) => box.value);
function choose() { $("restore-yes").disabled = chosen().length === 0; }

async function putBack() {
  const want = chosen(), doc = { ...bk.picked.doc };
  if (!want.includes("settings")) delete doc.settings;
  doc.calibration = (doc.calibration || []).filter((probe) => want.includes("calibration." + probe.sensor));
  $("restore").close();
  bk.busy = "restore"; bk.said = [];
  backupPanel();
  let parts = [];
  try {
    parts = (await post("/api/backup/restore", doc, RESTORE_S)).parts;
  } catch (e) {
    parts = (e.body && e.body.parts) || [];
    if (parts.length === 0) bk.said.push(say("alert", e.code === "invalid_backup" ? e.message : "Nothing was restored. " + e.message));
  }
  const went = parts.filter((p) => p.restored);
  if (went.length) bk.said.push(say("ok", "Restored: " + went.map((p) => PART(p.part) + (p.points == null ? "" : " (" + points(p.points) + ")")).join(", ") + "."));
  for (const p of parts) {
    if (!p.restored) bk.said.push(say("alert", "The " + PART(p.part) + " wasn't restored: " + p.error));
    for (const warning of p.warnings || []) bk.said.push(say("hint", warning));
  }
  bk.busy = null;
  backupPanel();
  if (went.length) emit("restored", went.map((p) => p.part));
}

export function buildBackup() {
  $("restore-no").addEventListener("click", () => $("restore").close());
  $("restore-yes").addEventListener("click", putBack);
  $("restore").addEventListener("close", () => { if (bk.opener && bk.opener.isConnected) bk.opener.focus(); });
}
