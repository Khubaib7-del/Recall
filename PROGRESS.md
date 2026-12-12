# Progress

Continuity file for development sessions. One entry per session, newest
first. Keep it short: what changed, the evidence, and the next step.

## 2026-12-12 · Working edit loop (PR #4)

- **Status:** PR open for owner review on `feat/phase2a-edit-loop`.
- **Done:** bounded typed edits (helper + caller parameters + base digest)
  validated against a disposable workspace snapshot; unified diff rendering;
  Atlas record with citation-to-span resolution; trusted harness (ordinary,
  spring-forward, fall-back and unaffected caller, negative control);
  observe/decide/edit/verify/repair-once loop; saved sanitized run records;
  `recall run --case A|B|C [--offline|--live]` and `recall replay <run-id>`.
- **Evidence:** Clippy `-D warnings` clean; 80 tests pass locally (76 unit, 4
  CLI). A and B produce different tested diffs from identical starting code; C
  asks and writes nothing; a forced wrong first attempt exercises the repair
  path; two wrong attempts stop with preserved evidence; a stale digest is
  rejected; the runner accepts a different caller purely through fixture data.
  Offline only: no model was called.
- **Blocked:** live A/B/C run pending - `SUBQ_API_KEY` is not available here.
- **Next:** long-context evidence (PR #5), then replay/scorecard and the demo.

## 2026-12-12 · Phase 2 Savant adapter (PR #3, merged)

- **Status:** merged as `4f18c2c`.
- **Done:** provider-neutral request with an opaque candidate map and strict
  schema; decision validation; secret rejection; sanitized receipts;
  `FakeTransport` plus the direct SubQ HTTP adapter; dry-run manifest;
  `recall decide`. 55 tests passed; remote CI green.
- **Blocked:** live smoke call pending (no `SUBQ_API_KEY`).
- **Next:** working edit loop (done above).

## 2026-12-12 · Phase 1 offline experiment (PR #2, merged)

- **Status:** merged as `174f0b9`.
- **Done:** Cargo workspace with one crate, SHA-256, civil time with separate
  local wall clock and UTC instant, the Orion fixture (A/B/C), an independent
  grader, `recall demo`, CI for Windows and Linux plus a link check.
- **Evidence:** fmt, Clippy and 35 tests passed; remote CI green.
- **Next:** Phase 2 Savant adapter (done above).

## 2026-12-12 · Repository foundation (PR #1, merged)

- **Status:** merged as `d7c9fd7`.
- **Done:** base commit `5ef249c` on `main`; README, CONTRIBUTING, SECURITY,
  MIT LICENSE, templates, release guidelines, architecture, roadmap and this
  file.
- **Next:** CI baseline and the offline experiment (done above).
