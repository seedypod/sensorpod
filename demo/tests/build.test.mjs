// What demo/build.mjs makes: node --test demo/tests/build.test.mjs
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { build, withDemo, workspaceVersion } from "../build.mjs";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const ASSETS = join(ROOT, "crates", "sensorsd", "assets");
function files(dir, under = dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name), under) : [relative(under, join(dir, e.name))])).sort();
}

test("the demo serves the page's files byte for byte and adds two tags to index.html", (t) => {
  const out = mkdtempSync(join(tmpdir(), "sensorpod-demo-"));
  t.after(() => rmSync(out, { recursive: true, force: true }));
  build({ out, commit: "cd".repeat(20) });
  const page = files(ASSETS).filter((f) => f !== "index.html");
  assert.deepEqual(files(join(out, "assets")), page);
  for (const f of page) assert.ok(readFileSync(join(out, "assets", f)).equals(readFileSync(join(ASSETS, f))), f);
  const real = readFileSync(join(ASSETS, "index.html"), "utf8"), made = readFileSync(join(out, "index.html"), "utf8");
  const added = made.split("\n").filter((line) => !real.split("\n").includes(line));
  assert.deepEqual(added, ['<link rel="stylesheet" href="/demo/demo.css">', '<script type="module" src="/demo/boot.js"></script>']);
  assert.equal(made.replace(added.join("\n") + "\n", ""), real);
  assert.ok(made.indexOf("/demo/boot.js") < made.indexOf("/assets/app.js"), "the made-up box is there before the page asks");
  assert.deepEqual(files(join(out, "demo")), ["boot.js", "build.js", "demo.css", "sim.js"]);
  assert.match(readFileSync(join(out, "demo", "build.js"), "utf8"), /"commit":"(cd){20}"/);
});

test("the build stops when index.html no longer loads the page's script the way it did", () => {
  assert.throws(() => withDemo("<html></html>"), /no longer loads/);
});

test("the demo's box runs the workspace's version", () => {
  assert.equal(workspaceVersion('[workspace.package]\nedition = "2021"\nversion = "1.2.3"\n[workspace.dependencies]\nversion = "9"\n'), "1.2.3");
});

test("the demo's own files load nothing from anywhere else", () => {
  for (const f of ["boot.js", "sim.js", "demo.css"]) {
    const text = readFileSync(join(ROOT, "demo", f), "utf8");
    const urls = (text.match(/https?:\/\/[a-z0-9][^"'\s)]*/g) || []).filter((u) => !["https://github.com/seedypod/sensorpod", "http://tower.example:3000", "http://box"].includes(u));
    assert.deepEqual(urls, [], f);
  }
});
