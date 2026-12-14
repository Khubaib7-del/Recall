# ADR 0020 · Verified coding loop: binding verification to a proposal

- **Status:** Accepted (2026-12-14), implemented by PR #31. The lifecycle, binding identities and outcome vocabulary below are unchanged; PR #31's implementation notes are collected at the end of this record.
- **Context:** The pieces of a verified coding loop now exist separately: the agent runtime proposes edits and asks the owner (ADR 0014, 0017), the edit engine applies approved patches with digest and rollback guarantees (ADR 0017), the process runtime runs host-selected verification programs over a disposable directory with bounded capture and content-free receipts (ADR 0018), and Atlas indexes the project (ADR 0019). But the runtime currently moves from patch review straight to application: `run_verification()` is never called, so a change can be applied without ever being compiled or tested. This ADR fixes the lifecycle, the binding identities and the outcome vocabulary before the wiring is built, so that no intermediate state can claim "verified" without evidence.

## Target lifecycle

```text
User request
→ Project inspection (read-only tools, Atlas)
→ Proposed edit (bounded patches, exact diff)
→ Disposable project snapshot (full project copy, not just the patched files)
→ Explicitly authorized verification (owner approves the exact program)
→ Compilation and tests (process runtime, bounded, cancellable)
→ Structured diagnostics (compiler/test output parsed into typed findings)
→ Bounded repair when necessary (proposal revised, previous verification invalidated)
→ Re-verification
→ Review of final verified changes (diff + verification evidence together)
→ Owner-approved application (edit engine re-checks everything)
→ Post-application integrity checks (written digest equals approved digest)
→ Evidence and Atlas invalidation (file digests changed; affected nodes re-indexed)
```

## Binding identities

A verification result is valid only for the exact tuple it was produced from. Every result carries:

| Identity | Source | Invalidated by |
|---|---|---|
| Proposal | host-assigned `proposal_id` | a new proposal, a repair, a rejection |
| Patch set | per-patch `base_digest` and `new_digest` (ADR 0017) | any byte change in any patch |
| Snapshot | digest of the disposable tree manifest the program ran in | any project file changing between preparation and execution |
| Toolchain | program path/name, argv shape and toolchain version string observed by the host | a different compiler or runner, a missing toolchain |
| Workspace | `workspace_id` | switching or reopening another project |
| Program | registered `VerificationProgram` name and host-owned spec | any change to the program or its arguments |
| Run | operation id and receipt digests of stdout/stderr | - |

Changing a proposal therefore invalidates its previous verification by construction: the patch digests differ, so the tuple differs. The engine must refuse to attach an old result to a new proposal rather than compare it loosely.

## Outcome vocabulary

One enum with explicit variants; "verified" is only `Passed`:

- `Passed` - program exited 0, output complete (not truncated), and no diagnostics of error severity were parsed.
- `Failed` - non-zero exit or error diagnostics; findings are retained.
- `Cancelled` - the owner or the run cancelled; partial output is kept but is not evidence.
- `TimedOut` - the deadline elapsed and the child was killed.
- `ToolchainUnavailable` - the program or the linker/SDK it needs could not be found; explicit, never a pass.
- `Unsupported` - the project has no registered verification program for its language.
- `NotRequested` - the owner declined verification; the change may still be reviewed and applied, labeled unverified.
- `PermissionDenied` - the owner or the workspace policy refused execution.
- `Incomplete` - the receipt is missing or its output was truncated: an indeterminate result, never success.

The UI, the run record and any Atlas annotation must render these distinctly. No path may map anything but `Passed` to "verified", and applying an unverified change is always possible only with the owner's explicit, labeled decision.

## Authorization and containment

- The program is host-selected; the model can request verification but never name an executable or an argument (ADR 0018).
- The owner approves the exact program once per run (or explicitly for the session), with the same revocable consent model used for provider data.
- Verification runs in a disposable copy of the project, never in the checkout, and never against an untrusted workspace.
- Until process containment exists, only trusted, locally installed compilers and test runners may run; the receipt states that descendants may survive and that there is no filesystem or network isolation. Untrusted project code is not executed.
- The toolchain environment is host-controlled. Discovery of the MSVC linker and Windows SDK inside the sanitized child environment is a known integration requirement: rustc locates Visual Studio instance data through the host's `ProgramData`/`SystemDrive` (and the Windows SDK through its installation roots). The process runtime passes the ordinary installation-layout variables through and nothing else; a machine without a discoverable toolchain must produce `ToolchainUnavailable`.

## Repair loop

A failed verification returns structured diagnostics to the model once per bounded attempt (the existing repair budget). A repair produces a new proposal with new digests; the old verification is dropped and the new one starts from `NotRequested` until re-run. Authorization failures, cancellations, timeouts and toolchain-unavailable results never trigger a model repair - they stop the loop and keep the evidence.

## Atlas invalidation

Application changes file digests, so the affected Atlas file records become stale (ADR 0019's staleness check). After an approved application the index is updated for exactly the written paths (or invalidated wholesale if the update fails); edges into changed symbols are dropped rather than silently kept. Verification itself does not modify the checkout and therefore does not invalidate Atlas.

## Alternatives considered

- **Applying first and verifying afterwards:** rejected. A failing change would already be in the checkout, and rollback of arbitrary code is not a verification story.
- **Verifying only the patched files:** rejected. A compile or test needs the project; the snapshot must be the full disposable tree with the patch applied.
- **Treating truncated output as passing:** rejected. A truncated receipt is `Incomplete`.
- **Letting the model choose the command:** rejected (ADR 0018). No arbitrary execution.
- **Reusing a verification result after changing one patch:** rejected; the binding tuple includes every patch digest.
- **Auto-applying a verified patch:** rejected. The owner still approves the final application; verification is evidence, not permission.

## Consequences

- Until this is implemented, an owner-approved change can still be written without compilation or tests; the UI and docs must keep saying so.
- The outcome enum forces frontends to render unverified and indeterminate states honestly.
- Structured diagnostics need a parser per toolchain; a first version can classify only error/warning lines and keep the raw bounded output as evidence.
- Full-project snapshots and real compilations cost time and disk; the process runtime's limits and the disposable directory already bound them.
- Process-tree containment and untrusted-code isolation remain prerequisites for running verification on projects the owner does not trust.

## Implementation notes (PR #31)

- The engine module is `verification/`: `snapshot` (disposable project copy and
  deterministic manifest), `profile` (host-owned Rust programs and toolchain
  discovery), `diagnostics` (structured findings) and `mod` (outcome
  vocabulary, authorization, evidence, invalidation).
- Snapshots are bounded in files, bytes and time, respect the read tools'
  exclusion policy, never follow links, and copy the current working tree
  (uncommitted changes included). The manifest is measured from the staged
  bytes; it is re-checked before execution and before a stage result is
  attached.
- The effective child environment and the standard-input binding are frozen
  into the execution request identity, so an approval can never silently cover
  a different environment or input (see ADR 0022's PR #31 note).
- Only `cargo` subcommands built by the host profile are runnable: `check`,
  `build`, `test`, `fmt --check` and `clippy`. The model names capabilities in
  its edit call; unknown names are rejected.
- Evidence carries the outcome, per-stage receipts and diagnostics, cleanup,
  request fingerprints and receipt identities, and the full input tuple.
  `VerificationEvidence::invalidated_by` names the first changed fact.
- Application remains a separate decision: after verification the edit engine
  re-checks every binding and writes only the reviewed subset. A non-passing
  verification never authorizes a write, and `NotRequested` (owner skip) or an
  unsupported project can be applied only when the policy explicitly permits a
  labeled unverified change.
- Bounded autonomous repair (feeding diagnostics back into a new proposal) is
  deliberately not implemented here; it is PR #32.

## Implementation notes (PR #32)

- Repair is implemented in `agent::repair`: only compiler/test failures are
  repairable, the budget is separate from protocol repairs and fully accounted,
  and each revision is a new proposal whose predecessor's evidence is
  superseded (ADR 0023).
- The write now needs a second, post-verification owner approval bound to the
  proposal bytes, the evidence inputs and the outcome. A changed subset is
  re-verified before it can be written.
- The host's required capabilities (`build`, `test`) cannot be removed by a
  narrower model request. A skipped stage, a zero-test harness, truncated
  output or incomplete cleanup is never `Passed`.
- Live inputs (snapshot, toolchain, plan, policy, workspace) are recomputed
  immediately before application; any change invalidates the evidence.
- Read observations expose the complete whole-file digest to the model, and an
  edit may reference an earlier whole-file observation that the engine
  resolves and revalidates.
