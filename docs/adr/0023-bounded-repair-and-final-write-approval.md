# ADR 0023 · Bounded repair, final write approval and live read identity

- **Status:** Accepted (2026-12-15), implemented by PR #32. It refines ADR 0020's lifecycle (repair, final review) and ADR 0022's isolation policy (explicit unconfined opt-in) without changing the outcome vocabulary.
- **Context:** PR #31 wired verification into the agent loop, but independent review and a live run found the loop still trusted too much: the pre-verification patch answer was reused for the write, a narrower model capability request replaced the host's checks, the terminal silently chose trusted-host execution when confinement was unavailable, the verification note was appended after the observation byte budget, and the model-facing read observation showed only a 12-character digest - so a real model could read a file and still be unable to propose a valid update. Repair from diagnostics did not exist. This ADR fixes those decisions.

## Decision

### 1. Two owner decisions, bound to exact bytes

1. **Candidate selection** decides which patches of a fresh proposal are verified at all. Nothing is written.
2. **Final write approval** happens only after verification and is bound to the proposal's patch digests, the verification inputs digest and the outcome. The owner sees the complete final diff, the actual stages and results, bounded diagnostics, the repair attempt history and every policy warning (unconfined execution, reduced test evidence, skipped stages, incomplete cleanup, unverified application).

An answer that names another proposal, carries another binding or has the wrong decision count is refused. A rejection, a cancellation or a dropped prompt writes nothing. Selecting a different subset at the final approval invalidates the earlier evidence: the new subset is verified first (bounded to three final rounds), then approved again. Only an explicitly labeled unverified path - the owner skipped verification and the policy allows it - can bypass that, and it still needs the final approval.

### 2. The host owns required checks

`VerificationSession` carries host-required capabilities (`build` and `test` for the Rust profile). A model request may add `check`, `format` or `lint`; it can never remove a required one. A plan that skipped a requested stage is `Incomplete`, not `Passed`; a test harness that discovered zero tests is `Incomplete` (a vacuous run is not a passing test); truncated output, missing receipts and incomplete cleanup stay `Incomplete`.

### 3. Confinement is the default; the unconfined decision is separate

Agent-generated code runs confined. A host that cannot enforce filesystem and network isolation (Windows today) surfaces `Unsupported` - never a silent trusted-host run. The owner may then make one separate, informed decision to run unconfined for this run; it is not project trust, not the edit review and not a stage approval, and it is never offered as a retry after a confined run failed. Each stage still needs its own execution approval, and the terminal and final review label the run as unconfined. The decision covers the run, not one verification.

### 4. Live inputs are recomputed before writing

Immediately before application the engine rebuilds a fresh snapshot of the current working tree with the approved subset, rediscover the toolchain, rebuilds the plan from the same capabilities and compares the recorded inputs (workspace, proposal, patch digests, snapshot manifest, toolchain, plan) and the policy. Any difference - including an unchanged dependency file someone edited - invalidates the evidence and stops the write. The edit engine then re-checks every binding per patch, stages and swaps each file, verifies the written digest and rolls back on failure. Concurrent edits are never clobbered.

### 5. Read identity reaches the model

Model-facing read observations print the complete 64-character SHA-256 and whether it is a whole-file digest (usable for an update) or a partial digest (not usable). Abbreviated digests remain on human surfaces only. An edit may instead name an earlier whole-file observation (`expected_observation: "E2"`); the engine resolves it, rejecting unknown ids, partial or truncated reads, cross-workspace observations and a file whose current bytes no longer match the observed digest, and revalidates the file again before staging and application. An unresolved reference is refused by the edit engine.

### 6. Repair is bounded, separate and accountable

- **Eligible only for actionable compiler or test failures.** A refusal, unavailable toolchain, unsupported isolation, incomplete evidence, timeout, resource exhaustion, stale state or cancellation stops repair; a refusal never becomes another execution request.
- **Separate budget** from protocol-format repairs: revised proposals (two by default, zero disables), cumulative wall time, model requests, tokens when reported, diagnostic bytes, tool calls, verification program launches and edit patches. Counts accumulate across turns and retries.
- **New identity per revision.** Every revision is prepared afresh (new proposal id). Superseded evidence and stage approvals are never reused; execution grants are per exact request, so a new snapshot needs a new approval.
- **No progress stops it:** identical content (compared without the proposal id), a repeated failure digest, or a cycle ends the cycle with a typed reason. An exhausted budget ends the run with `BudgetExhausted`.
- **Preserved intent.** The conversation keeps the original request, constraints, baseline, selected changes and prior diagnostics. The model receives structured, sanitized, workspace-relative findings only - never raw logs, secrets or hidden reasoning - and the final serialized observation is what counts against the byte budget.
- **Guard rails.** A revision may not touch files outside the original proposal or introduce dependency changes; reduced test evidence is flagged to the owner at the final review. The owner remains the only one who can accept it.

## Alternatives considered

- **Reusing the candidate answer for the write:** rejected by observation - the owner answered before seeing the result, and a different subset could otherwise be written under evidence for another one.
- **Letting the model's capability list replace the host's:** rejected. A model can only widen a plan, never weaken it.
- **Falling back to trusted-host execution on Windows:** rejected. A required guarantee that cannot be enforced is a refusal; the opt-in is a separate informed decision.
- **Repairing after any failure:** rejected. Retrying a permission denial or an unsupported isolation would convert a refusal into another request.
- **Auto-applying a passing candidate:** rejected (ADR 0020). Verification is evidence, not permission.

## Consequences

- On Windows, verification of agent-generated code is unsupported unless the owner opts into unconfined execution; the limitation is visible instead of implicit.
- A passing verification now costs a second full snapshot (revalidation) and a second owner decision before the write. That is deliberate: both are cheap next to writing unverified bytes.
- The repair loop reuses the ordinary agent loop (the model proposes the next edit), so no second execution path exists.
- The read-to-edit contract no longer depends on a model copying an abbreviated digest.
