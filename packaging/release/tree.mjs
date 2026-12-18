#!/usr/bin/env node
// Version/tree guard for release packaging.
//
// A version string is not tree identity: an existing tag or release with the
// same version may point at a different commit. This decides whether the
// requested version may be packaged from the current commit. A tag that
// already points at this commit is allowed (an intentional rebuild); a tag
// that points anywhere else is refused, locally or on the remote, and the
// existing tag is never moved.
//
// Usage (called from .github/workflows/release.yml):
//   node packaging/release/tree.mjs --version <v> --head <sha>
//        [--tag <sha>] [--remote-tag <sha>]
"use strict";

import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const SHA = /^[0-9a-f]{40}$/;
const VERSION = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?$/;

export function evaluateTree({ version, head, tag, remoteTag }) {
  if (!VERSION.test(version ?? "")) {
    return { ok: false, reason: `malformed version: ${version}` };
  }
  if (!SHA.test(head ?? "")) {
    return { ok: false, reason: `head must be a full 40-hex commit, got: ${head}` };
  }
  for (const [label, value] of [
    ["local tag", tag],
    ["remote tag", remoteTag],
  ]) {
    if (value !== undefined && value !== "" && !SHA.test(value)) {
      return { ok: false, reason: `${label} is not a commit: ${value}` };
    }
    if (value && value !== head) {
      return {
        ok: false,
        reason:
          `${label} v${version} already points at ${value}, not ${head}. ` +
          "A published version is immutable; package a new version instead of rebuilding this one from another tree.",
      };
    }
  }
  const rebuild = Boolean(tag || remoteTag);
  return {
    ok: true,
    rebuild,
    reason: rebuild
      ? `v${version} already points at ${head}: this is an intentional rebuild of the same tree`
      : `v${version} is unused; packaging ${head}`,
  };
}

function parseArgs(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 1) {
    const key = argv[index];
    if (!key?.startsWith("--")) {
      throw new Error(`expected --key value pairs, got: ${argv.slice(index).join(" ")}`);
    }
    const value = argv[index + 1];
    // An optional value may be empty or omitted entirely (a shell passes an
    // empty string, a dropped variable nothing at all).
    if (value === undefined || value.startsWith("--")) {
      options[key.slice(2)] = "";
      continue;
    }
    options[key.slice(2)] = value;
    index += 1;
  }
  return options;
}

export function main(argv = process.argv.slice(2)) {
  const options = parseArgs(argv);
  const result = evaluateTree({
    version: options.version,
    head: options.head,
    tag: options.tag || undefined,
    remoteTag: options["remote-tag"] || undefined,
  });
  if (!result.ok) {
    process.stderr.write(`release tree: ${result.reason}\n`);
    process.exit(1);
  }
  process.stdout.write(`${result.reason}\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    process.stderr.write(`release tree: ${error.message}\n`);
    process.exit(1);
  }
}
