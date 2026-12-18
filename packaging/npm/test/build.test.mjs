// Validation tests for the npm package builder. Run with:
//   node --test packaging/npm/test
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { collectBinaries, packageName, workspaceVersion } from "../build.mjs";

const VERSION = "9.9.9-test";

function fixture() {
  const root = mkdtempSync(join(tmpdir(), "recall-build-test-"));
  const binaries = join(root, "binaries");
  mkdirSync(binaries);
  return {
    root,
    binaries,
    add(triple, name, content) {
      const directory = join(binaries, triple);
      mkdirSync(directory, { recursive: true });
      writeFileSync(join(directory, name), content);
    },
    cleanup() {
      rmSync(root, { recursive: true, force: true });
    },
  };
}

function binary(label, version = VERSION) {
  return Buffer.from(`${label} ${version}\0`, "utf8");
}

test("fixture mode accepts one supported target", () => {
  const f = fixture();
  try {
    f.add("x86_64-pc-windows-msvc", "recall.exe", binary("windows"));
    const found = collectBinaries(f.binaries, { mode: "fixture", version: VERSION });
    assert.equal(found.length, 1);
    assert.equal(found[0].target.triple, "x86_64-pc-windows-msvc");
  } finally {
    f.cleanup();
  }
});

test("release mode requires every supported target", () => {
  const f = fixture();
  try {
    f.add("x86_64-pc-windows-msvc", "recall.exe", binary("windows"));
    assert.throws(
      () => collectBinaries(f.binaries, { mode: "release", version: VERSION }),
      /release packaging needs every supported target/
    );
  } finally {
    f.cleanup();
  }
});

test("a binary under the wrong target name is rejected", () => {
  const f = fixture();
  try {
    f.add("x86_64-unknown-linux-gnu", "recall.exe", binary("windows"));
    assert.throws(
      () => collectBinaries(f.binaries, { mode: "fixture", version: VERSION }),
      /unexpected entries: recall\.exe/
    );
  } finally {
    f.cleanup();
  }
});

test("the same bytes under two targets are rejected", () => {
  const f = fixture();
  try {
    const bytes = binary("same");
    f.add("x86_64-pc-windows-msvc", "recall.exe", bytes);
    f.add("x86_64-unknown-linux-gnu", "recall", bytes);
    assert.throws(
      () => collectBinaries(f.binaries, { mode: "fixture", version: VERSION }),
      /same bytes/
    );
  } finally {
    f.cleanup();
  }
});

test("a binary from another version is rejected", () => {
  const f = fixture();
  try {
    f.add("x86_64-pc-windows-msvc", "recall.exe", binary("windows", "0.0.1-old"));
    assert.throws(
      () => collectBinaries(f.binaries, { mode: "fixture", version: VERSION }),
      /does not carry the version 9\.9\.9-test/
    );
  } finally {
    f.cleanup();
  }
});

test("an unknown target directory is rejected", () => {
  const f = fixture();
  try {
    f.add("aarch64-unknown-linux-gnu", "recall", binary("linux-arm"));
    assert.throws(
      () => collectBinaries(f.binaries, { mode: "fixture", version: VERSION }),
      /unexpected target directory: aarch64-unknown-linux-gnu/
    );
  } finally {
    f.cleanup();
  }
});

test("the workspace version is read from the only source of truth", () => {
  const text = "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.2.3-beta.4\"\nedition = \"2021\"\n";
  assert.equal(workspaceVersion(text), "1.2.3-beta.4");
});

test("platform package names follow the launcher's convention", () => {
  assert.equal(packageName("recall-agent", "win32-x64-msvc"), "recall-agent-win32-x64-msvc");
  assert.equal(packageName("@owner/recall", "darwin-arm64"), "@owner/recall-darwin-arm64");
});
