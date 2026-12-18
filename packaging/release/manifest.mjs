#!/usr/bin/env node
// Release artifact manifest: one record per native archive binding the
// version, the source commit, the Rust target, the archive name and its
// SHA-256. A version string alone is not evidence - an archive from another
// tree, a swapped target or a duplicated asset must be refused before the
// owner attaches anything to a release.
//
// Usage (called from .github/workflows/release.yml):
//   node packaging/release/manifest.mjs create --version <v> --target <triple>
//        --commit <sha> --archive <file> --executable <file> [--out <file>]
//        [--rustc <version>] [--runner <label>]
//   node packaging/release/manifest.mjs verify --dir <dir> --version <v>
//        --commit <sha> --targets <triple,triple,...>
//        [--sums <file>] [--manifest <file>]
//
// `verify` requires exactly the expected set of archives: no missing target,
// no unexpected or duplicated asset, no unsafe path, and every manifest must
// agree with its archive's name, target, version, commit and SHA-256.
"use strict";

import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

export const SUPPORTED_TARGETS = [
  "x86_64-pc-windows-msvc",
  "x86_64-unknown-linux-gnu",
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
];

const VERSION = String.raw`\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?`;
const ARCHIVE = new RegExp(String.raw`^recall-(${VERSION})-(${SUPPORTED_TARGETS.join("|")})\.(zip|tar\.gz)$`);

export function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

// A single plain file name: no directory, drive, stream or traversal.
export function isPlainFileName(name) {
  return (
    typeof name === "string" &&
    name.length > 0 &&
    name === basename(name) &&
    !name.includes("/") &&
    !name.includes("\\") &&
    !name.includes(":") &&
    name !== "." &&
    name !== ".."
  );
}

// Parse `recall-<version>-<target>.zip|tar.gz`. Returns undefined for anything
// else, including an unsafe path.
export function parseArchiveName(name) {
  if (!isPlainFileName(name)) {
    return undefined;
  }
  const match = ARCHIVE.exec(name);
  if (!match) {
    return undefined;
  }
  const [, version, target, extension] = match;
  if (target === "x86_64-pc-windows-msvc" ? extension !== "zip" : extension !== "tar.gz") {
    return undefined;
  }
  return { version, target, extension };
}

export function expectedArchiveName(version, target) {
  const extension = target === "x86_64-pc-windows-msvc" ? "zip" : "tar.gz";
  return `recall-${version}-${target}.${extension}`;
}

export function createArtifactManifest({
  version,
  target,
  commit,
  archive,
  archiveSha256,
  executable,
  executableSha256,
  rustc,
  runner,
}) {
  if (!SUPPORTED_TARGETS.includes(target)) {
    throw new Error(`unsupported target: ${target}`);
  }
  if (!isPlainFileName(archive)) {
    throw new Error(`unsafe archive name: ${archive}`);
  }
  const parsed = parseArchiveName(archive);
  if (!parsed || parsed.version !== version || parsed.target !== target) {
    throw new Error(`${archive} is not the archive for ${version} ${target}`);
  }
  return {
    schema: 1,
    version,
    commit,
    target,
    archive,
    archive_sha256: archiveSha256,
    executable,
    executable_sha256: executableSha256,
    rustc: rustc ?? null,
    runner: runner ?? null,
  };
}

// Verify one downloaded artifact directory. Returns the ordered manifests and
// the SHA256SUMS text; throws with every problem named.
export function verifyArtifacts({ dir, version, commit, targets = SUPPORTED_TARGETS }) {
  const errors = [];
  if (!existsSync(dir) || !statSync(dir).isDirectory()) {
    throw new Error(`artifact directory not found: ${dir}`);
  }
  const expected = new Map(targets.map((target) => [expectedArchiveName(version, target), target]));
  const files = readdirSync(dir).sort();
  const archives = files.filter((name) => /^recall-.*\.(zip|tar\.gz)$/.test(name));
  const seenTargets = new Map();
  const manifests = [];
  const sums = [];
  for (const archive of archives) {
    const parsed = parseArchiveName(archive);
    if (!parsed) {
      errors.push(`unexpected or unsafe archive name: ${archive}`);
      continue;
    }
    if (parsed.version !== version) {
      errors.push(`${archive} is version ${parsed.version}, expected ${version}`);
      continue;
    }
    if (!expected.has(archive)) {
      errors.push(`${archive} is not one of the expected archives: ${[...expected.keys()].join(", ")}`);
      continue;
    }
    if (seenTargets.has(parsed.target)) {
      errors.push(`duplicate asset for target ${parsed.target}: ${seenTargets.get(parsed.target)} and ${archive}`);
      continue;
    }
    seenTargets.set(parsed.target, archive);
    const manifestPath = join(dir, `${archive}.manifest.json`);
    if (!existsSync(manifestPath)) {
      errors.push(`missing manifest for ${archive}`);
      continue;
    }
    let manifest;
    try {
      manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    } catch (error) {
      errors.push(`unreadable manifest for ${archive}: ${error.message}`);
      continue;
    }
    if (manifest.target !== expected.get(archive)) {
      errors.push(`${archive}: manifest target is ${manifest.target}, expected ${expected.get(archive)}`);
    }
    if (manifest.version !== version) {
      errors.push(`${archive}: manifest version is ${manifest.version}, expected ${version}`);
    }
    if (manifest.commit !== commit) {
      errors.push(`${archive}: manifest commit is ${manifest.commit}, expected ${commit}`);
    }
    if (manifest.archive !== archive) {
      errors.push(`${archive}: manifest names ${manifest.archive}`);
    }
    const actual = sha256(join(dir, archive));
    if (manifest.archive_sha256 !== actual) {
      errors.push(`${archive}: manifest SHA-256 is ${manifest.archive_sha256}, actual ${actual}`);
    }
    const sumsEntry = files.find((name) => name === `${archive}.sha256`);
    if (!sumsEntry) {
      errors.push(`missing ${archive}.sha256`);
    } else {
      const recorded = readFileSync(join(dir, sumsEntry), "utf8").trim().split(/\s+/)[0].toLowerCase();
      if (recorded !== actual) {
        errors.push(`${archive}.sha256 records ${recorded}, actual ${actual}`);
      }
    }
    manifests.push({ ...manifest, archive_sha256: actual });
    sums.push(`${actual}  ${archive}`);
  }
  for (const archive of expected.keys()) {
    if (!seenTargets.has(expected.get(archive))) {
      errors.push(`missing expected archive: ${archive}`);
    }
  }
  if (errors.length > 0) {
    throw new Error(`release artifacts are incomplete or inconsistent:\n  - ${errors.join("\n  - ")}`);
  }
  sums.sort();
  return {
    manifests,
    sums: `${sums.join("\n")}\n`,
    document: { schema: 1, version, commit, artifacts: manifests },
  };
}

function parseArgs(argv) {
  const [command, ...rest] = argv;
  const options = {};
  for (let index = 0; index < rest.length; index += 2) {
    const key = rest[index];
    const value = rest[index + 1];
    if (!key?.startsWith("--") || value === undefined) {
      throw new Error(`expected --key value pairs, got: ${rest.slice(index).join(" ")}`);
    }
    options[key.slice(2)] = value;
  }
  return { command, options };
}

function required(options, name) {
  if (!options[name]) {
    throw new Error(`--${name} is required`);
  }
  return options[name];
}

export function main(argv = process.argv.slice(2)) {
  const { command, options } = parseArgs(argv);
  if (command === "create") {
    const archive = required(options, "archive");
    const executable = required(options, "executable");
    const manifest = createArtifactManifest({
      version: required(options, "version"),
      target: required(options, "target"),
      commit: required(options, "commit"),
      archive: basename(archive),
      archiveSha256: sha256(archive),
      executable: basename(executable),
      executableSha256: sha256(executable),
      rustc: options.rustc,
      runner: options.runner,
    });
    const text = `${JSON.stringify(manifest, null, 2)}\n`;
    if (options.out) {
      writeFileSync(options.out, text);
    }
    process.stdout.write(text);
    return;
  }
  if (command === "verify") {
    const result = verifyArtifacts({
      dir: resolve(required(options, "dir")),
      version: required(options, "version"),
      commit: required(options, "commit"),
      targets: (options.targets ?? SUPPORTED_TARGETS.join(",")).split(","),
    });
    if (options.sums) {
      writeFileSync(options.sums, result.sums);
    }
    if (options.manifest) {
      writeFileSync(options.manifest, `${JSON.stringify(result.document, null, 2)}\n`);
    }
    process.stdout.write(`${result.manifests.length} artifact(s) verified for ${options.version} at ${options.commit}\n`);
    return;
  }
  throw new Error("usage: manifest.mjs create|verify --key value ...");
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    process.stderr.write(`release manifest: ${error.message}\n`);
    process.exit(1);
  }
}
