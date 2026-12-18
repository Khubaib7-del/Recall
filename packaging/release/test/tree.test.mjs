// Tree/version guard tests. Run with:
//   node --test packaging/release/test
import assert from "node:assert/strict";
import test from "node:test";

import { evaluateTree } from "../tree.mjs";

const HEAD = "0123456789abcdef0123456789abcdef01234567";
const OTHER = "ffffffffffffffffffffffffffffffffffffffff";

test("an unused version may be packaged", () => {
  const result = evaluateTree({ version: "0.3.0-beta.1", head: HEAD });
  assert.equal(result.ok, true);
  assert.equal(result.rebuild, false);
});

test("a tag that already points at this commit is an intentional rebuild", () => {
  const result = evaluateTree({ version: "0.3.0-beta.1", head: HEAD, tag: HEAD, remoteTag: HEAD });
  assert.equal(result.ok, true);
  assert.equal(result.rebuild, true);
});

test("a local tag from another tree is refused", () => {
  const result = evaluateTree({ version: "0.3.0-beta.1", head: HEAD, tag: OTHER });
  assert.equal(result.ok, false);
  assert.match(result.reason, /already points at ffffffff/);
});

test("a remote tag from another tree is refused even without a local tag", () => {
  const result = evaluateTree({ version: "0.3.0-beta.1", head: HEAD, remoteTag: OTHER });
  assert.equal(result.ok, false);
  assert.match(result.reason, /remote tag/);
});

test("malformed inputs are refused", () => {
  assert.equal(evaluateTree({ version: "v0.3.0", head: HEAD }).ok, false);
  assert.equal(evaluateTree({ version: "0.3.0-beta.1", head: "abc123" }).ok, false);
  assert.equal(evaluateTree({ version: "0.3.0-beta.1", head: HEAD, tag: "main" }).ok, false);
});
