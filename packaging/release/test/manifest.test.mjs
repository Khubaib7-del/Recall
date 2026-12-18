// Verification tests for the release artifact manifest. Run with:
//   node --test packaging/release/test
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import {
  createArtifactManifest,
  expectedArchiveName,
  parseArchiveName,
  SUPPORTED_TARGETS,
  verifyArtifacts,
} from "../manifest.mjs";

const VERSION = "0.3.0-beta.1";
const COMMIT = "0123456789abcdef0123456789abcdef01234567";

function sha256(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

// One consistent artifact directory: archive bytes, its .sha256 and its
// manifest. Individual tests corrupt one thing at a time.
function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "recall-release-test-"));
  const add = (target, { bytes = Buffer.from(`archive ${target}`), manifest = {} } = {}) => {
    const archive = expectedArchiveName(VERSION, target);
    writeFileSync(join(dir, archive), bytes);
    writeFileSync(join(dir, `${archive}.sha256`), `${sha256(bytes)}  ${archive}\n`);
    const record = createArtifactManifest({
      version: VERSION,
      target,
      commit: COMMIT,
      archive,
      archiveSha256: sha256(bytes),
      executable: target === "x86_64-pc-windows-msvc" ? "recall.exe" : "recall",
      executableSha256: sha256(Buffer.from("exe")),
      rustc: "1.100.1",
      runner: "test",
      ...manifest,
    });
    writeFileSync(join(dir, `${archive}.manifest.json`), `${JSON.stringify(record, null, 2)}\n`);
    return { archive, bytes };
  };
  const readManifest = (archive) => JSON.parse(readFileSync(join(dir, `${archive}.manifest.json`), "utf8"));
  return {
    dir,
    add,
    readManifest,
    complete() {
      for (const target of SUPPORTED_TARGETS) {
        add(target);
      }
    },
    cleanup() {
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

test("a complete consistent artifact set verifies", () => {
  const f = fixture();
  try {
    f.complete();
    const result = verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT });
    assert.equal(result.manifests.length, SUPPORTED_TARGETS.length);
    assert.equal(result.document.commit, COMMIT);
    assert.equal(result.sums.trim().split("\n").length, SUPPORTED_TARGETS.length);
  } finally {
    f.cleanup();
  }
});

test("a missing target is refused", () => {
  const f = fixture();
  try {
    f.add("x86_64-pc-windows-msvc");
    f.add("x86_64-unknown-linux-gnu");
    assert.throws(
      () => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }),
      /missing expected archive: recall-0\.3\.0-beta\.1-aarch64-apple-darwin\.tar\.gz/
    );
  } finally {
    f.cleanup();
  }
});

test("an unexpected archive is refused", () => {
  const f = fixture();
  try {
    f.complete();
    writeFileSync(join(f.dir, "recall-0.3.0-beta.1-aarch64-unknown-linux-gnu.tar.gz"), "extra");
    assert.throws(() => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }), /unexpected or unsafe archive name/);
  } finally {
    f.cleanup();
  }
});

test("an archive for another version is refused", () => {
  const f = fixture();
  try {
    f.complete();
    writeFileSync(join(f.dir, "recall-0.2.0-alpha.1-x86_64-pc-windows-msvc.zip"), "old");
    assert.throws(
      () => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }),
      /is version 0\.2\.0-alpha\.1, expected 0\.3\.0-beta\.1/
    );
  } finally {
    f.cleanup();
  }
});

test("a manifest naming another target is refused (swapped asset)", () => {
  const f = fixture();
  try {
    f.complete();
    const archive = expectedArchiveName(VERSION, "x86_64-pc-windows-msvc");
    const record = f.readManifest(archive);
    record.target = "x86_64-unknown-linux-gnu";
    writeFileSync(join(f.dir, `${archive}.manifest.json`), JSON.stringify(record));
    assert.throws(() => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }), /manifest target is x86_64-unknown-linux-gnu/);
  } finally {
    f.cleanup();
  }
});

test("a wrong archive hash is refused", () => {
  const f = fixture();
  try {
    f.complete();
    const { archive } = f.add("x86_64-pc-windows-msvc", { bytes: Buffer.from("different bytes") });
    writeFileSync(join(f.dir, archive), "tampered");
    assert.throws(() => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }), /manifest SHA-256 is .* actual/);
  } finally {
    f.cleanup();
  }
});

test("a manifest from another commit is refused", () => {
  const f = fixture();
  try {
    f.complete();
    const archive = expectedArchiveName(VERSION, "x86_64-apple-darwin");
    const record = f.readManifest(archive);
    record.commit = "ffffffffffffffffffffffffffffffffffffffff";
    writeFileSync(join(f.dir, `${archive}.manifest.json`), JSON.stringify(record));
    assert.throws(() => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }), /manifest commit is ffffffff/);
  } finally {
    f.cleanup();
  }
});

test("a missing manifest is refused", () => {
  const f = fixture();
  try {
    f.complete();
    const archive = expectedArchiveName(VERSION, "x86_64-apple-darwin");
    rmSync(join(f.dir, `${archive}.manifest.json`));
    assert.throws(() => verifyArtifacts({ dir: f.dir, version: VERSION, commit: COMMIT }), /missing manifest/);
  } finally {
    f.cleanup();
  }
});

test("unsafe archive names are never parsed as artifacts", () => {
  for (const name of [
    "../recall-0.3.0-beta.1-x86_64-pc-windows-msvc.zip",
    "C:\\evil.zip",
    "recall-0.3.0-beta.1-x86_64-pc-windows-msvc.zip.exe",
    "recall-0.3.0-beta.1-x86_64-unknown-linux-gnu.zip",
  ]) {
    assert.equal(parseArchiveName(name), undefined, name);
  }
  assert.deepEqual(parseArchiveName("recall-0.3.0-beta.1-aarch64-apple-darwin.tar.gz"), {
    version: VERSION,
    target: "aarch64-apple-darwin",
    extension: "tar.gz",
  });
});
