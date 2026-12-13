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
//   node packaging/npm/build.mjs --binaries <dir> --out <dir> [--name <npm-name>]
//                                [--version <version>] [--pack]
//
// <dir> layout: <dir>/<rust-target-triple>/recall(.exe)
"use strict";

import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..", "..");

const TARGETS = [
  { triple: "x86_64-pc-windows-msvc", suffix: "win32-x64-msvc", os: "win32", cpu: "x64", binary: "recall.exe" },
  { triple: "x86_64-unknown-linux-gnu", suffix: "linux-x64-gnu", os: "linux", cpu: "x64", binary: "recall" },
  { triple: "aarch64-unknown-linux-gnu", suffix: "linux-arm64-gnu", os: "linux", cpu: "arm64", binary: "recall" },
  { triple: "x86_64-apple-darwin", suffix: "darwin-x64", os: "darwin", cpu: "x64", binary: "recall" },
  { triple: "aarch64-apple-darwin", suffix: "darwin-arm64", os: "darwin", cpu: "arm64", binary: "recall" },
];

const DESCRIPTION =
  "Native launcher for the Recall AI coding agent (terminal workspace, project memory, Atlas source graph)";

function parseArgs(argv) {
  const options = { binaries: undefined, out: undefined, name: "recall-agent", version: undefined, pack: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--pack") {
      options.pack = true;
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
  return options;
}

// The workspace version is the only version string maintained by hand.
function workspaceVersion(manifestText) {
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

function packageName(base, suffix) {
  const slash = base.indexOf("/");
  if (base.startsWith("@") && slash !== -1) {
    return `${base.slice(0, slash)}/${base.slice(slash + 1)}-${suffix}`;
  }
  return `${base}-${suffix}`;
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

function main() {
  const options = parseArgs(process.argv.slice(2));
  const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
  const version = options.version ?? workspaceVersion(manifest);
  const out = resolve(options.out);
  const binaries = resolve(options.binaries);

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
  for (const target of TARGETS) {
    const binary = join(binaries, target.triple, target.binary);
    if (!existsSync(binary)) {
      process.stderr.write(`skip ${target.triple}: ${binary} not found\n`);
      continue;
    }
    const name = packageName(mainName, target.suffix);
    const dir = join(out, name.replace("/", "__"));
    mkdirSync(join(dir, "bin"), { recursive: true });
    cpSync(binary, join(dir, "bin", target.binary));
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
  }
  if (Object.keys(optionalDependencies).length === 0) {
    throw new Error(`no native binaries found under ${binaries}`);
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

  process.stdout.write(`prepared ${mainName} ${version} in ${out}\n`);
  if (options.pack) {
    for (const name of [mainName, ...Object.keys(optionalDependencies)]) {
      packed.push(runNpmPack(join(out, name.replace("/", "__"))));
    }
    for (const file of packed) {
      process.stdout.write(`packed ${file}\n`);
    }
  }
}

main();
