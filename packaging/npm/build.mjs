#!/usr/bin/env node
// Build the npm packages for one Recall release.
//
// The native executable is never rebuilt here: this script takes binaries
// produced by the release workflow (or a local `cargo build --release`) and
// assembles the small JavaScript launcher package plus one package per
// platform. The version comes from the Cargo workspace, the single source of
// version truth.
//
// Usage:
//   node packaging/npm/build.mjs --binaries <dir> --out <dir> --release|--fixture
//                                [--name <npm-name>] [--version <version>] [--pack]
//
// <dir> layout: <dir>/<rust-target-triple>/recall(.exe)
//
// --release requires exactly the complete set of supported targets, as the
// release workflow produces them. --fixture is the explicit local mode: it
// packages whichever supported targets are present (at least one) so tests can
// run on one machine. Both modes reject an unexpected target directory, a
// wrong executable name for the target, a binary that does not carry the
// requested version, and two targets sharing the same bytes.
"use strict";

import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..", "..");

// One entry per platform package the release workflow can produce. It must
// agree with launcher.js and .github/workflows/release.yml; the matrix test in
// test/matrix.test.mjs enforces that.
export const TARGETS = [
  { triple: "x86_64-pc-windows-msvc", suffix: "win32-x64-msvc", os: "win32", cpu: "x64", binary: "recall.exe" },
  { triple: "x86_64-unknown-linux-gnu", suffix: "linux-x64-gnu", os: "linux", cpu: "x64", binary: "recall" },
  { triple: "x86_64-apple-darwin", suffix: "darwin-x64", os: "darwin", cpu: "x64", binary: "recall" },
  { triple: "aarch64-apple-darwin", suffix: "darwin-arm64", os: "darwin", cpu: "arm64", binary: "recall" },
];

const DESCRIPTION =
  "Native launcher for the Recall AI coding agent (terminal workspace, project memory, Atlas source graph)";

function parseArgs(argv) {
  const options = {
    binaries: undefined,
    out: undefined,
    name: "recall-agent",
    version: undefined,
    pack: false,
    mode: undefined,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--pack") {
      options.pack = true;
    } else if (arg === "--release" || arg === "--fixture") {
      if (options.mode !== undefined && options.mode !== arg.slice(2)) {
        throw new Error("--release and --fixture are mutually exclusive");
      }
      options.mode = arg.slice(2);
    } else if (arg.startsWith("--")) {
      const key = arg.slice(2);
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new Error(`${arg} needs a value`);
      }
      if (!(key in options)) {
        throw new Error(`unknown option ${arg}`);
      }
      options[key] = value;
      index += 1;
    } else {
      throw new Error(`unexpected argument ${arg}`);
    }
  }
  if (!options.binaries || !options.out) {
    throw new Error("--binaries and --out are required");
  }
  if (options.mode === undefined) {
    throw new Error("choose an explicit mode: --release (complete set) or --fixture (local, partial)");
  }
  return options;
}

// The workspace version is the only version string maintained by hand.
export function workspaceVersion(manifestText) {
  let inSection = false;
  for (const line of manifestText.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      inSection = trimmed === "[workspace.package]";
      continue;
    }
    if (inSection) {
      const match = trimmed.match(/^version\s*=\s*"([^"]+)"$/);
      if (match) {
        return match[1];
      }
    }
  }
  throw new Error("no version in [workspace.package] of Cargo.toml");
}

export function packageName(base, suffix) {
  const slash = base.indexOf("/");
  if (base.startsWith("@") && slash !== -1) {
    return `${base.slice(0, slash)}/${base.slice(slash + 1)}-${suffix}`;
  }
  return `${base}-${suffix}`;
}

export function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

// The executable embeds its cargo package version; a binary built from a
// different tree or version is refused before it is packed under this one.
export function carriesVersion(file, version) {
  const bytes = readFileSync(file);
  return bytes.includes(Buffer.from(version, "utf8"));
}

// Inspect the binaries directory and return the validated entries. Errors are
// collected so one run names every problem instead of only the first.
export function collectBinaries(binaries, { mode, version }) {
  if (!existsSync(binaries)) {
    throw new Error(`binaries directory not found: ${binaries}`);
  }
  const expected = new Map(TARGETS.map((target) => [target.triple, target]));
  const errors = [];
  const found = [];
  const seenHashes = new Map();
  for (const name of readdirSync(binaries).sort()) {
    const directory = join(binaries, name);
    if (!statSync(directory).isDirectory()) {
      errors.push(`unexpected file in the binaries directory: ${name}`);
      continue;
    }
    const target = expected.get(name);
    if (!target) {
      errors.push(`unexpected target directory: ${name}`);
      continue;
    }
    const entries = readdirSync(directory).sort();
    const unexpected = entries.filter((entry) => entry !== target.binary);
    if (unexpected.length > 0) {
      errors.push(`${name} contains unexpected entries: ${unexpected.join(", ")} (expected only ${target.binary})`);
      continue;
    }
    const file = join(directory, target.binary);
    if (!existsSync(file) || !statSync(file).isFile()) {
      errors.push(`${name} is missing ${target.binary}`);
      continue;
    }
    const hash = sha256(file);
    if (seenHashes.has(hash)) {
      errors.push(`${name} has the same bytes as ${seenHashes.get(hash)}; a binary was copied under the wrong target`);
      continue;
    }
    seenHashes.set(hash, name);
    if (!carriesVersion(file, version)) {
      errors.push(`${name}/${target.binary} does not carry the version ${version}; rebuild it from this tree`);
      continue;
    }
    found.push({ target, file, sha256: hash });
  }
  const missing = TARGETS.filter((target) => !found.some((entry) => entry.target.triple === target.triple));
  if (mode === "release" && missing.length > 0) {
    errors.push(`release packaging needs every supported target; missing: ${missing.map((m) => m.triple).join(", ")}`);
  }
  if (mode === "fixture" && found.length === 0) {
    errors.push("fixture packaging needs at least one supported target binary");
  }
  if (errors.length > 0) {
    throw new Error(`invalid binaries for npm packaging:\n  - ${errors.join("\n  - ")}`);
  }
  return found;
}

function writeJson(path, value) {
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);
}

function runNpmPack(dir) {
  // Node refuses to spawn .cmd files directly on Windows, so go through the
  // command processor. The command is fixed; only the working directory
  // varies, and it is passed as an option, never spliced into the command.
  const output =
    process.platform === "win32"
      ? execFileSync(process.env.ComSpec || "cmd.exe", ["/d", "/s", "/c", "npm pack --json --ignore-scripts"], {
          cwd: dir,
          encoding: "utf8",
        })
      : execFileSync("npm", ["pack", "--json", "--ignore-scripts"], {
        cwd: dir,
        encoding: "utf8",
      });
  const [result] = JSON.parse(output);
  return join(dir, result.filename);
}

export function main(argv = process.argv.slice(2)) {
  const options = parseArgs(argv);
  const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
  const version = options.version ?? workspaceVersion(manifest);
  const out = resolve(options.out);
  const binaries = resolve(options.binaries);

  const entries = collectBinaries(binaries, { mode: options.mode, version });

  rmSync(out, { recursive: true, force: true });
  mkdirSync(out, { recursive: true });

  const mainName = options.name;
  const mainDir = join(out, mainName.replace("/", "__"));
  mkdirSync(join(mainDir, "bin"), { recursive: true });
  cpSync(join(here, "launcher.js"), join(mainDir, "bin", "recall.js"));
  cpSync(join(root, "README.md"), join(mainDir, "README.md"));
  cpSync(join(root, "LICENSE"), join(mainDir, "LICENSE"));

  const optionalDependencies = {};
  const packed = [];
  const manifestEntries = [];
  const generatedNames = new Set();
  for (const { target, file, sha256: hash } of entries) {
    const name = packageName(mainName, target.suffix);
    if (name === mainName || generatedNames.has(name)) {
      throw new Error(`generated package name collision: ${name}`);
    }
    generatedNames.add(name);
    const dir = join(out, name.replace("/", "__"));
    mkdirSync(join(dir, "bin"), { recursive: true });
    cpSync(file, join(dir, "bin", target.binary));
    cpSync(join(root, "LICENSE"), join(dir, "LICENSE"));
    writeFileSync(
      join(dir, "README.md"),
      `# ${name}\n\nNative Recall executable for ${target.os} ${target.cpu}.\n` +
        "Installed automatically as an optional dependency of the launcher package; do not install it directly.\n"
    );
    writeJson(join(dir, "package.json"), {
      name,
      version,
      description: `Native Recall executable for ${target.os} ${target.cpu}`,
      license: "MIT",
      repository: { type: "git", url: "git+https://github.com/Khubaib7-del/Recall.git" },
      homepage: "https://github.com/Khubaib7-del/Recall",
      os: [target.os],
      cpu: [target.cpu],
      files: [`bin/${target.binary}`, "LICENSE", "README.md"],
    });
    optionalDependencies[name] = version;
    manifestEntries.push({
      package: name,
      version,
      target: target.triple,
      os: target.os,
      cpu: target.cpu,
      binary: target.binary,
      sha256: hash,
    });
  }

  writeJson(join(mainDir, "package.json"), {
    name: mainName,
    version,
    description: DESCRIPTION,
    license: "MIT",
    author: "Khubaib Nazeer",
    repository: { type: "git", url: "git+https://github.com/Khubaib7-del/Recall.git" },
    homepage: "https://github.com/Khubaib7-del/Recall",
    bugs: { url: "https://github.com/Khubaib7-del/Recall/issues" },
    engines: { node: ">=18" },
    bin: { recall: "bin/recall.js" },
    files: ["bin/recall.js", "LICENSE", "README.md"],
    optionalDependencies,
    keywords: ["ai", "coding-agent", "cli", "terminal"],
  });

  writeJson(join(out, "BUILD-MANIFEST.json"), {
    schema: 1,
    package: mainName,
    version,
    mode: options.mode,
    packages: manifestEntries,
  });

  process.stdout.write(`prepared ${mainName} ${version} (${options.mode}) in ${out}\n`);
  if (options.pack) {
    for (const name of [mainName, ...Object.keys(optionalDependencies)]) {
      packed.push(runNpmPack(join(out, name.replace("/", "__"))));
    }
    for (const file of packed) {
      process.stdout.write(`packed ${file}\n`);
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main();
}
