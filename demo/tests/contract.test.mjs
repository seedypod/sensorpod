// The demo's box against the real one, so the demo can't drift from the product: the same
// requests go to a sensorsd on its simulated bus and to demo/sim.js, and the answers must
// have the same fields of the same kinds. Values differ; they are a different tank.
//
//   cargo run -p sensorsd -- --fake-bus --config <file> &     (README, Develop)
//   SENSORSD_URL=http://127.0.0.1:8080 node --test demo/tests/contract.test.mjs
//
// Without SENSORSD_URL it is skipped. CI runs it (.github/workflows/rust.yml).
import assert from "node:assert/strict";
import { test } from "node:test";
import { createSim } from "../sim.js";

const REAL = (process.env.SENSORSD_URL || "").replace(/\/$/, "");
const sim = createSim();

// Objects keyed by sensor, or holding only what was changed: their keys are the tank's, not the contract's.
const KEYED = /(^|\.)(targets|settings)$/;
const kind = (v) => (v === null ? "null" : Array.isArray(v) ? "array" : typeof v);

// Where the two differ in shape. `null` and an empty list say nothing about what would be there.
function differences(real, demo, at = "", out = []) {
  const a = kind(real), b = kind(demo);
  if (a === "null" || b === "null") return out;
  if (a !== b) { out.push(at + ": the box sends " + a + ", the demo " + b); return out; }
  if (a === "array") {
    if (real.length && demo.length) differences(real[0], demo[0], at + "[]", out);
  } else if (a === "object") {
    for (const key of new Set([...Object.keys(real), ...Object.keys(demo)])) {
      const path = at ? at + "." + key : key;
      if (key in real && key in demo) differences(real[key], demo[key], path, out);
      else if (!KEYED.test(at)) out.push(path + ": only " + (key in real ? "the box" : "the demo") + " has it");
    }
  }
  return out;
}

async function box(method, path, body) {
  const response = await fetch(REAL + path, { method, headers: method === "GET" ? {} : { "Content-Type": "application/json" }, body: method === "GET" ? undefined : JSON.stringify(body || {}) });
  return { status: response.status, body: await response.json() };
}
async function same(method, path, body, demoBody = body) {
  const real = await box(method, path, body), demo = sim.handle(method, path, demoBody);
  assert.equal(demo.status, real.status, method + " " + path + ": the box answered " + real.status + " " + JSON.stringify(real.body));
  assert.deepEqual(differences(real.body, demo.body), [], method + " " + path);
  return { real: real.body, demo: demo.body };
}

const READS = [
  "/api/readings", "/api/readings/ph", "/api/history/ph?last=1h&limit=5", "/api/history/ec/buckets?last=1h&buckets=4",
  "/api/calibration", "/api/calibration/ec", "/api/calibration/ph/snapshots", "/api/calibration/ph/snapshots?strings=1", "/api/events?last=1h",
  "/api/boost", "/api/notify", "/api/summary", "/api/settings", "/api/health", "/api/update", "/api/backup",
];

test("the demo answers every read with the box's shape", { skip: !REAL && "SENSORSD_URL isn't set" }, async () => {
  for (const path of READS) await same("GET", path);
});

test("and every write the page makes, and what the reads say after", { skip: !REAL && "SENSORSD_URL isn't set" }, async () => {
  await same("POST", "/api/readings/ph/live");
  await same("POST", "/api/calibration/ph/mid");
  await same("POST", "/api/calibration/ph/low", { reference: 4.01 });
  await same("POST", "/api/calibration/ph/done");
  await same("POST", "/api/calibration/ec/dry");
  await same("POST", "/api/calibration/ec/low");
  const kept = await same("GET", "/api/calibration/ph/snapshots");
  const real = await box("POST", "/api/calibration/ph/snapshots/" + kept.real.snapshots[0].id + "/restore");
  const demo = sim.handle("POST", "/api/calibration/ph/snapshots/" + kept.demo.snapshots[0].id + "/restore");
  assert.deepEqual([demo.status, differences(real.body, demo.body)], [real.status, []], "restoring a snapshot");
  await same("POST", "/api/boost", { reason: "manual", for_s: 60 });
  const settings = await same("GET", "/api/settings");
  const change = { name: "Contract", interval_s: 300, targets: { ph: { low: 5.8, high: 6.2 } } };
  await same("PUT", "/api/settings", { version: settings.real.version, ...change }, { version: settings.demo.version, ...change });
  await same("POST", "/api/history/ec/clear");
  for (const path of READS) await same("GET", path);
  const doc = await same("GET", "/api/backup");
  await same("POST", "/api/backup/restore", { ...doc.real, calibration: [] }, { ...doc.demo, calibration: [] });
});

test("and refuses what the box refuses, with the same code", { skip: !REAL && "SENSORSD_URL isn't set" }, async () => {
  const refused = [
    ["GET", "/api/readings/orp"], ["GET", "/api/history/ph?last=soon"], ["GET", "/api/nothing"], ["POST", "/api/calibration/ph/low", { reference: 9 }],
    ["POST", "/api/calibration/ph/sideways"], ["POST", "/api/boost", { for_s: 4000 }], ["PUT", "/api/settings", { version: "stale", name: "x" }],
    ["PUT", "/api/notify", { kind: "pager" }], ["POST", "/api/notify/test"], ["POST", "/api/backup/restore", { kind: "other", format: 1 }],
  ];
  for (const [method, path, body] of refused) {
    const { real, demo } = await same(method, path, body);
    assert.equal(demo.error, real.error, method + " " + path);
  }
});

test("the comparison itself tells a missing field and a changed kind", () => {
  assert.deepEqual(differences({ a: 1, list: [{ x: 1 }], gone: 2 }, { a: "1", list: [{ y: 1 }], extra: null }),
    ["a: the box sends number, the demo string", "list[].x: only the box has it", "list[].y: only the demo has it", "gone: only the box has it", "extra: only the demo has it"]);
  assert.deepEqual(differences({ targets: { ph: { low: 1 } }, top_off: null, readings: [] }, { targets: { ph: { low: 2 }, ec: { low: 1 } }, top_off: { at: "" }, readings: [{}] }), []);
});
