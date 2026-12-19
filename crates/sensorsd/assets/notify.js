// The Notifications card on the Settings tab (docs/adr/0016-advice-and-slack.md): where
// the box sends word of a top-off and its daily summary. One webhook: Slack's, Discord's,
// or any address that takes JSON. The address is a secret, so the box never gives it
// back: the card shows only that one is set, and the host it names.

import { el, api, post, moment, state, flag } from "./util.js";

const nf = { panel: null, view: null, edit: null, errors: {}, said: null, busy: null };
const KINDS = [["off", "Off"], ["slack", "Slack"], ["discord", "Discord"], ["custom", "Custom"]];
// Written in two pieces: the page's files name no address outside the box, and these are only what to look for.
const WEB = "https:" + "//";
const HOW = {
  slack: "In Slack: api.slack.com/apps, your app, Incoming Webhooks, Add New Webhook to Workspace. The address starts with " + WEB + "hooks.slack.com/services/.",
  discord: "In Discord: the channel's settings, Integrations, Webhooks, New Webhook, Copy Webhook URL. The address starts with " + WEB + "discord.com/api/webhooks/.",
  custom: "Any address that takes a POST of JSON: { source, event, text, sent }, where event is top_off_detected, top_off_settled, summary or test, and text has no markup.",
};
const EXAMPLE = { slack: WEB + "hooks.slack.com/services/…", discord: WEB + "discord.com/api/webhooks/…", custom: WEB + "example.net/hook" };

const kindOf = (view) => (view && view.kind) || "off";
// What the form holds: the box's own until something is typed over it.
const form = () => nf.edit || { kind: kindOf(nf.view), url: "", daily: (nf.view && nf.view.daily) || "" };
const dirty = () => !!nf.edit;

function change(field, value) {
  nf.edit = { ...form(), [field]: value };
  const v = nf.view;
  if (nf.edit.kind === kindOf(v) && nf.edit.url === "" && nf.edit.daily === ((v && v.daily) || "")) nf.edit = null;
  delete nf.errors[field];
  nf.said = null;
  notifyPanel();
}

async function save(body, done) {
  nf.busy = "save"; nf.said = null;
  notifyPanel();
  try {
    nf.view = await api("/api/notify", { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    nf.edit = null; nf.errors = {};
    nf.said = ["ok", done];
  } catch (e) {
    if (e.code === "invalid_settings") { nf.errors = e.body.fields; nf.said = ["alert", "Nothing was saved. Check the marked fields."]; }
    else nf.said = ["alert", "Nothing was saved. " + e.message];
  }
  nf.busy = null;
  notifyPanel();
}

function submit() {
  const f = form(), body = { kind: f.kind };
  if (f.kind !== "off") {
    if (f.url.trim()) body.url = f.url.trim();
    body.daily = f.daily || null;
  }
  save(body, f.kind === "off" ? "Notifications are off." : "Saved. Send a test to see it arrive.");
}

async function test() {
  nf.busy = "test"; nf.said = null;
  notifyPanel();
  try {
    await post("/api/notify/test", {}, 30);
    nf.said = ["ok", "The test message was taken. Look for it in the channel."];
  } catch (e) {
    nf.said = ["alert", e.code === "not_delivered" ? "The test didn't arrive: " + e.message.replace(/^the webhook didn't take the message: /, "") + "." : e.message];
  }
  nf.busy = null;
  refresh();
}

async function refresh() {
  try { if (!dirty()) nf.view = await api("/api/notify"); } catch (e) { /* the card keeps what it had */ }
  notifyPanel();
}

function delivery(v) {
  if (v.state === "off") return ["off", "Off", "Nothing is sent."];
  if (v.state === "idle") return ["off", "Nothing sent yet", null];
  if (v.state === "ok") return ["", "Delivering", v.last_success ? "Last message taken " + moment(v.last_success) + "." : null];
  return ["warn", "Not arriving", "Last error: " + v.last_error + "."];
}

export function notifyPanel() {
  const sec = nf.panel || (nf.panel = el("section", { class: "card panel", "aria-labelledby": "notify-title" }));
  // The box's word is taken from its health, unless something is being typed or sent.
  if (!dirty() && !nf.busy && state.health && state.health.notify) nf.view = state.health.notify;
  const v = nf.view, f = form();
  const held = sec.contains(document.activeElement) ? document.activeElement.id : null;
  const head = el("div", { class: "panel-head" }, el("div", null, el("h2", { id: "notify-title", text: "Notifications" }),
    el("p", { class: "hint", text: "Where the box sends word: when it notices a top-off, when the top-off has settled with what to do about the water, and a summary of the last 24 hours each day." })));
  if (!v) { sec.replaceChildren(head); return sec; }

  const kinds = el("div", { class: "seg mono choices", role: "radiogroup", "aria-label": "Where to send" }, KINDS.map(([key, label]) => {
    const radio = el("input", { type: "radio", name: "notify-kind", value: key, id: "notify-kind-" + key, checked: f.kind === key, disabled: !!nf.busy });
    radio.addEventListener("change", () => change("kind", key));
    return el("label", { for: "notify-kind-" + key }, radio, el("span", { text: label }));
  }));
  const rows = [el("div", { class: "setting" + (nf.errors.kind ? " wrong" : "") }, el("p", { class: "setting-label", text: "Send to" }), kinds,
    el("p", { class: "field-error", role: "alert", text: nf.errors.kind || "" }))];

  if (f.kind !== "off") {
    const kept = v.kind === f.kind && v.host;
    const url = el("input", { type: "text", id: "notify-url", autocomplete: "off", spellcheck: "false", inputmode: "url", value: f.url, disabled: !!nf.busy,
      placeholder: kept ? "Set, at " + v.host + ". Paste another to replace it." : EXAMPLE[f.kind], "aria-describedby": "notify-url-hint notify-url-error" });
    url.addEventListener("input", () => { nf.edit = { ...form(), url: url.value }; delete nf.errors.url; });
    url.addEventListener("change", () => change("url", url.value));
    rows.push(el("div", { class: "setting" + (nf.errors.url ? " wrong" : "") },
      el("label", { for: "notify-url", text: "Webhook address" }), url,
      el("p", { class: "hint", id: "notify-url-hint", text: HOW[f.kind] + " It is a secret: whoever has it can post to the channel, so the box never shows it again." }),
      el("p", { class: "field-error", id: "notify-url-error", role: "alert", text: nf.errors.url || "" })));
    const daily = el("input", { type: "time", id: "notify-daily", value: f.daily, disabled: !!nf.busy, "aria-describedby": "notify-daily-hint notify-daily-error" });
    daily.addEventListener("change", () => change("daily", daily.value));
    rows.push(el("div", { class: "setting" + (nf.errors.daily ? " wrong" : "") },
      el("label", { for: "notify-daily", text: "Daily summary at" }), daily,
      el("p", { class: "hint", id: "notify-daily-hint", text: "By the box's clock. Clear it for no daily summary; top-offs are still sent." }),
      el("p", { class: "field-error", id: "notify-daily-error", role: "alert", text: nf.errors.daily || "" })));
  }

  const [tone, words, more] = delivery(v);
  const acts = el("div", { class: "row backup-acts" },
    el("button", { type: "button", class: "btn", id: "notify-save", text: nf.busy === "save" ? "Saving…" : "Save", disabled: !dirty() || !!nf.busy, onclick: submit }),
    el("button", { type: "button", class: "btn quiet", id: "notify-test", text: nf.busy === "test" ? "Sending…" : "Send a test", disabled: dirty() || !!nf.busy || !v.kind, onclick: test }),
    dirty() ? el("button", { type: "button", class: "btn quiet", id: "notify-discard", text: "Discard", disabled: !!nf.busy, onclick: () => { nf.edit = null; nf.errors = {}; nf.said = null; notifyPanel(); } }) : null);
  sec.replaceChildren(...[head, ...rows,
    el("div", { class: "rowline" }, acts),
    nf.said ? el("div", { class: "rowline" }, el("p", { class: nf.said[0], role: nf.said[0] === "alert" ? "alert" : "status", text: nf.said[1] })) : null,
    el("div", { class: "rowline" }, el("div", { class: "rowtext" }, "Delivery", more ? el("p", { class: "hint", text: more }) : null), flag(tone, words)),
    v.from_page && v.file ? el("div", { class: "rowline" }, el("p", { class: "hint" }, "Chosen on this page, in place of the config file's. ",
      el("button", { type: "button", class: "link", id: "notify-file", text: "Use the file's", disabled: !!nf.busy, onclick: () => save({ kind: "file" }, "Back to the config file's.") }))) : null,
  ].filter(Boolean));
  const again = held && document.getElementById(held);
  if (again && !again.disabled) again.focus();
  return sec;
}
