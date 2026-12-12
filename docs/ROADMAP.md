# Roadmap

Planning estimate, not a commitment. Re-estimated after the first integrated
run. The engine comes first; terminal and desktop polish come after the
protocol is stable.

## Now

- **Repository foundation** (this PR): public README, governance, templates,
  licensing, release guidelines, roadmap, continuity file.
- **CI baseline**: Rust toolchain setup, `fmt`, `clippy -D warnings`,
  `cargo test`, Markdown link check.

## Competition slice

One TypeScript consumer fixture, paired decision histories, a real Savant
receipt, a small baseline and replay. Exit condition: correctness measured by
independent tests with recorded, real usage.

1. **Deterministic experiment** (headless). Cargo workspace, `recall` binary,
   offline paired fixture around one caller and two existing implementations.
   The same request must yield different valid answers when one earlier rule
   changes, and a third case where the only responsible action is asking for a
   missing fact. An independent grader scores proposals. No API calls.
2. **Direct Savant integration.** Provider-neutral request type, fake
   transport, strict structured output, dry-run manifest, sanitized receipts.
   Offline edge cases first; one tiny live call only with explicit
   authorization.
3. **Long-context evidence.** Frozen public source snapshot with history,
   renames and tests. Compare matched recent-history, retrieval and
   full-context arms under identical conditions. Report failures and costs.
4. **Snap routing (shadow).** Measure history routing against local rules;
   include an uncertain case; always fail back to the normal path.
5. **Recoverable execution and demo.** Durable operation with receipt,
   interruption and recovery, stale-patch rejection, redacted replay and
   scorecard. Competition recording uses real numbers only.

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
