// Calibration: the record of what each circuit holds, the wizard that stores a
// point, clearing, and putting back a calibration the box kept. The wizard is a small state machine per probe:
//
//   intro → settling ⇄ steady → (right cup?) → saving → saved → the next point … → done
//                │                               └→ not saved → settling
//                ├→ still moving? (asked for, once ten seconds have been watched) → saving
//                └→ won't settle (two minutes without a steady reading) → settling
//
// The introduction can also open on a later point, when the ones it depends on are
// already on the circuit. The save button only works on a steady reading. A reading that keeps moving can
// be saved too, by asking for it and confirming: a probe that drifts a little may
// never hold still. A point is only ever saved by a tap, and Cancel is there in
// every state.

import { $, el, sv, icon, api, post, fmt, date, moment, state, LIMITS, emit } from "./util.js";

const PLANS = {
  ph: {
    name: "pH probe",
    of: "pH",
    title: "Calibrate the pH probe",
    intro: [
      "You need pH 7.00, 4.00 and 10.00 buffers at about room temperature, a cup of clean water for rinsing, and about ten minutes.",
      "The 7.00 step replaces any earlier calibration, so the other two must be done again after it. Each point is saved on its own: you can stop after any of them, and one or two points are a valid, narrower calibration.",
    ],
    steps: [
      { point: "mid", label: "pH 7.00 buffer", ref: 7.0, lo: 6, hi: 8, todo: [
        "Rinse the probe in clean water and shake off the drops.",
        "Stand it in the pH 7.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
      { point: "low", label: "pH 4.00 buffer", ref: 4.0, lo: 1, hi: 6, todo: [
        "Rinse the probe in clean water and shake off the drops, so no 7.00 buffer is carried over.",
        "Stand it in the pH 4.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
      { point: "high", label: "pH 10.00 buffer", ref: 10.0, lo: 8, hi: 13, todo: [
        "Rinse the probe in clean water and shake off the drops.",
        "Stand it in the pH 10.00 buffer with the tip fully covered.",
        "Stir once, gently, then leave it still." ] },
    ],
    refHint: "Buffers shift a little with temperature. If yours isn't near 25 °C, use the value from the table on the bottle.",
    stuck: ["Stir once and let it stand: a probe just out of its storage solution can take a few minutes.", "Check the tip is fully under the surface and no bubble sits on the glass.", "An old or dried-out probe may never settle. Soak it in storage solution for an hour and try again."],
    done: "Rinse the probe and put it back in the tank. Keep the tip wet: store it in its soaker bottle whenever it's out of the water.",
    partial: (n) => "Calibrated at " + n + " of 3 points: accurate near those, less so across the whole range.",
  },
  ec: {
    name: "Conductivity probe",
    of: "conductivity",
    title: "Calibrate the conductivity probe",
    intro: [
      "You need the two calibration solutions, 12,880 and 80,000 µS/cm, at about room temperature, clean water, and a paper towel.",
      "There are three steps, and they only count together: dry, then the low solution, then the high one. Each is saved on its own, but the readings don't change until the last is in.",
    ],
    steps: [
      { point: "dry", label: "Dry, in air", todo: [
        "Take the probe out of the water and dry it completely, between the two plates too.",
        "Hold it in the air, touching nothing." ],
        hint: "The reading should sit at or near zero." },
      { point: "low", label: "12,880 µS/cm solution", ref: 12.88, lo: 0, hi: 200, micro: true, todo: [
        "Stand the probe in the 12,880 µS/cm solution with the sensing area fully under the surface.",
        "Tap it lightly to free any air bubbles caught between the plates." ],
        hint: "Before calibration the reading can be some way from the value on the pouch. Wait for it to hold steady, not for it to be right. It won't change after this step either: the low point takes effect together with the high one." },
      { point: "high", label: "80,000 µS/cm solution", ref: 80.0, lo: 0, hi: 200, micro: true, todo: [
        "Rinse the probe in clean water and dry it.",
        "Stand it in the 80,000 µS/cm solution, fully covered, and tap out any bubbles." ],
        hint: "Wait for the reading to hold steady, not for it to be right." },
    ],
    refHint: "If the solution is more than 5 °C away from 25 °C, use the value from the table on its packaging.",
    stuck: ["Tap the probe to free any bubble caught between the plates.", "Check the sensing area is fully under the surface and not touching the cup.", "A reading of zero in a solution means the probe isn't measuring it: check that it's plugged in."],
    done: "Rinse the probe and put it back in the tank.",
    partial: () => "The low and high solutions only take effect together: until the last step is saved, the circuit counts as uncalibrated.",
  },
};
const POINT = { mid: "Mid", low: "Low", high: "High", dry: "Dry" };

// A solution's value as a person reads it off the bottle; the box keeps conductivity in mS/cm.
const solution = (sensor, v) => (v == null ? "in air" : sensor === "ph" ? "pH " + v.toFixed(2) : Math.round(v * 1000).toLocaleString() + " µS/cm");
const reading = (sensor, v) => (v == null ? "–" : fmt(sensor, v) + (sensor === "ph" ? "" : " " + (state.unitOf[sensor] || "")));

// ---- the record ------------------------------------------------------------

// What a response the box doubts most likely means. One side short of the 90 % a healthy probe gives
// (the box's own rule) points at that side's buffer before it points at the probe.
function offResponse(slope) {
  const acid = slope.acid_pct < 90, base = slope.base_pct < 90;
  if (base && !acid) return "The base side came out at " + slope.base_pct.toFixed(1) + " %, a little under the 90 % a healthy probe gives. With the acid side fine, suspect the pH 10.00 buffer first: it takes up carbon dioxide from the air and drifts down once opened. Redo that point with fresh buffer.";
  if (acid && !base) return "The acid side came out at " + slope.acid_pct.toFixed(1) + " %, a little under the 90 % a healthy probe gives. With the base side fine, suspect the pH 4.00 buffer or a point saved before the reading settled. Redo that point with fresh buffer.";
  if (acid && base) return "Both sides of the probe's response are under 90 %. Calibrate again with fresh buffers; if it stays, the probe is ageing and due for replacement.";
  return "The probe's offset at pH 7 is larger than a healthy probe's. Calibrate again starting with fresh 7.00 buffer; if it stays, the probe is ageing.";
}

function nudge(s) {
  if (s.error) return ["bad", "The box can't ask the circuit right now: " + s.error];
  if (s.points === 0) return ["act", "Not calibrated. Don't rely on these readings until it is."];
  if (s.slope && s.slope.health === "check") return ["info", offResponse(s.slope)];
  if (s.sensor === "ph" && s.points < s.max_points) return ["", PLANS.ph.partial(s.points)];
  if (s.sensor === "ec" && s.points < s.max_points) return ["", "Calibrated with a single solution: accurate near it, less so across the whole range."];
  if (s.last_calibrated == null) return ["", "Calibrated, but this box has no record of when. Calibrating again will start one."];
  if (s.recalibrate_after_days != null && s.age_days > s.recalibrate_after_days) return ["act", "Last calibrated over a year ago. It's time to calibrate again."];
  return ["", "Nothing to do."];
}

function showCalibration(data) {
  state.calibration = data;
  const root = $("cal");
  root.replaceChildren();
  let act = false;
  for (const s of data.sensors) {
    const plan = PLANS[s.sensor];
    const rows = plan.steps.map((step) => {
      const held = s.record.find((p) => p.point === step.point);
      return el("tr", { class: held ? "" : "empty" },
        el("th", { scope: "row", text: POINT[step.point] }),
        el("td", { text: held ? solution(s.sensor, held.reference != null ? held.reference : step.ref) : solution(s.sensor, step.ref) }),
        el("td", { class: "mono", text: held ? reading(s.sensor, held.reading) : "–" }),
        el("td", { text: held ? moment(held.at) : "not saved" }));
    });
    const facts = [];
    facts.push("On the circuit: " + (s.points == null ? "unknown" : s.points + " of " + s.max_points + (s.sensor === "ec" ? " (dry and low count with high)" : " points")));
    if (s.slope && s.slope.health) {
      const offset = s.slope.zero_mv == null ? "" : ", offset " + s.slope.zero_mv.toFixed(1) + " mV";
      facts.push("Probe response " + (s.slope.health === "good" ? "good" : "needs a look") + ": acid side " + s.slope.acid_pct.toFixed(1) + " %, base side " + s.slope.base_pct.toFixed(1) + " %" + offset);
    }
    if (s.points > 0 && s.record.length === 0) facts.push("These points weren't saved from this box, so it has no record of them.");
    const [tone, words] = nudge(s);
    act = act || tone !== "";
    const open = el("button", { type: "button", class: "btn", text: "Calibrate…", "data-calibrate": s.sensor, disabled: !!wiz, onclick: () => openWizard(s.sensor) });
    const clear = el("button", { type: "button", class: "btn quiet", text: "Clear…", disabled: !!wiz, onclick: () => askClear(s.sensor, plan.name, clear) });
    root.append(el("section", { class: "card panel", "aria-labelledby": "cal-" + s.sensor },
      el("div", { class: "panel-head" },
        el("div", null, el("h2", { id: "cal-" + s.sensor, text: plan.name }),
          el("p", { class: "hint", text: s.last_calibrated == null ? "No calibration on record" : "Last calibrated " + date(s.last_calibrated) + (s.age_days === 0 ? ", today" : ", " + s.age_days + (s.age_days === 1 ? " day ago" : " days ago")) })),
        el("div", { class: "row" }, clear, open)),
      el("div", { class: "tablewrap" }, el("table", { class: "record" },
        el("caption", { class: "sr", text: plan.name + ": the calibration in force" }),
        el("thead", null, el("tr", null, ["Point", "Solution", "Read", "Saved"].map((h) => el("th", { scope: "col", text: h })))),
        el("tbody", null, rows))),
      facts.map((text) => el("p", { class: "hint fact", text })),
      s.earlier.length ? el("p", { class: "hint fact", text: "Earlier calibrations: " + [...new Set(s.earlier.map(date))].join(", ") + "." }) : null,
      earlierStates(s, plan),
      el("p", { class: "nudge " + tone }, tone === "info" ? icon("info") : el("span", { class: "dot" }), el("span", { text: words }))));
  }
  // What was read before a calibration is on the old scale, and can be dropped here.
  if (data.sensors.length) {
    const forget = (text, path, title) => { const b = el("button", { type: "button", class: "btn quiet", text, disabled: !!wiz, onclick: () => askForget(path, title, b) }); return b; };
    root.append(el("section", { class: "card panel", "aria-labelledby": "cal-stored" },
      el("div", { class: "panel-head" }, el("div", null, el("h2", { id: "cal-stored", text: "Stored readings" }),
        el("p", { class: "hint", text: "Readings taken before a calibration are on the old scale, and stay in the charts and the trend until they age out. Clearing deletes them from this box. The calibration record stays." }))),
      el("div", { class: "row" },
        data.sensors.map((s) => forget("Clear " + PLANS[s.sensor].of + " readings…", "/api/history/" + s.sensor + "/clear", "Delete the stored " + PLANS[s.sensor].of + " readings?")),
        forget("Clear all readings…", "/api/history/clear", "Delete every stored reading?"))));
  }
  if (data.sensors.length === 0) root.append(el("p", { class: "hint", text: "This box has no probe that is calibrated here." }));
  $("cal-dot").hidden = !act;
  $("cal-dot").className = "dot warn";
  emit("calibration");
}

export async function loadCalibration() {
  try {
    showCalibration(await api("/api/calibration"));
  } catch (e) {
    if (!e.network) $("cal").replaceChildren(el("p", { class: "alert", text: "Calibration state couldn't be loaded: " + e.message }));
  }
}

// ---- asking first, clearing, and putting an earlier state back ---------------

// A probe's name inside a sentence: "pH probe" keeps its capital H.
const midSentence = (name) => name.replace(/^C/, "c");

// What the confirm dialog is about: { opener, run, working }. `run` does it and returns the box's warnings, if any.
let asking = null;
function ask(opener, title, text, yes, run, working) {
  asking = { opener, run, working };
  $("confirm-title").textContent = title;
  $("confirm-text").textContent = text;
  $("confirm-msg").textContent = ""; $("confirm-msg").className = "";
  $("confirm-yes").textContent = yes;
  $("confirm-yes").disabled = false; $("confirm-yes").hidden = false;
  $("confirm-no").textContent = "Cancel"; $("confirm-no").disabled = false;
  $("confirm").showModal();
}
function askClear(sensor, name, opener) {
  ask(opener, "Clear the " + midSentence(name) + "'s calibration?",
    "The circuit forgets every stored point, and readings are uncalibrated until you calibrate again. The box keeps what the circuit holds now under Earlier states, so it can be put back.",
    "Clear calibration", async () => (await post("/api/calibration/" + sensor + "/clear", null, 40)).warnings);
}
function askForget(path, title, opener) {
  ask(opener, title,
    "They go from this box's charts, history and API for good, along with any that seedypod hasn't been sent yet. What seedypod already has stays there. This can't be undone.",
    "Delete readings", async () => { await post(path); emit("forgotten"); });
}
$("confirm-no").addEventListener("click", () => $("confirm").close());
$("confirm").addEventListener("cancel", (event) => { if ($("confirm-no").disabled) event.preventDefault(); });
$("confirm").addEventListener("close", () => { if (asking && asking.opener.isConnected) asking.opener.focus(); });
$("confirm-yes").addEventListener("click", async () => {
  const yes = $("confirm-yes"), no = $("confirm-no"), msg = $("confirm-msg");
  yes.disabled = true;
  if (asking.working) { no.disabled = true; msg.className = "hint"; msg.textContent = asking.working; }
  try {
    const warnings = await asking.run();
    loadCalibration();
    emit("recalibrated");
    if (!warnings || !warnings.length) return $("confirm").close();
    // Done, with something the box wants said: it stays up until it has been read.
    msg.className = "notice"; msg.textContent = warnings.join(" ");
    yes.hidden = true; no.disabled = false; no.textContent = "Close";
  } catch (e) {
    msg.className = "alert";
    msg.textContent = e.message;
    yes.disabled = false; no.disabled = false;
  }
});

// Sensors whose earlier states are showing, so a redrawn record keeps them open.
const showing = new Set();

function whyKept(why) {
  const [when, what] = why.split(":");
  const point = POINT[what] ? "the " + POINT[what].toLowerCase() + " point" : what;
  if (why === "restored") return "put back from an earlier state or a backup";
  if (when === "after") return "after " + point + " was saved";
  if (what === "clear") return "before it was cleared";
  if (what === "restore") return "before a restore replaced it";
  return when === "before" ? "before a new " + (POINT[what] || what).toLowerCase() + " point replaced it" : why;
}

// The calibrations the box has kept for this probe (ADR 0013), asked for when the list is opened.
function earlierStates(s, plan) {
  const list = el("div", { class: "states" });
  const box = el("details", { class: "earlier" }, el("summary", { text: "Earlier states" }),
    el("p", { class: "hint", text: "The box keeps what the circuit holds after each saved point, and before a clear or a new first point replaces it. Restoring one replaces the calibration on the circuit." }), list);
  let asked = false;
  const load = async () => {
    asked = true;
    list.replaceChildren(el("p", { class: "hint", text: "Loading…" }));
    try {
      const data = await api("/api/calibration/" + s.sensor + "/snapshots");
      if (!data.snapshots.length) return list.replaceChildren(el("p", { class: "hint", text: "None yet. The first is kept when a point is next saved." }));
      list.replaceChildren(...data.snapshots.map((kept) => {
        const points = kept.record.map((p) => solution(s.sensor, p.reference != null ? p.reference : (plan.steps.find((step) => step.point === p.point) || {}).ref)).join(", ");
        const count = kept.points + (kept.points === 1 ? " point" : " points") + " on the circuit";
        const restore = el("button", { type: "button", class: "btn quiet", text: "Restore…", disabled: !!wiz, "aria-label": "Restore the calibration of " + moment(kept.at),
          onclick: () => ask(restore, "Restore the " + midSentence(plan.name) + "'s calibration of " + moment(kept.at) + "?",
            "The calibration on the circuit is replaced by the one it held then: " + count + (points ? " (" + points + ")" : "") + ". What it holds now is kept here first. Readings are marked as doubted for the next two minutes.",
            "Restore it", async () => (await post("/api/calibration/" + s.sensor + "/snapshots/" + kept.id + "/restore", null, 90)).warnings,
            "Restoring. This takes up to half a minute; leave the page open.") });
        return el("div", { class: "state" },
          el("div", null, el("p", { text: moment(kept.at) }), el("p", { class: "hint", text: count + ", " + whyKept(kept.why) + (points ? ". " + points + "." : ".") })),
          restore);
      }));
    } catch (e) {
      asked = false;
      list.replaceChildren(el("p", { class: "alert", text: e.network ? e.message : "The earlier states couldn't be loaded: " + e.message }));
    }
  };
  box.addEventListener("toggle", () => {
    if (box.open) { showing.add(s.sensor); if (!asked) load(); } else showing.delete(s.sensor);
  });
  if (showing.has(s.sensor)) { box.open = true; load(); }
  return box;
}

// ---- the steady rule ---------------------------------------------------------

// Whether the watched reading has held still: the highest and lowest of the
// last ten seconds differ by less than the probe's threshold. `samples` are the
// box's own, each with the time the probe was read.
export function judge(sensor, step, samples) {
  const rule = LIMITS.steady;
  if (!samples.length) return { steady: false, have: 0 };
  const at = (s) => Date.parse(s.ts), newest = at(samples[samples.length - 1]);
  const recent = samples.filter((s) => newest - at(s) <= rule.windowS * 1000);
  const have = Math.min(rule.windowS, (newest - at(samples[0])) / 1000);
  const values = recent.map((s) => s.value), mean = values.reduce((a, b) => a + b, 0) / values.length;
  const spread = Math.max(...values) - Math.min(...values);
  const limit = sensor === "ph" ? rule.ph : Math.max(Math.abs(mean) * rule.ecFraction, rule.ecFloor);
  // Zero is right in air and nowhere else: in a solution it means the probe isn't measuring it.
  const dead = sensor === "ec" && step.ref != null && mean <= 0;
  const watched = have >= rule.windowS - 1.5 && recent.length >= 4;
  return { steady: !dead && watched && spread < limit, watched, have, spread, limit, mid: (Math.max(...values) + Math.min(...values)) / 2,
    since: at(recent[0]), mean, dead, value: values[values.length - 1] };
}

// Whether a steady reading is so far from the solution's value that the probe may be in the wrong cup.
export function wrongCup(sensor, step, value, ref) {
  const rule = LIMITS.rightCup;
  if (sensor === "ph") return Math.abs(value - ref) > rule.ph;
  if (ref == null) return Math.abs(value) > rule.dry;
  return Math.abs(value - ref) > ref * rule.ecFraction;
}

// ---- the wizard --------------------------------------------------------------

// { sensor, plan, at (-1 the introduction), screen, samples, saved [labels], … }
let wiz = null;
// Counts every change of screen, so a loop or a request left behind knows it.
let turn = 0;
const root = () => $("wizard");
const phoneWide = window.matchMedia("(max-width: 899px)");

function openWizard(sensor) {
  wiz = { sensor, plan: PLANS[sensor], at: -1, screen: "intro", samples: [], saved: [], busy: false };
  root().hidden = false;
  $("cal-layout").classList.add("open");
  hush();
  for (const b of $("cal").querySelectorAll("button")) b.disabled = true;
  // The screen stays on only where the browser allows it, which plain http doesn't; the introduction says so.
  if (navigator.wakeLock) navigator.wakeLock.request("screen").then((lock) => { if (wiz) wiz.lock = lock; else lock.release(); }, () => {});
  show("intro");
}

// On a phone the wizard is the whole screen, so everything behind it is out of reach.
function hush() {
  const cover = !!wiz && phoneWide.matches;
  for (const node of [document.querySelector(".side"), document.querySelector(".tabbar"), $("cal"), document.querySelector("#tab-calibration .head")]) node.inert = cover;
}
phoneWide.addEventListener("change", hush);

// The session is over: the box stops doubting this probe's readings for being handled. If the
// word never arrives, the box ends the session itself two minutes after its last look at the probe.
const endSession = (sensor) => post("/api/calibration/" + sensor + "/done").catch(() => {});

function closeWizard() {
  if (!wiz || wiz.busy) return;
  turn++;
  const { sensor, lock } = wiz;
  if (lock) lock.release();
  wiz = null;
  endSession(sensor).then(() => emit("recalibrated"));
  root().hidden = true;
  $("cal-layout").classList.remove("open");
  hush();
  // The record is drawn again, so the button that opened this is a new one.
  loadCalibration().then(() => {
    const again = document.querySelector('[data-calibrate="' + sensor + '"]');
    if (again) again.focus();
  });
  emit("recalibrated");
}
$("wiz-cancel").addEventListener("click", closeWizard);
$("wiz-later").addEventListener("click", closeWizard);
$("wiz-go").addEventListener("click", () => wiz && wiz.go && wiz.go());
$("wiz-back").addEventListener("click", () => wiz && wiz.back && wiz.back());
root().addEventListener("keydown", (event) => { if (event.key === "Escape" && wiz && !wiz.busy) closeWizard(); });

const para = (text, cls) => el("p", { class: cls || "gap", text });

// One screen: its heading, its body, what the big button does. Focus goes to the heading.
function show(screen, detail) {
  const { plan, sensor } = wiz, step = plan.steps[wiz.at];
  const body = $("wiz-body"), go = $("wiz-go"), back = $("wiz-back"), later = $("wiz-later"), cancel = $("wiz-cancel");
  turn++;
  wiz.screen = screen;
  root().dataset.state = screen;
  body.replaceChildren();
  $("wiz-say").textContent = "";
  go.disabled = false; go.hidden = false; back.hidden = true;
  later.hidden = wiz.saved.length === 0 || screen === "done";
  cancel.hidden = wiz.saved.length > 0 || screen === "done";
  cancel.disabled = false; later.disabled = false;
  const steps = plan.steps.length;
  const where = wiz.at < 0 ? "Before you start" : "Step " + Math.min(wiz.at + 1, steps) + " of " + steps;
  let title = plan.title;

  if (screen === "intro") {
    for (const text of plan.intro) body.append(para(text));
    body.append(para("Keep your phone's screen on while you work: the page can't hold it awake, and a sleeping phone stops watching the reading.", "hint gap"));
    go.textContent = "Start";
    wiz.go = () => { wiz.at = 0; show("step"); };
    // A later point the box would take now (its order rules): pH needs any point on the circuit, conductivity the step before.
    const held = state.calibration && state.calibration.sensors.find((s) => s.sensor === sensor);
    const open = (i) => held && (sensor === "ph" ? held.points >= 1 : held.record.some((p) => p.point === plan.steps[i - 1].point));
    const later = plan.steps.map((_, i) => i).filter((i) => i > 0 && open(i));
    if (later.length) body.append(
      para("Or go straight to a later point. The ones before it stay as they were saved.", "hint gap"),
      el("div", { class: "row wiz-jump" }, later.map((i) => el("button", { type: "button", class: "btn quiet", text: plan.steps[i].label, onclick: () => { wiz.at = i; show("step"); } }))));
  } else if (screen === "step") {
    title = step.label;
    body.append(el("ol", null, step.todo.map((text) => el("li", { text }))));
    if (step.hint) body.append(para(step.hint, "hint"));
    wiz.num = el("span", { text: "–" });
    wiz.sign = el("span", { class: "wiz-sign", "aria-hidden": "true" });
    wiz.words = el("p", { class: "wiz-words", text: "Settling…" });
    wiz.note = el("p", { class: "hint" });
    wiz.trace = sv("polyline", { class: "trace" });
    wiz.band = [sv("line", { class: "band" }), sv("line", { class: "band" })];
    body.append(el("div", { class: "live", role: "group", "aria-label": "Live reading" },
      el("div", { class: "live-now" }, wiz.sign,
        el("div", null, el("p", { class: "value" }, wiz.num, " ", el("span", { class: "of", text: state.unitOf[sensor] || "" })), wiz.words)),
      (() => { const svg = sv("svg", { class: "tracebox", viewBox: "0 0 300 44", preserveAspectRatio: "none", "aria-hidden": "true" }); svg.append(...wiz.band, wiz.trace); return svg; })(),
      el("p", { class: "hint", text: "The dashed lines are how far apart the last ten seconds may be and still count as steady." }),
      wiz.note));
    wiz.input = null;
    if (step.ref != null) {
      const shown = step.micro ? String(Math.round(step.ref * 1000)) : step.ref.toFixed(2);
      wiz.input = el("input", { id: "wiz-ref", type: "number", inputmode: "decimal", step: step.micro ? "1" : "0.01", value: shown, "aria-describedby": "wiz-ref-hint wiz-ref-msg" });
      wiz.refMsg = el("p", { id: "wiz-ref-msg", class: "alert", role: "alert" });
      body.append(el("div", { class: "field" },
        el("label", { for: "wiz-ref", text: step.micro ? "Solution value, µS/cm" : "Buffer value, pH" }), wiz.input,
        el("p", { id: "wiz-ref-hint", class: "hint", text: plan.refHint }), wiz.refMsg));
    }
    go.textContent = "Save this point";
    go.disabled = true;
    wiz.go = () => save(false);
    back.textContent = "Save anyway…";
    wiz.back = () => save(false, true);
    wiz.samples = [];
    wiz.steady = false;
    wiz.since = performance.now();
    wiz.liveError = null;
    watch(turn);
  } else if (screen === "cup") {
    title = step.ref == null ? "Is the probe dry?" : "Is this the right cup?";
    body.append(para(step.ref == null
      ? "The probe reads " + reading(sensor, detail.value) + ". In air it should read close to zero. Dry it again, between the plates too, and check it isn't touching anything."
      : "The probe reads " + reading(sensor, detail.value) + ", a long way from " + solution(sensor, detail.ref) + ". Check the label on the bottle before saving."));
    if (sensor === "ec" && step.ref != null) body.append(para("A conductivity probe that has never been calibrated can read some way off. If the bottle is right, save.", "hint gap"));
    go.textContent = "Yes, save it";
    wiz.go = () => save(true);
    back.hidden = false; back.textContent = "Go back";
    wiz.back = () => show("step");
  } else if (screen === "moving") {
    title = "Save a reading that's still moving?";
    body.append(para("The probe reads " + reading(sensor, detail.value) + ", and the last ten seconds differ by " + fmt(sensor, detail.spread) + ". Steady is under " + fmt(sensor, detail.limit) + "."));
    body.append(para("A probe that drifts a little may never hold still. The circuit stores whatever it reads at the moment you save, so a point saved while the reading moves is that much less exact."));
    if (detail.cup) body.append(para(step.ref == null ? "In air it should also read close to zero: check the probe is dry and touching nothing."
      : "It is also a long way from " + solution(sensor, detail.ref) + ": check the label on the bottle.", "notice gap"));
    go.textContent = "Save anyway";
    wiz.go = () => save(true);
    back.hidden = false; back.textContent = "Go back";
    wiz.back = () => show("step");
  } else if (screen === "saving") {
    title = step.label;
    body.append(para("Saving the point to the circuit. Leave the probe where it is."));
    go.textContent = "Saving…";
    go.disabled = true; cancel.disabled = true; later.disabled = true;
  } else if (screen === "saved") {
    title = "Saved: " + step.label;
    body.append(el("p", { class: "wiz-done" }, icon("check"), el("span", { text: detail.read == null ? "The point is stored on the circuit." : "The probe read " + reading(sensor, detail.read) + " in it. The point is stored on the circuit." })));
    for (const text of detail.warnings) body.append(para(text, "notice gap"));
    const next = plan.steps[wiz.at + 1];
    if (next) {
      body.append(para("Next: " + next.label + ". " + (wiz.at + 1 < steps ? plan.partial(wiz.at + 1) : "")));
      go.textContent = "Next: " + next.label;
      wiz.go = () => { wiz.at++; show("step"); };
    } else {
      go.textContent = "Finish";
      wiz.go = () => { wiz.at++; show("done"); };
    }
  } else if (screen === "stuck") {
    title = "The reading won't settle";
    body.append(para("It has moved for two minutes" + (detail && detail.spread != null ? " (the last ten seconds differ by " + fmt(sensor, detail.spread) + ")" : "") + ". Nothing was saved, and the calibration is as it was before this step."));
    body.append(el("ul", null, plan.stuck.map((text) => el("li", { text }))));
    body.append(para("If it only drifts slowly, try again and use Save anyway once it's close to holding.", "hint gap"));
    go.textContent = "Try again";
    wiz.go = () => show("step");
  } else if (screen === "unsaved") {
    title = "That point wasn't saved";
    body.append(para(detail.message, "alert"));
    body.append(para(detail.code === "unconfirmed" ? "The box can't tell whether the circuit took it. Trying again is harmless if it did."
      : "Nothing changed on the circuit: the calibration is as it was before this step."));
    go.textContent = "Try again";
    wiz.go = () => show("step");
  } else {
    title = "Finished";
    body.append(el("p", { class: "wiz-done" }, icon("check"), el("span", { text: "Saved: " + wiz.saved.join(", ") + "." })));
    body.append(para(plan.done));
    body.append(para("Readings taken during this calibration are marked as doubted and left out of the charts' figures. From here on they count again, so put the probe back now.", "hint gap"));
    go.textContent = "Done";
    wiz.go = closeWizard;
  }
  $("wiz-step").textContent = where;
  $("wiz-title").textContent = title;
  $("wiz-title").focus();
}

// The live reading, moved on by each answer: the number, the trace, and whether the button may be pressed.
function tick() {
  const { sensor, plan } = wiz, step = plan.steps[wiz.at], go = $("wiz-go");
  const j = judge(sensor, step, wiz.samples);
  const was = wiz.steady;
  wiz.steady = j.steady && !wiz.liveError;
  wiz.judged = j;
  if (j.value != null) wiz.num.textContent = fmt(sensor, j.value);
  const values = wiz.samples.map((s) => s.value);
  if (values.length > 1) {
    // Room for the trace and for the band the last ten seconds must fit between.
    const lo = Math.min(...values, j.mid - j.limit / 2), hi = Math.max(...values, j.mid + j.limit / 2);
    const room = Math.max(hi - lo, sensor === "ph" ? 0.1 : Math.max(Math.abs(hi) * 0.05, 0.02));
    const t0 = Date.parse(wiz.samples[0].ts), t1 = Date.parse(wiz.samples[values.length - 1].ts);
    const x = (t) => 300 - ((t1 - t) / (LIMITS.steady.keepS * 1000)) * 300, y = (v) => 40 - ((v - (hi + lo) / 2) / room + 0.5) * 36;
    wiz.trace.setAttribute("points", wiz.samples.map((s) => x(Date.parse(s.ts)).toFixed(1) + "," + y(s.value).toFixed(1)).join(" "));
    wiz.trace.dataset.from = String(t0);
    wiz.band.forEach((line, i) => {
      const at = y(j.mid + (i ? -1 : 1) * j.limit / 2).toFixed(1);
      for (const [name, value] of [["x1", x(j.since).toFixed(1)], ["x2", "300"], ["y1", at], ["y2", at]]) line.setAttribute(name, value);
      line.removeAttribute("visibility");
    });
  } else {
    wiz.trace.setAttribute("points", "");
    for (const line of wiz.band) line.setAttribute("visibility", "hidden");
  }
  let words, note, sign = "waiting";
  if (wiz.liveError) { words = "Not reading"; note = wiz.liveError; sign = "error"; }
  else if (j.dead) { words = "No signal"; note = "The probe reads zero, so it isn't measuring the solution. Check that it's plugged in, that the sensing area is under the surface, and that no air is caught between the plates."; sign = "error"; }
  else if (wiz.steady) { words = "Steady. Save now."; note = "The last ten seconds agree to within " + fmt(sensor, j.spread) + "."; sign = "check"; }
  else if (j.have < LIMITS.steady.windowS - 1.5) { words = "Settling…"; note = "Watching the reading: " + Math.round(j.have) + " of " + LIMITS.steady.windowS + " seconds so far."; }
  else { words = "Settling…"; note = "Still moving: the last ten seconds differ by " + fmt(sensor, j.spread) + ", and steady is under " + fmt(sensor, j.limit) + ". Give it a moment."; }
  if (wiz.words.textContent !== words) { wiz.words.textContent = words; wiz.sign.replaceChildren(icon(sign)); }
  wiz.note.textContent = note;
  root().dataset.state = wiz.steady ? "steady" : "step";
  go.disabled = !wiz.steady;
  // A reading that has been watched long enough to judge, and moves, can be saved by asking.
  $("wiz-back").hidden = wiz.steady || !!wiz.liveError || j.dead || !j.watched;
  if (wiz.steady && !was) $("wiz-say").textContent = "Steady. Save now.";
  if (!wiz.steady && was) { $("wiz-say").textContent = ""; wiz.since = performance.now(); }
  // Two minutes without a steady reading ends the step with advice, not a spinner.
  if (!wiz.steady && !wiz.liveError && (performance.now() - wiz.since) / 1000 > LIMITS.giveUpS) show("stuck", j);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Once a second while a step is showing, ask the box what the watched probe has read.
// The box does the reading; this only looks. Nothing is asked while the page is out of sight.
async function watch(mine) {
  while (wiz && turn === mine) {
    if (!document.hidden && state.tab === "calibration") {
      try {
        const live = await post("/api/readings/" + wiz.sensor + "/live", null, 8);
        if (!wiz || turn !== mine) return;
        wiz.liveError = live.error;
        wiz.samples = live.samples;
      } catch (e) {
        if (!wiz || turn !== mine) return;
        wiz.liveError = e.message;
        wiz.samples = [];
      }
      tick();
      if (!wiz || turn !== mine) return;
    }
    await sleep(1000);
  }
}

async function save(sure, moving) {
  // This wizard and its step, held from here on: by the time the box answers, `wiz` may be another probe's.
  const mine = wiz, sensor = mine.sensor, step = mine.plan.steps[mine.at];
  if (!sure && !moving && !mine.steady) return;
  let body = {}, ref = step.ref;
  if (mine.input) {
    const typed = Number(mine.input.value);
    const value = step.micro ? typed / 1000 : typed;
    // As the box checks it: a pH buffer may sit on either bound, a conductivity must be above zero.
    const low = step.micro ? value <= step.lo : value < step.lo;
    if (mine.input.value.trim() === "" || !Number.isFinite(value) || low || value > step.hi) {
      mine.refMsg.textContent = step.micro ? "Enter the solution's value in µS/cm, as printed on it (for example 12880)."
        : "Enter the buffer's pH, between " + step.lo + " and " + step.hi + ".";
      mine.input.focus();
      return;
    }
    body = { reference: value };
    ref = value;
  }
  const value = mine.judged ? mine.judged.value : null;
  if (moving) return show("moving", { ...mine.judged, ref, cup: value != null && wrongCup(sensor, step, value, ref) });
  if (!sure && value != null && wrongCup(sensor, step, value, ref)) { mine.asked = { value, ref }; return show("cup", { value, ref }); }
  mine.busy = true;
  show("saving");
  const now = turn;
  try {
    const result = await post("/api/calibration/" + sensor + "/" + step.point, body, 40);
    mine.busy = false;
    if (wiz !== mine || turn !== now) return;
    mine.saved.push(step.label);
    // The last point ends the session, whatever happens to this page next.
    if (!mine.plan.steps[mine.at + 1]) endSession(sensor);
    show("saved", { read: result.recorded.reading, warnings: result.warnings });
  } catch (e) {
    mine.busy = false;
    if (wiz !== mine || turn !== now) return;
    show("unsaved", e);
  }
}
