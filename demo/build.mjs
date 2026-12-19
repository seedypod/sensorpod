#!/usr/bin/env node
// Builds the demo: the page exactly as sensorsd serves it (crates/sensorsd/assets,
// copied byte for byte), with one stylesheet and one script added to index.html that
// stand a made-up box in the browser (boot.js, sim.js). Output: demo/dist, static.
//
//   node demo/build.mjs
//
// It needs Node 20 or later and nothing else. vercel.json runs it.

import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
// The page's own script. The demo's goes in front of it, so the page's first request is already answered here.
const PAGE_SCRIPT = '<script type="module" src="/assets/app.js"></script>';
const ADDED = '<link rel="stylesheet" href="/demo/demo.css">\n<script type="module" src="/demo/boot.js"></script>\n';
const DEMO_FILES = ["boot.js", "sim.js", "demo.css"];

// index.html with the demo's two tags added and nothing else touched.
export function withDemo(html) {
  const at = html.indexOf(PAGE_SCRIPT);
  if (at < 0 || html.indexOf(PAGE_SCRIPT, at + 1) >= 0) {
    throw new Error("demo/build.mjs: index.html no longer loads /assets/app.js with exactly one " + PAGE_SCRIPT);
  }
  return html.slice(0, at) + ADDED + html.slice(at);
}

export function workspaceVersion(cargoToml) {
  const found = /\[workspace\.package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(cargoToml);
  if (!found) throw new Error("demo/build.mjs: no version under [workspace.package] in Cargo.toml");
  return found[1];
}

function commitOf(root) {
  const given = process.env.VERCEL_GIT_COMMIT_SHA || process.env.GITHUB_SHA;
  if (given && /^[0-9a-f]{40}$/.test(given)) return given;
  try { return execFileSync("git", ["-C", root, "rev-parse", "HEAD"], { stdio: ["ignore", "pipe", "ignore"] }).toString().trim(); } catch (e) { return "0".repeat(40); }
}

export function build({ root = ROOT, out = join(root, "demo", "dist"), commit = commitOf(root) } = {}) {
  const assets = join(root, "crates", "sensorsd", "assets");
  rmSync(out, { recursive: true, force: true });
  mkdirSync(join(out, "demo"), { recursive: true });
  cpSync(assets, join(out, "assets"), { recursive: true });
  // The box serves index.html at / and not under /assets/.
  rmSync(join(out, "assets", "index.html"));
  writeFileSync(join(out, "index.html"), withDemo(readFileSync(join(assets, "index.html"), "utf8")));
  for (const file of DEMO_FILES) cpSync(join(root, "demo", file), join(out, "demo", file));
  const version = workspaceVersion(readFileSync(join(root, "Cargo.toml"), "utf8"));
  writeFileSync(join(out, "demo", "build.js"), "// Written by demo/build.mjs: the build the demo's box says it runs.\nexport const BUILD = " + JSON.stringify({ version, commit }) + ";\n");
  return out;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  console.log("demo built in " + build());
}
