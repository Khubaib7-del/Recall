<p align="center">
  <img src="docs/brand/recall-banner.svg" alt="Recall" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Khubaib7-del/Recall/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Khubaib7-del/Recall/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Khubaib7-del/Recall/releases"><img alt="Release" src="https://img.shields.io/github/v/release/Khubaib7-del/Recall?include_prereleases&label=release"></a>
  <a href="https://www.npmjs.com/package/recall-agent"><img alt="npm" src="https://img.shields.io/npm/v/recall-agent/beta?label=npm"></a>
  <a href="https://crates.io/crates/recall-agent"><img alt="crates.io" src="https://img.shields.io/crates/v/recall-agent?label=crates.io"></a>
  <img alt="Rust 1.90+" src="https://img.shields.io/badge/rust-1.90%2B-orange.svg">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
</p>

**A coding agent with project memory.**

Recall is a Rust coding agent for the terminal. It connects a project's decisions to its code, checks whether those decisions still apply, and tests a proposed change before it lands.

Long-lived repositories accumulate context no single prompt holds: how a module is shaped, which migration superseded which, which test protects which invariant. Agent sessions usually re-derive all of it, repeat the same reads, or silently follow a rule that was replaced months ago. A chat transcript also records what a model said, not what actually happened - which commands ran, which tests passed on which snapshot, which approvals were given.

Recall treats that as an engineering problem. Evidence is tied to the exact snapshot that produced it, a change is compiled and tested before it can be applied, and the owner makes every decision to share content, execute a program or write a file. The terminal workspace is the first surface: a conversation with SubQ Savant, a project-scoped session sidebar and durable local history. The engine underneath is provider-neutral, so completed work does not belong to one model.

## Demonstration

Five tickets should cost $100. The code charges $125. Watch Recall and SubQ Savant fix `ticket_total`, run Cargo on a staged copy and wait for approval before writing the change. All three tests pass in the checkout.

<p align="center">
  <a href="docs/media/recall-demo.mp4">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/recall-demo-poster.png">
      <img src="docs/media/recall-demo-preview.gif" alt="Recall proposes the group discount, shows the verified patch for approval and applies it. All three Rust tests pass." width="100%">
    </picture>
  </a>
</p>

<p align="center"><a href="docs/media/recall-demo.mp4"><strong>Open the full demo (1:01)</strong></a> · Windows · <a href="docs/media/recall-demo-poster.png">Still image</a></p>

## Installation

The beta is published in three channels; all of them run the same native `recall` executable built from the same tagged commit.

**npm** - Windows x64, Linux x64 (glibc), macOS Apple Silicon and Intel:

```sh
npm install -g recall-agent@beta
```

The `@beta` tag is deliberate: npm's `latest` tag currently points at a staging placeholder, not at this release.

**Cargo** - any supported host with Rust 1.90 or newer:

```sh
cargo install recall-agent --version 0.3.0-beta.1 --locked
```

**Windows PowerShell** - the installer attached to the GitHub release:

```powershell
powershell -ExecutionPolicy Bypass -Command "iwr https://github.com/Khubaib7-del/Recall/releases/download/v0.3.0-beta.1/install.ps1 -OutFile $env:TEMP\recall-install.ps1; & $env:TEMP\recall-install.ps1 -Version 0.3.0-beta.1"
```

It verifies the archive's SHA-256 and the executable's reported version before changing the installation, the previous version or `PATH`, keeps an ownership manifest, and uninstalls with `-Uninstall` while preserving user data.

**From source:**

```sh
git clone https://github.com/Khubaib7-del/Recall.git
cd Recall
cargo install --locked --path crates/recall
```

Source builds need Rust 1.90+ ([rustup](https://rustup.rs)), a C compiler for the bundled SQLite and tree-sitter sources (MSVC build tools on Windows) and `~/.cargo/bin` on `PATH`. The binary channels need no compiler. Windows ARM64 and Linux ARM64 have no release artifact.

## Quickstart

```sh
recall               # workspace home
recall .             # open the current folder as the project
recall D:\Projects\Website
recall --resume      # reopen the workspace and its latest conversation
recall chat --plain  # line-based REPL instead of the full workspace
recall demo          # offline fixture report, no network
recall support       # platform support matrix
```

1. **Choose a project.** Launch from a project folder, pass a path, or use Open folder in the workspace home (a terminal-native picker with recent projects). Broad locations - a home directory, a drive root, a system directory - cannot be trusted and are refused.
2. **Connect SubQ.** `Connect SubQ` or `/login` asks for the key with a hidden prompt and stores it in the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service); when no store is available it is kept for the session only. `SUBQ_API_KEY` is supported for automation. There is no plaintext fallback.
3. **Trust the project for local reads.** `/project trust` authorizes local inspection for the session. It never authorizes sending content to a provider, writing a file or running a program - each of those is a separate decision.
4. **Ask.** Once trusted, a question about the project runs through the agent loop: the model chooses read-only tools (including Atlas graph queries), the host enforces scope, exclusions and budgets, and the answer cites host-assigned evidence ids such as `[E1]`.

The workspace also has a session sidebar (search, resume, rename, delete), Markdown with syntax highlighting, `/settings` for history storage and reduced motion, and full mouse or keyboard operation.

## A coding workflow

One change request, and who decides each step:

| Step | Decision | What is guaranteed |
|---|---|---|
| Inspect | Host tools | Reads stay inside the trusted scope; credential stores, `.env` files, private keys and internal notes are refused even by name |
| Share | Owner, once or for the session | Only selected excerpts and workspace-relative paths reach SubQ; revocable at any time |
| Propose | Model | Bounded create/update patches; nothing is written |
| Review | Owner, per patch | The exact diff, wrapped to the panel width so every character is reachable (a truncated preview cannot be approved); each patch is bound to the file digest it was computed against |
| Verify | Owner, per program | Host-selected `cargo` stages run on a disposable snapshot of the project |
| Repair | Engine, bounded | Only actionable compiler or test failures, under a separate budget |
| Apply | Owner, after verification | The reviewed, verified change, re-checked against live inputs before writing; a failure rolls back earlier writes |
| Recover | Owner | Digest-chained checkpoints; `/recover` resumes safely and never repeats a write |

Only a run whose stages all completed with complete output, valid receipts and acceptable cleanup earns the verified label. A failed, denied, cancelled, timed-out or incomplete verification never authorizes a write, and a run that hits a budget is reported as incomplete rather than completed. [docs/VERIFICATION.md](docs/VERIFICATION.md) has the full lifecycle.

## Command reference

<details>
<summary>CLI commands</summary>

| Command | Purpose |
|---|---|
| `recall`, `recall tui` | Workspace home / full-screen workspace |
| `recall .`, `recall <path>`, `recall --project <path>` | Open a project directly |
| `recall --home`, `recall --resume` | Force the home screen / resume the latest conversation |
| `recall chat [--plain]` | Same session; `--plain` keeps the line REPL |
| `recall demo` | Offline fixture report |
| `recall decide --case A\|B\|C [--offline\|--dry-run\|--live]` | One decision request |
| `recall run --case A\|B\|C [--offline\|--dry-run\|--live]` | Full edit loop, saved under `runs/`; `--dry-run` only previews |
| `recall replay <run-id>` | Print a saved run record |
| `recall compare [--offline]` | Three-arm context comparison |
| `recall journal` | Crash/recover demonstration |
| `recall project list\|read\|search ...` | Offline, read-only project inspection |
| `recall atlas stats\|symbols\|inspect\|dependencies\|references\|duplicates ...` | Inspect the source graph (offline, read-only) |
| `recall longcontext [--project DIR] [--symbol NAME] [--full-budget BYTES] [--live] ...` | Measure Atlas evidence and an accounted full-context packet |
| `recall support` | Platform support matrix |
| `recall --help`, `recall help <command>` | Usage; every command accepts `-h`/`--help` |

Commands reject unknown and incompatible arguments with exit code 2 instead of ignoring them. A dry run never contacts a provider, executes an edit or writes a run record.

</details>

<details>
<summary>Workspace commands</summary>

`/home` `/open` `/projects` `/explorer` `/account` `/project [trust|untrust|share ...]` `/files [path]` `/search-code <query>` `/read <path> [start end]` `/atlas [symbols|inspect|callers|deps|tests|impact|duplicates|reuse|stats|help]` `/evidence` `/recover` `/new` `/clear` `/chats` `/resume` `/search` `/rename` `/history` `/settings` `/copy [n]` `/legacy` `/status` `/login` `/logout` `/demo` `/help` `/quit`

In `recall chat --plain` only `/help` `/status` `/clear` `/login` `/logout` `/demo` `/quit` are available; other slash input is answered locally and never sent to the model. `//text` sends a literal `/text`.

</details>

<details>
<summary>Keyboard shortcuts</summary>

- **Composer** - `Ctrl+S` or `Ctrl+Enter` sends. On Windows the composer starts in safe multiline mode (`Enter` adds a line, `Ctrl+E` toggles the single-line binding); the `[ Send ]` button on the border always sends. `Ctrl+V` paste, `Ctrl+X` cut, `Ctrl+Z`/`Ctrl+Y` undo/redo, `Ctrl+A` select all.
- **Workspace** - `Ctrl+K` command palette, `Ctrl+O` open folder, `Ctrl+N` new chat, `Ctrl+B` sidebar, `Ctrl+L` jump to latest, `Esc` cancel or close.
- **Sidebar** - `Up/Down`, `Enter` open, `r`/`F2` rename, `d`/`Delete` delete, `Ctrl+F` search.
- **Edit review** - `Up/Down` select a patch, `y` apply, `n` reject, `a`/`r` decide all, `Enter` confirm, `Esc` reject all.
- **Approvals** - clicks work on every option; `Tab`/arrows arm and move, `Enter` activates only the focused choice, `Esc` declines. A pasted key stream cannot decide an approval.

</details>

<details>
<summary>Environment variables</summary>

| Variable | Meaning |
|---|---|
| `SUBQ_API_KEY` | Provider key for automation (prefer the credential store interactively) |
| `RECALL_HISTORY` | `off`, `0` or `false` forces session-only history |
| `RECALL_STARTUP` | `home` (default), `current` or `previous` |
| `RECALL_REDUCED_MOTION` | `1` or `true` disables animation |
| `RECALL_THEME` | `graphite` (default), `limited` (16 colors) or `mono` |
| `RECALL_GRAPHICS` | `auto`, `truecolor`, `limited`, `mono` or `none` for the silk mark |
| `NO_COLOR` | Forces monochrome output |
| `RECALL_CONFIG_DIR`, `RECALL_DATA_DIR` | Override the platform config and data directories |

</details>

## Atlas and long-context evidence

Atlas is the engine-owned Rust source graph. It parses the workspace with tree-sitter and records files, modules, declarations, impl blocks and external import targets, connected by typed edges (`Defines`, `Contains`, `Imports`, `Calls`, `Implements`, `References`, `TestedBy`). Every node and edge carries a workspace-relative path, an exact span and the file digest it came from, plus a confidence class (`resolved`, `candidate`, `ambiguous`) and a bounded candidate list. Ambiguity is reported, never hidden - nothing is presented as compiler-resolved. The index is local and in memory, rebuilt incrementally by digest, and never uploaded.

For a question, the agent can ask Atlas for definitions, callers, dependencies, tests and change impact, so it can see what already exists before proposing new code. `recall longcontext` measures both context strategies on a real project: Atlas evidence with citations, and an explicitly accounted full-context packet under a byte budget (included and omitted files are named).

On the `v0.3.0-beta.1` source snapshot, for the symbol `ProviderConsent`:

| Measurement | Value |
|---|---|
| Indexed source files | 106 |
| Symbols / edges | 4,421 / 27,718 |
| Files skipped by the index | 74 |
| Atlas evidence | 9,016 bytes across 11 files |
| Full indexed context | 3,021,676 bytes (4,194,304-byte budget) |

These are measurements of offline context construction on that snapshot. Bytes are not tokens; the 3 MB figure is the size of the assembled full-context packet, not anything sent to Savant, and the two strategies were not compared for answer quality. Reproduce on the tag:

```sh
git clone --depth 1 --branch v0.3.0-beta.1 https://github.com/Khubaib7-del/Recall
cd Recall
recall longcontext --project . --symbol ProviderConsent --full-budget 4194304
```

## Architecture

One engine, several surfaces. The engine owns state; clients display and command it.

```mermaid
flowchart TB
  subgraph Surface["Terminal workspace (Ratatui + Crossterm)"]
    Input["input"] --> Reducer["pure reducer (AppState)"]
    Reducer --> Render["renderers"]
    Reducer --> Effects["effects"]
  end

  subgraph Engine["Engine (Rust, provider-neutral)"]
    Agent["agent runtime: decisions, consent, evidence, budgets"]
    Tools["project tools + Atlas source graph"]
    Verify["verification: snapshot, profiles, repair"]
    Process["process runtime: containment, limits, approvals"]
    Store["SessionStore (SQLite history)"]
    Auth["AuthState (OS credential store or session)"]
    Checkpoints["checkpoints and recovery"]
    Privacy["privacy policy, edit staging, digests"]
    Worker["worker: cancellable async transport"]
  end

  Effects --> Agent
  Effects --> Store
  Effects --> Auth
  Agent --> Tools
  Agent --> Verify
  Verify --> Process
  Agent --> Checkpoints
  Agent --> Privacy
  Agent --> Worker
  Worker --> Savant["SubQ Savant 1.4 (HTTPS)"]
  Render --> Terminal["terminal"]
```

The engine never trusts repository text, tool output or model responses as instructions, and a model can only request a registered capability by name - never an executable, argument vector or working directory. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) describes the boundaries in detail.

## Permissions, privacy and platform support

Four authorizations stay separate, and none implies another:

- **Local project inspection** - `/project trust`, per workspace, for the session.
- **Provider content sharing** - a per-run or per-session approval naming the workspace, provider and host; revocable.
- **File modification** - a per-patch decision in the edit review, then a separate final approval bound to the verification evidence.
- **Process execution** - a per-program approval for each verification stage.

Conversation history is local SQLite and can be turned off; there is no telemetry and nothing is sent anywhere except the provider you configured. Credentials live in the OS store or the session, never in history or logs. Outgoing and persisted text also passes one engine-owned policy that refuses well-known credential shapes - pattern-based detection, documented as such, not proof. Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

| Platform | CLI | Release artifact | Credential store |
|---|---|---|---|
| Windows x64 | CI-tested; beta installer smoke-tested | Yes | Windows Credential Manager |
| macOS Apple Silicon / Intel | CI-tested | Yes | Keychain |
| Linux x64 (glibc) | CI-tested | Yes | Secret Service, or session-only |
| Windows ARM64 | Pending | No | Windows Credential Manager |
| Linux ARM64 | Pending | No | Secret Service, or session-only |

CI-tested means the build and tests run on that OS, not that a clean-machine install was verified there. Native Unix npm installation has not been independently verified by the owner, and the release binaries are unsigned - Windows SmartScreen and macOS Gatekeeper will warn; a matching checksum proves integrity, not publisher identity. The desktop application is not built yet.

## Roadmap

- **Implemented** - terminal workspace and workspace home, SQLite session history and sidebar, SubQ chat with streaming and cancellation, OS credential storage, project tools, Atlas source graph and graph-aware Q&A, reviewed edit proposals, staged Cargo verification with bounded repair, process containment with typed execution approvals, recovery checkpoints, and the PowerShell/npm/Cargo distribution.
- **Experimental** - live provider evidence (needs your own key; no live receipt is published), live model-driven project answers, the bounded edit loop on fixtures, the scripted three-arm comparison.
- **Planned** - persistent Atlas graph memory, skills and MCP, model routing, Windows filesystem/network isolation, durable distributed jobs, swarm orchestration, continual learning and reinforcement learning, and the desktop client.

The milestone table is in [docs/ROADMAP.md](docs/ROADMAP.md). Current limitations are deliberate and documented: Windows cannot confine a verification process to the filesystem or network yet (unconfined execution needs an explicit, separate approval), and Atlas relationships are syntactic and heuristic estimates.

## Built with Savant

Recall uses SubQ's Savant in two different roles.

**During development.** The project was built primarily with direct SubQ Savant 1.4 Max in OpenCode: the Rust terminal interface, UI engineering, streaming Markdown, interaction design implementation, project tools, Atlas, agent orchestration, verification, recovery, testing and distribution engineering. The owner directed the architecture, designed the product, conducted real-world testing and reviewed and merged every pull request. Codex assisted with research, design, independent verification, debugging, release preparation and demonstration production.

**At runtime.** Savant receives authorized project evidence, investigates the source code and proposes changes. Recall independently manages tool permissions, evidence ids, context budgets, verification, repair and the application approval. Savant is one adapter behind a neutral provider contract; the host - not the model - owns every deterministic check.

**Why long context matters.** The decisions that govern a real project are spread across code, tests, history and the owner's corrections. Cross-file dependencies and architectural decisions rarely fit in a prompt assembled by hand, and a stale decision is worse than a missing one. Long-context reasoning lets the model reconstruct which rules still apply and weigh distant evidence together, while the host keeps the bookkeeping exact: scopes, digests, budgets and receipts. Project memory is exactly this division of labor, not a model that is trusted to remember.

Offline example (no model call, no cost) - the command in the [Atlas section](#atlas-and-long-context-evidence). Live example, entirely opt-in:

```powershell
$env:SUBQ_API_KEY = "<your key>"
recall longcontext --project . --symbol ProviderConsent --live
```

The live arm makes one SubQ request with your key and may be billed to your account. It sends selected project excerpts to SubQ over HTTPS, so run it only on a project you are willing to share; the stored credential is never used for it, and a key should not be pasted into a shared terminal or shell history. No benchmark result is claimed here, and nothing in this project implies endorsement by Subquadratic.

## Subquadratic Contextmaxxing Competition

Recall was built for the [SubQ Contextmaxxing Competition](https://subq.ai/contextmax), and continues beyond it. The entry is this repository plus the [demonstration](#demonstration) above.

The project's answer to the competition question is not a bigger prompt: it is deciding what long-context reasoning is good at and what it should not be trusted with. Savant reconstructs applicable context and reasons across files; Recall bounds the evidence, accounts for every byte of the packet, keeps the source graph honest about ambiguity, and refuses to call a change done until an independent compiler and test run agrees. The offline long-context measurement and the recorded coding session show the two halves separately, with no claim that one implies the other.

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo run --locked --bin recall -- demo
```

CI runs the same checks on Windows, Ubuntu and macOS, plus the declared MSRV, packaging tests, a Windows installer rehearsal and a Markdown link check.

## Project links

- **Documentation:** [docs/](docs/README.md) - architecture, roadmap, verification, releasing, ADRs, media
- **Releases:** [GitHub Releases](https://github.com/Khubaib7-del/Recall/releases) · [npm](https://www.npmjs.com/package/recall-agent) · [crates.io](https://crates.io/crates/recall-agent)
- **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md) - issues and focused pull requests are welcome; the maintainer merges every PR
- **Security:** [SECURITY.md](SECURITY.md) - private vulnerability reporting
- **License:** [MIT](LICENSE) © 2026 Khubaib Nazeer

## Acknowledgements

Built on [Ratatui](https://ratatui.rs) and [Crossterm](https://github.com/crossterm-rs/crossterm) for the terminal, [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) and [syntect](https://github.com/trishume/syntect) for Markdown and highlighting, [rusqlite](https://github.com/rusqlite/rusqlite) for local history, [Tokio](https://tokio.rs) and [reqwest](https://github.com/seanmonstar/reqwest) for transport, [arboard](https://github.com/1Password/arboard) for the clipboard and [keyring](https://github.com/hwchen/keyring-rs) for OS credential storage. Thanks to the SubQ team for the API and the Contextmaxxing Competition.
