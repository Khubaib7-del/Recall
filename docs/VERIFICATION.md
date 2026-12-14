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
→ you separately approve the final application of the reviewed diff
→ only then are the bytes written, re-checked and re-indexed
```

Nothing is written to your checkout before the final approval. The snapshot
is removed afterwards whether the run passed, failed or was cancelled.

## What the model can and cannot do

The model may ask for a registered capability by name in its edit call:
`check`, `build`, `test`, `format` or `lint`. It cannot supply an executable,
a shell command, arguments, environment variables, a working directory or an
execution policy. The host profile maps the capability to a fixed `cargo`
invocation; unknown names are rejected.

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
| incomplete | Output was truncated, a receipt was missing, or cleanup/staging was incomplete |

A zero exit code alone is never a pass.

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
apply. A profile that requires confinement is refused with an `unsupported`
outcome - never silently downgraded. AppContainer is the candidate mechanism
for Windows isolation; it needs a custom spawn path and ACL grants for the
toolchain, and is a documented follow-up.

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
  snapshot, toolchain and plan. Changing any of them invalidates it.

## Requirements

A Rust project with a `Cargo.toml` at its root, and `cargo` on `PATH`. The
toolchain is discovered, never installed; the run is offline (`--offline`, and
`--locked` when a lock file exists). Missing dependencies are reported as such,
not downloaded.

## Acceptance commands (PowerShell)

Run from the repository root:

```powershell
# The verification engine and real-toolchain tests (skips cleanly without cargo)
cargo test --locked -p recall-agent --test verification

# The full agent path with a scripted provider and a real compiler
cargo test --locked -p recall-agent --lib -- acceptance_a_verified_rust_edit a_failed_verification

# Formatting, lints and the whole workspace
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```
