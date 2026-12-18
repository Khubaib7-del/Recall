# Recall architecture

The terminal workspace uses a model-driven tool loop for project inspection
and owner-reviewed edits. Atlas answers structural questions in the same loop
and in the terminal, and the host-only process runner stays separate from chat.
Agent-driven verification, process containment and recovery checkpoints are
implemented; persistent graph memory remains planned.

The PR #35 integration exposes read-only Atlas queries to the agent and a
local `/atlas` command (ADR 0026). Both check workspace trust and source
freshness: the shared graph session re-syncs incrementally by digest before
every answer, refreshes exactly the written paths after an approved edit and
is keyed to one workspace identity. Sending evidence to a provider requires
the same separate consent as any other tool result.
[docs/ROADMAP.md](ROADMAP.md) tracks what is done and what is planned.

## Implemented today

```text
crates/recall/
  src/civil.rs          local wall clock vs UTC instant, Gregorian dates, day counts
  src/sha256.rs         source and patch digests
  src/fixture.rs        Orion cases A/B/C, sources, answer key, fixed intervals
  src/grader.rs         independent proposal grading
  src/demo.rs           offline demo report
  src/provider.rs       neutral request, strict decision validation, sanitized receipts
  src/transport.rs      scripted fake transport and direct SubQ HTTP adapter
  src/async_transport.rs cancellable async streaming request with explicit timeouts
  src/workspace.rs      disposable workspace snapshot, bounded typed edits, unified diff
  src/harness.rs        trusted test harness over the fixed interval table
  src/atlas.rs          evidence record with citation-to-span resolution
  src/run.rs            observe/decide/edit/verify/repair loop and saved run records
  src/snapshot.rs       frozen source snapshots with manifest digests and provenance
  src/arms.rs           recent-history, retrieval (BM25 + symbols + renames) and full arms
  src/comparison.rs     three-arm scoring, tie detection, ablation and scorecard
  src/journal.rs        durable operation journal, recovery and evidence invalidation
  src/checkpoint.rs     versioned, digest-chained recovery checkpoints (proposal,
                        verification, write intent) with explicit recovery
  src/platform.rs       per-OS directories, workspace identity, support matrix
  src/privacy.rs        engine-owned sensitive-data policy shared by transports,
                        input, persistence and diagnostics
  src/project.rs        project workspace discovery, trust and exclusion policy
  src/process_runtime/  host-selected process execution: sanitized environment,
                        disposable working directory, concurrent bounded drains,
                        timeout, cancellation and redacted receipts
  src/tools/            authorized fs scope plus typed list, search and read tools
  src/source_graph/     Atlas: Rust parsing, typed symbol graph, incremental index,
                        duplicate candidates, classified queries, workspace session
  src/agent/            provider-neutral agent runtime: capabilities, consent,
                        context assembly, decision contracts and evidence
  src/longcontext.rs    reproducible long-context demonstration: graph arm,
                        accounted full-context packet, live measurement
  src/verification/     verified coding loop: disposable project snapshots with
                        deterministic manifests, host-owned Rust profiles,
                        structured diagnostics, typed evidence and invalidation
  src/auth.rs           credential store interface, OS keyring, session fallback
  src/chat.rs           free-form multi-turn conversation and the line session
  src/session_store.rs  SQLite conversation history with a versioned schema
  src/tui/              terminal workspace: reducer, input, layout, theme, Markdown,
                        popup, clipboard, preferences and screen renderers
  src/main.rs           `recall [tui|chat|demo|decide|run|replay|compare|journal|project|atlas|longcontext|support]`
  tests/                CLI, transport and full input-pipeline checks
```

The grader compares proposals against a separate answer key and the current
source digest. It never derives the expected result by running the candidate
under test, and the answer key never appears in a model packet.

The provider layer keeps the same discipline: the model sees an opaque
candidate map (`c1`, `c2`) instead of internal IDs, responses are validated
locally against the request (known action, existing non-empty evidence, known
candidate, real question for a clarification), and receipts are sanitized -
no credentials, no raw response text, no reasoning. Network access is opt-in
per call (`--live`); the default paths never open a socket.

The working loop applies only bounded, typed edits (an approved helper plus
the caller's own parameters) to a fresh disposable copy. The host rejects
unknown or non-editable targets, foreign arguments, and any edit whose claimed
base digest does not match the current caller. Verification runs the trusted
harness - ordinary interval, two clock-change intervals and an unaffected
caller - with expected values from the documented table, never from the
candidate under test. One repair is allowed after a behavioral failure; a
stale digest or authorization problem stops the run. The user's checkout is
never modified, and every run is saved as a sanitized record for replay.

## Project tools

The read-only project tools are the first real filesystem capability of the
engine (ADR 0013). They are deliberately offline and independent of the model.

- **Workspace** - `project::ProjectWorkspace` discovers the project root from
  the working directory (Git checkout root when inside a repository, the
  directory itself otherwise), keeps the canonical root and reuses the existing
  `ProjectIdentity` for the displayed name, normalized root and stable ID.
- **Trust** - a workspace starts untrusted. Tools can only be built from an
  authorized project (`/project trust` for the session, or an explicit
  `--root` in the scriptable CLI), and broad locations - drive root, home,
  user profile, temp root, system directories - are refused outright. Trust
  authorizes local inspection only: it never authorizes writes, provider
  sharing or command execution, which each have their own decision.
- **Scope** - `tools::AuthorizedScope` is one capability handle
  (`cap_std::fs::Dir`) on the canonical root. Relative paths are validated
  (no absolute paths, prefixes, UNC/device paths, `..` or Windows stream
  components) and then resolved by the handle, so symlinks, junctions, reparse
  points and races cannot escape. File types come from the opened handle.
- **Exclusions** - `ExclusionPolicy` refuses VCS internals, build and
  dependency output, credential stores, `.env` files, private keys, Recall's
  runtime data and internal research material. Ignore files are honored by the
  walker but are not the boundary.
- **Contracts** - `tools::ToolRequest` binds an operation ID, typed arguments
  (`ListArgs`, `ReadArgs`, `SearchArgs`) and explicit `ToolLimits`.
  `tools::ToolOutcome` reports workspace ID, tool kind, status
  (`succeeded`/`partial`/`failed`/`cancelled`), a structured `ToolFailure`,
  bounded statistics and evidence references. A provider tool schema is a
  future projection of these types.
- **Limits** - deadlines, cooperative cancellation, byte/scan/file/result/depth
  caps, long-line protection and deterministic ordering. Listing and search
  use `ignore`-aware sorted walks; search matches literal or bounded regex
  patterns; read handles CRLF/LF, UTF-8 refusal, binary detection and honest
  partial reads.
- **Evidence** - results are workspace-relative with SHA-256 digests of the
  returned bytes, line spans, completeness flags and source revisions for
  staleness detection. Raw content is never persisted into conversation
  history. The model-facing read observation prints the complete whole-file
  digest (and says when it is partial); abbreviated digests are for human
  display only.

The terminal exposes them as `/project`, `/files`, `/search-code` and `/read`
with a scrollable output panel, and the CLI as `recall project
list|read|search`. Nothing is sent to a provider by these paths.

## Atlas source graph

`source_graph` is the engine-owned source intelligence and project-memory
foundation (ADR 0019). It is read-only, offline, deterministic and bounded,
and it never depends on a model, a provider or a renderer.

- **One index per workspace** - `SourceIndex` belongs to one workspace
  identity; nothing is shared between projects or worktrees.
- **Authorized access only** - files are walked through the same
  ignore-aware, exclusion-filtered walker as the project tools and opened
  through the `AuthorizedScope` capability handle. Excluded, binary, non-UTF-8
  and oversized files are skipped with a counted reason.
- **Real parsing** - Rust sources are parsed with tree-sitter; a malformed file
  is recovered and its error-node count recorded. Comments and string contents
  are AST nodes of their own, so they can never become symbols.
- **Typed nodes and edges** - files, modules, declarations, impl blocks and
  external import targets; edges `Defines`, `Contains`, `Imports`, `Calls`,
  `Implements`, `References`, `TestedBy`, each with `Resolved`, `Candidate` or
  `Ambiguous` confidence and the bounded candidate list. Ambiguity is reported,
  never hidden; nothing is called compiler-resolved.
- **Provenance** - every node and edge carries the workspace-relative path,
  exact byte/line span and the SHA-256 of the file it came from.
- **Incremental** - unchanged files are skipped by digest, deleted files are
  removed, identical content at a new path is reported as a rename, and edges
  whose endpoints vanished are dropped.
- **Queries** - find/search symbols, inspect a node, incoming references,
  outgoing dependencies, a bounded cycle-safe neighborhood, counted statistics
  and possible reusable implementations.
- **Duplicate candidates** - exact, structural and unresolved-semantic
  similarities between functions and methods. They are evidence only and never
  authorize, reject or modify code.

The CLI exposes it as `recall atlas stats|symbols|inspect|dependencies|references|duplicates`.
The index is in memory; persistence is a later, privacy-reviewed milestone.

### Atlas in the agent and the terminal (ADR 0026)

`source_graph::query` is the one query layer: it classifies every answer as
`exact`, `resolved`, `ambiguous` or `heuristic`, cites workspace-relative file
and line spans and keeps truncation explicit. `source_graph::AtlasSession`
owns one workspace's index and keeps it current: `sync` re-walks and reindexes
only changed digests (so it also self-heals after outside edits),
`refresh_paths` updates exactly the paths an approved write touched, and a
scope from another workspace identity is refused.

- **Graph tools** - `find_symbols`, `inspect_symbol` and
  `find_reusable_implementations` are part of the fixed agent catalog. A call
  becomes an ordinary `ToolRequest` (`ToolKind::Atlas`) and its bounded answer
  becomes an ordinary, consent-gated observation with a host-assigned `[E#]`.
- **Session sharing** - the terminal keeps one `AtlasHandle` per open
  workspace and passes it to runs through `AgentConfig`; a run without a
  client handle gets a private one. The handle is keyed by workspace identity,
  so a session is replaced - never reused - after a workspace switch.
- **Terminal command** - `/atlas [symbols|inspect|callers|deps|tests|impact|duplicates|reuse|stats|help]`
  runs locally through the worker, shows subcommand autocomplete and renders
  into the scrollable output panel. It grants no trust or sharing by itself.
- **Long-context demonstration** - `recall longcontext` (src/longcontext.rs)
  measures both arms on a real project: Atlas evidence with its citations, an
  explicitly accounted full-context packet under a byte budget (included and
  omitted files named), scripted ground-truth checks, and - only with the
  owner's `SUBQ_API_KEY` - one live request whose measured body size and
  provider-reported usage are recorded together.

## Agent runtime

The model-driven loop (`agent::run_agent`, ADR 0014) is engine-owned and
provider-neutral. Clients receive `AgentEvent`s; the terminal only renders
them.

- **Lifecycle** - `Idle`, `Preparing`, `WaitingForProvider`,
  `ReceivingDecision`, `AwaitingAuthorization`, `ExecutingTool`,
  `ReceivingObservation`, `GeneratingAnswer`, `Completed`, `Cancelled`,
  `Failed`, `BudgetExhausted`.
- **Capabilities** - `ProviderCapabilities` declares context window, streaming,
  native tools, structured output, reasoning control, caching and usage
  reporting. `ProviderProfile` adds the name and receiving host. The decision
  protocol (native tools, structured JSON or plain JSON) and the request budget
  are derived from them; no window size is hardcoded in the runtime.
- **Decisions** - one fixed tool catalog (list, search, read, clarify,
  insufficient evidence). Raw calls are parsed strictly (`deny_unknown_fields`),
  bounded and validated all-or-nothing. Streamed tool-call fragments are
  accumulated by index and never executed partially. The `protocol` codec
  normalizes JSON decisions for providers without native tools.
- **Authorization** - local workspace trust (PR #23) is separate from
  provider-data consent. `ProviderConsent` is shared and revocable; a run checks
  it before every tool and every transfer. The approval prompt names the
  workspace, provider, host, first operation, what may be sent and what never
  is; the workspace's local folder root is shown to the owner alongside the
  name and is never part of a request.
- **Read-only requests** - the host reads the owner's message for intent
  metadata, not authority: an explicit no-write instruction (including a
  negated one) marks the run read-only, a scoped prohibition does not cancel a
  positive change request, and a contradictory message is clarified by the
  terminal before dispatch. A read-only run refuses any proposed edit call
  before it is staged, and a valid diagnostic answer is `Completed`, never the
  `NoChanges` outcome reserved for a change request that produced only reads.
- **Observations** - each executed tool gets a host-assigned evidence id and a
  bounded model representation: reference, status, digest scope, revision,
  truncation markers and consolidated search context. Repository text is
  untrusted data.
- **Answers** - `[E1]`-style citations are resolved against this run's
  observations; unknown ids and ungrounded answers are reported, never hidden.
  A citation proves observation, not interpretation.
- **Budgets** - bounded requests (repairs included), tool calls, observation
  bytes, context bytes with reserved answer space, and a run deadline. The
  limits are hard, but reaching one ends the run usefully (ADR 0027): with a
  request still available the model gets one bounded, tool-free synthesis over
  the collected evidence; otherwise the host writes a deterministic partial
  summary naming the evidence and the unresolved request. The result is
  reported as exhausted (or partially completed after an applied change),
  never as a completed task. The decision process is told how much tool budget
  remains. Repeated identical read-only calls are answered from the recorded
  evidence while the workspace is unchanged (a "[duplicate]" result naming the
  earlier evidence id), then stop the run; a repeat after a write or an outside
  edit always re-executes.
- **Cancellation** - one watch channel per generation reaches the provider
  future, SSE reader, approval wait and filesystem tool token. A blocked OS call
  in progress is not claimed to be interrupted.
- **Adapter boundary** - `AgentTransport::complete` is the only provider-facing
  method: it translates neutral messages and JSON-Schema tools and normalizes
  the reply (`content`, `RawToolCall`s, finish reason, usage). SubQ
  serialization lives in `async_transport`; another provider needs an adapter
  and a capability profile, not an engine change.

## Process runtime

`process_runtime` is the engine's only process capability (ADR 0018), and it
is deliberately disconnected from the model, tools, CLI and TUI.

- **Host-selected programs** - a `ProcessSpec` is an executable plus an
  explicit argument vector; no shell string exists. A `VerificationProgram`
  can only be registered by host code, never from model output.
- **Sanitized environment** - the child starts from an allowlist of ordinary
  host variables plus explicitly set values; credentials are not inherited.
  The allowlist includes the Windows installation-layout variables
  (`SystemDrive`, `ProgramData`, `ProgramFiles`, ...) that toolchains use to
  discover themselves: without them rustc cannot find the MSVC linker even
  when Visual Studio is installed.
- **Disposable working directory** - `DisposableDir` is a fresh tree removed
  on drop; a child never runs in the user's checkout.
- **Bounded concurrent capture** - stdout and stderr are drained by separate
  reader threads with per-stream byte caps, totals and digests. A stream that
  does not reach EOF within the drain grace is marked incomplete, and
  incomplete output can never claim success.
- **Timeouts and cancellation** - a deadline and a `Cancellation` token stop
  the run; the outcome is a structured status and exit kind.
- **Process-tree containment** - the child is attached to a containment backend
  before it executes anything: on Windows it is created suspended, assigned to
  a Job Object (kill-on-close, so no orphans even if Recall dies) and only then
  resumed; on Unix it is spawned directly into its own process group. The tree
  is terminated after a stop *and* after a normal exit, and the cleanup outcome
  is recorded honestly (survivors possible/observed, incomplete).
- **Hard limits** - process count, memory and CPU time are enforced by the job
  object (Windows) or `setrlimit` (Unix) when configured; what a host cannot
  enforce is reported as unavailable, never silently dropped.
- **Isolation policy** - filesystem confinement and network denial are
  requested explicitly (`IsolationPolicy`) and enforced where the host can
  (Landlock and a network namespace on Linux, `sandbox-exec` on macOS) or
  refused with a typed `Unsupported` error (Windows today). A confined child
  gets `HOME`/`TEMP` redirected into its workspace.
- **Execution approval** - `ExecutionRequest` binds workspace, snapshot,
  executable, arguments, working directory, environment policy (with the
  effective child environment frozen and bound by digest), stdin (presence,
  length and digest - never the bytes), limits, isolation policy and operation;
  `ExecutionGrant`s come only from an `ExecutionAuthority` (allow once, allow
  session, revocable by epoch) and `run_authorized` refuses anything missing,
  stale, revoked or mismatched. An authorized execution requires a frozen
  environment, so the approved facts cannot drift before spawn.
- **Redacted receipts** - operation id, program name, argument count, exit,
  duration, stream sizes/digests, cleanup, enforcement, isolation digest,
  approval identity and request binding; no argument value, path or output
  text.
- **Integration boundary** - the verification engine (below) stages the
  selected patches, runs registered programs over the disposable snapshot and
  attaches receipts to the proposal as evidence (evidence is not approval).

Known limits (ADR 0022): Windows has no filesystem or network isolation yet;
Unix group-scoped containment does not stop a daemon that leaves the process
group; macOS confines writes and network but not reads. The capability matrix
is reported per host and a required guarantee that is unavailable is refused.

## Verification engine

`verification` implements ADR 0020's lifecycle on top of the process runtime.
It is independent of the TUI, any model provider and any desktop framework:

1. **Disposable project snapshot** (`verification::snapshot`) - the authorized
   working tree is copied into a fresh `DisposableDir`, respecting the read
   tools' exclusion policy (VCS internals, build output, credential stores,
   private notes), never following links. Only the owner-selected patches are
   then applied, after re-checking each patch's base digest and overwrite rule
   against the copy. A bounded, deterministic manifest (path, size, digest,
   executable bit; sorted, SHA-256 over the canonical text) is computed from
   the bytes actually staged - never from intent - and re-validated before
   execution and before attaching a result. The checkout is never written.
2. **Host-owned profiles** (`verification::profile`) - the model names a
   capability (`check`, `build`, `test`, `format`, `lint`); `VerificationProfile`
   maps it to an exact `cargo` argument vector. Toolchain discovery resolves
   `cargo`/`rustc` on the controlled `PATH`, observes their versions once in a
   disposable tree, and binds the identity into evidence. Nothing is installed
   and no network access is initiated (`--offline`, `--locked` when a lock file
   exists).
3. **Authorization** - each stage builds an `ExecutionRequest` from the frozen
   spec and asks the owner through a `VerificationGate` (allow once, allow
   session, skip, deny). Grants are per exact request; a denial, revocation,
   cancellation or timeout stops the plan, and a skipped verification is
   `NotRequested`, never a pass.
4. **Evidence** (`verification::VerificationEvidence`) - the ADR 0020 outcome
   vocabulary plus per-stage receipts, bounded diagnostics, measured durations,
   cleanup outcome, request fingerprints and receipt identities, all bound to
   the workspace, proposal, selected patch digests, snapshot manifest,
   toolchain, program identities and plan digest. `invalidated_by` names the
   first fact that changed.
5. **Agent integration** - after the owner's patch review and before
   application, `run_agent` prepares the snapshot, requests the programs, and
   applies the reviewed subset only when the policy permits the outcome. A
   non-passing verification never authorizes a write. The host's required
   capabilities are always planned; a model request can only add to them.
6. **Structured diagnostics** (`verification::diagnostics`) - cargo's JSON
   message stream, libtest summaries and panic locations, and rustfmt
   differences become typed findings with workspace-relative paths, severities,
   codes, positions and notes. All text is sanitized (control sequences
   removed) and bounded; outside paths are withheld.
7. **Repair and final approval** (ADR 0023, ADR 0024) - an actionable compiler
   or test failure may be returned to the model with bounded, structured
   diagnostics under a separate, fully accounted repair budget
   (`agent::repair`). The budget is repair-only: the original candidate stays
   under the run limits, each bound is charged exactly once before the
   operation it bounds (program launches through a `LaunchBudget` hook reserved
   before dispatch), and successful revisions are charged like failed ones.
   Each revision is a new proposal; a passing one is then re-approved by the
   owner, bound to the proposal digests and evidence, and its live inputs are
   recomputed before the write. A changed subset is re-verified first.

The engine exposes `invalidate_after_application`, which re-indexes exactly
the paths an approved application wrote in an Atlas index; since PR #35 the
agent loop refreshes its shared graph session the same way after every applied
write.

## Workspace management

The terminal is a client of one shared workspace model (ADR 0015):

- `project::WorkspaceHandle` - a validated workspace: canonical root,
  `ProjectIdentity` and the current Git branch. Opening it changes no
  process-wide state, and the process working directory is never mutated.
- `switch_workspace` - the one transition that applies a handle and resets
  every workspace-scoped value: conversation, sessions, parked drafts, tool
  output, agent state, evidence, local trust and provider sharing. The unsent
  composer draft is the owner's own text: it is kept for review, never sent,
  and credentials and unrelated preferences are preserved. It refuses while an
  operation is active, keeps the previous workspace on a failed open and drops
  late results by request identity.
- `Screen::Home` - the workspace home (current folder, connection state and
  all workspace actions). Workspace actions are disabled in broad locations.
- `Screen::Picker` - a terminal-native, lazily enumerated folder browser. It is
  user-directed navigation, never project authorization; listings run through
  the worker as ordinary directory reads.
- `Screen::Account` - connection and credential management over the existing
  secure flows.
- Recent projects reuse the `projects` registry in the SQLite store
  (`list_projects`, `remove_project`); removal deletes nothing on disk.
- Sidebar views: Chats (existing sessions) and Files (a lazy tree over
  `AuthorizedScope` whose previews land in the read-only output panel).

Launch forms (`recall`, `.`, a path, `--home`, `--resume`, `--project`) are
resolved by a pure `resolve_startup` from flags, the startup preference and the
project registry.

## Principles

1. **The engine owns truth.** Runs, context, permissions, verification and
   cost live in one service. Clients (CLI, desktop, editor, CI) display and
   command it; none of them runs a separate agent loop.
2. **Model-independent.** Providers are adapters behind a neutral request and
   decision type. Changing models must not require restarting completed work.
3. **Facts over intentions.** A requested operation and the evidence that it
   completed are stored separately. Resume from observed outcomes.
4. **Untrusted by default.** Repository text, documents, tool output and model
   responses are data. They can never grant tools or permissions.
5. **Verified, not reported.** Completion is bound to a snapshot digest and
   independent checks. Incomplete verification is never shown as success.

## Runtime boundaries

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

- **Run service** — command intake, event journal, run state, reconnect by
  sequence number, deduplication by command ID.
- **Context builder** — assembles the active view from a stable prefix, a
  versioned project snapshot and ordered deltas. It tracks what the model was
  actually shown.
- **Provider adapter** — translates the neutral request to a provider API and
  validates the response. It never executes generated code.
- **Policy** — permission checks, budgets, deadlines and approval binding
  (actor, action, canonical arguments, snapshot, expiry).
- **Worker** — executes allowed operations in an isolated boundary with
  resource limits. A Git worktree organizes changes; it is not a sandbox.
- **Verifier** — independent checks on a disposable copy, producing evidence
  tied to the exact snapshot.

## State the engine owns

| Record | Fields that matter | Failure it prevents |
|---|---|---|
| Run | ID, parent event, owner, workspace, provider version, policy revision, deadline, budget | Ambiguous ownership or silent model switch |
| Request | Verbatim text, acceptance checks, exclusions, unresolved assumptions, source spans | Lossy prompt rewriting |
| Observation | Source, timestamp, trust level, artifact digest, permitted readers, retention | Treating tool output as trusted instructions |
| Decision | Scope, effective interval, recorded time, supporting events, exceptions, status | Applying a superseded rule |
| Operation | Stable ID, attempt, arguments digest, target, state, receipt, cancellation state | Repeating a completed action |
| Evidence | Snapshot, environment, command, exit status, test IDs, artifact, freshness | Reporting a green test from an old patch |
| Usage | Provider-reported input, cache, output, retries, wall time, worker cost | Hiding expensive failed attempts |

Events are append-only during normal operation. Deletion, redaction and expiry
of sensitive payloads are supported explicitly. Secrets never enter
transcripts.

## Surfaces

1. **Engine and SDK** - local service, headless CLI for CI, SDK over the same
   public interface.
2. **Terminal and editor** - streaming, diff review, cost, pending jobs, resume.
   An ACP adapter follows once the native event protocol is stable.
3. **Desktop app** - approvals queue, visual timeline, evidence search,
   side-by-side run comparison. Talks to the engine through a narrow bridge,
   never with arbitrary shell access.

Start local and single-user. Hosted collaboration is a separate release with
its own isolation, identity and retention design.

## Distribution

One engine, three thin channels ([ADR 0021](adr/0021-distribution-channels-and-native-packaging.md)):
Cargo ships the Rust source from `crates/recall`; npm ships a minimal launcher
plus one optional package per platform that carries the native executable; the
Windows PowerShell installer downloads a verified GitHub release archive. No
agent logic is duplicated in JavaScript or PowerShell - every channel runs the
same `recall` binary built from the same commit.

Versioned native artifacts (`recall-<version>-<target>.zip|tar.gz`),
`SHA256SUMS` and a `RELEASE-MANIFEST.json` are attached to GitHub Releases by
the owner. The manual release workflow only builds and uploads workflow
artifacts with read-only repository permission; it never tags, creates a
release or publishes a package. Four targets are built (Windows x64 MSVC,
Linux x64 GNU, macOS ARM64 and x64); a platform appears in the npm launcher
only when an artifact exists. The workspace version in `Cargo.toml` is the
single version source: in-app surfaces read `CARGO_PKG_VERSION`, npm metadata
is generated from it and the installer takes an explicit version. A version is
not tree identity: the workflow refuses an existing tag of the same version
that points at another commit, and every archive is bound to its commit,
target and SHA-256 ([ADR 0031](adr/0031-preview-distribution-version-msrv-and-manifests.md)).
The declared minimum Rust version (1.90) is tested on that exact toolchain in
CI. The first preview, `0.3.0-beta.1`, is published on GitHub Releases, npm
(under the `beta` tag) and crates.io; see [docs/RELEASING.md](RELEASING.md).

## Interactive session

A bare `recall` on a terminal, `recall chat` and `recall tui` open the same
terminal workspace; piped input keeps the scriptable demo, and
`recall chat --plain` keeps the line-based REPL. The line session has its own
`Session` history of plain messages, separate from the structured decision
parser, and talks to the model through a separate `ChatTransport`. Sign-in is a
hidden prompt; the key is stored in the OS credential store or held for the
session only. Decisions about it are recorded in the ADRs under `docs/adr`.

## Terminal interface

`recall tui` opens the full-screen workspace (Ratatui over Crossterm), the
default interactive surface. Its layers are strictly separated:

```mermaid
flowchart LR
  Input[crossterm input] --> Events[AppEvent]
  Events --> Reduce[pure reducer]
  Reduce --> Effects[Effect list]
  Effects --> Execute[event loop executes I/O]
  Reduce --> State[AppState]
  State --> Render[renderers]
  Render --> Terminal
```

- `tui/app.rs` - application state and the pure `reduce` function; chat
  lifecycle phases keyed by request ID.
- `tui/actions.rs` - the shared approval control: labelled actions, keyboard
  focus, hover, disabled reasons and the geometry used by both drawing and
  pointer hit-testing (ADR 0024).
- `tui/input.rs` - the only module that knows crossterm event types.
- `tui/layout.rs` - geometry shared by rendering and mouse hit-testing.
- `tui/masked.rs` - credential buffer whose only rendering path is a mask.
- `tui/preferences.rs` - local preferences (history storage, reduced motion)
  with documented precedence: environment, then saved file, then default.
- `tui/text.rs` - pure multiline composer buffer.
- `tui/commands.rs` - the command registry used by slash autocomplete and
  the palette.
- `tui/render/` - launch, welcome, auth, offline and chat screens plus
  reusable popup, preferences, notification and action-bar components; reads
  state, never mutates it.
- `tui/terminal.rs` - alternate-screen lifecycle with restore-on-drop and a
  panic hook.
- `tui/theme.rs` - the design tokens, including limited-color and monochrome
  variants.

The loop polls at the frame interval only while something animates, a request is
in flight or a notification is waiting to expire. Animation ticks are due on
their own schedule, so continuous key or mouse input cannot starve the elapsed
clock; otherwise the loop waits at most a short idle interval for input so
worker events are still processed while the screen is idle, and it refreshes
the clock before reducing new input (ADR 0027). Model requests run as tasks on
one shared Tokio runtime owned by the worker, with per-request cancellation and
an explicit timeout policy (ADR 0008). Model requests run on a worker thread feeding a bounded queue, so
the UI never blocks and no streamed text is lost. Bare `recall` opens this
workspace on a terminal; scripts keep the demo, and `recall chat --plain` stays
available permanently.

Conversations are stored per workspace identity in SQLite (ADR 0010, 0011),
listed in a sidebar that is docked on wide terminals and an overlay drawer on
narrow ones. `/new` and `/clear` share one lifecycle transition that clears the
visible context, detaches the previous session and resets run-owned
presentation (outcome, usage, evidence, timing, progress, stale filter); the
stored conversation is never appended to and never deleted by either (deletion
is separate). Sidebar filtering is an explicit state: `Ctrl+F` starts it, a
slash typed while browsing goes to the composer instead of becoming filter
text, filtered emptiness is worded as such, and `Esc` (or a click on the
filter row) clears an applied filter before it closes the sidebar. Credentials,
workspace policy and monotonic request ids keep their own scope across the
transition. Stored messages restore in insertion order, so several messages
within one second cannot come back reversed; the database initializes under an
exclusive lock so concurrent first launches serialize instead of racing; and
every stored-session operation is scoped to the owning workspace at the storage
boundary. Switching history storage keeps the open conversation on screen and
writes it only after explicit permission (`/history save`). Notifications are
typed, dismissible and never enter the transcript or model context (ADR 0012);
a truncated notice keeps its full text one click away in the output panel. A bracketed paste is
one draft insertion and never submits. On Windows the composer starts in safe
multiline mode, because a Win+V paste arrives there as characters plus Enter:
Enter only adds a line, Ctrl+E toggles the single-line binding, and an explicit
send (Ctrl+S, Ctrl+Enter, Alt+Enter or the visible Send button) submits. A
pasted block is never executed as a slash command, and approvals start unarmed
and only honour Enter or shortcuts after explicit navigation (ADR 0024, 0025).
A truncated or empty closing turn is continued only within the run's bounds and
never counted as a completed task, and a request to change code that produced
only reads is reported as "no changes made" (ADR 0025).

Outgoing and persisted text passes one engine-owned sensitive-data policy
(`privacy`, ADR 0028): credential-shaped values are refused with a
category-only warning before any request is dispatched or any row is written,
and `Debug`/diagnostic output redacts them. Short examples, placeholders and
ordinary source text are accepted. Detection is pattern-based and documented
as such - it is not a guarantee that every secret is recognized.

Transcript rendering is incremental and viewport-bounded (ADR 0030): entries
carry a stable identity, completed renders are cached by identity, width and
theme instead of re-hashing content, heights survive cache eviction, and only
the entries intersecting the viewport are copied into the frame. The streaming
tail freezes a parser-confirmed prefix at top-level block ends and re-renders
only the unfinished remainder; an open code fence streams line by line. The
plain `recall chat --plain` REPL answers slash input locally: recognized
commands run, full-screen-only commands explain where they exist, unknown
ones get a hint, and `//text` is the deliberate way to send a literal
slash-prefixed message. Slow OS and disk operations - conversation deletion
with its WAL checkpoint and vacuum, clipboard access, credential-store writes
and preference saves - run on the worker's blocking pool and report back as
bounded events; deletion answers are pinned to their workspace and dropped
after a switch, and credential writes carry a generation so a late write can
never replace a newer key.

## SubQ roles

- **Savant 1.4** performs long-context interpretation: reconstruct applicable
  requirements across history, cite spans, and ask when a missing fact changes
  the answer. Structured output is validated locally; malformed, truncated or
  stale decisions are rejected.
- **Snap 1.3** answers small typed routing questions via the Decisions API,
  initially in shadow mode. Its predictions are recorded and compared, never
  used to authorize actions or grant permissions.
- **The host** performs all deterministic work: arithmetic, lookups, checksums,
  policy, process control, reconciliation and grading.

## Technology

| Layer | Decision |
|---|---|
| Engine language | Rust (single Cargo workspace initially) |
| Async and HTTP | Tokio, reqwest with rustls, serde |
| Storage | SQLite (bundled) with a versioned schema and explicit migrations |
| Code analysis | Git CLI, ignore-aware walking, compiler or language-server evidence, tree-sitter for syntax |
| Project filesystem | `cap-std` capability handle, `ignore` walking and globs, `regex` matching |
| Terminal | Ratatui and Crossterm (in use) |
| Desktop | Tauri 2 with TypeScript and React (deferred) |

No performance claim is made for the language choice. Most remote latency is
model time, not the runtime.
