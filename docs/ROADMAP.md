# Roadmap

Planning estimate, not a commitment. The engine comes first; every surface
shares one Rust engine and one session/event format. Phase numbers identify
capabilities, not PR numbers - work is selected from the actual repository
state, and a later capability may be pulled forward when it is small,
testable and useful.

## Where we are

`v0.3.0-beta.1` is the latest published preview (18 December 2026, on GitHub
Releases, npm under the `beta` tag and crates.io); no stable release exists
yet. The main branch through PR #40 (`92cfb72`) includes project tools,
reviewed edits, process containment with typed execution approvals, offline
Rust graph queries, agent-driven verification with bounded repair and a
separate final write approval, recovery checkpoints with an explicit
`/recover` prompt, a measured activity line, Atlas in the agent and the
terminal, the privacy, integrity and terminal-performance stabilization passes,
the Windows interaction corrections with the integrated engine acceptance,
and the three-channel distribution with one preview version, a verified Rust
1.90 minimum and manifest-bound release artifacts (Windows isolation remains
unavailable and is refused). Public live model evidence is still pending.

| # | Milestone | Status | Exit condition |
|---|---|---|---|
| 0 | Repository foundation | Done | Public docs, governance and licensing merged |
| 1 | Deterministic offline experiment | Done | Reproducible offline run with tests |
| 2 | Savant provider boundary | Done (live pending) | Mocked edge cases plus one live receipt |
| 3 | Bounded edit loop | Done (live pending) | A/B different tested diffs; C asks; repair path tested |
| 4 | Long-context comparison | Done (live pending) | Three matched arms, tie detection, ablation |
| 5 | Interactive session and sign-in | Done (live pending) | Chat with saved or session-only credentials; no prompt when redirected |
| 6 | Project tools | Done | A natural-language request drives scoped list, search and read tools in a trusted project and closes with a cited answer; provider content needs separate consent |
| 7 | Edit and verify on real code | Done (offline-verified) | Compile and test a disposable snapshot before the owner applies the reviewed diff |
| 8 | Memory and recovery | In progress | Checkpoints recover an interrupted write without repeating it; stale rules revalidate |
| 9 | Production execution and sandboxing | Planned | Disconnected client, killed worker, forbidden access, unknown outcome |
| 10 | Atlas graph memory and decision export | In progress | Atlas answers in chat (PR #35); persistence and an exported decision that resolves to original evidence remain |
| 11 | Adaptive context | Planned | Exact evidence restored after compaction; cost per verified completion |
| 12 | Skills and MCP extensions | Planned | Activation, inactivity, revocation and failure demonstrated |
| 13 | Model routing and portable sessions | Planned | Resume on another permitted provider without redoing a verified effect |
| 14 | Mouse-first terminal | In progress | Keyboard equivalents, resize, selection, three-OS native checks |
| 15 | Cross-platform desktop application | Planned | Packaged app resumes a CLI task with identical operation IDs |
| 16 | Parallel agents and distributed execution | Planned | Worker recovery, overlapping patch detection, no duplicated effects |
| 17 | Continuous evaluation | Planned | One regression reproduced, fixed on held-out tasks, rollback shown |

## Platform support

The CLI and engine target Windows, macOS and Linux. `recall support` prints
this matrix from the binary; the table is updated in the same PR as the
evidence.

| Target | CLI | Desktop | Credential store | Notes |
|---|---|---|---|---|
| Windows x64 | CI-tested | Pending | Windows Credential Manager | Primary development platform; beta installer tested; clean-machine run not recorded |
| macOS (Apple Silicon / Intel) | CI-tested | Pending | Keychain | CI build and test only; beta artifacts published, no manual run yet |
| Linux x64 | CI-tested | Pending | Secret Service or session-only | Headless sessions fall back to session-only credentials; beta artifacts published |
| Windows ARM64 | Pending | Pending | Windows Credential Manager | Untested architecture; no release artifact |
| Linux ARM64 | Pending | Pending | Secret Service or session-only | Untested architecture; no release artifact |

Support levels are explicit: **released**, **manually verified**,
**CI-tested**, **build-only** and **pending**. A green job on one OS is never
evidence for another.

## Learning direction (long-term)

Recall is designed to eventually improve from its own experience, but the
distinctions matter and are kept explicit:

| Concept | What it means | Status today |
|---|---|---|
| Project memory | Scoped decisions and evidence kept for a project | Designed; not implemented |
| Continuous evaluation | Measuring a frozen system on fixed tasks | Experiment backlog only |
| Continual learning | Updating stored experience or preferences (not weights) from outcomes | Long-term direction |
| Reinforcement learning | Updating a policy from rewards in an approved sandbox | Long-term direction |
| Optional model training | Changing model weights on licensed, consented data | Out of scope |

None of these capabilities exist yet. Conversations are stored locally on this
machine by default (and can be turned off); they are never used as training
data, and no analytics is sent. Any future learning
system must pass privacy and consent gates first and can never override
permissions, sandboxing, credential boundaries or user approval.

## Near-term order

These PR numbers are planning targets. Use the acceptance checks if the
numbers change. The capability table above has its own numbering.

| Target PR | Work | Acceptance |
|---|---|---|
| 36-40 | Stabilization and distribution | Merged: budget-aware completion, truthful clocks, TUI and engine corrections, Windows interaction acceptance, one preview version with a tested MSRV and manifest-bound release artifacts. |
| 41+ | Deferred milestones | Planned: durable jobs, reconciliation, rewind, resource accounting and fault injection resume in order after distribution. |
| - | Project memory | Design slots for persistent Atlas graph memory, reuse before writing and change-impact analysis. |

The beta is published; the next milestone is project memory (persistent Atlas
and decision export). See [release conditions](RELEASING.md) for the stable
release.

## Outstanding after agent verification

PR #31 wired the process runtime into the agent loop: disposable full-project
snapshots with deterministic manifests, host-owned Rust profiles, structured
diagnostics and evidence bound to the exact change set (ADR 0020). PR #32
added bounded repair, the final write approval and the read-identity boundary
(ADR 0023); PR #33 the accounted budgets and the one approval interface; PR #34
recovery checkpoints (ADR 0025); PR #35 Atlas in the agent and terminal
(ADR 0026). These remain outstanding and are tracked separately:

- Windows filesystem/network isolation (fail-closed today; AppContainer is the
  candidate mechanism, and it needs a custom spawn path plus ACL grants for the
  toolchain).
- A confined real Rust build demonstrated end to end (the policy exists on
  Linux and macOS; a full confined build has not been demonstrated).
- A live, owner-recorded long-context measurement (`recall longcontext --live`
  needs the owner's key and is never run with stored credentials by automation).
- Persistent Atlas graph memory and decision export (after PR #35).

## Competition slice

The demo starts with a developer request and ends with a reviewable diff, a
distinguishing test and the historical evidence for the change. Repeat with
one changed decision: the correct behavior must change. Remove a necessary
fact: the agent must ask a precise question instead of writing.

## After the competition

Broader platforms and architectures, remote workers, signed extensions, team
controls and desktop parity follow only after the safety and verification
checks for each capability pass.

## Explicitly deferred

New programming languages, custom vector databases, 3D canvases, autonomous
self-modification, agent swarms and marketplaces. Revisit only when a measured
bottleneck justifies them.
