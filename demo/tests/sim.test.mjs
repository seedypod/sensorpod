// The demo's made-up box: node --test demo/tests/sim.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { createSim } from "../sim.js";

const START = Date.parse("2026-12-19T10:00:00Z");
function box() {
  const clock = { t: START };
  const sim = createSim({ now: () => clock.t, build: { version: "0.1.0", commit: "ab".repeat(20) } });
  const ask = (method, path, body) => sim.handle(method, path, body);
  const get = (path) => { const a = ask("GET", path); assert.equal(a.status, 200, path + ": " + JSON.stringify(a.body)); return a.body; };
  return { clock, ask, get, later: (s) => { clock.t += s * 1000; } };
}

test("opens on water inside its targets, calibrated, a few hours after a top-off", () => {
  const { get } = box(), r = get("/api/readings");
  assert.deepEqual(r.readings.map((e) => e.sensor), ["ph", "ec", "water_temp"]);
  for (const e of r.readings) {
    assert.equal(e.status, "good");
    assert.equal(e.position, "within", e.sensor + " " + e.value);
    assert.ok(e.age_s >= 0 && e.age_s <= 60);
  }
  assert.deepEqual(r.advice, []);
  assert.equal(r.top_off.state, "settled");
  assert.ok(r.top_off.before.ec - r.top_off.after.ec > 0.1, "a top-off is a fall in conductivity");
  assert.ok(r.top_off.after.ec <= r.top_off.before.ec * 0.92);
});

test("the tank is the same tank whenever it is asked", () => {
  const a = box(), b = box();
  assert.deepEqual(a.get("/api/history/ph?last=6h"), b.get("/api/history/ph?last=6h"));
});

test("a month of history stays inside what a tank does", () => {
  const { get } = box();
  for (const [sensor, low, high] of [["ph", 5.5, 6.6], ["ec", 1.2, 2.0], ["water_temp", 18, 24]]) {
    const b = get("/api/history/" + sensor + "/buckets?last=30d&buckets=240");
    assert.equal(b.buckets.length, 240);
    assert.equal(b.bucket_s, 10800);
    for (const k of b.buckets) assert.ok(k.min >= low && k.max <= high && k.min <= k.mean && k.mean <= k.max, sensor + " " + JSON.stringify(k));
  }
});

test("raw history pages as the box's does", () => {
  const { get } = box(), first = get("/api/history/ec?last=1h&limit=40");
  assert.equal(first.readings.length, 40);
  assert.equal(first.truncated, true);
  const rest = get("/api/history/ec?from=" + encodeURIComponent(first.next_from) + "&to=" + encodeURIComponent(first.to));
  assert.equal(rest.truncated, false);
  assert.equal(first.readings.length + rest.readings.length, 60);
  assert.ok(first.readings.at(-1).ts < rest.readings[0].ts);
});

test("a span that can't be used is refused the box's way", () => {
  const { ask } = box();
  for (const path of ["/api/history/ph?last=soon", "/api/history/ph?last=1h&from=2026-12-19T00:00:00Z", "/api/history/ph?limit=0", "/api/events?last=500d"]) {
    const a = ask("GET", path);
    assert.equal(a.status, 400, path);
    assert.equal(a.body.error, "bad_request");
  }
  assert.equal(ask("GET", "/api/readings/orp").status, 404);
  assert.equal(ask("GET", "/api/nothing").body.error, "not_found");
});

test("events shade the light and the pump over the span", () => {
  const { get } = box(), e = get("/api/events?last=24h");
  assert.deepEqual(e.kinds, ["light", "pump"]);
  assert.ok(e.events.some((x) => x.kind === "light" && x.level === 0.8));
  assert.equal(e.events.filter((x) => x.kind === "pump").length, 12);
  assert.deepEqual(get("/api/events?last=24h&kinds=pump").kinds, ["pump"]);
  assert.deepEqual(e.events.map((x) => x.start), e.events.map((x) => x.start).sort());
});

test("Live reads every ten seconds until it runs out", () => {
  const { ask, get, later } = box();
  const on = ask("POST", "/api/boost", { reason: "manual", for_s: 600 }).body;
  assert.equal(on.active, true);
  assert.equal(get("/api/readings").interval_s, 10);
  later(120);
  assert.equal(get("/api/history/ph?last=2m").readings.length, 12);
  later(600);
  assert.equal(get("/api/boost").active, false);
  assert.equal(get("/api/readings").boost, null);
  later(300);
  assert.equal(get("/api/history/ph?last=5m").readings.length, 5);
  assert.equal(ask("POST", "/api/boost", { for_s: 4000 }).status, 400);
});

test("settings save against their version, check values and move the targets", () => {
  const { ask, get } = box(), before = get("/api/settings");
  assert.equal(ask("PUT", "/api/settings", { version: "old", name: "x" }).status, 409);
  const refused = ask("PUT", "/api/settings", { version: before.version, targets: { ph: { low: 7, high: 6 } } });
  assert.equal(refused.status, 422);
  assert.ok(refused.body.fields["targets.ph.high"]);
  const saved = ask("PUT", "/api/settings", { version: before.version, targets: { ec: { low: 0.2, high: 1 } }, interval_s: 300 }).body;
  assert.notEqual(saved.version, before.version);
  assert.deepEqual(saved.from_page, ["name", "interval_s", "targets.ec"]);
  const r = get("/api/readings");
  assert.equal(r.stale_after_s, 900);
  assert.equal(r.readings[1].position, "above");
  assert.match(r.advice[0].text, /^EC is above target: add plain water/);
  const back = ask("PUT", "/api/settings", { version: saved.version, targets: { ec: null }, name: null }).body;
  assert.equal(back.name, null);
  assert.deepEqual(back.targets.ec, back.file.targets.ec);
});

test("the wizard's trace settles on the cup, and each point is stored in order", () => {
  const { ask, get, later } = box();
  assert.equal(ask("POST", "/api/calibration/ec/clear").status, 200);
  assert.equal(ask("POST", "/api/calibration/ec/low").body.error, "out_of_order");
  let live;
  for (let i = 0; i < 30; i++) { live = ask("POST", "/api/readings/ph/live").body; later(1); }
  assert.equal(live.samples.length, 30);
  const last = live.samples.slice(-10).map((s) => s.value);
  assert.ok(Math.max(...last) - Math.min(...last) < 0.02, "steady by the page's rule");
  assert.ok(Math.abs(last.at(-1) - 7) < 0.2, "near the 7.00 buffer");
  assert.equal(get("/api/readings/ph").flag, "calibration");
  const mid = ask("POST", "/api/calibration/ph/mid").body;
  assert.equal(mid.points, 1);
  assert.equal(mid.recorded.reference, 7);
  assert.equal(mid.recorded.reading, last.at(-1));
  assert.equal(mid.warnings.length, 1);
  assert.equal(ask("POST", "/api/calibration/ph/low", { reference: 9 }).status, 400);
  for (let i = 0; i < 30; i++) { live = ask("POST", "/api/readings/ph/live").body; later(1); }
  assert.ok(Math.abs(live.samples.at(-1).value - 4) < 0.2, "moved on to the 4.00 buffer");
  assert.equal(ask("POST", "/api/calibration/ph/low").body.points, 2);
  assert.deepEqual(ask("POST", "/api/calibration/ph/done").body, { sensor: "ph", watching: true });
  later(60);
  assert.equal(get("/api/readings/ph").flag, null);
  const kept = get("/api/calibration/ph/snapshots").snapshots;
  // What the mid point replaced was already the newest kept, so it isn't kept twice.
  assert.deepEqual(kept.slice(0, 3).map((s) => s.why), ["after:low", "after:mid", "after:high"]);
  const restored = ask("POST", "/api/calibration/ph/snapshots/" + kept[2].id + "/restore").body;
  assert.equal(restored.points, 3);
  assert.equal(restored.log[0].point, "restore");
});

test("a backup goes back whole, and one from elsewhere is refused", () => {
  const { ask, get } = box(), doc = get("/api/backup");
  assert.equal(doc.kind, "sensorsd-backup");
  ask("POST", "/api/calibration/ph/clear");
  assert.equal(get("/api/calibration/ph").points, 0);
  const parts = ask("POST", "/api/backup/restore", doc).body.parts;
  assert.deepEqual(parts.map((p) => p.part), ["settings", "calibration.ph", "calibration.ec"]);
  assert.equal(get("/api/calibration/ph").points, 3);
  assert.equal(ask("POST", "/api/backup/restore", { kind: "other" }).body.error, "invalid_backup");
});

test("a webhook's address is never kept or given back", () => {
  const { ask, get, later } = box();
  assert.equal(ask("POST", "/api/notify/test").status, 404);
  const secret = "https://hooks.slack.com/services/T000/B000/not-a-real-secret";
  const set = ask("PUT", "/api/notify", { kind: "slack", url: secret, daily: "08:00" });
  assert.equal(set.body.host, "hooks.slack.com");
  assert.deepEqual(ask("POST", "/api/notify/test").body, { sent: true });
  assert.equal(ask("POST", "/api/notify/test").status, 429);
  later(10);
  for (const path of ["/api/notify", "/api/health", "/api/settings", "/api/backup"]) assert.ok(!JSON.stringify(get(path)).includes("not-a-real-secret"), path);
  assert.equal(ask("PUT", "/api/notify", { kind: "discord", url: "http://discord.com/x" }).status, 422);
});

test("checking for an update finds the build that is running, and installing changes nothing", () => {
  const { ask, get, later } = box();
  const asked = ask("POST", "/api/update/check");
  assert.equal(asked.status, 202);
  assert.equal(asked.body.check.running, true);
  later(3);
  assert.equal(get("/api/update").update_available, false);
  assert.equal(ask("POST", "/api/update/start").body.state, "queued");
  assert.equal(ask("POST", "/api/update/start").status, 409);
  later(8);
  const u = get("/api/update");
  assert.equal(u.state, "idle");
  assert.equal(u.last.code, "up_to_date");
  assert.equal(u.current.build, "0.1.0+abababa");
});

test("clearing the stored readings empties the charts and leaves the current reading", () => {
  const { ask, get, later } = box();
  assert.ok(Math.abs(ask("POST", "/api/history/ph/clear").body.cleared - 45 * 1440) <= 1);
  assert.equal(get("/api/history/ph?last=24h").readings.length, 0);
  assert.equal(get("/api/history/ec?last=1h").readings.length, 60);
  later(180);
  assert.equal(get("/api/history/ph?last=24h").readings.length, 3);
});

test("nothing the box says names a real address", () => {
  const { get } = box();
  const said = ["/api/readings", "/api/settings", "/api/health", "/api/notify", "/api/update", "/api/backup", "/api/summary", "/api/calibration"].map((p) => JSON.stringify(get(p))).join("\n");
  assert.ok(!/\b(?:10|192\.168|172\.(?:1[6-9]|2\d|3[01]))\.\d+\.\d+/.test(said), "no LAN address");
  assert.deepEqual([...new Set(said.match(/https?:\/\/[^"\\ ]+/g))], ["http://tower.example:3000"]);
  assert.match(get("/api/summary").text, /^Demo tank · the last 24 hours\n• pH \d\.\d\d · /);
});
