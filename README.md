<p align="center">
  <img src="docs/brand/recall-banner.svg" alt="Recall" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Khubaib7-del/Recall/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Khubaib7-del/Recall/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
  <a href="https://github.com/Khubaib7-del/Recall/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/Khubaib7-del/Recall?include_prereleases&label=release"></a>
  <img alt="Rust 1.90+" src="https://img.shields.io/badge/rust-1.90%2B-orange.svg">
</p>

**A coding agent with project memory.**

Recall is a Rust-first agent harness that connects a project's decisions to its code, checks whether those decisions still apply, and tests a proposed change before it lands. The terminal workspace is the first surface: a conversation with SubQ Savant, a project-scoped session sidebar, and durable local history. The engine underneath is model-independent - a task is meant to continue under a different model without restarting completed work.

Recall is early-stage software. Claims in this README are limited to what the repository actually implements and verifies.

## Demonstration

<p align="center">
  <img src="docs/media/demo-poster.png" alt="Recall's terminal workspace: conversation, sidebar and composer (frame from the demonstration recording)" width="100%">
</p>

<p align="center"><sub>Interactive terminal workspace demonstration · 72 s · recorded from a real session</sub></p>

<!--
  Once the recording is hosted (see docs/media/README.md), make the poster a
  clickable preview by replacing the image above with:

  [![Interactive terminal workspace demonstration](docs/media/demo-poster.png)](VIDEO_URL)
-->

## Why Recall exists

Teams use several coding agents on the same long-lived repository. Each new session re-derives context, repeats tool calls, and can silently inherit a rule that was superseded months ago. A chat transcript records what a model *said*, not what actually *happened*: which commands ran, which tests passed on which snapshot, which decisions are still in force.

Recall treats that as an engineering problem: decisions become scoped records with provenance, evidence is tied to the exact snapshot it was produced on, and a result is only "done" when independent checks agree.

## Current capabilities

Statuses are explicit: **implemented** (in the code, tested), **experimental** (exists but not yet verified in the real world), **planned** (designed only).

| Capability | Status | Notes |
|---|---|---|
| Terminal workspace (Ratatui) | Implemented | Streaming chat, Markdown and code highlighting, mouse, notifications, preferences |
| Local conversation history | Implemented | SQLite, per-workspace identity, sidebar search/resume/rename/delete, session-only mode |
| SubQ Savant adapter | Implemented | Direct HTTPS request and stream; live results are not published |
| Cancellable async transport | Implemented | Per-request cancellation, explicit timeouts, bounded queues |
| Credential storage | Implemented | OS credential store or session-only; no plaintext fallback |
| Offline evidence tooling | Implemented | Fixture demo, decision requests, bounded edit loop, three-arm comparison, durable journal |
| Project tools (list/search/read) | Implemented | Read-only, capability-scoped filesystem access after explicit trust; runs fully offline |
| Atlas source graph | Implemented | Engine-owned Rust symbol graph: typed edges with confidence, incremental digest-based updates, duplicate candidates, classified queries (exact/resolved/ambiguous/heuristic); read-only, in-memory; the index is never uploaded, and selected results follow the same provider-consent gate as any tool result |
| Model-driven project Q&A | Implemented (offline-verified) | The engine agent loop decides which read-only tools to run - including Atlas graph tools for callers, dependencies, tests and impact - with separate consent before any project content goes to a provider; no live run is published |
| Owner-approved file edits | Implemented (offline-verified) | The agent proposes bounded create/update patches; the exact diff is reviewed patch by patch and written only after approval, with drift checks and rollback |
| Compiler- and test-verified edits | Implemented (offline-verified) | Selected patches are compiled and tested in a disposable project snapshot before application; only a passing result earns a verified label, and the final write still needs its own approval (ADR 0020, [guide](docs/VERIFICATION.md)) |
| Contained verification processes | Implemented | Process-tree containment, hard limits, typed execution approvals and isolation policy (ADR 0022), wired into the agent loop |
| Workspace management | Implemented | Workspace home with a measured Silk mark, in-session project switching, mouse-driven folder picker with fixed buttons, recent projects, account screen, Files explorer |
| Live model evidence | Experimental | Needs your own `SUBQ_API_KEY`; no live receipt is published |
| Sandboxing, Atlas graph memory, skills, MCP, routing, desktop | Planned | See the [roadmap](docs/ROADMAP.md) |

## Installation

Recall builds from source today. The first packaged preview (`0.3.0-beta.1`)
is prepared for owner review in three channels - a Windows PowerShell
installer, npm and Cargo/crates.io - but **nothing is published yet**. Every
channel command below is therefore labeled *pending* and will fail until the
owner publishes the release. There is no Homebrew formula, MSI or other package
manager. [docs/RELEASING.md](docs/RELEASING.md) records the package names, the
supported targets and the maintainer checklist.

One command per channel, once that channel is published:

| Channel | Command | Status |
|---|---|---|
| Windows PowerShell | `powershell -ExecutionPolicy Bypass -Command "iwr https://raw.githubusercontent.com/Khubaib7-del/Recall/v0.3.0-beta.1/scripts/install.ps1 -OutFile $env:TEMP\recall-install.ps1; & $env:TEMP\recall-install.ps1 -Version 0.3.0-beta.1"` | Pending |
| npm | `npm install -g recall-agent@0.3.0-beta.1` | Pending |
| Cargo | `cargo install recall-agent --version 0.3.0-beta.1 --locked` | Pending |

The PowerShell installer fetches the verified GitHub release archive for
Windows x64, checks its SHA-256 and the executable's reported version before
changing anything, and uninstalls with `-Uninstall` while preserving user data.
The npm package is a launcher plus one native package for the current platform
(Windows x64, Linux x64 glibc, macOS Apple Silicon or Intel). `cargo install`
builds from source. Windows ARM64 and Linux ARM64 have no release artifact.

Requirements:

- Rust 1.90 or newer ([rustup](https://rustup.rs)) - the locked dependency
  tree requires it.
- An interactive terminal for the workspace; the CLI commands also work piped.
- A C compiler for the bundled SQLite and tree-sitter sources when building
  from source (the MSVC build tools on Windows). TLS is pure Rust, and the
  binary channels need no compiler at all.

Build and install from source (identical on Windows, macOS and Linux):

```sh
git clone https://github.com/Khubaib7-del/Recall.git
cd Recall
cargo install --locked --path crates/recall
```

`cargo install` puts `recall` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows) - make sure that directory is on `PATH`.

Update an existing installation:

```sh
git pull --ff-only
cargo install --locked --path crates/recall --force
```

Run without installing:

```sh
cargo run --locked --bin recall --
```

## Quickstart

```sh
recall               # workspace home (or your startup preference)
recall .             # open this folder
recall D:\Projects\Website
recall --home        # force the workspace home
recall --resume      # open the workspace and resume its latest conversation
recall tui           # force the full-screen workspace
recall chat --plain  # line-based REPL
recall demo          # offline fixture report, no network
recall project list  # list files of the project in the current directory
recall atlas stats   # source-graph statistics (offline, read-only)
recall longcontext   # measured graph vs full-context demonstration
recall support       # platform support matrix
```

The workspace home offers Continue in <project>, Open folder, Recent projects, New conversation, Resume conversation, Manage connection, Settings, Help, Offline demo and Quit. A saved credential is reused silently. Launched from a broad location (home, drive root, system directory), it focuses Open folder, says “Choose a project folder to start.” and keeps connection, settings, help and quit reachable. Nothing calls a model at startup.

## Authentication and model configuration

- The SubQ key is read with a hidden prompt (`Connect SubQ` or `/login`).
- It is saved in the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service) or, when that is unavailable or locked, kept for the session only. There is no plaintext fallback.
- `SUBQ_API_KEY` is supported for automation. It is inherited by child processes, so prefer the credential store for interactive use.
- Requests go to SubQ (`subq-savant-1.4` by default) over HTTPS. `/status` shows the connection state, model and last reported usage; `/logout` forgets the local credential without revoking it remotely.
- A rejected key (401) is not reused; rate limits and timeouts do not invalidate a saved key.
- No credential ever appears in logs, receipts, history or the interface (there are tests for this).

## Terminal interface

`recall` / `recall tui` open the workspace: header with project and branch, streaming conversation, composer, and a collapsible sidebar.

- **Workspace home** - the default surface after the launch reveal: one measured composition (Silk mark, title, folder, connection, actions, footer) where the mark is sized to the terminal and omitted before any action could be clipped. A project gets Continue in <name>; a broad location focuses Open folder, explains once and keeps connection, settings, help and quit reachable.
- **Workspace switching** - open another folder without restarting. Identity, conversations, tool output, evidence, local trust and provider sharing reset; credentials, settings and your unsent draft survive (the draft is kept for review and is never sent by the switch). Switching waits for an active operation.
- **Folder picker** - terminal-native browsing: Windows drives, a clickable parent row, an editable path field with paste, hover and keyboard focus, wheel scrolling, and fixed Open this folder / Cancel buttons. Permission errors stay inline without losing navigation, long paths keep their tail, and browsing never authorizes a project or shares anything with a provider.
- **Recent projects** - from the existing project registry, with availability and the latest conversation. Removing an entry deletes nothing.
- **Account** - `/account`: provider, model, verification state, credential storage, and the existing connect/replace/temporary/sign-out flows.
- **Files explorer** - the sidebar's Files view: a lazy project tree over the authorized scope with bounded previews in the read-only panel.
- **Sidebar** - docked on wide terminals, an opaque overlay drawer on narrow ones. Date-grouped conversations with search, resume, rename, delete-with-confirmation, its own bounded scrolling, and mouse hover/click. `Ctrl+B` toggles it. `Ctrl+F` starts a deliberate filter; typing `/` while browsing goes to the composer, so `/new` is a command and never a filter for "new". A filter that hides everything says `No results for "…"` (the conversations are not gone); `Esc` clears the filter before it closes the sidebar, and the `×` on the filter row does the same with the mouse.
- **Sessions** - saved locally per workspace identity (the normalized Git root), so two projects with the same folder name never share history. `/new` starts a clean conversation and `/clear` clears the visible context and detaches the stored conversation; both leave the previous conversation saved (never appended to), and only deleting removes it. Messages restore in the exact order they were written.
- **Markdown** - headings, lists, tables, quotes, links and fenced code with syntax highlighting; code blocks copy by clicking their header or with `/copy`.
- **Streaming** - replies stream in immediately; `Esc` cancels the request and the partial answer is marked cancelled and excluded from later context. Streamed tool-call fragments show content-free progress (the tool name and argument byte count only), the activity line uses phase-appropriate wording (thinking, receiving a tool request, inspecting implementations, checking details), and keeps elapsed time and cancel visible at 61 columns.
- **Notifications** - one row above the composer: success/info expire after 3 seconds, warnings and errors stay until `Esc`.
- **Preferences** - `/settings` toggles history storage (local SQLite or session-only) and reduced motion. Choices persist in `preferences.conf`; an environment variable overrides them on launch. Switching storage keeps the open conversation on screen: it is detached from the old store, nothing is written without permission, and `/history save` is the explicit way to store a conversation carried over from session-only mode.
- **Project tools** - `/project` shows the workspace and its access state; `/project trust` authorizes local inspection for the session. Trusting a project never authorizes writing files or running commands: edits need their own per-change approval, sending content to a provider needs separate consent, and no command execution is exposed in the terminal. `/files`, `/search-code <query>` and `/read <path> [start end]` run fully offline and show results in a scrollable panel. Tool output never enters the conversation, history or model context, and no provider request is made. `/search` still searches conversations.
- **Agent questions** - once a project is trusted, an ordinary question about it runs through the engine agent loop: the model chooses read-only tools - including Atlas graph tools for symbol definitions, callers, dependencies, tests and change impact, so it can inspect what already exists before proposing new code - the host enforces scope, exclusions and budgets, and the answer cites host-assigned evidence ids like `[E1]`. Atlas answers are classified (exact, resolved, ambiguous, heuristic) and cite file and line spans; the graph is local and in-memory, and is refreshed incrementally after an approved edit. Before any project content is sent to the provider, a separate approval prompt names the workspace (and the local folder root, which is shown to you and never transmitted), provider and host; allow once, allow for the session or deny. An explicit no-write request - including a negated one like "do not modify any files" - is honored by the host: a proposed edit is refused before anything is staged, and a completed read-only investigation is reported as completed rather than as a failed edit. A request that both asks for a change and forbids writing is clarified before anything runs. `/project share off` revokes consent immediately, `/evidence` shows the last run's references. Activity lines are real events only and are never persisted; the run reports measured duration, provider/tool/approval time and cumulative token usage. When a hard budget is reached the run still closes usefully: with a provider request left, one tool-free synthesis answers from the evidence already collected (the host writes a summary when none is left), and the result is labelled incomplete rather than completed. An identical repeated call reuses its earlier evidence while the workspace is unchanged.
- **Edit review** - the agent may also propose creating or editing files (`propose_file_edits`). Nothing is written during the proposal: the engine validates the paths, binds each patch to the current file digest and stages the bytes in a disposable copy to render the exact diff. A modal review lists every patch with its diff and one decision each; long lines wrap to the panel width so every proposed character is reachable by scrolling, and a patch whose preview was truncated cannot be approved. Only the confirmed approvals are written, and every approved patch is re-checked first (workspace, path, exclusions, symlink aliases, overwrites, base digest). A failure rolls back the patches already written. The review is keyboard-driven and the checkout is never changed before it.

Environment variables:

| Variable | Meaning |
|---|---|
| `SUBQ_API_KEY` | Provider key for automation (prefer the credential store interactively) |
| `RECALL_HISTORY` | `off`, `0` or `false` forces session-only history |
| `RECALL_STARTUP` | `home` (default), `current` or `previous` - where the workspace opens |
| `RECALL_REDUCED_MOTION` | `1` or `true` disables animation |
| `RECALL_THEME` | `graphite` (default), `limited` (16 colors) or `mono` |
| `RECALL_GRAPHICS` | `auto`, `truecolor`, `limited`, `mono` or `none` for the silk mark |
| `NO_COLOR` | Forces monochrome output |
| `RECALL_CONFIG_DIR`, `RECALL_DATA_DIR` | Override the platform config and data directories |

## Commands and keyboard shortcuts

CLI:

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
| `recall project list [path] [--root DIR] [--depth N]` | List project files (offline, read-only) |
| `recall project read <path> [start end] [--root DIR]` | Read a file or line range |
| `recall project search <query> [--regex] [-i] [--glob G] [--context N] [--root DIR]` | Search project text |
| `recall atlas stats\|symbols [query]\|inspect <symbol>\|dependencies <symbol>\|references <symbol>\|duplicates [--root DIR]` | Inspect the source graph (offline, read-only) |
| `recall longcontext [--project DIR] [--symbol NAME] [--expect TEXT] [--question Q] [--full-budget BYTES] [--show-packet] [--json] [--live]` | Measure Atlas evidence and an accounted full-context packet; `--live` sends it with your key |
| `recall support` | Platform support matrix |
| `recall --help`, `recall help <command>` | Usage; every command also accepts `-h`/`--help` |

Commands reject unknown and incompatible arguments with exit code 2 instead of ignoring them; a dry run never contacts a provider, executes an edit, or writes a run record.

Slash commands in the workspace: `/home` `/open` `/projects` `/explorer` `/account` `/project [trust|untrust|share ...]` `/files [path] [--depth N]` `/search-code <query> [--regex] [-i] [--glob G] [--path P] [--context N]` `/read <path> [start end]` `/atlas [symbols|inspect|callers|deps|tests|impact|duplicates|reuse|stats|help] [target]` `/evidence` `/recover` `/new` `/clear` `/chats` `/resume` `/search` `/rename` `/history` `/settings` `/copy [n]` `/legacy` `/status` `/login` `/logout` `/demo` `/help` `/quit` (alias `/exit`).

In the line-based REPL (`recall chat --plain`) only `/help` `/status` `/clear` `/login` `/logout` `/demo` `/quit` (`/exit`) are available; any other command of the workspace, and any unknown slash command, is answered locally with guidance and is never sent to the model. To send a message that starts with `/`, begin it with `//` (`//x` sends `/x`).

Keyboard:

- **Composer** - `Ctrl+S` (or `Ctrl+Enter`) sends in either mode; on Windows the composer starts in safe multiline mode: `Enter` adds a line, `Ctrl+E` toggles the single-line binding (`Enter` sends, `Alt+Enter` adds a line), `Alt+Enter`/`Shift+Enter` add a line, and the clickable `[ Send ]` button on the composer border always sends. `Ctrl+V` paste, `Ctrl+X` cut, `Ctrl+Z` undo, `Ctrl+Y` redo, `Ctrl+A` select all, `Shift+arrows` select, `Ctrl+arrows` words, `Ctrl+Home/End` draft boundaries.
- **Workspace** - `Ctrl+K` command palette, `Ctrl+O` open folder, `Ctrl+N` new chat, `Ctrl+B` sidebar, `PgUp/PgDn` scroll, `Ctrl+L` jump to latest, `Esc` cancel or close, `Ctrl+C` copy selection, else cancel, else quit with an empty draft.
- **Sidebar** - `Up/Down` (`k`/`j`), `Enter` open, `r`/`F2` rename, `d`/`Delete` delete, `n` new chat, `Ctrl+F` search, `Esc` clear filter then close.
- **Edit review** - `Up/Down` select a patch, `y` apply, `n` reject, `a`/`r` decide all, `Enter` confirm (undecided patches are rejected), `Esc` reject all, `PgUp/PgDn`/wheel scroll, `Ctrl+C` cancel the run.
- **Approvals** - clicks work on every option; from the keyboard, `Tab`/arrows arm and move between choices and `Enter` activates only the focused one. `Esc` declines. A pasted key stream cannot decide an approval.
- **Recovery** - `/recover` lists this workspace's checkpoints. `Up/Down` select, `Tab`/arrows reach `[Inspect] [Resume safely] [Dismiss]`, `Enter` activates. Resume never writes to the workspace: it records existing receipts for a completed write, records that an interrupted write never took effect, or refuses a mixed state that needs your decision.
- **Mouse** - wheel routes by pointer position (sidebar, composer or transcript); clicks open sidebar rows, the New chat entry, palette rows and code headers; the composer supports click, drag and double-click, and the `[ Send ]` button is clickable.

## Architecture

One engine, several surfaces. The engine owns state; clients display and command it.

```mermaid
flowchart TB
  subgraph Surface["Terminal surface (Ratatui + Crossterm)"]
    Input["input translation"]
    Reducer["pure reducer (AppState)"]
    Render["renderers"]
    Effects["effects"]
  end
  Reducer --> Effects
  Reducer --> Render
  subgraph Engine["Shared engine (Rust)"]
    Store["SessionStore (SQLite)"]
    Auth["AuthState (OS credential store or session)"]
    Worker["Worker: cancellable async transport"]
    Evidence["Fixtures, grader, workspace, harness, Atlas, comparison, journal"]
  end
  Effects --> Store
  Effects --> Auth
  Effects --> Worker
  Worker --> Savant["SubQ Savant 1.4 (HTTPS)"]
  Render --> Terminal["terminal"]
```

How it is built today:

- **Implemented** - terminal workspace, workspace home and switching, SQLite session history, SubQ chat adapter with streaming and cancellation, credential handling, the offline evidence pipeline, read-only project tools, the provider-neutral agent runtime, owner-reviewed edit proposals with bound approval and rollback, and agent-driven verification of selected patches in a disposable project snapshot before application.
- **Experimental** - live provider use (needs a key; unverified in public evidence), the bounded edit loop on in-memory fixtures, the scripted three-arm comparison, live model-driven project answers.
- **Available from source** — `recall atlas` inspects Rust symbols and relationships offline. Verification runs host-selected `cargo` programs with process-tree containment, hard resource limits, frozen environment identity and typed execution approvals; filesystem/network isolation is enforced on Linux and macOS and refused on Windows, where the approval states that only containment and limits apply (ADR 0022).
- **Planned** - sandboxed workers, persistent graph memory, skills and MCP, model routing and the desktop client.

The [roadmap](docs/ROADMAP.md) records the current stabilization phase after PR #35. The first
[packaged preview](docs/RELEASING.md) for Windows PowerShell, npm and Cargo
is planned after it passes acceptance.

Full detail: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Decisions: [docs/adr](docs/adr).

## Project memory and context philosophy

Recall distinguishes *what was said* from *what was verified*. Requirements, decisions, exceptions and their evidence are meant to be stored as scoped records with time and source references, so a superseded rule can be detected and invalidated instead of quietly reused. A completion is only reported when independent checks pass on the exact snapshot that was reviewed - never because a model reported success.

Long context matters here because the useful decision history of a real project does not fit a prompt by hand: reconstructing which rules still apply is exactly what a long-context model can do well, while the host does the deterministic bookkeeping.

## SubQ integration

Recall is built for the [SubQ Contextmaxxing Competition](https://subq.ai/contextmax), and continues beyond it.

- **Savant 1.4** does the long-context work at runtime: it reads eligible decision history and source evidence to reconstruct which rules apply to a change, citing the spans it used. Structured output and native tool calls are validated locally; malformed, truncated or stale decisions are rejected. In the terminal it can also drive the read-only project agent loop when the owner authorizes sending selected excerpts.
- **Snap 1.3** is planned as a bounded routing assistant through the Decisions API, initially in shadow mode. It never authorizes actions. It is not integrated in the engine today.
- **The host** performs all deterministic work: arithmetic, lookups, checksums, policy, process control, verification and grading.

No large-context workload, benchmark number or competition result is claimed here - none has been measured and published in this repository.

## Privacy and security

- Conversation history is local (SQLite on this machine) and can be turned off; session-only mode keeps it in memory.
- No analytics, telemetry or training data collection. Nothing is sent anywhere except the model provider you configured, and only conversation text.
- Project tools stay local: they read files only after explicit trust, never write, and their output is never added to conversation history or sent to a provider. Credential stores, environment files, private keys and internal research material are excluded even when named directly.
- Project content reaches a provider only after a separate approval (once or for the session), and only the selected excerpts and workspace-relative paths the tools returned. Revoking consent stops a running agent before its next transfer. Exclusion is name- and scope-based; it cannot recognize every possible secret.
- Outgoing text is checked once more by one engine-owned policy shared by every transport and by local history: well-known credential shapes (provider key prefixes, private-key blocks, bearer tokens, assigned credential values) are refused before anything is sent or saved, with a warning that names only the category. Short examples, placeholders and ordinary source text are accepted. This is pattern-based detection, not proof: a passphrase or an unusual secret shape can still get through, so review what you paste.
- File writes are a further, per-patch step: the agent can only propose, the exact diff is shown, and a patch is written only after the owner approves it and the engine re-checks the workspace, path, exclusions and base digest. Nothing is written before that, and a later failure rolls back earlier writes of the same proposal.
- Credentials live in the OS store or the session; they are never written to history or output.
- Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Roadmap

The project advances in small, verified milestones: the offline foundations and evidence pipeline, the Savant boundary, the terminal workspace with sessions and preferences, then real project tools, compiler-verified edits, memory and recovery, sandboxing, skills and MCP, routing, and the desktop client.

The milestone table and platform support matrix are in [docs/ROADMAP.md](docs/ROADMAP.md). Progress between sessions is recorded in [PROGRESS.md](PROGRESS.md).

## Development and testing

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo run --locked --bin recall -- demo
```

CI runs the same checks on Windows, Ubuntu and macOS, plus a Markdown link check. The first build downloads crates; the demo and tests stay fully offline.

See [CONTRIBUTING.md](CONTRIBUTING.md) for branch, commit and review expectations.

## Contributing

Issues and focused pull requests are welcome. Every pull request is reviewed and merged by the maintainer; nothing is auto-merged.

## License

[MIT](LICENSE) © 2026 Khubaib Nazeer.

## Acknowledgements

Built on [Ratatui](https://ratatui.rs) and [Crossterm](https://github.com/crossterm-rs/crossterm) for the terminal, [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) and [syntect](https://github.com/trishume/syntect) for Markdown and highlighting, [rusqlite](https://github.com/rusqlite/rusqlite) for local history, [Tokio](https://tokio.rs) and [reqwest](https://github.com/seanmonstar/reqwest) for transport, [arboard](https://github.com/1Password/arboard) for the clipboard and [keyring](https://github.com/hwchen/keyring-rs) for OS credential storage. Thanks to the SubQ team for the API and the Contextmaxxing Competition.
