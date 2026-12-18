// Cross-checks the platform matrix declared in three places that must agree:
// build.mjs (what is packaged), launcher.js (what is dispatched) and the
// release workflow (what is built). Run with:
//   node --test packaging/npm/test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { TARGETS } from "../build.mjs";

const require = createRequire(import.meta.url);
const { PLATFORMS } = require("../launcher.js");
const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");

test("build targets and launcher platforms are the same set", () => {
  const fromBuild = TARGETS.map((target) => `${target.os}-${target.cpu}:${target.suffix}:${target.binary}`).sort();
  const fromLauncher = Object.entries(PLATFORMS)
    .map(([key, entry]) => `${key}:${entry.suffix}:${entry.binary}`)
    .sort();
  assert.deepEqual(fromBuild, fromLauncher);
});

test("the release workflow builds exactly the advertised targets", () => {
  const workflow = readFileSync(join(root, ".github", "workflows", "release.yml"), "utf8");
  const built = [...workflow.matchAll(/^\s*target:\s*(\S+)\s*$/gm)].map((match) => match[1]).sort();
  const advertised = TARGETS.map((target) => target.triple).sort();
  assert.deepEqual(built, advertised);
});

test("Linux ARM64 is not advertised without an artifact", () => {
  const workflow = readFileSync(join(root, ".github", "workflows", "release.yml"), "utf8");
  assert.ok(!workflow.includes("aarch64-unknown-linux-gnu"));
  assert.ok(!Object.keys(PLATFORMS).includes("linux-arm64"));
  assert.ok(!TARGETS.some((target) => target.triple === "aarch64-unknown-linux-gnu"));
});

test("the documented target list matches the shipped matrix", () => {
  const releasing = readFileSync(join(root, "docs", "RELEASING.md"), "utf8");
  for (const target of TARGETS) {
    assert.ok(releasing.includes(target.triple), `docs/RELEASING.md must mention ${target.triple}`);
  }
  assert.ok(!releasing.includes("aarch64-unknown-linux-gnu"));
});
