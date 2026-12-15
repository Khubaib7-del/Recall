# Verification

Recall can compile and test a proposed change before you apply it. The change
is verified in a **disposable copy** of your project, with **host-selected**
programs, under an **explicit execution approval**, and the result is bound to
the exact proposal, patch subset, snapshot and toolchain it came from (ADR
0020, ADR 0022).

## The loop

```text
your request
→ the agent inspects the trusted project (read-only tools)
→ it proposes bounded edits (exact diff, nothing written)
→ you review each patch and choose a subset
→ Recall stages a disposable snapshot of the project with that subset applied
→ it asks you to approve each exact program (once / session / skip / deny)
→ cargo compiles and/or runs the tests inside the snapshot
→ structured diagnostics and a typed outcome are shown
→ an actionable compiler/test failure may be sent back for a bounded revision
→ you separately approve the final application of the exact verified bytes
→ only then are the bytes written, re-checked and re-indexed
```

Nothing is written to your checkout before the final approval. The snapshot
is removed afterwards whether the run passed, failed or was cancelled.

## What the model can and cannot do

The model may ask for a registered capability by name in its edit call:
`check`, `build`, `test`, `format` or `lint`. It cannot supply an executable,
a shell command, arguments, environment variables, a working directory or an
execution policy. The host profile maps the capability to a fixed `cargo`
invocation; unknown names are rejected. The host decides which checks are
required (`build` and `test` for Rust): the model can add capabilities but
never remove them.

## Repair

After an **actionable** compiler or test failure the model may receive the
structured findings and propose a corrected edit (ADR 0023):

- at most two revisions by default; zero disables repair;
- separate from protocol-format retries, with cumulative limits on wall time,
  requests, tokens (when reported), diagnostic bytes, tool calls, verification
  program launches and edit patches;
- repair-only: the original candidate's tool calls and verification belong to
  the whole run (bounded by the run limits) and are never charged here. Every
  repair bound is charged exactly once before the operation it bounds -
  including a program launch, which is reserved before dispatch - and a
  successful revision is charged like a failed one;
- each revision is a new proposal - the old evidence and stage approvals never
  carry over - and the checkout is never written in between;
- a refusal, unavailable toolchain, unsupported isolation, incomplete
  evidence, timeout, stale state or cancellation stops repair instead;
- an identical revision, a repeated failure or a cycle stops it;
- revisions may not touch files outside the original proposal or add
  dependencies; reduced test evidence is flagged at the final review.

## Read identity

A whole-file read observation prints the complete 64-character SHA-256 to the
model and says it is usable for an update. A partial or truncated read prints
only a partial digest and says it cannot authorize an update. The model may
instead reference an earlier whole-file observation; the engine resolves it,
rejects unknown, partial, cross-workspace or stale references and re-reads the
file before staging. Abbreviated hashes appear only on human-facing surfaces.

## Outcomes

Only **passed** earns a verified label:

| Outcome | Meaning |
|---|---|
| passed | Every requested stage completed with complete output, no error diagnostics, valid receipts and acceptable cleanup |
| failed | A stage failed (compile error, failing test, non-zero exit) |
| cancelled | You or the run cancelled |
| timed out | A stage deadline elapsed and its process was stopped |
| toolchain unavailable | `cargo`/`rustc` could not be found or started |
| unsupported | No verification program exists for the project (or the isolation has no backend) |
| not requested | You declined verification; application needs an explicitly labeled decision |
| permission denied | You denied the execution, or the approval was stale or revoked |
| incomplete | Output was truncated, a receipt was missing, a stage was skipped, no tests were discovered, or cleanup/staging was incomplete |

A zero exit code alone is never a pass.

An **invalid host invocation** (cargo or the lint driver rejecting the exact
command line, for example "unexpected argument") is an infrastructure failure,
not a source diagnostic: the write is blocked and the model is never asked to
repair Rust for it. Cargo's own options always precede the `--` separator.

## Owner review time

Reviewing a diff takes longer than an agent turn. Every owner prompt has its
own bounded allowance (ten minutes), the measured wait is added back to the run
deadline, and the review footer shows the time remaining. An explicit
rejection keeps its meaning: if a later model turn times out, the task is
reported as blocked, not as a model failure.

## Approval interface

Every owner decision - provider consent, candidate review, final write
approval, unconfined execution and each verification stage - uses the same
controls: labelled clickable buttons, keyboard focus (Tab between regions,
arrows among actions), hover, disabled reasons, a textual focus marker and
wrapped narrow layouts.

- One file: review the diff, activate **Verify this change**, review the
  results, then **Apply verified change** (or **Reject**/**Discard**).
- Several files: click a row to inspect it, include or exclude each file,
  use **Include all eligible**, **Exclude all** or **Reject all**, and
  **Continue** only when every choice is explicit and at least one file is
  included.
- Enter activates only the focused enabled action; it never implies a
  rejection and leaves the dialog open while files are undecided. Escape is
  the explicit safe decline.
- A new approval starts unarmed: letter shortcuts act only after explicit
  navigation, so a split paste cannot decide anything. `y`/`n`/`a`/`r` remain
  optional shortcuts.

## Platform guarantees

| Guarantee | Windows | Linux | macOS |
|---|---|---|---|
| Process-tree containment | Job Object, child created suspended | Process group | Process group |
| Process / memory / CPU limits | Job Object limits | `setrlimit` (memory unavailable on Darwin) | `setrlimit` |
| Filesystem confinement | **Unavailable** - refused | Landlock (when supported) | `sandbox-exec` write confinement |
| Network denial | **Unavailable** - refused | Network namespace (when permitted) | `sandbox-exec` network denial |
| Verification (containment + limits only) | Available, explicitly labeled | Available | Available |
| Verification with isolation | Refused | Available when the host supports it | Available |

On Windows the approval overlay states that only containment and hard limits
apply. Agent-generated code is confined by default: a profile that requires
confinement is refused with an `unsupported` outcome - never silently
downgraded - and the owner may then make one separate, informed decision to run
unconfined for that run. AppContainer is the candidate mechanism for Windows
isolation; it needs a custom spawn path and ACL grants for the toolchain, and
is a documented follow-up.

Remember that a compiler run is executable project code: build scripts,
procedural macros and tests run with the compiler's privileges. Verify only
projects you trust unless the host can enforce the isolation you require.

## Safety properties

- **Snapshot, not checkout.** The project is copied (current working tree,
  including uncommitted changes) with the same exclusions as the read tools:
  VCS internals, build output, credential stores and private notes never enter
  it. Links are never followed.
- **Deterministic manifest.** The identity is measured from the staged bytes,
  not from intent. Changed or missing inputs invalidate the result; a build's
  own output is tolerated.
- **Bounded.** File count, total bytes, per-file bytes, wall clock, output per
  stream, processes, memory and disk are all limited.
- **Frozen identity.** The child environment is materialized before approval;
  standard input is bound by length and digest. Neither can change between
  approval and spawn.
- **Untrusted output.** Compiler and test text has terminal control sequences
  removed, paths outside the snapshot withheld, and findings capped.
- **Stale evidence.** Evidence is keyed by workspace, proposal, patch digests,
  snapshot, toolchain and plan. Changing any of them invalidates it, and the
  live inputs are recomputed once more immediately before application.
- **Final approval.** The write happens only after the owner approves the exact
  verified bytes in a second decision bound to the evidence; a rejection, a
  cancellation or a dropped answer leaves the checkout unchanged.

## Requirements

A Rust project with a `Cargo.toml` at its root, and `cargo` on `PATH`. The
toolchain is discovered, never installed; the run is offline (`--offline`, and
`--locked` when a lock file exists). Missing dependencies are reported as such,
not downloaded.

## Coding acceptance (offline, no API key)

One command runs the reproducible end-to-end coding acceptance:

```powershell
cargo test --locked -p recall-agent --test read_to_edit
```

Every scenario uses a disposable real Rust project, a scripted provider that
obtains its digests from the serialized observations it is sent (never from the
test), and the actual production agent runtime with a real Cargo:

| Scenario | What it demonstrates |
|---|---|
| `calculator_acceptance_reads_repairs_verifies_and_applies` | project discovery and trust, real reads, a compile failure with structured diagnostics, one bounded repair, re-verification with nine passing tests, final approval, application, post-application digest validation and an independent `cargo test` rerun |
| `a_failing_unit_test_is_diagnosed_repaired_and_rerun` | code that compiles but fails a real assertion, a test-failure diagnostic, a bounded revision, a passing re-verification, application and an independent rerun |
| `a_zero_repair_*`, `the_repair_process_budget_*`, `a_successful_revision_*` | zero, exact and one-over repair budgets; a successful revision is charged for every launch |
| `an_identical_revision_stops_repair`, `cancelling_during_repair_writes_nothing` | no-progress and cancellation stop repair without a write |
| `a_changed_final_selection_is_reverified_before_writing` | a changed subset gets fresh evidence |
| `owner_review_time_does_not_consume_the_run_deadline`, `a_later_deadline_does_not_erase_an_owner_rejection` | bounded review time and preserved rejection outcomes |
| `a_partial_read_cannot_authorize_an_update`, `a_truncated_read_cannot_authorize_an_update`, `a_stale_digest_is_refused_and_never_clobbers_a_concurrent_edit` | observation identity: only a complete whole-file digest authorizes an update |

## Confinement evidence

The confined build test (`a_confined_real_build_runs_when_the_host_can_enforce_it`)
runs a real confined compile **only** on a host that reports both filesystem and
network isolation. Anywhere else it prints why and returns - a skip, never
confinement evidence:

```powershell
cargo test --locked -p recall-agent --test verification a_confined_real_build -- --nocapture
```

A skip message means "unsupported isolation on this host"; a `test result: ok`
with no message means the confined build really ran. On Windows confinement is
unavailable and a confined policy is refused (never silently downgraded); the
successful Windows fixtures are explicitly trusted-host runs. CI runs the same
command uncaptured so the outcome is visible in the log.

Measured on 2026-12-15 (GitHub `ubuntu-latest`, PR #33): the run reported
`filesystem: landlock · network: unavailable` and skipped in 0.03 s. Filesystem
confinement (Landlock) exists there, but network denial needs a network
namespace (`unshare`), which the hosted runner does not permit. This is why an
earlier "confined build" appeared to finish instantly: it skipped, and the
message was captured. No confined-build evidence exists yet.

To obtain it: run on a Linux host that allows user/network namespaces (a
privileged container or a self-hosted runner), or implement a network denial
that does not need one (for example a seccomp filter denying `socket`/
`connect`), or introduce an explicitly labeled filesystem-only confinement
policy - a distinct guarantee the owner would have to accept, never a silent
substitute for the full one.

## Owner-run live Savant acceptance

Recall cannot use your key. To check the real provider path yourself:

1. In the terminal, connect your SubQ key (hidden prompt, stored in the OS
   credential store or used for the session only).
2. Open a small trusted Rust project (copy the fixture style from
   `crates/recall/tests/read_to_edit.rs`: one library file with a wrong
   function and eight or more unit tests).
3. Ask Recall to fix the implementation and run the tests.
4. Watch the read observation, the proposal, the review (verify, then apply),
   the execution approvals and the verification stages.
5. Confirm the final review shows the actual stages and results before you
   apply, and that the file on disk matches what was verified.

## Acceptance commands (PowerShell)

Run from the repository root:

```powershell
# The verification engine and real-toolchain tests (skips cleanly without cargo)
cargo test --locked -p recall-agent --test verification

# The full read-to-edit, repair and calculator acceptance (real compiler)
cargo test --locked -p recall-agent --test read_to_edit

# The full agent path with a scripted provider and a real compiler
cargo test --locked -p recall-agent --lib -- acceptance_a_verified_rust_edit a_failed_verification

# Recovery: the checkpoint engine, the blocked-write regression and the
# independent-process restart acceptance (proposal, verification, application,
# completed, corrupted, unavailable storage, changed workspace, stale source,
# cancelled, repeated twice, history disabled)
cargo test --locked -p recall-agent --lib checkpoint
cargo test --locked -p recall-agent --test read_to_edit -- checkpoint
cargo test --locked -p recall-agent --test recovery_restart

# Formatting, lints and the whole workspace
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```
