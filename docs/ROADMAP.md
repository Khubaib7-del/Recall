# Roadmap

Planning estimate, not a commitment. The engine comes first; every surface
shares one Rust engine and one session/event format. Phase numbers identify
capabilities, not PR numbers - work is selected from the actual repository
state, and a later capability may be pulled forward when it is small,
testable and useful.

## Where we are

`v0.2.0-alpha.1` is the current preview: offline foundations, the interactive
terminal workspace and the read-only project tools are merged or in review;
live provider evidence is not yet published.

| # | Milestone | Status | Exit condition |
|---|---|---|---|
| 0 | Repository foundation | Done | Public docs, governance and licensing merged |
| 1 | Deterministic offline experiment | Done | Reproducible offline run with tests |
| 2 | Savant provider boundary | Done (live pending) | Mocked edge cases plus one live receipt |
| 3 | Bounded edit loop | Done (live pending) | A/B different tested diffs; C asks; repair path tested |
| 4 | Long-context comparison | Done (live pending) | Three matched arms, tie detection, ablation |
| 5 | Interactive session and sign-in | Done (live pending) | Chat with saved or session-only credentials; no prompt when redirected |
| 6 | Project tools | In progress | A natural-language request drives scoped list, search and read tools in a trusted project and closes with a cited answer; provider content needs separate consent |
| 7 | Edit and verify on real code | Planned | Compiler and real tests on a disposable copy; owner applies the diff |
| 8 | Memory and recovery | Planned | Rename and exception survive restart; stale rules revalidate |
| 9 | Production execution and sandboxing | Planned | Disconnected client, killed worker, forbidden access, unknown outcome |
| 10 | Atlas graph memory and decision export | In progress | Source-graph foundation landed; an exported decision must still resolve to original evidence |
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
| Windows x64 | CI-tested | Pending | Windows Credential Manager | Primary development platform; clean-machine run not yet recorded |
| macOS (Apple Silicon / Intel) | CI-tested | Pending | Keychain | CI build and test only so far |
| Linux x64 | CI-tested | Pending | Secret Service or session-only | Headless sessions fall back to session-only credentials |
| Windows ARM64 | Pending | Pending | Windows Credential Manager | Untested architecture |
| Linux ARM64 | Pending | Pending | Secret Service or session-only | Untested architecture |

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

1. Atlas source graph foundation: engine-owned Rust symbol graph, incremental
   updates, duplicate candidates and `recall atlas` inspection (PR #28).
2. Verified coding loop: wire the agent runtime to the process runtime so an
   edit is compiled and tested in a disposable snapshot before application
   (design in ADR 0020).
3. Competition evidence: the same loop with matched context arms and a replay.
4. Memory, recovery and sandboxing slices pulled forward as capacity allows.

## Outstanding after the process runtime

The process runtime (PR #27) is completed infrastructure; a user-accessible
verified coding loop is not. These remain outstanding and are tracked
separately:

- Execution permissions and process containment.
- Trusted cross-platform toolchain discovery.
- Agent-driven compilation and test execution.
- Disposable full-project verification.
- Structured compiler diagnostics.
- Bounded autonomous repair.
- End-to-end real coding acceptance.
- Checkpoint and recovery integration.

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
