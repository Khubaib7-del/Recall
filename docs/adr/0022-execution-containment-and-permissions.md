# ADR 0022 · Execution containment, permissions and platform guarantees

- **Status:** Accepted (2026-12-14). Supersedes the containment and isolation limitations of ADR 0018; keeps ADR 0020's verification binding and outcome vocabulary unchanged.
- **Context:** ADR 0018 gave the engine host-selected process execution with a disposable directory, sanitized environment, bounded capture and redacted receipts, but recorded three honest gaps: only the direct child was killed, there was no filesystem or network isolation, and there was no production execution-permission contract. The verified coding loop (ADR 0020) needs all three before it may run anything on behalf of the agent. This ADR fixes what is guaranteed, how it is enforced on each platform, and what is refused.

## Decision

1. **Containment is a lifecycle property, not a best effort.** A child is attached to a containment backend immediately after spawn and before anything else touches it:
   - **Windows:** a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The whole tree is terminated on cancellation, on deadline, and after a normal exit; because the job is closed when Recall exits - including when Recall is killed - the operating system terminates the tree instead of leaving orphans. Assignment is verified (`IsProcessInJob`), and a failure to contain aborts the run.
   - **Unix:** the child is spawned as the leader of its own process group (`process_group(0)`); stopping sends `SIGKILL` to the group, which contains no unrelated process. A descendant that deliberately leaves the group (a daemon) can survive, and the receipt says survivors are possible rather than claiming otherwise.
   - Cleanup is bounded by a deadline, and the receipt records the outcome (`tree_contained`, `terminated`, `survivors_possible`, `survivors_observed`, `incomplete`). A pipe held open by a descendant no longer delays a run indefinitely: the drain grace expires, the stream is marked incomplete, and incomplete output can never claim success.
2. **Hard limits are OS limits, and unavailable ones are reported.** Process count, memory and CPU time are enforced by the Job Object on Windows and by `setrlimit` on Unix (CPU, address space, per-user process count, file size). Wall-clock, stream caps, stdin and concurrency remain runtime-owned. Each entry is `Enforced`, `Cooperative` or `Unavailable` in [`ContainmentCapabilities`], recorded in every receipt. Workspace storage is measured after the run and reported as exhaustion when it exceeds the configured limit.
3. **Execution approval is a separate typed decision.** `ExecutionRequest` binds workspace identity, snapshot identity, executable, arguments, working directory, environment policy, limits, filesystem policy, network policy, operation and the approval generation, with one digest per fact. `ExecutionGrant`s are issued only by an `ExecutionAuthority` from an owner decision, are `Allow once` (single use), `Allow session` (repeatable for the exact same request), or denied by default, and revocation increments an epoch that invalidates every pending grant. `run_authorized` re-checks that the spec is exactly the process the request describes, refuses missing/stale/revoked/mismatched approvals before spawning, and records the approval identity and a digest-only binding in the receipt.
4. **Isolation is requested explicitly and enforced or refused.** A policy may require workspace-confined filesystem access and network denial. Where the host can enforce it, it does: Landlock LSM and a network namespace on Linux, `sandbox-exec` write confinement and network denial on macOS. Where it cannot (Windows today), the run is refused with a typed `Unsupported` error - never silently downgraded to unrestricted execution. A confined child gets `HOME`, `USERPROFILE`, `TMP`, `TEMP` and `TMPDIR` redirected into its workspace, so it does not inherit the user's credentials or temporary data; toolchains and caches must be passed as explicit read-only inputs.
5. **Receipts stay privacy-preserving and forward-compatible.** They add cleanup, accounting, enforcement, isolation-policy digest, approval identity and request binding - all counts, enums and digests. No argument value, environment value, path or output text is stored. The structure is stable for the durable job system, checkpoint recovery and later evaluation; none of those are implemented here.
6. **No new capability is exposed to the model.** The agent still has no shell and no execution tool. The verify workflow of ADR 0020 is not wired yet; PR #30 provides the contracts it will use.

## Platform enforcement matrix

| Guarantee | Windows | Linux | macOS |
|---|---|---|---|
| Process-tree termination | Enforced: Job Object, kill-on-close | Enforced: process group (daemons can escape) | Enforced: process group (daemons can escape) |
| Orphans after parent death | Prevented by the job | Not prevented | Not prevented |
| Process count | Enforced: active-process limit | Cooperative: `RLIMIT_NPROC` is per user | Cooperative: `RLIMIT_NPROC` is per user |
| Memory | Enforced: job memory limit | Enforced: `RLIMIT_AS` | Unavailable: `RLIMIT_AS` cannot be lowered on Darwin |
| CPU time | Enforced: per-process user time | Enforced: `RLIMIT_CPU` | Enforced: `RLIMIT_CPU` |
| Per-file size | Unavailable | Enforced: `RLIMIT_FSIZE` | Enforced: `RLIMIT_FSIZE` |
| Workspace storage | Cooperative: measured after the run | Cooperative: measured after + per-file limit | Cooperative: measured after + per-file limit |
| Concurrency | Cooperative: `ExecutionGate` | Cooperative: `ExecutionGate` | Cooperative: `ExecutionGate` |
| Filesystem isolation | Fail closed: no backend | Enforced: Landlock (when the kernel supports it) | Enforced: sandbox-exec write confinement |
| Network isolation | Fail closed: no backend | Enforced: network namespace (when permitted) | Enforced: sandbox-exec network denial |

The matrix is generated from the host at run time ([`capabilities`]), not assumed: a Linux kernel without Landlock, or a host that forbids creating a network namespace, surfaces as a refusal at the spawn boundary.

## Mapping to ADR 0020's outcome vocabulary

ADR 0020's enum stays unchanged; the runtime supplies each value:

| ADR 0020 outcome | Evidence in this runtime |
|---|---|
| `Passed` | `ProcessStatus::Succeeded` and `is_success()`: complete, untruncated output, no workspace exhaustion |
| `Failed` | `ProcessStatus::Failed` (non-zero exit or signal) |
| `Cancelled` | `ProcessStatus::Cancelled` |
| `TimedOut` | `ProcessStatus::TimedOut` |
| `ToolchainUnavailable` | `ProcessError::Spawn` (program or toolchain not found/executable) |
| `Unsupported` | `ProcessError::Unsupported` (a required isolation has no backend) |
| `PermissionDenied` | `ProcessError::Denied(reason)` (missing, stale, revoked or mismatched approval) |
| `Incomplete` | `receipt.truncated` or `receipt.output_incomplete` |
| `NotRequested` | no execution at all; the owner declined verification |

## What this is not

- It is not a complete sandbox. Windows has no filesystem or network isolation yet; Unix group-scoped containment does not stop a daemon that escapes the group; macOS confines writes and network but not reads.
- The compiler/cache allowances for confined builds are explicit read-only (and optionally read-write) inputs chosen by the host, but a full confined Rust build has not been demonstrated in this PR.
- No release was published, no model ran, and no agent-driven execution was enabled.

## Alternatives considered

- **Best-effort tree walk with `taskkill /T` / `pkill -P`:** rejected. It races with process creation and can miss reparented descendants; a Job Object is atomic and OS-owned.
- **cgroups v2:** stronger on Linux, but requires a delegated hierarchy or root; the process group plus rlimits works unprivileged, and the limitation is documented.
- **AppContainer on Windows:** the correct long-term mechanism for filesystem/network isolation, but it needs capability SIDs and ACL grants for every toolchain path; deferred rather than half-implemented.
- **Defaulting untrusted code to "unrestricted but warned":** rejected. A required guarantee that cannot be enforced is a refusal.
- **Reusing the provider-consent or patch-approval types for execution:** rejected. Different decisions, different lifetimes, different facts - sharing one type would let one approval imply another.

## Consequences

- Verification programs may be run with tree containment and hard limits on all three platforms today; isolated execution is available on Linux and macOS and refused on Windows until an AppContainer backend exists.
- A confined compiler run needs the toolchain and caches passed as explicit inputs; the integration in PR #31 must design those allowances rather than inherit the user's environment.
- The receipt schema is now the evidence contract for the verified loop: a result can be checked against the request it claims to answer.

## PR #31 corrections

Independent inspection after PR #30 found four lifecycle gaps. Each was fixed and covered by a regression:

1. **Standard input was not bound.** `ExecutionRequest` now carries a
   `StdinBinding` (presence, length, SHA-256 of the exact bytes - never the
   bytes) and the request/spec comparison checks it. An approval for one input
   never authorizes another.
2. **The effective environment was not bound.** `ProcessSpec::freeze_environment`
   materializes the allowlist-derived child environment before approval;
   `run_authorized` refuses an unfrozen spec, and the request binds a digest of
   the effective environment (names plus a digest per value). A later host
   change cannot alter an approved execution.
3. **Snapshot integrity relied on a supplied digest.** The verification
   coordinator now measures a deterministic manifest from the staged bytes and
   re-validates exactly the recorded inputs before execution and before
   attaching a result. Added build output is expected; a changed or missing
   input invalidates the evidence.
4. **Windows created the child before the job was attached.** The child is now
   created suspended (`CREATE_SUSPENDED`), assigned to the Job Object,
   verified with `IsProcessInJob`, and only then resumed through its primary
   thread. A unit test proves the child cannot run before assignment. If
   assignment or resumption fails, the child is terminated, reaped, and the run
   is refused.

Windows still has no filesystem or network isolation backend. The verification
approval states that only containment and hard limits apply, and a confined
policy is refused with a typed `Unsupported` outcome. AppContainer remains the
candidate mechanism; it needs a custom `CreateProcessW` path with a
`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` attribute list and ACL grants for
every toolchain path, which this milestone did not implement.

## PR #32 note

The terminal no longer selects trusted-host execution automatically.
Agent-generated code runs confined by default; where confinement is unavailable
the run is refused and the owner may make one separate informed opt-in for
unconfined execution in that run (ADR 0023). That decision is not project
trust, not an edit or stage approval, and is never a retry after a failed
confined run. The capability matrix and its refusals are unchanged.
