// Unit tests for the launcher's platform selection. Run with:
//   node --test packaging/npm/test
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import test from "node:test";

const require = createRequire(import.meta.url);
const { PLATFORMS, platformKey, platformPackage } = require("../launcher.js");

test("every supported platform key has a package suffix and a binary", () => {
  for (const [key, entry] of Object.entries(PLATFORMS)) {
    assert.match(key, /^(win32|linux|darwin)-(x64|arm64)$/);
    assert.ok(entry.suffix.length > 0);
    assert.ok(entry.binary === "recall" || entry.binary === "recall.exe");
  }
});

test("the platform key follows node's platform and architecture", () => {
  assert.equal(platformKey("win32", "x64"), "win32-x64");
  assert.equal(platformKey("darwin", "arm64"), "darwin-arm64");
});

test("unscoped package names append the platform suffix", () => {
  assert.equal(platformPackage("recall-agent", "win32-x64"), "recall-agent-win32-x64-msvc");
  assert.equal(platformPackage("recall-agent", "darwin-arm64"), "recall-agent-darwin-arm64");
});

test("scoped package names keep their scope", () => {
  assert.equal(platformPackage("@owner/recall", "linux-x64"), "@owner/recall-linux-x64-gnu");
  assert.equal(platformPackage("@owner/recall", "win32-x64"), "@owner/recall-win32-x64-msvc");
});

test("unsupported platforms are rejected instead of guessed", () => {
  assert.equal(platformPackage("recall-agent", "win32-arm64"), undefined);
  assert.equal(platformPackage("recall-agent", "freebsd-x64"), undefined);
  assert.equal(platformPackage("recall-agent", "linux-ia32"), undefined);
});
