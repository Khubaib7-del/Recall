# Progress

Continuity file for development sessions. One entry per session, newest
first. Keep it short: what changed, the evidence, and the next step.

## 2026-12-12 · Phase 1 offline experiment (PR #2)

- **Status:** PR open for owner review on `feat/phase1-offline-grader`.
- **Done:** Cargo workspace with one crate (`crates/recall`, no external
  dependencies). Zero-dependency SHA-256, civil-time arithmetic that keeps the
  local wall clock separate from the UTC instant, the Orion fixture (A/B/C),
  an independent grader and `recall demo`. CI workflow for Windows and Linux
  plus a Markdown link check.
- **Evidence:** `cargo fmt --all --check`, `cargo clippy --locked --workspace
  --all-targets -- -D warnings` and `cargo test --locked --workspace` pass
  locally: 35 tests (31 unit, 4 CLI). Demo command:
  `cargo run --locked --offline --bin recall -- demo` (prints `accepted 3/5`
  and the separating intervals). No API calls; no model was involved.
- **Unresolved:** remote CI results are checked after the PR is pushed.
- **Next:** owner review, then Phase 2 Savant adapter (PR #3) with the first
  live receipt, then the working edit loop (PR #4).

## 2026-12-12 · Repository foundation (PR #1, merged)

- **Status:** merged as `d7c9fd7`.
- **Done:** base commit `5ef249c` on `main`; README, CONTRIBUTING, SECURITY,
  MIT LICENSE, issue and PR templates, release guidelines, architecture,
  roadmap, docs index and this file.
- **Next:** CI baseline and the deterministic offline experiment (done above).
