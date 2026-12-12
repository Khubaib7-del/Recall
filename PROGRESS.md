# Progress

Continuity file for development sessions. One entry per session, newest
first. Keep it short: what changed, the evidence, and the next step.

## 2026-12-12 · Phase 2 Savant adapter (PR #3)

- **Status:** PR open for owner review on `feat/phase2-savant-adapter`.
- **Done:** provider-neutral request type with an opaque candidate map and a
  strict JSON schema; `RawDecision` validation (known action, existing
  non-empty evidence, known candidate, question for clarifications, unknown
  fields rejected); secret-pattern rejection before any transport call;
  sanitized receipts; `FakeTransport` plus the direct SubQ HTTP adapter
  (`reqwest` with rustls, no redirects); dry-run manifest; `recall decide
  --case A|B|C` with `--offline` (default), `--dry-run` and `--live`.
- **Evidence:** `cargo clippy --workspace --all-targets -- -D warnings` clean
  and `cargo test --workspace` passes locally: 55 tests (51 unit, 4 CLI).
  Covered offline: mock success, malformed body, truncation, stale snapshot,
  unknown evidence, unknown candidate, timeout, authentication failure,
  throttling, server error, secret rejection and receipt sanitization.
- **Blocked:** the live smoke call is pending - `SUBQ_API_KEY` is not present
  in this environment. It will be run once the owner supplies the key.
- **Next:** working edit loop (PR #4), then the first live A/B/C run.

## 2026-12-12 · Phase 1 offline experiment (PR #2, merged)

- **Status:** merged as `174f0b9`.
- **Done:** Cargo workspace with one crate (`crates/recall`, no external
  dependencies). Zero-dependency SHA-256, civil-time arithmetic that keeps the
  local wall clock separate from the UTC instant, the Orion fixture (A/B/C),
  an independent grader and `recall demo`. CI workflow for Windows and Linux
  plus a Markdown link check.
- **Evidence:** fmt, Clippy `-D warnings` and 35 tests pass; remote CI green.
  Demo: `cargo run --locked --offline --bin recall -- demo` prints
  `accepted 3/5` and the separating intervals. No API calls.
- **Next:** Phase 2 Savant adapter (done above).

## 2026-12-12 · Repository foundation (PR #1, merged)

- **Status:** merged as `d7c9fd7`.
- **Done:** base commit `5ef249c` on `main`; README, CONTRIBUTING, SECURITY,
  MIT LICENSE, issue and PR templates, release guidelines, architecture,
  roadmap, docs index and this file.
- **Next:** CI baseline and the deterministic offline experiment (done above).
