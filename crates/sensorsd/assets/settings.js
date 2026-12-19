// Settings: a form over the three things the page may change (the box's name,
// how often it reads, each probe's target range) and, read-only, everything the
// config file alone decides. Edits are held in the page and marked on their
// field; one bar lists them, and nothing reaches the box until Save.

import { $, el, api, meta, fmt, span, bytes, moment, state, rowline, panel, flag, emit, on } from "./util.js";
import { softwarePanel } from "./update.js";
import { backupPanel, buildBackup } from "./backup.js";
import { notifyPanel } from "./notify.js";

// What the box says its settings are, and what has been typed over them:
// { name, interval_s, "targets.ph.low", … } holding only the fields that differ.
const form = { view: null, edits: {}, errors: {}, said: "", saving: false };
const EVERY = { 30: "30 s", 60: "1 min", 300: "5 min", 900: "15 min" };
const every = (s) => EVERY[s] || span(s);

// ---- what is being edited ----------------------------------------------------

const sensors = () => Object.keys(form.view.targets).filter((s) => (state.readings ? state.readings.readings.some((r) => r.sensor === s) : s !== "water_temp"));
const stored = (key) => {
  const v = form.view, parts = key.split(".");
  return parts.length === 1 ? v[key] : v.targets[parts[1]][parts[2]];
};
const current = (key) => (key in form.edits ? form.edits[key] : stored(key));
const same = (a, b) => (a == null || a === "" ? b == null || b === "" : typeof b === "number" ? Number(a) === b && String(a).trim() !== "" : a === b);
export const settingsDirty = () => Object.keys(form.edits).length > 0;

function edit(key, value) {
  if (same(value, stored(key))) delete form.edits[key]; else form.edits[key] = value;
  delete form.errors[key];
  form.said = "";
  mark();
}

const LABEL = (key) => {
  if (key === "name") return "Name";
  if (key === "interval_s") return "Reading interval";
  const [, sensor, end] = key.split(".");
  return meta(sensor).short + " " + (end === "low" ? "lowest" : "highest");
};
const shown = (key, value) => (key === "interval_s" ? every(Number(value)) : key === "name" ? (value ? "“" + String(value).trim() + "”" : "none") : String(value));

// Mark each field as edited or not, and show the bar when anything is.
function mark() {
  for (const node of document.querySelectorAll("[data-field]")) {
    const key = node.dataset.field, edited = key in form.edits, error = form.errors[key];
    node.classList.toggle("edited", edited);
    node.classList.toggle("wrong", !!error);
    const note = node.querySelector(".field-state");
    if (note) note.textContent = edited ? ", edited" : "";
    const message = node.querySelector(".field-error");
    if (message) message.textContent = error || "";
    const input = node.querySelector("input:not([type=radio])");
    if (input) { if (error) input.setAttribute("aria-invalid", "true"); else input.removeAttribute("aria-invalid"); }
  }
  const keys = Object.keys(form.edits), bar = $("savebar");
  bar.hidden = keys.length === 0 && !form.said;
  document.body.classList.toggle("saving-bar", !bar.hidden);
  $("save-list").replaceChildren(...keys.map((key) => el("li", null, el("span", { text: LABEL(key) + ": " }), el("span", { class: "mono", text: shown(key, stored(key)) + " → " + shown(key, form.edits[key]) }))));
  $("save-title").textContent = keys.length === 0 ? "" : keys.length === 1 ? "1 unsaved change" : keys.length + " unsaved changes";
  $("save-said").textContent = form.said;
  $("save-go").disabled = form.saving || keys.length === 0;
  $("save-discard").disabled = form.saving || keys.length === 0;
  $("save-go").textContent = form.saving ? "Saving…" : "Save to the box";
}

// ---- the form ------------------------------------------------------------------

function field(key, label, input, hint) {
  const id = "set-" + key.replace(/\./g, "-");
  input.id = id;
  input.setAttribute("aria-describedby", id + "-error" + (hint ? " " + id + "-hint" : ""));
  return el("div", { class: "setting", "data-field": key },
    el("label", { for: id }, label, el("span", { class: "field-state" })), input,
    hint ? el("p", { class: "hint", id: id + "-hint", text: hint }) : null,
    el("p", { class: "field-error", id: id + "-error", role: "alert" }));
}

// A setting changed from the page says so, with the way back to the config file's value.
function origin(keys, name, fileValue) {
  if (!keys.some((k) => form.view.from_page.includes(k))) return null;
  return el("p", { class: "hint origin" }, "Set from this page. The config file says " + fileValue + ". ",
    el("button", { type: "button", class: "link", text: "Use the file's", "aria-label": "Use the config file's " + name, onclick: () => restore(keys) }));
}

function showForm() {
  const v = form.view;
  const name = el("input", { type: "text", maxlength: v.limits.name_max_chars, autocomplete: "off", spellcheck: "false", placeholder: location.hostname, value: current("name") || "" });
  name.addEventListener("input", () => edit("name", name.value));
  const choices = v.limits.interval_choices.slice();
  for (const extra of [v.file.interval_s, v.interval_s]) if (!choices.includes(extra)) choices.push(extra);
  choices.sort((a, b) => a - b);
  const interval = el("div", { class: "seg mono choices", role: "radiogroup", "aria-label": "Reading interval", id: "set-interval_s" }, choices.map((s) => {
    const radio = el("input", { type: "radio", name: "interval_s", value: s, id: "interval-" + s, checked: Number(current("interval_s")) === s });
    radio.addEventListener("change", () => edit("interval_s", s));
    return el("label", { for: "interval-" + s }, radio, el("span", { text: every(s) + (v.limits.interval_choices.includes(s) ? "" : " (config file)") }));
  }));
  const box = panel("This box", null,
    field("name", "Name", name, "What you call this box, shown beside “Water sensors”. Leave it empty to show its address."),
    origin(["name"], "name", v.file.name ? "“" + v.file.name + "”" : "none"),
    el("div", { class: "setting", "data-field": "interval_s" },
      el("p", { class: "setting-label", id: "interval-label" }, "Reading interval", el("span", { class: "field-state" })), interval,
      el("p", { class: "hint", text: "A reading counts as stale after three intervals, so this changes that too. History already stored keeps the spacing it was taken at." }),
      el("p", { class: "field-error", role: "alert" })),
    origin(["interval_s"], "reading interval", every(v.file.interval_s)));
  const targets = panel("Target ranges", "Where each reading should sit. A target sets the band on the chart and what the page says about the water. It never changes what is recorded or published.",
    sensors().map((sensor) => {
      const limits = v.limits.targets[sensor], unit = sensor === "ph" ? "pH" : state.unitOf[sensor] || "";
      const number = (end) => {
        const input = el("input", { type: "text", inputmode: "decimal", autocomplete: "off", value: String(current("targets." + sensor + "." + end)) });
        input.addEventListener("input", () => edit("targets." + sensor + "." + end, input.value.trim().replace(",", ".")));
        return field("targets." + sensor + "." + end, end === "low" ? "Lowest" : "Highest", input);
      };
      const file = v.file.targets[sensor];
      return el("fieldset", { class: "target" }, el("legend", { text: meta(sensor).name + (unit && sensor !== "ph" ? ", " + unit : "") }),
        el("div", { class: "pair" }, number("low"), number("high")),
        el("p", { class: "hint", text: "Between " + limits.low + " and " + limits.high + (unit ? " " + unit : "") + "." }),
        origin(["targets." + sensor], meta(sensor).short + " target", file.low + " to " + file.high));
    }));
  $("settings-form").replaceChildren(...[
    v.restart_pending ? el("p", { class: "notice", id: "restart-note", text: "The config file was edited after sensorsd started. Its changes take effect at the next restart." }) : null,
    box, targets, notifyPanel()].filter(Boolean));
  mark();
}

async function restore(keys) {
  const body = { version: form.view.version };
  for (const key of keys) {
    if (key.startsWith("targets.")) (body.targets || (body.targets = {}))[key.split(".")[1]] = null; else body[key] = null;
  }
  await send(body, "Back to the config file's value.");
}

// One PUT. The box answers with what it stored, or with what is wrong, field by field.
async function send(body, done) {
  form.saving = true;
  mark();
  try {
    form.view = await api("/api/settings", { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    form.edits = {}; form.errors = {};
    form.said = done;
    emit("settings");
  } catch (e) {
    if (e.code === "invalid_settings") { form.errors = e.body.fields; form.said = "Nothing was saved. Check the marked fields."; }
    else if (e.code === "stale") { form.view = e.body.settings; form.edits = {}; form.errors = {}; form.said = e.message; }
    else form.said = "Nothing was saved. " + e.message;
  }
  form.saving = false;
  showForm();
  const wrong = document.querySelector("[data-field].wrong input");
  if (wrong) wrong.focus();
}

function save() {
  const body = { version: form.view.version }, errors = {};
  for (const [key, value] of Object.entries(form.edits)) {
    if (key === "name") body.name = String(value).trim() === "" ? null : String(value).trim();
    else if (key === "interval_s") body.interval_s = Number(value);
    else {
      const [, sensor] = key.split(".");
      // A target goes whole: both ends, the edited and the untouched.
      const ends = { low: Number(current("targets." + sensor + ".low")), high: Number(current("targets." + sensor + ".high")) };
      for (const end of ["low", "high"]) if (String(current("targets." + sensor + "." + end)).trim() === "" || !Number.isFinite(ends[end])) errors["targets." + sensor + "." + end] = "Enter a number.";
      (body.targets || (body.targets = {}))[sensor] = ends;
    }
  }
  if (Object.keys(errors).length) { form.errors = errors; form.said = "Nothing was saved. Check the marked fields."; mark(); return; }
  send(body, "Saved to the box.");
}

function discard() {
  form.edits = {}; form.errors = {}; form.said = "";
  showForm();
}

// Leaving the view with edits unsaved asks first. Returns whether the page may go.
let wanted = null;
export function leaveSettings(to) {
  if (!settingsDirty()) return true;
  wanted = to;
  $("leave").showModal();
  return false;
}

export function buildSettings() {
  $("save-go").addEventListener("click", save);
  $("save-discard").addEventListener("click", discard);
  $("leave-stay").addEventListener("click", () => $("leave").close());
  $("leave-go").addEventListener("click", () => { $("leave").close(); discard(); location.hash = wanted; });
  window.addEventListener("beforeunload", (event) => { if (settingsDirty()) { event.preventDefault(); event.returnValue = ""; } });
  buildBackup();
  // Restored settings take the place of whatever was being typed over the old ones.
  on("restored", (parts) => {
    if (!parts.includes("settings")) return;
    form.edits = {}; form.errors = {}; form.said = "";
    form.view = null;
    loadSettings();
    emit("settings");
  });
}

export async function loadSettings() {
  // What is being typed is never overwritten by a refresh.
  if (settingsDirty() || form.saving) return;
  try {
    const view = await api("/api/settings");
    if (settingsDirty() || form.saving) return;
    const changed = !form.view || form.view.version !== view.version || form.view.restart_pending !== view.restart_pending;
    form.view = view;
    if (changed || !$("settings-form").childElementCount) showForm();
    showStatus();
  } catch (e) {
    if (!e.network && !form.view) $("settings-form").replaceChildren(el("p", { class: "alert", text: "The settings couldn't be loaded: " + e.message }));
  }
}

// ---- what the box says about itself, and what only the config file decides ---------

const fileOnly = () => el("span", { class: "pill", text: "file only" });

// A publisher's state in the page's words: up to date, behind, failing, refused.
function publisherState(p) {
  if (p.state === "ok") return p.lag > 0 ? ["warn", "Behind", p.lag + " waiting to be sent"] : ["", "Up to date", null];
  if (p.state === "backing_off") return ["warn", "Failing", "It is retried by itself."];
  if (p.state === "unauthorized") return ["bad", "Refused", "The other end doesn't accept the token. It is asked again every few minutes; fix the token in the config file."];
  if (p.state === "rejected") return ["bad", "Refused", "The other end turns down what is sent."];
  return ["bad", "Couldn't start", null];
}

function showStatus() {
  const h = state.health, v = form.view;
  if (!h || !v) return;
  const only = v.file_only;
  $("settings-sub").textContent = location.host + " · sensorsd " + h.version;
  const reading = (sensor) => {
    const r = state.readings && state.readings.readings.find((r) => r.sensor === sensor);
    return r && r.value != null ? fmt(sensor, r.value) + " " + r.unit : "–";
  };
  const box = panel("Status", null,
    rowline("Box", flag(h.status === "ok" ? "" : "warn", h.status === "ok" ? "ok" : h.status), h.status === "ok" ? null : "A probe missed its last round, the history can't be written, or a publisher needs a person."),
    rowline("Running for", span(h.uptime_s)),
    rowline("Clock", h.clock_synchronized ? "Set from the network" : "Not set yet",
      h.clock_synchronized ? null : "Until the clock is set, times may be wrong and new readings are doubted."),
    rowline("Address", location.origin, "Where this page and the API are served.", true));
  const probes = panel("Probes", "Which circuits the box reads, and at which bus address.", h.probes.map((p) => el("div", { class: "rowline" },
    el("div", { class: "rowtext" }, meta(p.sensor).probe,
      el("p", { class: "hint mono", text: meta(p.sensor).circuit + " · I²C 0x" + p.address.toString(16) }),
      p.error ? el("p", { class: "hint", text: p.error }) : null),
    el("div", { class: "rowval soft", text: reading(p.sensor) }),
    flag(p.ok ? "" : "bad", p.ok ? "ready" : "not reading"), fileOnly())),
    el("div", { class: "rowline" },
      el("div", { class: "rowtext" }, "Used for", el("p", { class: "hint", text: only.usage === "hydroponics"
        ? "A nutrient tank: a sudden fall in conductivity is read as water going in, not as drift."
        : "The box reports what it reads and draws no conclusions from a change." })),
      el("div", { class: "rowval soft", text: only.usage === "hydroponics" ? "Hydroponics" : "Other" }), fileOnly()));
  const hist = h.history;
  const history = hist.rows == null
    ? panel("History", "Readings kept on the box.", rowline("State", flag("bad", "can't be read"), hist.error))
    : panel("History", "Readings kept on the box.",
      rowline("Kept for", el("span", null, only.history.retention_days + " days "), null),
      rowline("Readings kept", hist.rows.toLocaleString()),
      rowline("Oldest", hist.oldest ? moment(hist.oldest) : "–", null, true),
      rowline("Newest", hist.newest ? moment(hist.newest) : "–", null, true),
      rowline("Size", bytes(hist.size_bytes)),
      hist.error ? rowline("Trouble", flag("bad", "not being written"), hist.error) : null);
  history.querySelector(".rowline").append(fileOnly());
  const address = (name) => (only.publishers.find((p) => p.name === name) || {}).url || "";
  const list = h.publishers || [];
  const publishers = panel("Publishers", "Where the box sends its readings. It reads and keeps history without any. They are set in the config file: a publisher's address and token aren't changed from a page anyone on the network can open.",
    list.length === 0 ? el("div", { class: "rowline" }, el("div", { class: "rowtext" }, "None configured", el("p", { class: "hint", text: "Readings stay on this box and its API." })), fileOnly())
      : el("div", { class: "tablewrap" }, el("table", { class: "record publishers" },
        el("thead", null, el("tr", null, ["Name", "Address", "State", "Last sent", ""].map((t) => el("th", { scope: "col", text: t })))),
        el("tbody", null, list.map((p) => {
          const [tone, words, more] = publisherState(p);
          return el("tr", null,
            el("th", { scope: "row", "data-label": "Name" }, p.name || "publisher", p.kind ? el("span", { class: "hint", text: " " + p.kind }) : null),
            el("td", { class: "mono", "data-label": "Address", text: address(p.name) }),
            el("td", { "data-label": "State" }, flag(tone, words), more ? el("p", { class: "hint", text: more }) : null,
              p.last_error ? el("p", { class: "hint", text: "Last error: " + p.last_error }) : null,
              p.last_refusal ? el("p", { class: "hint", text: "Last refusal: " + p.last_refusal }) : null),
            el("td", { "data-label": "Last sent", text: p.last_success ? moment(p.last_success) : "nothing yet" }),
            el("td", null, fileOnly()));
        })))));
  const sources = panel("Events", "Where the charts' shading comes from: when the light was on, when the pump ran. Also set in the config file.",
    (h.events || []).length === 0 ? el("div", { class: "rowline" }, el("div", { class: "rowtext" }, "None configured", el("p", { class: "hint", text: "The charts are drawn without." })), fileOnly()) : h.events.map((s) => el("div", { class: "rowline" },
      el("div", { class: "rowtext" }, s.name,
        el("p", { class: "hint", text: s.last_success ? "last answered " + moment(s.last_success) : s.state === "idle" ? "not asked yet: it is asked when a chart is shown" : "hasn't answered yet" }),
        s.last_error ? el("p", { class: "hint", text: "Last error: " + s.last_error }) : null),
      flag(s.state === "failing" ? "warn" : s.state === "idle" ? "off" : "", s.state === "failing" ? "Not answering" : s.state === "idle" ? "Idle" : "Answering"), fileOnly())));
  const config = el("p", { class: "hint" }, "Everything marked ", el("span", { class: "pill", text: "file only" }), " is in ",
    el("code", { class: "mono", text: only.path || "the config file" }), " on the box, read when sensorsd starts. What this page changes (apart from installing an update) is kept in a file of its own beside the history, and applies at once.");
  // The Notifications card sits with the form above; here it only takes in what the box now says.
  notifyPanel();
  $("settings-status").replaceChildren(box, softwarePanel(), backupPanel(), probes, history, publishers, sources, config);
}

// Called whenever the box's health has been read again.
export function showSettings() {
  if (state.tab === "settings") loadSettings();
}
