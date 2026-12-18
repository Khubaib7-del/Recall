#!/usr/bin/env node
// Minimal launcher: select the platform package that carries the native
// Recall executable, then replace this process with it. No agent logic lives
// in JavaScript; arguments, stdio, exit codes and signals are forwarded.
"use strict";

const { spawn } = require("node:child_process");

// One entry per platform package the release workflow can produce. The key is
// Node's <platform>-<arch>; the suffix completes the package name. A platform
// appears here only when a native artifact is actually built and tested for
// it - Linux ARM64 and Windows ARM64 are not shipped.
const PLATFORMS = {
  "win32-x64": { suffix: "win32-x64-msvc", binary: "recall.exe" },
  "linux-x64": { suffix: "linux-x64-gnu", binary: "recall" },
  "darwin-x64": { suffix: "darwin-x64", binary: "recall" },
  "darwin-arm64": { suffix: "darwin-arm64", binary: "recall" },
};

function platformKey(platform = process.platform, arch = process.arch) {
  return `${platform}-${arch}`;
}

// `recall-agent` -> `recall-agent-win32-x64-msvc`;
// `@owner/recall` -> `@owner/recall-win32-x64-msvc`.
function platformPackage(baseName, key) {
  const entry = PLATFORMS[key];
  if (!entry) {
    return undefined;
  }
  const slash = baseName.indexOf("/");
  if (baseName.startsWith("@") && slash !== -1) {
    return `${baseName.slice(0, slash)}/${baseName.slice(slash + 1)}-${entry.suffix}`;
  }
  return `${baseName}-${entry.suffix}`;
}

function supportedList() {
  return Object.keys(PLATFORMS).join(", ");
}

function hasGlibc() {
  try {
    return Boolean(process.report && process.report.getReport().header.glibcVersionRuntime);
  } catch {
    return true; // Cannot tell: let the executable decide.
  }
}

function fail(message) {
  process.stderr.write(`recall: ${message}\n`);
  process.exit(1);
}

function main() {
  const manifest = require("../package.json");
  const key = platformKey();
  if (!PLATFORMS[key]) {
    fail(
      `no native Recall build for ${key}. Supported: ${supportedList()}. ` +
        "Use `cargo install recall-agent` or the Windows installer instead."
    );
  }
  if (process.platform === "linux" && !hasGlibc()) {
    fail(
      "this Linux system uses musl libc but the published binary needs glibc. " +
        "Use `cargo install recall-agent` instead."
    );
  }
  const name = platformPackage(manifest.name, key);
  const binary = PLATFORMS[key].binary;
  let executable;
  try {
    executable = require.resolve(`${name}/bin/${binary}`);
  } catch {
    fail(
      `the optional package ${name} is missing. ` +
        "Reinstall without --omit=optional (npm install -g " +
        `${manifest.name}).`
    );
  }
  const child = spawn(executable, process.argv.slice(2), {
    stdio: "inherit",
    windowsHide: false,
  });
  child.on("error", (error) => {
    fail(`could not start ${executable}: ${error.message}`);
  });
  child.on("exit", (code, signal) => {
    if (signal && process.platform !== "win32") {
      process.kill(process.pid, signal);
      return;
    }
    process.exit(code === null ? 1 : code);
  });
}

module.exports = { PLATFORMS, platformKey, platformPackage };

if (require.main === module) {
  main();
}
