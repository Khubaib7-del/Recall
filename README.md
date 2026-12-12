<p align="center">
  <img src="docs/brand/recall-banner.svg" alt="Recall: a coding agent with project memory" width="100%">
</p>

# Recall

**A model-independent AI agent harness built around memory you can trust.**

Recall is a Rust-first agent runtime that connects a project's decisions to its
code, checks whether those decisions still apply, and tests a proposed change
before it lands. The goal: a developer can change clients or models mid-task,
resume work safely, and always see which evidence justified a result.

<p>
  <img src="docs/brand/recall-black.svg" alt="Recall logo on black" width="96" valign="middle">
  <img src="docs/brand/recall-white.svg" alt="Recall logo on white" width="96" valign="middle">
</p>

> **Project status: early.** This repository is the foundation of the project.
> The engine is not implemented yet, there are no releases and no benchmark
> results. Nothing here should be read as a performance claim.

## The problem

Teams use several coding agents on the same long-lived repository. Each new
session re-derives context, repeats tool calls, and can silently inherit a rule
that was superseded months ago. A chat transcript records what a model *said*,
not what actually *happened*: which commands ran, which tests passed on which
snapshot, which decisions are still in force.

Recall treats that as an engineering problem, not a prompting problem.

## What Recall is

- **Model-independent.** The engine owns runs, context, permissions and
  verification. Models are interchangeable adapters, so a task can continue
  under a different model without restarting completed work.
- **Memory with provenance.** Requirements, decisions, exceptions and
  supporting evidence are stored as scoped records with time and source
  references, so an outdated rule can be detected and invalidated instead of
  silently reused.
- **Verified completion.** "Done" means independent checks passed on the exact
  snapshot that was reviewed: no stale test receipts, no model-reported
  success, no unresolved external effects.
- **Cost-aware.** Usage is recorded per run, including failed attempts, so an
  expensive retry cannot hide inside an average.

## Architecture

Recall is one engine with several surfaces. The engine owns state; clients only
display and command it.

```mermaid
flowchart TD
  Clients[CLI / Desktop / Editor / CI] --> Runs[Run service and event journal]
  Runs --> Context[Context builder and decision graph]
  Context --> Model[Provider adapter]
  Model --> Proposal[Proposed action]
  Proposal --> Policy[Policy and budget checks]
  Policy --> Review[Human decision when required]
  Review --> Policy
  Policy --> Worker[Isolated worker or MCP broker]
  Worker --> Result[Result and evidence store]
  Result --> Runs
  Result --> Verify[Independent verifier]
  Verify --> Runs
```

Core state the engine owns: runs, requests, observations, decisions,
operations, evidence and usage. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
for the full description.

**Planned stack:** Rust engine and CLI, SQLite for durable state, a local
socket-based service, and a Tauri desktop client once the engine protocol is
stable. The terminal interface comes first; the desktop follows the same
engine.

## SubQ Contextmaxxing Competition

Recall is being built for the
[SubQ Contextmaxxing Competition](https://subq.ai/contextmax), which asks what
an agent can do when it can genuinely use a very large context window.

- **Savant 1.4** does the long-context work at runtime: it reads a project's
  eligible decision history and source evidence to reconstruct which rules
  apply to a change, citing the spans it used.
- **Snap 1.3** is evaluated as a bounded routing assistant through the
  Decisions API, initially in shadow mode only. It never authorizes actions.
- **The host** does everything deterministic: policy, arithmetic, checksums,
  process control, verification and grading.

The competition entry is one demonstration of the broader goal. The repository
will contain the actual evaluation code and recorded results; nothing is
claimed before it is measured.

## Quickstart

Requires a Rust toolchain (1.85 or newer). There are no native build
dependencies:

```powershell
cargo install --locked --path crates/recall   # installs `recall`
recall                                       # interactive session on a terminal
recall chat                                  # same session, explicit
recall demo                                  # offline fixture report
```

The first build may download crates; runtime and the demo stay fully offline
unless you use a live mode.

In the interactive session, the first launch offers **Connect SubQ**,
**Explore offline demo** or **Quit**. A SubQ key is read with a hidden prompt
and can be saved in the OS credential store (Windows Credential Manager, macOS
Keychain, Linux keyring) or used for the session only. Commands: `/login`,
`/status`, `/logout`, `/help`, `/clear`, `/quit`. Conversation text is the only
thing sent to the model - no repository files are uploaded.

Platform support is tracked explicitly (`recall support` prints the matrix):

| Target | CLI | Desktop |
|---|---|---|
| Windows x64 | CI-tested | Pending |
| macOS | CI-tested | Pending |
| Linux x64 | CI-tested | Pending |

Details: [docs/ROADMAP.md](docs/ROADMAP.md).

## Evidence tooling

The engine also exposes the measurable pieces behind the competition work:

```powershell
cargo run --bin recall -- decide --case A --offline   # scripted transport
cargo run --bin recall -- decide --case A --dry-run   # request manifest only
cargo run --bin recall -- decide --case A --live      # SubQ API; needs SUBQ_API_KEY
```

`--live` is the only mode that opens a network connection, and it reads
`SUBQ_API_KEY` from the environment at runtime. Offline and dry-run modes never
send anything.

The full working loop (observe, decide, edit, verify, repair once) runs on a
disposable copy and saves its record locally:

```powershell
cargo run --bin recall -- run --case A --offline   # edit loop, saved under runs/
cargo run --bin recall -- replay offline-A-ef0e98eb # inspect without a key
cargo run --bin recall -- compare                  # three-arm scorecard, saved under runs/
cargo run --bin recall -- journal                  # crash, reopen, recover once
```

## Roadmap

The engine is being built in small, verified milestones: offline foundations
(merged), the Savant boundary and bounded edit loop (merged, live evidence
pending), the interactive session (in progress), then real project tools,
compiler-verified edits, memory and recovery, sandboxing, skills and MCP,
routing, the mouse-first terminal and the desktop app.

The full milestone table and platform support matrix live in
[docs/ROADMAP.md](docs/ROADMAP.md).

## Contributing

We welcome issues and focused pull requests. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first. Every pull request is reviewed and
merged by the maintainer; nothing is auto-merged.

## Security

Please report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).
Never include API keys, tokens or customer data in an issue, a commit or a
prompt.

## License

Recall is licensed under the [MIT License](LICENSE). Copyright (c) 2026
Khubaib Nazeer.
