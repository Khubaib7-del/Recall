# Roadmap

Planning estimate, not a commitment. Re-estimated after the first integrated
run. The engine comes first; terminal and desktop polish come after the
protocol is stable.

## Competition target

The demo starts with a developer request and ends with a reviewable diff, a
distinguishing test and the historical evidence for the change. Repeat with
one changed decision: the correct behavior must change. Remove a necessary
fact: the agent must leave the code untouched and ask a precise question.

Critical path: CI baseline -> offline grader -> Savant adapter -> working edit
loop -> long-context comparison -> replay and demo. Snap routing is optional
and is deferred before it compromises the edit loop or the evidence.

## Now

- **Repository foundation**: merged (PR #1).
- **CI baseline**: Windows and Linux Rust checks plus a Markdown link check.
- **Deterministic experiment** (this milestone): Cargo workspace, `recall`
  binary, offline Orion fixture, independent grader and demo.

## Competition slice

1. **Deterministic experiment** (headless). One caller, two existing helpers,
   paired histories A/B that differ only in one rule's text, and C which lacks
   a necessary fact. An independent grader scores proposals; no API calls.
2. **Direct Savant integration.** Provider-neutral request type, fake
   transport, strict structured output, dry-run manifest, sanitized receipts.
   Offline edge cases first; one tiny live call only with explicit
   authorization.
3. **Working edit loop.** Observe the caller and history, decide with Savant,
   apply a bounded edit to a disposable copy, verify with a trusted harness,
   repair once on a behavioral failure, or stop and preserve the evidence.
   A and B must produce different tested diffs; C must ask and write nothing.
4. **Long-context evidence.** Frozen public source snapshot with history,
   renames and tests. Compare matched recent-history, retrieval and
   full-context arms under identical conditions. Report failures and costs.
5. **Recoverable execution and demo.** Durable operation with receipt,
   interruption and recovery, stale-patch rejection, redacted replay and
   scorecard. Competition recording uses real numbers only.

## Optional

- **Snap routing (shadow).** Measure history routing against local rules;
  include an uncertain case; always fail back to the normal path. Execute only
  after the critical path is green.

## After the competition

- Isolated worker and project boundaries; model handoff and reversible working
  memory; decision-graph invalidation.
- Skill evaluation and read-only MCP with baselines.
- Terminal interface, then desktop app on the same engine.
- Broader language support, remote workers, signed extensions and team
  controls only with independent security review.

## Explicitly deferred

New programming languages, custom vector databases, 3D canvases, autonomous
self-modification, agent swarms and marketplaces. Revisit only when a measured
bottleneck justifies them.
