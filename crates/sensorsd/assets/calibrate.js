// Calibration: what each circuit holds, the wizard that stores a point, and clearing.

import { $, el, icon, api, post, fmt, date, state, rowline, emit } from "./util.js";

// How many live readings must agree, and how closely, before a point may be saved.
// Our own choice (the datasheets give none), to be tuned on the real probes.
const STEADY_COUNT = 6;
const STEADY = { ph: () => 0.02, ec: (mean) => Math.max(Math.abs(mean) * 0.01, 0.01) };
const GIVE_UP_WAITING_S = 90;

const WIZARDS = {
  ph: {
    title: "Calibrate the pH probe",
    intro: [
      "You need pH 7.00, 4.00 and 10.00 buffers at about room temperature, a cup of clean water for rinsing, and about ten minutes.",
      "The 7.00 step replaces any earlier calibration, so the other two must be done again after it. You can stop after any step: one or two points are a valid, narrower calibration.",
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
    done: "Rinse the probe and put it back in the tank. Keep the tip wet: store it in its soaker bottle whenever it's out of the water.",
  },
  ec: {
    title: "Calibrate the conductivity probe",
    intro: [
      "You need the two calibration solutions, 12,880 and 80,000 µS/cm, at about room temperature, clean water, and a paper towel.",
      "There are three steps, and they only count together: dry, then the low solution, then the high one.",
    ],
    steps: [
      { point: "dry", label: "Dry, in air", todo: [
        "Take the probe out of the water and dry it completely, between the two plates too.",
        "Hold it in the air, touching nothing." ],
        hint: "The reading should sit at or near zero." },
      { point: "low", label: "12,880 µS/cm solution", ref: 12.88, lo: 0, hi: 200, micro: true, todo: [
        "Stand the probe in the 12,880 µS/cm solution with the sensing area fully under the surface.",
        "Tap it lightly to free any air bubbles caught between the plates." ],
        hint: "Before calibration the reading can be far from the value on the pouch. Wait for it to hold steady, not for it to be right. It won't change after this step either: the low point takes effect together with the high one." },
      { point: "high", label: "80,000 µS/cm solution", ref: 80.0, lo: 0, hi: 200, micro: true, todo: [
        "Rinse the probe in clean water and dry it.",
        "Stand it in the 80,000 µS/cm solution, fully covered, and tap out any bubbles." ],
        hint: "Wait for the reading to hold steady, not for it to be right." },
    ],
    refHint: "If the solution is more than 5 °C away from 25 °C, use the value from the table on its packaging.",
    done: "Rinse the probe and put it back in the tank.",
  },
};

// ---- calibration state ---------------------------------------------------

function nudge(s) {
  if (s.error) return ["bad", "The box can't ask the circuit right now: " + s.error];
  if (s.points === 0) return ["act", "Not calibrated. Don't rely on these readings until it is."];
  if (s.slope && s.slope.health === "check") return ["act", "The probe's response is off. It may be ageing, or a buffer was contaminated: calibrate again with fresh buffers, and replace the probe if this stays."];
  if (s.sensor === "ph" && s.points < s.max_points) return ["", "Calibrated at " + s.points + " of 3 points: accurate near those, less so across the whole range."];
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
    const name = s.sensor === "ph" ? "pH probe" : "Conductivity probe";
    const rows = [];
    rows.push(rowline("Points stored", s.points == null ? "Unknown" : s.points + " of " + s.max_points));
    if (s.slope && s.slope.health) {
      const offset = s.slope.zero_mv == null ? "" : ", offset " + s.slope.zero_mv.toFixed(1) + " mV";
      rows.push(rowline("Probe response", s.slope.health === "good" ? "Good" : "Needs a look",
        "Acid side " + s.slope.acid_pct.toFixed(1) + " %, base side " + s.slope.base_pct.toFixed(1) + " %" + offset));
    }
    rows.push(rowline("Last calibrated", s.last_calibrated == null ? "No record" : date(s.last_calibrated),
      s.last_calibrated == null ? null : s.age_days === 0 ? "Today" : s.age_days + (s.age_days === 1 ? " day ago" : " days ago")));
    const [tone, words] = nudge(s);
    act = act || tone !== "";
    const open = el("button", { type: "button", class: "btn", text: "Calibrate…", "data-calibrate": s.sensor, onclick: () => openWizard(s.sensor, open) });
    const clear = el("button", { type: "button", class: "btn quiet", text: "Clear…", onclick: () => askClear(s.sensor, name, clear) });
    root.append(el("section", { class: "card panel", "aria-labelledby": "cal-" + s.sensor },
      el("div", { class: "panel-head" },
        el("div", null, el("h2", { id: "cal-" + s.sensor, text: name })), el("div", { class: "row" }, clear, open)),
      rows, el("p", { class: "nudge " + tone }, el("span", { class: "dot" }), el("span", { text: words }))));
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

// ---- clearing --------------------------------------------------------------

let clearing = null;
function askClear(sensor, name, opener) {
  clearing = { sensor, opener };
  $("confirm-title").textContent = "Clear the " + name.toLowerCase() + "'s calibration?";
  $("confirm-text").textContent = "The circuit forgets every stored point, and readings are uncalibrated until you calibrate again. This can't be undone.";
  $("confirm-msg").textContent = ""; $("confirm-msg").className = "";
  $("confirm-yes").disabled = false;
  $("confirm").showModal();
}
$("confirm-no").addEventListener("click", () => $("confirm").close());
$("confirm").addEventListener("close", () => { if (clearing && clearing.opener.isConnected) clearing.opener.focus(); });
$("confirm-yes").addEventListener("click", async () => {
  $("confirm-yes").disabled = true;
  try {
    await post("/api/calibration/" + clearing.sensor + "/clear");
    $("confirm").close();
    loadCalibration();
  } catch (e) {
    $("confirm-msg").className = "alert";
    $("confirm-msg").textContent = e.message;
    $("confirm-yes").disabled = false;
  }
});

// ---- the calibration wizard ----------------------------------------------

// `at`: -1 the introduction, 0.. a step, steps.length the end.
let wiz = null;
// Counts every change of step, across wizards, so a reading loop knows when it has been left behind.
let runs = 0;

function openWizard(sensor, opener) {
  wiz = { sensor, plan: WIZARDS[sensor], at: -1, samples: [], saved: [], opener, busy: false };
  showStep();
  $("wizard").showModal();
  $("wiz-title").focus();
}

function closeWizard() {
  if (!wiz) return;
  runs++;
  const { opener, sensor } = wiz;
  wiz = null;
  // The calibration cards are drawn again, so the button that opened this is a new one.
  loadCalibration().then(() => {
    const again = opener.isConnected ? opener : document.querySelector('[data-calibrate="' + sensor + '"]');
    if (again) again.focus();
  });
  emit("recalibrated");
}
$("wiz-close").addEventListener("click", () => $("wizard").close());
// Not while a point is being saved: the box finishes the step either way, and the page should show how it went.
$("wizard").addEventListener("cancel", (event) => { if (wiz && wiz.busy) event.preventDefault(); });
$("wizard").addEventListener("close", closeWizard);
$("wiz-go").addEventListener("click", () => wiz && wiz.go && wiz.go());

function message(kind, text) {
  $("wiz-msg").className = kind;
  $("wiz-msg").textContent = text || "";
}

function showStep() {
  const { plan, at, sensor } = wiz;
  const body = $("wiz-body"), go = $("wiz-go");
  runs++;
  wiz.samples = [];
  wiz.missed = 0;
  wiz.liveError = null;
  body.replaceChildren();
  $("wiz-title").textContent = plan.title;
  go.disabled = false;

  if (at < 0) {
    $("wiz-sub").textContent = "Before you start";
    for (const text of plan.intro) body.append(el("p", { text, class: "gap" }));
    go.textContent = "Start";
    wiz.go = () => { wiz.at = 0; message(""); showStep(); };
    return;
  }
  if (at >= plan.steps.length || wiz.finished) {
    $("wiz-sub").textContent = "Finished";
    body.append(el("p", { class: "ok", text: "Saved: " + wiz.saved.join(", ") + "." }));
    body.append(el("p", { text: plan.done, class: "gap" }));
    go.textContent = "Done";
    wiz.go = () => $("wizard").close();
    return;
  }

  const step = plan.steps[at];
  const unit = state.unitOf[sensor] || "";
  $("wiz-sub").textContent = "Step " + (at + 1) + " of " + plan.steps.length + ": " + step.label;
  body.append(el("ol", null, step.todo.map((text) => el("li", { text }))));
  if (step.hint) body.append(el("p", { class: "hint", text: step.hint }));

  wiz.liveNum = el("span", { text: "–" });
  wiz.liveState = el("p", { class: "status s-waiting" });
  wiz.liveNote = el("p", { class: "hint" });
  body.append(el("div", { class: "live", role: "group", "aria-label": "Live reading" },
    el("p", { class: "label", text: "Live reading" }),
    el("p", { class: "value" }, wiz.liveNum, " ", el("span", { class: "of", text: unit })),
    wiz.liveState, wiz.liveNote));
  steady();

  wiz.input = null;
  if (step.ref != null) {
    const shown = step.micro ? String(Math.round(step.ref * 1000)) : step.ref.toFixed(2);
    wiz.input = el("input", { id: "wiz-ref", type: "number", inputmode: "decimal", step: step.micro ? "1" : "0.01", value: shown, "aria-describedby": "wiz-ref-hint" });
    body.append(el("div", { class: "field" },
      el("label", { for: "wiz-ref", text: step.micro ? "Solution value, µS/cm" : "Buffer value, pH" }), wiz.input,
      el("p", { id: "wiz-ref-hint", class: "hint", text: plan.refHint })));
  }
  if (wiz.saved.length && sensor === "ph") {
    body.append(el("p", null, el("button", { type: "button", class: "btn quiet", text: "Finish with " + wiz.saved.length + (wiz.saved.length === 1 ? " point" : " points"),
      onclick: () => { wiz.finished = true; message(""); showStep(); } })));
  }
  go.textContent = "Save this point";
  go.disabled = true;
  wiz.go = save;
  wiz.since = performance.now();
  poll(runs);
}

// Whether the last readings agree closely enough to calibrate on.
function steady() {
  const s = wiz.samples, need = STEADY_COUNT;
  const set = (status, words, note) => {
    wiz.liveState.className = "status s-" + status;
    wiz.liveState.replaceChildren(icon(status), words);
    wiz.liveNote.textContent = note;
  };
  let ok = false, dead = false;
  if (wiz.liveError) set("error", "Not reading", wiz.liveError);
  else if (s.length < need) set("waiting", "Settling", "Watching the reading: " + s.length + " of " + need + " so far.");
  else {
    const recent = s.slice(-need), mean = recent.reduce((a, b) => a + b, 0) / need;
    const spread = Math.max(...recent) - Math.min(...recent);
    // Zero is right in air and nowhere else: in a solution it means the probe isn't measuring it.
    dead = wiz.sensor === "ec" && wiz.plan.steps[wiz.at].ref != null && mean <= 0;
    ok = !dead && spread <= STEADY[wiz.sensor](mean);
    if (dead) set("error", "No signal", "The probe reads zero, so it isn't measuring the solution. Check that it's plugged in, that the sensing area is under the surface, and that no air is caught between the plates.");
    else if (ok) set("good", "Steady", "The last " + need + " readings agree. You can save this point.");
    else set("waiting", "Settling", "Still moving (the last " + need + " readings differ by " + fmt(wiz.sensor, spread) + "). Give it a moment.");
  }
  const waited = (performance.now() - (wiz.since || performance.now())) / 1000;
  const go = $("wiz-go");
  if (wiz.busy) return;
  if (ok) { go.disabled = false; go.textContent = "Save this point"; }
  else if (!wiz.liveError && !dead && s.length >= need && waited > GIVE_UP_WAITING_S) {
    // A person can see what the page can't; after a fair wait the choice is theirs.
    go.disabled = false; go.textContent = "Save anyway";
    wiz.liveNote.textContent += " If it won't settle, stir, check for bubbles, and look at the probe; you can save anyway, but a point saved on a moving reading drifts.";
  } else { go.disabled = true; go.textContent = "Save this point"; }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Keep asking for fresh readings while this step is showing. One request at
// a time; `wiz.reading` lets a save wait for the one in flight.
async function poll(run) {
  while (wiz && runs === run) {
    let pause = 600;
    wiz.reading = post("/api/readings/" + wiz.sensor + "/read").then((r) => ({ r }), (e) => ({ e }));
    const { r, e } = await wiz.reading;
    if (!wiz || runs !== run) return;
    if (r) {
      wiz.liveError = null;
      wiz.missed = 0;
      wiz.samples.push(r.value);
      wiz.liveNum.textContent = fmt(wiz.sensor, r.value);
    } else if (e.code !== "busy") {
      wiz.liveError = e.message;
      wiz.samples = [];
      pause = 3000;
    } else if (++wiz.missed >= 2) {
      // Twice in a row without a turn at the probe: what was seen before is too old to call steady.
      wiz.samples = [];
    }
    steady();
    await sleep(pause);
    while (wiz && runs === run && wiz.busy) await sleep(200);
  }
}

async function save() {
  // This wizard and its sensor, held from here on: by the time the reading in
  // flight returns, `wiz` may be another probe's.
  const mine = wiz, sensor = mine.sensor, step = mine.plan.steps[mine.at], go = $("wiz-go"), run = runs;
  let body = {};
  if (mine.input) {
    const typed = Number(mine.input.value);
    const value = step.micro ? typed / 1000 : typed;
    // As the box checks it: a pH buffer may sit on either bound, a conductivity must be above zero.
    const low = step.micro ? value <= step.lo : value < step.lo;
    if (mine.input.value.trim() === "" || !Number.isFinite(value) || low || value > step.hi) {
      message("alert", step.micro ? "Enter the solution's value in µS/cm, as printed on it (for example 12880)."
        : "Enter the buffer's pH, between " + step.lo + " and " + step.hi + ".");
      mine.input.focus();
      return;
    }
    body = { reference: value };
  }
  const current = () => wiz === mine && runs === run;
  mine.busy = true;
  go.disabled = true; go.textContent = "Saving…";
  $("wiz-close").disabled = true;
  message("");
  try {
    await mine.reading;
    if (!current()) return;
    const result = await post("/api/calibration/" + sensor + "/" + step.point, body, 40);
    if (!current()) return;
    mine.busy = false;
    mine.saved.push(step.label);
    mine.at++;
    showStep();
    message("ok", "Saved: " + step.label + "." + (result.warnings.length ? " " + result.warnings.join(" ") : ""));
    $("wiz-title").focus();
  } catch (e) {
    if (!current()) return;
    mine.busy = false;
    message("alert", e.message);
    steady();
  } finally {
    mine.busy = false;
    $("wiz-close").disabled = false;
  }
}
