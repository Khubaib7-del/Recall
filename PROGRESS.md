# Progress

Continuity file for development sessions. One entry per session, newest
first. Keep it short: what changed, the evidence, and the next step.

## 2026-12-19 · PR #41: launch documentation and competition README

Branch `docs/launch-and-competition-readme` from verified main `92cfb72` (the PR #40 merge). Documentation only; no engineering change. The owner published `0.3.0-beta.1` on 18 December - GitHub prerelease with the PowerShell installer, npm under the `beta` tag, crates.io - and this PR reconciles the public tree with that fact.

- **README.** Rewritten around the published beta: one banner, the tagline, CI/release/npm/crates.io/Rust/license badges, the approved 60.6 s demonstration video and poster (poster links to the file; no inline playback claimed), verified install commands per channel, quickstart with project selection, account connection and the trust model, the inspect/share/propose/review/verify/repair/apply/recover workflow, Atlas evidence selection with the recorded offline measurements (106 indexed files, 4,421 symbols, 27,718 edges, 74 skipped, 9,016 evidence bytes over 11 files, 3,021,676 full-context bytes at a 4,194,304-byte budget - labelled offline context construction, bytes not tokens), a module-level architecture diagram, the permission/privacy/platform matrix, the roadmap, a Savant development/runtime section with a reproducible offline example and an opt-in live one, and the Subquadratic Contextmaxxing Competition section. Long references are collapsed.
- **Media.** `docs/media/recall-demo.mp4` (60.6 s, 1920x1080, 30 fps, H.264, 1.63 MB) and `docs/media/recall-demo-poster.png` replace the obsolete 72 s workspace still.
- **Reconciliation.** SECURITY, ROADMAP, ARCHITECTURE, RELEASING, the docs index and CONTRIBUTING now state the published channels instead of pending ones. The byte-preservation claim became the actual guarantee (the checkout is not written before the final approval), and the platform notes distinguish CI-tested from manually verified.
- **Limitations kept.** Windows filesystem/network confinement is unavailable (unconfined execution needs an explicit approval), Atlas relationships are syntactic and heuristic, native Unix npm installation is not independently verified, and the binaries are unsigned.
- **Evidence (local, Windows 11):** formatting and strict Clippy clean; 1,086 workspace tests pass; the offline demo runs; every relative Markdown link in the tracked documents resolves.
- **Next:** owner review of the draft PR.

## 2026-12-18 · PR #40: distribution engineering and release candidate

Branch `release/preview-distribution` from verified main `4c0469b` (the 1,085-test baseline was reproduced before any change). Prepares the first three-channel preview for owner-controlled publication; nothing is published and no tag is created.

- **Version (R36-N1).** `0.3.0-beta.1` is set once in `[workspace.package] version`; `Cargo.lock` changed only for the workspace package. Every in-app surface reads `CARGO_PKG_VERSION` (the release executable reports `recall 0.3.0-beta.1`), npm metadata is generated from it and the installer verifies the executable's reported version. The release workflow refuses an existing `v<version>` tag that points at another commit and binds each archive to version, commit, target and SHA-256 in a manifest.
- **MSRV (R36-N3).** Reproduced: the locked graph needs 1.90 (`tree-sitter-language` 0.1.9 via tree-sitter/tree-sitter-rust) and 1.88 (`globset`/`ignore`), and cargo 1.85.1 refuses the lockfile by name. `rust-version` is now 1.90: the workspace checks (all targets) on 1.90.0 and the packaged crate installs and runs on it. CI pins the declared value and tests both instead of trusting the number.
- **npm matrix (R36-N2).** Linux ARM64 is removed from the builder and launcher; release mode requires exactly the four built targets, fixture mode is explicit, and binaries are validated for target name, executable name, embedded version and duplicate bytes. The offline install rehearsal checks exact optional dependencies and a prefix with a space and Unicode.
- **Evidence (local, Windows 11, rustc 1.100.1):** 1,086 workspace tests pass (877 unit, 22 transport, 12 CLI, 37 input pipeline, 33 process, 12 project tools, 24 read-to-edit, 5 real toolchain, 1 recovery restart, 9 render bench, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean; release build; TUI acceptance 5/5; demo and support run; npm launcher/build/matrix tests 17/17; release manifest/tree tests 14/14; npm distribution rehearsal passes; installer rehearsal passes (PowerShell 5.1, every check); `cargo package --list` shows 111 files with no private artifacts, and the unpacked crate installs and runs on stable and on 1.90.
- **Not verified:** PowerShell 7 locally (not installed; hosted CI runs the installer under it), the full four-target release-mode npm build and the release workflow itself (owner dispatch), macOS/Linux native artifacts, code signing/notarization, and the real Windows console paste/clipboard behavior.
- **Next:** owner review of the draft PR, then publication by the owner (tag, GitHub prerelease, npm beta, crates.io).

## 2026-12-18 · PR #39: Windows interaction regressions and integrated acceptance

Branch `fix/windows-interaction-and-acceptance` from verified main `d1b2ddd` (the 1,068-test baseline was reproduced before any change). Inputs: the owner's real Windows terminal acceptance and recording (17 December, reviewed 18 December) plus the independent review list.

- **Read-only intent (R39-1).** The recorded investigation ended with "Do not modify any files" and was reported as NoChanges with a warning and the prompt restored into the composer. `edit_intent` now returns intent metadata - a change-request verb and/or an explicit global no-write constraint - instead of scanning verbs alone: quoted code is masked, negation is scoped per instruction (a "but" starts a new one), a generic object ("any files") is global while a named target is scoped, informational questions are skipped, and a contradictory message is a conflict. The host refuses any edit proposal under a read-only instruction before staging it, and a read-only request answered by evidence is Completed; NoChanges stays for genuine change requests that produced only reads (with its retry restoration). The terminal clarifies a contradictory request before sending; no extra model call is used.
- **New chat and clear (R39-2).** The shared /new, /clear, Ctrl+N and sidebar New chat transition now also resets the last task outcome, per-run usage, evidence, request timing, progress, stream measurements and the notice. Credentials, workspace policy and monotonic request ids keep their scope.
- **Sidebar focus and filtering (R39-3).** `/` while browsing goes to the composer instead of becoming search text (the recording's "/new" filter that hid the conversation); `Ctrl+F` remains search. The filter row shows its state (editing with a cursor, applied with `×`), filtered emptiness says `No results for "…"`, `Esc` clears an applied filter before closing, the `×` row is clickable, and `/new`, `/history` and Ctrl+N clear stale filters, refresh unfiltered and keep the pinned selection. Paste into an active filter or rename field edits that field.
- **Workspace clarity (R39-4).** The home connection row no longer carries the blocked-workspace sentence (clipped in the recording); the neutral "Choose a project folder" prompt and a separate reason row fit at 61x19, and broad-location refusal is unchanged. The sharing prompt now names the local folder root (display only, never transmitted). Truncated notices open in full on click, shortcut hints fit, and an unsent draft survives a workspace switch for review.
- **Atlas wording (R39-5).** A symbol query on a workspace with no indexed source files says so, instead of implying the name was searched for and absent.
- **Integrated acceptance.** A production input → reducer → worker → renderer suite (`src/tui/tests/acceptance.rs`) runs a real Worker and HTTP transport against a scripted local provider over real temporary workspaces and disposable SQLite: read-only investigations on a document-only fixture and a Rust fixture containing `ProviderConsent` (the consent prompt answered through the reducer), slash-command isolation with zero provider dispatches, cancellation with a late-event injection after /new, and rendering at 61x19, 80x24, 100x30 and 140x40 with live resizing during streaming. The full coding journey (create/modify, review, execution authorization, real compiler and tests, bounded repair, final approval, checkpoint recovery, denial, cancellation) is exercised by the engine acceptance and the existing recovery suite; a new test covers reviewed creation plus modification. Baseline reproduction at `d1b2ddd`: the document-fixture, Rust-fixture and slash tests failed there, exactly as recorded; they pass after the fix.
- **Evidence (local, Windows 11, rustc 1.100.1):** 1,085 workspace tests pass (876 unit, 22 transport, 12 CLI, 37 input pipeline, 33 process, 12 project tools, 24 read-to-edit, 5 real toolchain, 1 recovery restart, 9 render bench, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean; release build passes; release render bench within the PR #38 envelope (1,000-message 0.296 ms, streaming Markdown 0.785 ms, resize during streaming 0.555 ms); package contents checked (no private artifacts). The scripted provider is simulation - no live model request and no personal credential were used.
- **Known limitations:** the intent parser is a deterministic English heuristic (documented, fails safe); a single enormous unfinished paragraph still re-renders; the real Windows console (Win+V, clipboard history) remains owner-run.
- **Next:** #40 distribution readiness (version policy, npm platform matrix, MSRV CI), then the deferred durable-jobs milestone.

## 2026-12-17 · PR #38: terminal performance, interaction reliability and visual stabilization

Branch `fix/tui-performance-and-interaction` from verified main `f699d9a` (the 1,039-test baseline was reproduced before any change). ADR 0030 records the rendering and background-operation decisions.

- **Incremental, viewport-bounded rendering (R36-B8).** Entries carry a stable id; renders are keyed by identity, text length, width, theme and completion instead of re-hashing message content every frame, and only entries intersecting the viewport are copied into the frame. Heights survive cache eviction, so scrolling a long conversation never re-renders a message just to learn its size. The streaming tail freezes a parser-confirmed top-level prefix (only across an existing blank line), re-renders just the unfinished remainder and streams an open fence line by line; incomplete tables, lists and fences stay in the unstable remainder until they close. A reference definition disables prefix freezing. Caches are bounded (256 renders / 200,000 lines).
- **Measured (release build, same fixtures, this Windows 11 host):** 1,000-message conversation 149.6 → 0.26 ms per frame; scrolling during generation 9.8 → 0.38 ms; 100-message conversation 1.19 → 0.22 ms; tables/nested lists/Unicode 1.28 → 0.20 ms; resizing during streaming 2.56 → 0.51 ms; 300-session sidebar 0.79 → 0.30 ms. The reproducible fixtures live in `crates/recall/tests/render_bench.rs` and print distributions without asserting hardware-dependent times; deterministic operation-count tests are the regression guard.
- **Background terminal operations (R36-B9).** Conversation deletion (including the WAL checkpoint and VACUUM added in #37), clipboard access, credential-store writes and preference saves run on the worker's blocking pool and answer as bounded events. Deletion answers are pinned to workspace and conversation id and dropped after a switch; credential writes carry a generation so a slower earlier write cannot overwrite a newer key; the session adopts a key immediately and only the OS write waits. The inline path runs the same completion code. A failed write is always reported as not deleted / not saved. Tests inject a shared fake credential store and use a real temporary database.
- **Owner decision time is not execution time (R36-T1).** One shared helper computes the engine allowance (snapshot aged by quiet time, held while an owner prompt is open); the patch-review footer shows the owner's decision time against the review allowance and the engine allowance separately.
- **Plain REPL command isolation (R37-C1).** `/history`, `/new` and unknown slash commands no longer become provider-bound text: recognized commands run locally with argument validation, full-screen-only commands explain where they exist, unknown ones get a hint, and `//text` sends `/text` deliberately. `/demo` runs locally too. Scripted-transport tests assert zero dispatches.
- **New findings.** The sidebar highlight was index-based, so a refresh could silently redirect what Enter opens - selection is now pinned by session id (`replace_sessions`). The folder picker resolved typed relative paths against the process directory, kept `.`/`..` unnormalized and treated a bare `D:` as drive-relative - relative entries now resolve against the browsed folder, paths are normalized lexically and a bare drive means its root.
- **Coverage.** Render loops for chat, home, picker and patch review now also run at 120x35 and 180x50.
- **Evidence (local, Windows 11, rustc 1.100.1):** 1,068 workspace tests pass (860 unit, 22 transport, 12 CLI, 37 input pipeline, 33 process, 12 project tools, 23 read-to-edit, 5 real toolchain, 1 recovery restart, 9 render bench, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean; release build passes; npm launcher tests 5/5; installer rehearsal passes.
- **Known limitations:** one enormous unfinished paragraph is still re-rendered while it grows; a message scrolled back after eviction is re-rendered once; conversation loading and appends stay synchronous (short, ordering-critical) while the unbounded operations moved; the plain REPL cannot distinguish a multi-line paste containing a command line (terminal-host limitation); wide tables clip at the terminal width. Version policy (R36-N1) remains an owner release blocker.
- **Next:** #39 release candidate and distribution (version policy, npm platform matrix, MSRV CI, final acceptance), then the deferred durable-jobs milestone.

## 2026-12-17 · PR #37: privacy, data integrity and CLI correctness

Branch `fix/privacy-integrity-and-cli-correctness` from verified main `0303021` (the 1,000-test baseline was reproduced before any change). Owner scope: stabilize the shipped surface only; no new capability. ADRs 0028 and 0029 record the decisions.

- **Workstream A - credential and data privacy (R36-K2).** One engine-owned policy (`privacy.rs`) replaces the blocking transport's substring list. It recognizes credential *shapes* - provider key prefixes with realistic bodies, PEM private-key blocks with an encoded body, bearer tokens, assigned credential values - and is applied at every boundary that can transmit or persist text: the blocking decision transport, the async chat and agent transports (including provider-bound tool observations), the plain REPL, the terminal composer, the session store and run records. A refused value never reaches the provider or the database; the notice and error name only the category, and `DecisionRequest`/`AgentMessage` `Debug` output is redacted. The old detector flagged ordinary text (`sk-` inside "risk-free", short examples like `sk-test-123`); the new one requires realistic bodies and exempts placeholders/templates, with a self-scan test over this repository's source. Documented as pattern-based, not proof.
- **Workstream B - run records and replay (R36-M4, M5).** `RunRecord::replay` validates the identifier before any filesystem access (one portable path component: no separators, drive letters, ADS, parent components, control characters, reserved device names, leading/trailing dots) and then requires the canonical record to stay inside `runs/`, so a symlinked record cannot escape. A record must be a JSON object whose `run_id` matches. `save` validates too. `compare` and `longcontext` now report a write failure explicitly and print a saved path only after the bytes are on disk; longcontext also refuses to copy credential-shaped project content into its record.
- **Workstream C - truthful CLI (R36-M1, M2, M3).** `run --case A --dry-run` was reproduced writing `runs/offline-A-*.json`. It now prints a preview only - workspace files with digests, the request manifest, the scripted reply count and the request bound - and never calls a transport, runs the harness, changes a workspace or writes a record. `--live` with `--dry-run` or `--offline` is rejected as contradictory instead of last-flag-wins. `demo`, `journal`, `support`, `compare`, `replay`, `--version` and `project`/`atlas` actions reject unexpected arguments. `-h`/`--help` work globally, per command and through `recall help <command>`; `--home` with `--resume` is rejected.
- **Workstream D - sessions and the database (R36-A2, I1-I7).** `/clear` now runs the same detach-and-reset transition as `/new`: the stored conversation is detached (never appended to, never deleted), and conversation state, turn counter, agent state and viewport reset. Messages restore by insertion order (`turn, rowid`), so same-second rows cannot reverse. Schema migrations take an exclusive lock and re-read the version, so concurrent first launches serialize instead of one falling back to session-only; the database waits with a busy timeout. Legacy adoption validates the prefix, escapes `LIKE`, and refuses an ambiguous prefix. The delete confirmation is bound to the target fixed when it opened. Every stored-session operation (load, restore, rename, delete, append, count) is workspace-scoped at the storage boundary. Switching history storage keeps the open transcript, detaches the session and holds writes until `/history save` (explicit permission); nothing is silently discarded or silently persisted. Deletion uses `secure_delete`, a WAL checkpoint/truncate and `VACUUM`, documented as residual-data reduction, not forensic erasure.
- **Evidence (local, Windows):** 1,039 workspace tests pass (840 unit, 22 transport, 12 CLI, 37 input pipeline, 33 process, 12 project tools, 23 read-to-edit, 5 real toolchain, 1 recovery restart, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean; the demo, Atlas and the offline long-context demonstration run.
- **Known limitations:** pattern-based detection cannot recognize arbitrary secrets; a passphrase or an unusual shape can pass. Existing stored content is not retroactively scrubbed. `VACUUM` on deletion costs time proportional to the database size. Legacy adoption still lists by display name. UI-thread SQLite/clipboard/keyring calls (R36-B9), per-frame Markdown re-parsing (R36-B8) and the version policy (R36-N1, owner) remain open for #38/#39.

## 2026-12-16 · PR #36: agent reliability, streaming correctness, budgets and the pre-release audit

Owner decision: pause feature work, stabilize everything shipped through #35, then distribute the CLI through PowerShell, npm and crates.io; durable jobs are deferred, not dropped. Branch `fix/agent-reliability-and-stabilization` from verified main `59d3d43` (the 980-test baseline was reproduced before any change). ADR 0027 records the decisions.

- **Recorded Windows session (observed first, then confirmed in code):**
  - *Ten tool calls, then nothing.* The per-call budget check ended the run with `tool budget (10 calls) reached` even though provider requests remained. Now a spent tool budget (or a request reserve) stops tools, answers every unexecuted call honestly in the conversation, and - when a request remains - makes one bounded tool-free synthesis request over the collected evidence. Without a request left, the host writes a deterministic partial summary of the evidence and the unresolved request. The outcome is `Exhausted` (or `PartiallyCompleted` after an applied change), never `Completed`; provider failures during synthesis fall back to the summary.
  - *A frozen activity line.* Ticks were only applied when no terminal input was pending, so continuous key/mouse activity starved the elapsed clock, and the idle loop blocked in `event::read()` while worker events waited. Ticks are now due on their own schedule, the wait is bounded (`IDLE_POLL` 250 ms) and re-checks the worker channel, and a stale clock is refreshed before input is reduced.
  - *"First response 100.0 s" beside a 63.2 s run.* It was the first internal agent event, not a provider response. The engine-measured first request duration is now reported as "first provider reply"; first displayed text is labelled separately.
  - *E7's failed search had no reason.* Failure lines now carry a bounded reason, and an empty search says "No matches" with searched/skipped counts and next steps.
- **Evidence reuse:** an identical read-only call is answered from its recorded evidence only while the workspace content generation is unchanged and, for reads, the file's length and modification time are unchanged; consent is re-checked first; the repeat gets a `[duplicate]` result naming the earlier evidence id, and a third repeat stops the run. Edits are excluded (the repair precheck owns identical revisions). A repeated read after a write or an outside edit always executes.
- **Streaming and clocks:** SSE framing accepts CRLF (split-safe) and joins multi-line `data:` fields; a stream without a terminal marker is `Truncated`, never a completed answer; the UTF-8 decoder replaces genuinely invalid bytes instead of poisoning the stream. The remaining-time countdown is held while an owner prompt is open (the engine extends the deadline by that wait) and its silence is not called provider slowness.
- **Audit fixes from the #1-35 sweep:** `SubqHttpTransport`'s derived `Debug` printed the API key (now redacted); a detached run's late events could write into a newly opened conversation (runs are bound to a conversation generation); separator mojibake (`Â·`, U+FFFD) in CLI help, the run footer and README; `RECALL-STATUS.md` is now ignored; ADR 0026 corrected where it overstated the CLI's use of the query layer.
- **Audit follow-ups (documented, not fixed here):** version still `0.2.0-alpha.1` past its tag (owner decision; release blocker), `run --dry-run` performs a real run, `/clear` keeps the stored session, deleted sessions remain in SQLite free pages, the async path lacks the blocking path's secret scan, UI-thread SQLite/clipboard/keyring calls, per-frame Markdown re-parsing of the streaming tail, and several P3 items. Assigned to #37 (TUI/interaction), #38 (engine integrity/security) and #39 (release candidate/distribution).
- **Evidence (local, Windows 11, rustc 1.100.1):** 1000 workspace tests pass (806 unit, 22 transport, 7 CLI, 37 input pipeline, 33 process, 12 project tools, 23 read-to-edit, 5 real toolchain, 1 recovery restart, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean; release build passes; installer and npm rehearsals pass; offline demo, Atlas stats and the offline long-context demonstration run. The confined verification test skips with the documented Windows isolation message.
- **Not verified:** a real-terminal recording of the fixes, live Savant runs (no key used), and a live long-context arm.

## 2026-12-16 · PR #35: Atlas in the agent and terminal, workspace home, streaming, long-context demo

- **PR #34 review corrections (each reproduced first by test):**
  - *Missing update target was classified as absence.* `inspect_patch` treated every metadata error as "missing", and reconciliation grouped that with "at base", so a vanished file could prove an interrupted write never happened. `PatchState` now separates confirmed absence (only a NotFound for an expected creation), a missing update target and an unreadable path; only positive evidence counts as "never written". A seeded interrupted update whose target was deleted stays `NeedsReconciliation` and records nothing (`a_missing_update_target_cannot_prove_the_write_never_happened`).
  - *Reconciliation persistence errors were dropped.* `reconcile` ignored a failed transition and silently built receipts with empty digests. It now reports what the durable record actually says after the attempt and appends the persistence error to the note; a stored patch without a digest is an error (`a_reconciliation_that_cannot_be_persisted_says_so`).
  - *Load-sensitive owner review test.* The review wait was measured with `std::time` while the run deadline is tokio time. Both now use one clock, and the tests use paused virtual time: the 400 ms review is advanced deterministically, and the genuine deadline test lets a 5 s provider delay hit a 400 ms deadline. Passing under 8 CPU-burning jobs.
- **Atlas in the agent and terminal (ADR 0026):** `source_graph::query` is the one classified query layer (exact/resolved/ambiguous/heuristic, file and line spans, explicit truncation); `source_graph::AtlasSession` keeps one workspace index current incrementally and refuses another workspace's scope. Three bounded graph tools (`find_symbols`, `inspect_symbol`, `find_reusable_implementations`) join the fixed agent catalog and answer as consent-gated observations; `/atlas` offers the same queries in the terminal with help, subcommand autocomplete, palette entry and a scrollable panel. An approved edit refreshes exactly the written paths in the shared session.
- **Workspace home (measured):** one `WorkspaceHomeLayout` serves drawing, hit-testing and focus. The Silk mark is sized to the width that fits (18 columns at 80x24, 32 at 100x30+) and omitted before any action could be clipped; a broad location focuses Open folder, shows one instruction and keeps connection, settings, help and quit reachable; a project gets `Continue in <name>`.
- **Folder picker:** fixed Open this folder / Cancel buttons with shared geometry, wheel scrolling, a clickable editable path with paste, tail-fitting for long paths and inline errors that keep navigation available. Browsing still grants nothing.
- **Streaming:** the transport emits coalesced `ToolDelta` events for tool-call fragments carrying only index, tool name and argument byte count (never arguments); the activity line uses phase-appropriate wording, rotates only within a known phase, respects reduced motion, keeps cancel visible at 61 columns by dropping lower-value segments, and measures first response, first text and frame latency.
- **Long-context demonstration:** `recall longcontext` runs both arms on a real project - Atlas evidence with citations, an explicitly accounted full-context packet under a byte budget (included and omitted files named), scripted ground-truth checks, and an owner-run `--live` arm that measures the request body and records provider usage. The saved record never contains the packet. On this repository: graph arm 9,016 bytes citing 11 files for `ProviderConsent`; full arm 42 of 103 indexed files at a 1,000,000-byte budget, with 61 named omissions.
- **Evidence (local, Windows 11, rustc 1.100.1):** 980 workspace tests pass (788 unit, 20 transport, 7 CLI, 37 input pipeline, 33 process, 12 project tools, 23 read-to-edit, 5 real toolchain, 1 recovery restart, 33 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean. Rendered workspace home and picker captured at 61x19, 80x24, 100x30 and 140x40 (simulated TestBackend output, not a terminal recording).
- **Not verified:** a real-terminal recording, live Savant runs (no key used), and the live long-context arm. `read_to_edit`'s repair scenarios still run real Cargo.

## 2026-12-15 · PR #34 review follow-up: checkpoint storage failure and user-facing recovery

- **Critical defect (independent QA, reproduced first by test):** with a regular file at the checkpoint directory, the store could not be initialized but the write still happened and the task reported completed. Cause: `CheckpointLog::for_proposal` collapsed an open failure into `None`, which the write path read as intentional history-off. Now checkpoint availability is three explicit states - history off, available, initialization failed - and a failure blocks the write with a note (`unavailable_checkpoint_storage_blocks_the_write_instead_of_allowing_it`). Persistence errors in begin, verification, approval, cancellation and receipt recording are retained; a receipt that cannot be saved after a write is reported as uncertainty and the record stays `applying` so recovery never repeats it. A cancelled write is no longer assumed rolled back: the engine confirms the rollback within a bounded wait or the outcome is recorded as uncertain. History off stays an explicit no-op (`history_off_still_writes_without_a_checkpoint`).
- **User-facing recovery:** `/recover` (registry, autocomplete and palette) opens a workspace-scoped prompt listing this workspace's checkpoints with their last recorded stage and status. Inspect, Resume safely and Dismiss are keyboard- and mouse-operable and unarmed until navigated, so a split paste cannot reconcile anything. Resume never writes to the workspace: it records existing receipts when every approved byte is present, records that the write never took effect when every file is at its base, and refuses a mixed state. History-off sessions are refused up front.
- **Independent-process acceptance (`tests/recovery_restart.rs`):** the test binary re-launches itself as a child process per scenario and the child performs the recovery: interrupted proposal, interrupted verification, interrupted application (twice the same, no repeat), completed application (receipts twice, file bytes intact), corrupted record, unavailable storage, changed workspace, stale source, stale candidate, cancelled operation and history disabled.
- **Transport flake:** re-ran async_transport 5 times under 8 CPU-burning jobs and 5 times isolated: 190 executions all passed; one earlier full-workspace run failed 4 async_transport tests and a later one failed 3 verification tests after 684 s. The exact failing names were not captured and neither reproduces in isolation (verification: 5/5 clean). The load correlation and the passing isolated runs point to scheduler-sensitive tests, not a production path (production uses 120 s/900 s timeouts, never the test policy). Defensively, tests whose subject is content or cancellation now use a generous test policy instead of the 300-400 ms fast policy; the timeout tests keep the strict fast policy, and cancellation bounds dropped from 500 ms to 1500 ms while still proving the cancel returns before the server's 2 s hold. The failure is not claimed as explained.
- **Evidence (local, Windows 11, rustc 1.100.1):** 939 workspace tests pass (755 unit, 19 transport, 7 CLI, 37 input pipeline, 33 process, 11 project tools, 23 read-to-edit, 5 real toolchain, 1 recovery restart, 27 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean.

## 2026-12-15 · PR #34: safe composition, honest outcomes, measured waiting and recovery checkpoints

- **Live recording findings, fixed first:**
  - *Split paste submitted its first line.* Windows terminals deliver Win+V as characters plus Enter. On Windows the composer now starts in safe multiline mode (Enter adds a line), `Ctrl+E` still toggles the single-line binding, and `Ctrl+S`/`Ctrl+Enter` send in either mode independent of Alt+Enter. A clickable `[ Send ]` control sits on the composer border, drawn from the same rectangle the mouse handler hit-tests. A one-line rule keeps pasted `/`-blocks from running as commands, and the sharing approval now starts unarmed like review and verification, so a pasted key stream cannot decide it. README and hints were corrected.
  - *A run that only read files said "task completed".* Closing turns are now classified by finish reason: `length` gets a bounded continuation (at most two, joined text) or `NoProgress`; empty/whitespace replies get one bounded continuation or `NoProgress`; `content_filter` fails with the reason; tool-only turns continue normally. A question containing an imperative change verb whose run produced no edit is the new `NoChanges` outcome ("no changes made"), never `Completed`; ordinary Q&A is unchanged. The terminal warns with next actions, restores the request into an empty composer, and drops empty answer placeholders.
  - *Static waiting and lost elapsed time.* `AgentEvent::Progress` reports the request number, remaining deadline and last actual step. The activity line shows the animated silk mark (static under reduced motion), the measured state, request number, an aged countdown, last progress, a delay notice after ten quiet seconds and `Esc cancels`; failed and cancelled waits keep their measured elapsed time.
- **Recovery checkpoints (`checkpoint.rs`, ADR 0025):** engine-owned, versioned, digest-chained records per proposal (workspace identity and inputs digest, candidate binding, snapshot and evidence digests, exact approved patches, operation identity, approval binding). Every transition is an immutable version; gaps, edits or schema drift are `Corrupt`. Recovery is read-only and idempotent: proposed resumes review, verified re-verifies, changed inputs are `Stale` (approval invalid), an interrupted write `NeedsReconciliation` (never repeated), a completed write returns the same receipts twice. History-off writes nothing; secret-like payloads are refused. The agent records proposal, verification and write intent, and does not write if the intent cannot be persisted.
- **Evidence (local, Windows 11, rustc 1.100.1):** 927 workspace tests pass (746 unit, 19 transport, 7 CLI, 37 input pipeline, 33 process, 11 project tools, 21 read-to-edit, 5 real toolchain, 27 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean.
- **Not verified:** a real-terminal Win+V recording, live Savant runs, and a recovery inbox in the terminal (recovery is an engine API today).
- **Next:** owner review of the draft PR.

## 2026-12-15 · PR #33: coding acceptance, accounted budgets and approval interface

- **PR #32 findings (each reproduced first by a failing integration test through the production `run_agent` path):**
  1. *The repair tool budget was never charged.* `RepairCost::tool_calls` had a limit check but no production charge, so `max_tool_calls = 0` still allowed the revised proposal, its verification and the scripted final application. Every tool execution inside a repair cycle is now charged before it runs.
  2. *Program launches were charged to the wrong side and only on failure.* `charge_revision` charged the **original** candidate's stage receipts when a failure engaged repair, and never charged a successful revision. `RepairLimits` are now documented as repair-only (the original stays under `AgentLimits`); launches are reserved through a `LaunchBudget` hook immediately before dispatch (released on skip, deny or cancel), so successful, failed and changed-subset re-verifications are all counted exactly once.
  3. *Diagnostic bytes and prepared revision patches were recorded but never charged.* Both are now charged before the repair note enters the observation and before a revision is reviewed. Zero, exact and one-over boundaries are covered for tool calls, edits, diagnostics, process launches, requests and wall time.
- **Live recording findings (PR #32 Windows runs):**
  - *Clippy invocation.* Cargo options were appended after the `--` separator (`cargo clippy ... -- -D warnings --message-format=json --locked`), so the lint driver exited 101 with "Unrecognized option: message-format" and the failure was sent to the model as a source compile error. Reproduced locally with the exact vectors; cargo options now always precede the separator, and an invocation error is a typed infrastructure problem that blocks the write without a source repair.
  - *Misleading "unauthorized".* A write blocked by verification reported `ToolFailure::Unauthorized`. It is now a `Refused` failure ("the changes were not applied: verification did not pass").
  - *Review time consumed the run deadline.* A three-minute review exhausted the 180 s run deadline, and the owner's rejection was later shown as a deadline failure. Owner prompts now have a bounded ten-minute allowance, the measured wait is added back to the run deadline (per-stage approvals included, measured on the evidence), the review footer shows the time remaining, and an explicit rejection survives a later timeout (task reported as blocked).
  - *Pending Enter rejected silently.* Enter in the review used to reject every undecided file. It now activates only the focused action and keeps the dialog open while files are pending.
  - *Split paste.* A block delivered as characters plus Enter submitted its first line. Deliberate multiline mode (Ctrl+E: Enter adds a line, Alt+Enter sends) is deterministic and testable.
- **Approval interface (`tui/actions.rs`, ADR 0024):** one shared control for candidate review, final write approval, verification execution, unconfined opt-in and consent. Labelled clickable buttons, keyboard focus, hover, disabled reasons, textual focus markers, wrapping at narrow widths, and pointer geometry shared by drawing and hit-testing. One file: `[Reject] [Verify this change]`, then `[Discard] [Apply verified change]`. Several files: clickable rows, include/exclude per file, `Include all eligible`, `Exclude all`, `Reject all`, live counts and a `Continue` that stays disabled until every choice is explicit with at least one file included. Approvals start unarmed, so a pasted key stream can never decide.
- **Acceptance (documented command: `cargo test --locked -p recall-agent --test read_to_edit`):** the calculator acceptance now also validates the applied bytes independently and reruns the resulting project's own tests; a separate scenario compiles and fails a real assertion, is diagnosed, repaired, re-verified, approved, applied and rerun.
- **Evidence (local, Windows 11, rustc 1.100.1):** 891 workspace tests pass (720 unit, 19 transport, 7 CLI, 28 input pipeline, 33 process, 11 project tools, 20 read-to-edit, 5 real toolchain, 27 Atlas, 18 verification, 3 doc); formatting and strict Clippy clean. `read_to_edit` drives the production loop with real Cargo and scripted providers that parse the real observations.
- **Not verified:** a confined real build on this Windows host (no isolation backend; the confined test skips with a message). The Ubuntu CI job now prints the same evidence uncaptured: Landlock is available there but network namespaces are not permitted, so it skips in 0.03 s - the documented explanation for an earlier "confined build" that finished instantly. Live Savant runs, and a real-terminal paste recording, are also unverified.
- **Known limitations:** Windows still has no filesystem/network isolation; the review allowance is a per-prompt bound, not a global one; split pastes are only fully safe in multiline mode.
- **Next:** PR #34 - checkpoints and recovery.

## 2026-12-15 · PR #32: bounded repair, final approval and live read identity

- **PR #31 findings (each reproduced first by test):**
  1. *One answer for two decisions.* The candidate selection was reused after verification. The write now needs a second, post-verification approval showing the final diff, actual stages and results, bounded diagnostics, attempt history and warnings; it is bound to the proposal digests and evidence inputs, and a changed subset is re-verified before it can be written.
  2. *A narrower request replaced the host's checks.* `VerificationSession` now carries host-required capabilities (`build`, `test`); a model request can only add. A skipped stage, a zero-test harness, truncated output or incomplete cleanup is never `Passed`.
  3. *Silent trusted-host selection.* Agent-generated code now defaults to confinement; a host without a backend surfaces `Unsupported`, and unconfined execution needs one separate, informed opt-in. The terminal no longer picks trusted-host automatically.
  4. *Live inputs were not rechecked before apply.* The engine now rebuilds the snapshot, rediscovers the toolchain, rebuilds the plan and compares workspace, patches, manifest, toolchain, plan and policy immediately before writing; any change invalidates the evidence.
  5. *Verification notes escaped the byte budget.* The note is built first, reserved from the remaining budget, and the whole serialized observation is hard-bounded.
- **Live read-to-edit failure (critical):** the model-facing read observation printed only a 12-character digest while the edit contract requires the complete 64-character whole-file SHA-256, so a real model could read a file and still be unable to edit it. Fixed: observations print the complete digest and its scope; an edit may reference an earlier whole-file observation (`expected_observation`), which the engine resolves and revalidates against the live file (unknown, partial, cross-workspace and stale references are refused). Abbreviated hashes remain human-facing only.
- **Bounded repair (`agent/repair.rs`, ADR 0023):** only actionable compiler/test failures are repairable; refusal, unavailable tooling, unsupported isolation, incomplete evidence, timeout, resource exhaustion, stale state and cancellation stop it. A separate budget (2 revisions by default, 0 disables) enforces cumulative wall time, requests, tokens when reported, diagnostic bytes, tool calls, program launches and edit patches. Each revision is a new proposal; identical content, repeated failures and cycles stop the cycle. A revision guard refuses scope expansion and dependency changes and flags reduced test evidence at the final review. Diagnostics sent to the model are structured, sanitized, workspace-relative and bounded.
- **Task outcomes and credential status:** `AgentOutcome` now carries a task outcome derived from actual tool/application/verification evidence (completed, partial, blocked, awaiting input, failed, verification failed, cancelled) separate from the model-turn state, and a credential outcome so a real provider response marks the header verified (a rejection marks it rejected; throttling keeps it stored).
- **Composer and paste:** one shared visual layout (soft wrap at the real width, 1-8 rows, cursor-following scroll) drives rendering, cursor, selection and mouse hit-testing; tabs are preserved (they were dropped), the exact draft is submitted, and an Enter during an active request extends the draft instead of losing a pasted line break.
- **Evidence (local, Windows 11, rustc 1.100.1):** 854 workspace tests pass (699 unit, 19 transport, 7 CLI, 22 pipeline, 33 process, 11 project tools, 11 read-to-edit, 5 real toolchain, 27 Atlas, 17 verification, 3 doc); formatting and strict Clippy clean. `tests/read_to_edit.rs` drives the production loop with simulated providers that parse the real observation: whole-file edits across all three decision protocols (CRLF, Unicode, multi-file), partial/truncated/stale refusals, and a full calculator acceptance (read, failed compile, bounded repair, passing recheck with 9 executed tests, final approval, application). Repair stops (budget, identical revision, cancellation), final-approval refusals and a changed-subset re-verification are covered end to end.
- **Not verified:** a confined real Rust build on this Windows host (no isolation backend; the confined test skips with a message and CI covers Linux/macOS), live provider runs, and a real-terminal paste recording (the pipeline is covered by tests; the terminal's bracketed-paste support is the remaining variable).
- **Known limitations:** Windows still has no filesystem/network isolation; without bracketed paste a terminal that splits a paste into key events can still submit the first line when idle; repair is offered for compiler/test failures only.
- **Next:** PR #33 - end-to-end coding acceptance on a realistic project.

## 2026-12-14 · PR #31: agent-driven verification

- **PR #30 findings (Workstream A), each reproduced first by test:**
  1. *Standard input was not bound.* `ExecutionRequest` now carries a
     `StdinBinding` (presence, length, SHA-256 - never the bytes) that
     `request_matches_spec` compares; an approval for one input never
     authorizes another.
  2. *Effective environment was not bound.* `ProcessSpec::freeze_environment`
     materializes the allowlist-derived child environment before approval;
     `run_authorized` refuses an unfrozen spec and the request binds a digest
     of the effective environment. Toolchain identity (resolved paths and
     observed versions) is bound into verification evidence.
  3. *Snapshot identity relied on a supplied digest.* Verification measures a
     deterministic manifest from the staged bytes and re-validates exactly the
     recorded inputs before execution and before attaching a result.
  4. *Windows ran the child before the job was attached.* The child is created
     suspended, assigned to the Job Object, verified with `IsProcessInJob`, and
     only then resumed; a unit test proves it cannot run before assignment.
- **Verification engine (`verification/`, ADR 0020):** disposable full-project
  snapshot (working-tree bytes, exclusion policy, no links, bounded files,
  bytes and time, unique ids, deterministic manifest, measured cleanup);
  host-owned Rust profile (`check`, `build`, `test`, `fmt --check`, `clippy`)
  with explicit offline/locked arguments and discovered `cargo`/`rustc`;
  per-stage execution approval through the existing `ExecutionAuthority`
  (`allow once`, `allow session`, `skip`, `deny`); ADR 0020 outcome vocabulary;
  evidence bound to workspace, proposal, selected patch digests, snapshot,
  toolchain, program identities, plan and receipts, with `invalidated_by`;
  structured cargo-JSON/libtest/rustfmt diagnostics, sanitized and bounded.
- **Agent and TUI:** `propose_file_edits` may name verification capabilities;
  after patch review the engine stages the snapshot, asks for each program and
  applies the reviewed subset only when the outcome permits. New lifecycle
  states (`awaiting execution approval`, `verifying`, `applying changes`), a
  modal approval overlay with measured stage results, cancellation, and the
  existing narrow-screen layouts. Only `Passed` is labeled verified; a failed,
  denied, cancelled or incomplete run never authorizes a write.
- **Windows isolation:** still unavailable. The approval says so explicitly,
  a confined policy yields a typed `Unsupported` outcome (acceptance test),
  and ADR 0022 records the exact AppContainer gap and follow-up.
- **Evidence (local, Windows 11, rustc 1.100.1):** 804 workspace tests pass
  (671 unit, 19 transport, 7 CLI, 14 pipeline, 33 process, 11 project tools, 5
  real toolchain, 27 Atlas, 14 verification, 3 doc); formatting and strict
  Clippy clean. The verification suite runs real `cargo build`/`cargo test` in
  snapshots: passing change, compile failure with diagnostics, failing test,
  denial, skip, truncation, deadline, pre-cancellation, unsupported project
  and the Windows isolation refusal. The agent acceptance test drives the
  production loop from a scripted provider through review, approval, real
  compiler and test runner, evidence, approval and real file application, and
  proves the checkout is untouched before that and has no `target/` after.
- **Not verified:** Linux/macOS behavior (hosted CI only), a confined real
  Rust build (the policy exists but is undemonstrated), live provider runs,
  and any Windows filesystem/network isolation (none implemented).
- **Next:** PR #32 - bounded autonomous repair from structured diagnostics.

## 2026-12-14 · PR #30: distribution corrections and execution containment

- **PR #29 findings, root causes and fixes (Workstream A):**
  1. *Installer data loss.* `install.ps1` copied `LICENSE`/`README.md` with `-Force` over any existing file, and uninstall deleted those names without proof of ownership. It now keeps a versioned ownership manifest (`recall-install.json`, per-file SHA-256) beside the executable, plans every operation before modifying anything, refuses collisions with unowned files, preserves user-modified files (and drops them from the manifest), stages and rolls back atomically, refuses reparse-point/relative/root/system destinations, and removes a PATH entry only when the manifest says the installer added it.
  2. *Version mismatch accepted.* The installer only warned when the executable reported a different version and exited 0. The archive checksum and the executable's reported version must now both equal the requested version before the destination, the previous installation or PATH change; `-Force` does not bypass it. The rehearsal's fixtures were the same executable relabeled; they are now byte-patched copies of the real binary, each executed and required to report exactly its labeled version.
  3. *Retired release runners.* `release.yml` requested `macos-13`/`macos-14`. Current GitHub documentation lists `macos-15` (arm64) and `macos-15-intel` (x86_64), which the matrix now uses. The dispatch version reaches shell steps through the environment (not interpolation), is pattern-checked, is compared with `Cargo.toml` and `Cargo.lock`, and the smoke test checks the executable's version. CI validates runner labels against an allowlist.
- **Execution work (Workstream B, ADR 0022):** process-tree containment (Windows Job Object with kill-on-close and verified assignment; Unix process group), hard limits (job limits / `setrlimit`), honest cleanup and accounting in receipts, incomplete-stream detection, typed execution approvals bound to workspace/snapshot/command/limits/isolation with once/session scopes and epoch revocation, `run_authorized`, an isolation policy enforced with Landlock + network namespace on Linux and `sandbox-exec` on macOS (refused with a typed error on Windows), a bounded `ExecutionGate`, and workspace-storage measurement.
- **Evidence (local, Windows):** 767 workspace tests pass (648 unit, 19 transport, 7 CLI, 14 pipeline, 33 process, 11 project tools, 5 real toolchain, 27 Atlas, 3 doc); formatting and strict Clippy clean; release build, npm rehearsal and the installer rehearsal pass on PowerShell 5.1 (56 executed checks). Descendant cleanup is proven by a grandchild heartbeat that must never appear after cancellation or normal exit.
- **Not verified:** Linux and macOS behavior (hosted CI only; Landlock and network namespaces may be unavailable and are then refused), PowerShell 7 locally (not installed on this machine), a confined real compiler build, and any Windows filesystem/network isolation (none implemented - fail closed).
- **Next:** PR #31 wires authorized verification into the edit loop using these contracts.

## 2026-12-14 · Atlas incremental correctness and distribution preparation (PR #29)

- **Status:** PR open for owner review on `codex/atlas-release-prep` (base `b5372eb`, includes the documentation commit `683e203`).
- **Atlas defect and root cause:** a reused `SourceIndex` resolved only files whose digest changed. After `math.rs` renamed `total` and later restored it while `lib.rs` stayed unchanged, the caller's call edge was dropped as dangling on the rename and never re-resolved on the restore; a fresh scan resolved it. The stale per-file record (edge and unresolved counts) was a second symptom.
- **Fix:** pending references are kept per file. When a file's resolution-relevant symbols (id, kind, name, qualified path, test flag) change, every unchanged file is re-resolved against the new graph - no file is parsed again. Old edges are replaced, orphan external targets are removed, external targets no longer enter the resolution tables (an earlier operation can no longer change a later resolution), and a stopped operation marks the index for one recovery pass.
- **Evidence:** reproduced first (after restore: no call edge, versus one `caller -> total` edge from a fresh scan), then eight new integration tests cover rename/restore, delete/recreate, newly introduced and removed definitions (unique to ambiguous and back), unresolved to resolved, declaration-kind changes, cross-file import/reference restore, repeated no-op indexing and cancellation recovery. Each compares normalized node ids, edge ids, endpoints, confidence, candidates, spans and file records against a fresh scan. 730 tests pass (722 at baseline); formatting and strict Clippy are clean.
- **Duplicate investigation:** the count is deterministic across debug, release and repeated runs. Independent testing at `b5372eb` reported 260 (15 exact, 92 structural, 153 unresolved semantic); this tree reports 261 because the new test functions add one unresolved-semantic pair. Inputs are 82 Rust files, 2,828 symbols, 906 external targets, 16,110 edges - far below the 500-pair cap, so no truncation. The 345 figure has no recorded breakdown, inputs or command, and `duplicates.rs` has a single commit in history, so it cannot be reproduced from the merged code. Changing the fingerprint token threshold moves the count into that range (10 -> 350, 15 -> 324), which is consistent with a stale measurement from an uncommitted intermediate state - a hypothesis, not a proven cause. 260/261 is the reproducible number; no count is hardcoded in tests.
- **Distribution (local only, nothing published):** the Cargo package is now `recall-agent` (crates.io `recall` and `recall-cli` are taken; `recall-agent` and `recall-code` were available on 2026-12-14) while the library and executable stay `recall`; metadata is complete and `cargo package`, `cargo publish --dry-run` and an isolated `cargo install` from the packaged source pass. npm uses a minimal launcher plus per-platform optional binary packages, with metadata generated from the workspace version; local pack, tarball inspection, isolated install, argument forwarding, exit codes, Unicode/space paths and graceful unsupported-platform errors pass. `scripts/install.ps1` is a user-level Windows installer with explicit version selection, HTTPS-only sources, mandatory SHA-256 verification, atomic replacement with rollback, other-channel detection, registry-kind-preserving PATH handling, uninstall that preserves user data and a local-artifact mode; `scripts/test-install.ps1` passes 18 checks without touching the owner's PATH, install or data. `.github/workflows/release.yml` is manual and read-only: native matrix builds, versioned archives with checksums, workflow artifacts only - never a tag, release or publication.
- **Not verified:** no GitHub Actions run of the new release workflow, no real PowerShell 7 (not installed on this machine), no macOS or Linux installation test, no npm or crates.io publication, and the package names and `0.3.0-beta.1` version await owner approval.
- **Next:** PR #30 - process containment and permissions.

## 2026-12-14 · Post-merge acceptance and release planning

At `b5372eb`, 722 Windows tests passed, including the five real-toolchain
checks. An additional two-file test found a missing incremental call edge
after renaming and restoring the callee while leaving its caller unchanged.
A fresh scan restored the edge. Two release scans showed 260 duplicate
candidates, compared with 345 in the handoff. Reconcile the inputs before
using either count as a baseline.

The [roadmap](docs/ROADMAP.md) targets the correction and packaging rehearsal
for #29 and live Atlas chat for #35. The [release plan](docs/RELEASING.md)
keeps publication conditional on acceptance and maintainer approval.

## 2026-12-14 · Atlas source graph foundation and PR #27 follow-ups (PR #28)

- **Status:** PR open for owner review on `feat/atlas-foundation` (base `466b7de`, PR #27 merge).
- **Done - Atlas:** the engine-owned source index and project-memory foundation in `source_graph/` (ADR 0019), built on the authorized scope and exclusion policy. Rust is parsed with tree-sitter (real syntax tree, error recovery, exact byte/line spans; comments and strings are AST nodes and never symbols). Nodes are file roots, modules, functions, methods, structs, enums, traits, impl blocks, type aliases, consts, statics, unions, macros and external import targets, with stable ids, qualified paths, spans and SHA-256 file provenance. Edges are `Defines`, `Contains`, `Imports`, `Calls`, `Implements`, `References` and `TestedBy`, each `resolved`, `candidate` or `ambiguous` with a bounded candidate list - syntactic evidence, never compiler claims. Incremental updates skip unchanged digests, remove deleted files, detect renames by digest, drop stale edges and keep project isolation; two phases (insert nodes, then resolve) make a full scan independent of walk order. Bounded file/byte/symbol/edge/deadline limits and cooperative cancellation. Duplicate candidates are exact, structural or unresolved-semantic fingerprints - evidence only, never a gate. Queries: find, search, inspect, references, dependencies, bounded cycle-safe neighborhood, counted statistics, reusable implementations. CLI: `recall atlas stats|symbols|inspect|dependencies|references|duplicates`.
- **Done - PR #27 corrections:** (1) the truncated-preview refusal lived only in the terminal; `tools::edit::apply` now refuses any patch whose diff preview was truncated even when a frontend answers Apply, keeps the other per-patch decisions, and returns a structured `RefusedPatch`/`PatchRefusal` (engine-level regression test bypassing the TUI). (2) `Stage` temp directories could collide between parallel proposals (clock-only names) and one drop deleted another's files; an atomic counter makes them unique. (3) real Rust compilation through `process_runtime` failed with `linker link.exe not found`: rustc discovers the MSVC linker through the host's `ProgramData`/`SystemDrive` instance data, which the sanitized environment dropped. The allowlist now passes the ordinary Windows installation-layout variables (`SystemDrive`, `ProgramData`, `ProgramFiles`, `ProgramFiles(x86)`, `ProgramW6432`) - nothing else is inherited - and environment variable names are validated portably (`ProgramFiles(x86)` is legal; `=`/NUL/control characters are not). Reproduced first, then fixed; `tests/real_toolchain.rs` compiles and runs valid code, rejects invalid code with diagnostics, runs a passing test and reports a failing assertion.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 722 tests pass locally (632 unit, 19 transport, 7 CLI, 14 pipeline, 15 process-runtime, 11 project-tool, 5 real-toolchain, 19 Atlas integration). The Atlas suite covers spans and digests, determinism, stable ids, ambiguity and unresolved names, nested modules and duplicate names, ordinal collisions, cycles, incremental change/delete/rename with stale-edge removal, targeted updates and staleness, empty/malformed/binary/non-UTF-8 files, unsupported languages, Unicode and CRLF, exclusions and workspace escape attempts, cancellation/deadline/limits, project isolation, duplicate false-positive conservatism and `TestedBy`.
- **Measured (Windows 11, rustc 1.100.1):** on this repository, a full Atlas index indexes 82 Rust files into 2,813 symbols / 906 external targets / 15,844 edges with 345 duplicate candidates in 1.23-1.28 s (release build; ~3.3 s in a debug build). The default 10 s deadline is not reached.
- **Not verified:** any live Savant run; no model was called. The agent runtime still does not call `run_verification()` - the verified coding loop is a design (ADR 0020), not an implemented capability.
- **Known limitations:** resolution is name-and-path based (short names such as `new` are often ambiguous, and ambiguity is reported rather than hidden); macro bodies are opaque token trees; cross-file resolution depends on what is indexed, and unchanged files keep their earlier edges until a fresh full scan; the index is in memory only (persistence is deferred with privacy rules); a truncated or unreviewable patch is refused, but an approved complete patch can still be syntactically wrong because verification is not wired in; process-tree containment and untrusted-code isolation remain prerequisites for running verification on untrusted projects.
- **Next:** verified coding loop integration per ADR 0020: disposable full-project snapshot, owner-authorized compiler/test run, structured diagnostics, bounded repair, re-verification, final review, then application and Atlas invalidation.

## 2026-12-13 · Process runtime for trusted verification (PR #27, merged)

- **Status:** merged as `466b7de` (PR #27). This entry was added later by PR #28 because #27 deliberately left the shared file untouched to avoid parallel-worktree conflicts.
- **Done:** the first real process capability of the engine, in `process_runtime/` (ADR 0018). A `ProcessSpec` is a host-selected executable plus an explicit argument vector - there is no command string, no shell and no model-selected program anywhere in the type. The child environment is rebuilt (`env_clear` plus a small allowlist and explicit spec variables), the working directory is a fresh `DisposableDir` removed with everything inside on drop, stdout and stderr are drained concurrently by two reader threads with per-stream byte caps and SHA-256 of the kept bytes, and the wait loop races a deadline and a cooperative `Cancellation` token, killing and reaping the child on stop. Outcomes are structured (`ProcessStatus` succeeded/failed/timed out/cancelled, `ExitKind` exit code/signal/timeout/cancellation) and receipts are content-free: operation id, program name, argument count, status, exit, duration and per-stream byte counts and digests - never an argument value, environment value, path or output text. `VerificationProgram` can only be registered by host code from a validated spec; `run_verification` runs it in a disposable tree. The terminal side made every proposed change reviewable before approval (exact diff, per-patch decisions, truncated previews refused) and separated workspace trust from writes, provider sharing and execution.
- **Evidence:** the owner's independent verification at `466b7de` reported formatting and strict Clippy clean and 686 tests passing on Windows, and exercised real Rust compilation and test execution through `run_verification()` externally (valid compilation, a passing unit test, compilation of logically incorrect code, a detected failing assertion, a detected syntax error, disposable-directory cleanup). No live Savant run is involved.
- **Known limitations:** direct child only - descendants may survive a stop (`descendants_may_survive: true`); no filesystem or network isolation (the disposable directory is organization, not a sandbox); a pipe held by a descendant costs a one-second grace and is then reported incomplete; cancellation is polled; output is captured, not streamed; and the toolchain was not discoverable in the sanitized environment on Windows (fixed in PR #28, see below).
- **Next:** PR #28 - Atlas source graph foundation plus the follow-up corrections.

## 2026-12-13 · Owner-approved edit engine and terminal diff review

- **Status:** PR open for owner review on `feat/edit-engine`.
- **Done:** the agent can propose creating or updating files (`propose_file_edits`, whole-file content, 1-3 patches) but cannot write them. Preparation is read-only: relative path validation, exclusion checks before and after resolution, alias/symlink refusal, overwrite refusal (a create must not exist; an update needs the whole-file SHA-256 from a prior read), UTF-8/text-only base and proposed content, line-ending and BOM preservation on update, a bounded LCS unified diff with three context lines, and staging in a disposable copy that is read back before the preview is shown. The review is a modal terminal overlay with one decision per patch (`y`/`n`, `a`/`r`, Enter confirms with undecided patches rejected, Esc rejects all, PgUp/PgDn/wheel scroll); the answer is bound to the proposal identity and dropped when stale. Application re-checks the workspace, canonical path, exclusions, aliases, overwrites and base digest; it stages updates in a sibling temporary file (backup swap on Windows), verifies the written digest, and rolls back earlier patches in reverse order on a later failure or cancellation without clobbering concurrent changes. New `AgentState::AwaitingPatchReview`, `PatchGate`, review-wait telemetry and ADR 0017. No shell or code execution was added.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 656 tests pass locally (605 unit, 19 transport, 7 CLI, 14 pipeline, 11 project-tool integration). New coverage: empty-project create, real successful writes, rejection and mixed per-patch decisions, cancellation before and during review (late answer dropped), stale digest at preparation, drift at apply, overwrite refusal both directions, exclusions, traversal and symlink aliases, binary/non-UTF-8 base, size and duplicate limits, exact hunk diff, unchanged content, CRLF/BOM preservation, Unicode paths and content, empty content, partial-failure rollback, wrong-proposal and wrong-count answers, a dropped gate channel, terminal reducer keys and modal behavior, and overlay renders at 61x19, 80x24, 100x30 and 140x40. A scripted end-to-end acceptance run proposes a self-contained responsive login `index.html` (inline CSS/JS) in a temporary project, proves it is absent during review, approves it, and verifies the written bytes and digest.
- **Not verified:** any live Savant run; the login-page acceptance is scripted with a real engine, filesystem and gate, so the owner still runs the live version with a key. No compiler or test execution on written files.
- **Known limitations:** whole-file patches only; 256 KiB base and 48 KiB proposed per patch; parent directories must exist; no syntax, compiler or test verification; proposals are not persisted across restarts; mixed line endings are left as proposed; a blocking write already in progress is not interrupted by cancellation.
- **Next:** run the project's compiler and tests against an approved change in an isolated runner, then the durable operation journal.

## 2026-12-13 · Workspace management, agent reliability and telemetry (PR #25)

- **Status:** PR open for owner review on `fix/agent-lifecycle-and-telemetry`.
- **Live findings fixed:** cancelling a new question no longer marks the previous completed answer (transcript entries are request-owned; cancellation, persistence and late-event rejection all use that ownership). `finish_agent` reports the measured monotonic run duration instead of zero, with provider wait, tool time, approval wait and per-request stats. Usage is a provider-neutral accumulator summed once per provider response; cached tokens are tracked when reported and nothing is invented. The approval dialog wraps details at the real width, sizes dynamically and scrolls (PgUp/PgDn/Home/End/wheel) with options fixed at the bottom at 61x19, 80x24, 100x30 and 140x40. The status line reads the engine agent state, so awaiting approval is never shown as waiting for a response. `/evidence` distinguishes no run, no tools, denied, revoked, cancelled, failed, empty search and available evidence, and no longer conflates local trust with provider sharing. `/status` is the detailed usage surface.
- **Workspace management:** workspace home is the default surface (continue, open folder, recents, new/resume conversation, connection, settings, help, offline demo, quit) with the current folder and connection state, disabled workspace actions in broad locations, and no model request at startup. One `switch_workspace` transition resets identity, branch, sessions, transcript, drafts, tool output, evidence, agent state, local trust and provider sharing, preserves credentials, refuses while busy, keeps the old workspace on failure and drops late results. `WorkspaceHandle` validation runs off the UI thread; the process working directory is never changed. Terminal-native folder picker (lazy enumeration, path field, parent nav, Windows drives, keyboard/mouse, Unicode). Recent projects reuse the project registry (list/remove only). Account screen for provider/model/verification/storage and the secure credential flows. Sidebar Chats/Files with a lazy explorer over `AuthorizedScope` and bounded previews. CLI launch forms (`recall`, `.`, path, `--home`, `--resume`, `--project`) and a startup preference. Commands `/home /open /projects /explorer /account`, `Ctrl+O`.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 625 tests pass locally (574 unit, 19 transport, 7 CLI, 14 pipeline, 11 project-tool integration). New regressions cover cancellation attribution (plain and agent), provider-history reconstruction, cumulative usage without double counting, telemetry display, approval wrapping/scrolling at four sizes, lifecycle labels, evidence feedback states, workspace switch isolation/refusal/failure, picker sorting and stale results, recent open/remove, explorer lazy listing and preview, startup preference resolution and Ctrl+O. Renders are TestBackend at 61x19, 80x24, 100x30 and 140x40.
- **Deferred:** syntax highlighting inside the file-preview panel (the conversation renderer already highlights code); documented in ADR 0015.
- **Next:** PR #26 - real code editing, disposable workspaces, diff preview and owner-approved application.

## 2026-12-13 · Model-driven read-only agent loop (PR #24)

- **Status:** PR open for owner review on `feat/model-driven-agent-loop`.
- **Done:** engine-owned, provider-neutral agent runtime (`agent/`): lifecycle states, `AgentLimits` (10 tool calls, 12 requests, 2 repairs, 256 KiB observations, 192 KiB context + 16 KiB answer reserve, 180 s deadline), `ProviderCapabilities`/`ProviderProfile` discovery, native-tool, structured-JSON and plain-JSON decision protocols sharing one strict validator, a fixed tool catalog (list/search/read/clarify/insufficient), host-assigned evidence ids, `[E1]` citation resolution with invalid/ungrounded reporting, bounded context assembly with tool-exchange groups, and loop protection for repeated calls, unchanged observations and repeated failures. Provider-data consent is a separate revocable boundary from local trust: approval prompt (once/session/deny) naming workspace, provider, host, data and non-data; `/project share session|off`; revocation invalidates one-off grants at the next checkpoint. The SubQ adapter gained native tool calling with streamed tool-call accumulation, paired tool messages and capability-gated `prompt_cache_key`, sharing one SSE reader with chat. TUI: trusted-project questions route through the agent, compact activity groups, streamed answers, approval overlay with keyboard and mouse, cancellation, late-event rejection, `/evidence`. PR #23 follow-ups: canonical read byte semantics, consolidated overlapping search context for observations, one path representation in the project panel. ADR 0014.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 598 tests pass locally (547 unit, 19 transport, 7 CLI, 14 pipeline, 11 project-tool integration). Scripted-provider loop tests cover plain conversation, search→answer, search→read→read→cited answer, unknown tools, excluded files, outside paths, denied/once/session consent, mid-run revocation, repeated calls, malformed decisions, tool/request budgets, cancellation while waiting, before and during tool execution, injection content, fabricated citations, ungrounded answers, stale sources, insufficient evidence, clarification, provider errors without retry, truncation, workspace immutability, and both simulated capability profiles (long-context structured, compact native). One end-to-end TUI test drives the worker, real SubQ SSE adapter against a local server, real tool and final answer. Renders at 61x19, 80x24, 100x30, 140x40.
- **Not verified:** any live Savant run. The owner's key is needed; the acceptance procedure is in the PR. No long-context measurement is claimed.
- **Known limitations:** citation checking is syntactic; a permitted but wrong read is possible; blocking OS calls are not hard-cancelled; tool exchanges are not persisted across restarts; name-based exclusion cannot detect every secret.
- **Next:** PR #25 - edit and verify on real code over the same runtime.

## 2026-12-13 · Project-aware workspace and filesystem tools (PR #23)

- **Status:** PR open for owner review on `feat/project-workspace-tools`.
- **Done:** `project::ProjectWorkspace` discovers the project root (Git checkout root from nested directories, otherwise the directory) and reuses the existing normalized identity; broad locations (drive root, home, user profile, temp root, system directories) are refused. Access is explicit and session-scoped (`/project trust`); tools accept only an authorized project. `tools/` adds typed contracts (`ToolRequest`, `ToolOutcome`, `ToolLimits`, `ToolFailure`, `ToolStats`, evidence refs) and bounded list, search and read implementations over one `cap_std::fs::Dir` capability handle. Path validation rejects absolute/prefix/UNC/device paths, `..` and Windows stream components; resolution and open-time enforcement are handle-relative. An exclusion policy covers VCS internals, build/dependency output, credential stores, `.env` files, keys, Recall runtime data and internal research. TUI commands `/project`, `/files`, `/search-code`, `/read` render in an opaque scrollable panel with cancellation (Esc/Ctrl+C), stale-result rejection and no model request; `/search` keeps its conversation meaning. CLI `recall project list|read|search` is scriptable and offline. ADR 0013; README, ARCHITECTURE, ROADMAP, SECURITY updated.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 515 tests pass locally (467 unit, 16 transport, 7 CLI, 14 pipeline, 11 project-tool integration). Real temporary trees cover Git and non-Git discovery, nested dirs, same-named isolation, Unicode and space names, Windows separators, CRLF/LF, long lines, binary and non-UTF-8, ignore rules, exclusions, traversal, symlink/junction behavior, permission denial (Unix), cancellation, deadlines, limits, determinism, stale-source detection and workspace immutability. TUI renders are TestBackend at 61x19, 80x24, 100x30 and 140x40; no real-terminal recording here.
- **Measured (release build, Windows 11, rustc 1.100.1):** on this repository (100 files searched, 1.4 MiB scanned) list 11 ms and search 42 ms; a bounded read 0-1 ms; process start 18 ms. On a synthetic 2,000-file / 11.8 MiB tree: list 102 ms (2,000 entries, truncated at the default cap) and a full no-match search 371-380 ms. Cancellation latency measured from `cancel()` to a stopped search: 0.35 ms (20 MB fixture). No benchmark claims beyond these fixtures.
- **Known limitations:** read-only scoping is not a process sandbox; a blocking OS call in progress is not hard-cancelled; trust lasts one session; search evidence carries a revision, not a content digest (a later read provides it).
- **Next:** PR #24 - the model-driven agent execution loop over these trusted tools.

## 2026-12-13 · Professional README, documentation and public presentation (PR #21)

- **Status:** PR open for owner review on `docs/professional-readme`.
- **Done:** README redesigned around the banner, restrained badges (CI, MIT, release, Rust), the singular tagline, an honest capability table with implemented/experimental/planned labels, verified installation (source only - no crates.io, Homebrew, npm or binaries), quickstart, authentication and credential storage, the full terminal interface, every CLI command, slash command and keyboard shortcut, a GitHub-renderable architecture diagram, project-memory philosophy, SubQ integration with the competition, privacy, roadmap, development and acknowledgements. The two standalone logo embeds were removed from the README while both SVG assets stay in `docs/brand`. A genuine 00:50 frame of the owner-approved 72-second recording is committed as `docs/media/demo-poster.png` with a media kit (filenames, formats, dimensions, GitHub-hosted video instructions, recording checklist); the 79 MB original is not committed. Documentation reconciled across CONTRIBUTING, SECURITY, ROADMAP, ARCHITECTURE, RELEASING and the docs index.
- **Evidence:** documentation-only change; no runtime code touched. Rust fmt/Clippy/tests still pass locally; all relative Markdown links checked; CI runs the link checker on all three platforms.
- **Owner action pending:** approve uploading the recording to GitHub user attachments; the README then gets the clickable preview (the embed is ready in an HTML comment).
- **Next:** PR #22+ - the coding-engine work (project tools, real code editing).

## 2026-12-13 · Conversation isolation, notifications and sidebar reliability (PR #20)

- **Status:** PR open for owner review on `fix/session-isolation-and-notices`.
- **Root causes:** `/new` cleared the transcript but kept `active_session`, so the next message was appended to the previous conversation and `/rename` renamed it; `state.notice` was rendered only on the welcome screen, so `/history` looked like a no-op; `/history` swapped the live store without emitting `SavePreferences`; the sidebar "+ New chat" row was decorative; scroll state (`scroll_top`, `max_scroll`, `follow_tail`) was global; rename targeted the active rather than the selected session and filtered the list with the title being edited.
- **Done:** one `start_new_conversation` transition (shared by `/new`, the sidebar entry, `n`, `Ctrl+N` and Up+Enter) that detaches the session, resets conversation state and preserves monotonic request IDs and credentials; per-conversation viewports; late events dropped by request identity; clickable and keyboard-accessible New chat entry with a selected temporary state that is persisted on the first message; immediate sidebar refresh after create, rename and delete; distinct active/selected/hovered styles; adaptive footer at narrow widths; typed notice component (success, info, warning, error) rendered above the composer with 3 s auto-dismiss for confirmations, persistent errors and Escape dismissal; `/history` opens the sidebar with mode, location and environment override, and `/history on|off` swaps the store and persists exactly like `/settings`; every slash command audited for a visible outcome and invalid-argument errors. ADR 0012.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 433 tests pass locally (399 unit, 16 transport, 4 CLI, 14 pipeline). The reported bug was reproduced by temporarily disabling the detach line and confirmed failing, then restored. Pipeline tests drive `apply` (reducer plus effect execution) against real SQLite: A → /new → B → A → B with exact per-session message lists, reopen after restart, immediate rename refusal, repeated /new, cancellation with late events, viewport switching and identity-scoped refresh. Rendered-output tests cover notice placement and truncation, sidebar selection states and the `/history` notice on screen. No real-terminal recording; renders are TestBackend at 61x19 through 140x40.
- **Known limitations:** search still matches titles; legacy adoption remains prefix-based; a session-only conversation cannot be re-homed into the local store (the storage switch starts a new conversation).
- **Next:** PR #21 README and demonstration; then the coding-engine work.

## 2026-12-13 · TUI stabilization, preferences and final polish (PR #19)

- **Status:** PR open for owner review on `fix/tui-stabilization`.
- **Root causes fixed:** history was keyed by folder name, so two same-named projects shared conversations; the Markdown cache was keyed by entry index and text length, so a different message of equal length reused another conversation's render; sidebar hit-testing was off by one against its header and blind to interleaved date labels, with unbounded scrolling; chat layout was computed separately from mouse hit-testing; the empty-state composer sat at the bottom, away from the branding; `/history` toggled a flag without swapping the store.
- **Done:** workspace identity from the normalized Git root (schema v2 with `project_id` and a project registry; pre-identity rows stay invisible until explicit `/legacy adopt <prefix>`); content-keyed, bounded render cache reset by a conversation generation counter; one `WorkspaceRects` geometry for header/transcript/status/composer/footer plus popup offset and home layout; grouped date rows shared by drawing and hit-testing with calendar-day buckets; bounded scrolling that keeps the selection visible; sidebar mouse hover/click and composer focus; rename now targets the selected session and no longer filters the list it is renaming in; opaque overlay drawer; preferences overlay (`/settings`) for history storage and reduced motion, persisted with environment > file > default precedence; storage changes swap the live store; a failed disk open reports session-only honestly. ADR 0011.
- **Evidence:** fmt clean; Clippy `-D warnings` clean; 413 tests pass locally (380 unit, 16 transport, 4 CLI, 13 pipeline). CI (Windows) passed; macOS and Ubuntu caught one real identity bug - a missing path component fell back without lexical cleanup, and on macOS `/var` is a symlink to `/private/var`, so the same directory could get two identities. Normalization now canonicalizes the longest existing prefix and appends the rest, with direct regression tests. New regressions cover the equal-length cache collision, width/theme/completion invalidation, cache bound and reset, same-name project isolation, legacy invisibility and adoption, docked/overlay geometry, date-label hit-testing, bounded scroll, overlay opacity, home composer placement, palette click geometry, preferences keyboard/mouse, rename targeting, and identity-scoped session refresh. Renders are TestBackend at 61x19, 80x24, 100x30 and 140x40; no real-terminal recording here.
- **Known limitations:** search matches conversation titles, not message bodies; the theme remains an environment setting; legacy adoption is by ID prefix.
- **Next:** PR #20 README and demonstration; PR #21+ the coding engine.

## 2026-12-12 · Sessions, sidebar and post-render scrolling fix (PR #18)

- **Status:** PR open for owner review on `feat/sessions-sidebar`.
- **Scrolling root cause (confirmed):** the production event loop drew the frame but never fed the renderer's measured viewport back to the reducer; only the test harness did. `max_scroll` stayed 0, so every scroll clamped to the top. Fixed by a shared `post_render_events` path used by both the loop and the tests.
- **Done:** SQLite history store (engine-level, WAL, versioned schema, atomic writes, cascade delete); original Markdown, states and usage preserved; no credential columns; `RECALL_HISTORY=off` and `/history` for session-only mode, which uses an in-memory store; deterministic titles with rename; collapsible sidebar (docked >=100 columns, overlay otherwise) with search, resume, rename, delete-with-confirm, keyboard and mouse, own scrolling; `/chats /resume /rename /search /history` and Ctrl+B; session switching refused during streaming; cancelled partials excluded from provider history; wheel routed by pointer position; uniform user-message and code-block background rectangles; ADR 0010.
- **Evidence:** fmt and Clippy `-D warnings` clean; 371 tests pass locally (338 unit, 16 transport, 4 CLI, 13 pipeline). Restart persistence, schema refusal, interrupted writes, project isolation, credential-column absence and uniform background cells are covered. Renders at 61x19, 80x24, 100x30, 140x40 via TestBackend; no real-terminal recording here.
- **Known limitations:** search matches conversation titles (not message bodies); sidebar Settings/Account rows wait for those features; the composer has no horizontal scrolling; mouse hit-testing for code copy is disabled while a popup is open.
- **Next:** PR #19 preferences and final polish, #20 README and demo, #21+ the coding engine.

## 2026-12-12 · Markdown, code blocks, popup and composer editing (PR #17)

- **Status:** PR open for owner review on `feat/markdown-code-popup`.
- **Done:** Markdown rendering (headings, emphasis, inline code, nested lists,
  tables, quotes, rules, links, fenced code with language labels) with
  syntect highlighting (pure-Rust backend), control-sequence sanitization and
  per-message caching; exact-source code copying via header click or
  `/copy [n]`; one reusable opaque popup component for the slash menu and
  palette (uniform rows, aligned columns, scrolling, hover/click); composer
  editing with selection, bounded undo/redo, word operations, line and draft
  boundaries, click positioning, drag and double-click selection; clipboard
  through an injectable interface with graceful failure; Ctrl+C precedence
  (copy, cancel, quit only when empty); Escape keeps the draft; silk templates
  regenerated with 4x supersampled area downsampling; ADR 0009.
- **Evidence:** fmt and Clippy `-D warnings` clean; 352 tests pass locally
  (321 unit, 16 transport, 4 CLI, 11 pipeline). Renders checked at 61x19,
  80x24, 100x30 and 140x40 via TestBackend. No real-terminal session or live
  call was made here.
- **Known limitations:** no horizontal scrolling in the composer; code copy is
  header-click or `/copy`, not a floating per-block button; terminal-level
  shortcut interception varies by host (documented in `/help`).
- **Next:** PR #18 session history and sidebar; PR #19 preferences and polish;
  PR #20 README and demo; PR #21+ the coding engine.

## 2026-12-12 · Cancellable async transport (PR #16)

- **Status:** PR open for owner review on `feat/async-cancellable-transport`.
- **Root causes:** the blocking transport cannot interrupt a blocked read;
  `Worker::dispatch` joined the previous thread on the UI thread; one shared
  cancel flag was reused across request generations; a full event queue could
  block a send without observing cancellation.
- **Done:** async `SubqTransport` on one shared Tokio runtime owned by the
  worker; per-generation `watch` cancellation; cancellation races the request
  future and every chunk read (connect, headers, first token, streaming,
  stalled, fallback, backpressure); explicit timeout policy; bounded queues;
  incremental UTF-8 decoding. A cancelled request no longer delays the next.
- **Evidence:** 318 tests pass locally (287 unit, 16 transport integration,
  4 CLI, 11 pipeline); Clippy `-D warnings` clean. Integration tests run
  against a controlled local HTTP server: delayed headers, no headers,
  delayed first frame, stalled stream, split SSE and UTF-8 frames, keep-alives,
  cancel mid-stream (measured latency 1.18 ms, server observed the closed
  connection), cancel before first token, cancel while connecting, cancel with
  a full queue, repeated cancellation, 401/429/503, abrupt disconnect,
  non-streaming fallback and bounded shutdown. No live API credits were used.
- **Known limitations:** the plain REPL keeps the blocking transport; the
  worker task may finish slightly after cancellation while the dropped future
  unwinds.
- **Next:** PR #17 - Markdown and code presentation, plus the accepted
  slash-command popup requirements (opaque background, uniform rows,
  scrolling, clickable rows, hover/focus/selected states, Escape keeps the
  draft, responsive positioning, reusable popup component, visual regression
  tests with content behind). PR #18 session history and sidebar, #19 polish,
  #20 README/demo, then the coding engine.

## 2026-12-12 · Silk identity, workspace home and premium conversation layout

- **Status:** PR open for owner review on `feat/tui-silk-workspace`.
- **Done:** the box-drawing mark is gone; the silk ribbon is rasterized from
  the approved SVG's real path geometry and gradients at development time and
  embedded as compact half-block templates (56x22 large, 10x4 small, warm
  14-color palette) with truecolor, reduced-color and monochrome levels and a
  travelling-highlight animation. New design tokens, workspace home (mark,
  wordmark, real version, tagline and composer as one block, collapsing on
  first keystroke), distinct user/assistant message components, bordered
  composer with focus feedback, restrained scrollbar, activity line with
  shimmer, and `/new` with request-history isolation. Commands now stay
  available while a request runs.
- **Measured:** silk frame ~1.2 ms in a debug build; process startup ~73 ms.
  Idle behavior is structural: the loop blocks on input when nothing animates.
- **Evidence:** fmt and Clippy `-D warnings` clean; 296 tests pass locally
  (281 unit, 4 CLI, 11 pipeline). TestBackend only - no real-terminal run was
  recorded here.
- **Open:** actual HTTP request abortion. The blocking transport can only stop
  consuming and discard the response; a dedicated async-transport PR is
  required. Documented in ADR 0007 and PROGRESS.
- **Next:** Markdown and code presentation, then persistent sessions.

## 2026-12-12 · Input, scrolling and credential-status fixes

- **Status:** PR open for owner review on `fix/tui-input-scrolling`.
- **Root causes found in the code:** `input.rs` never forwarded wheel,
  PageUp/PageDown, Home/End/Delete and collapsed BackTab into Tab; the reducer
  kept a relative `scroll` that started at 0, so the first wheel-up jumped to
  the top, nothing clamped to the real content, and follow-tail never
  resumed; Up/Down always scrolled instead of editing the multiline composer;
  the stream worker never reported provider outcomes back to `AuthState`, so
  the header kept saying "stored (unverified)" after a successful reply.
- **Done:** complete key and mouse mapping; absolute `scroll_top` plus
  `max_scroll` fed back from the renderer (`ViewportInfo`), clamping,
  bottom-restore, anchoring during streaming and resize; composer-first
  arrows; subtle scrollbar; clickable jump-to-latest; structured failure
  kinds that update credential status (401 rejects, 429/timeout keeps).
- **Evidence:** fmt and Clippy `-D warnings` clean; 285 tests pass locally
  (270 unit, 4 CLI, 11 full-pipeline). The pipeline suite drives crossterm
  events through translation, reducer, layout and the rendered buffer at
  61x19, 80x24, 100x30 and 140x40. TestBackend only; no real-terminal run.
- **Next:** PR #15 silk logo and workspace home, then Markdown.

## 2026-12-12 · Interactive chat workspace (PR #13)

- **Status:** PR open for owner review on `feat/tui-chat`.
- **Done:** workspace-first launch (bare `recall` opens the TUI when a terminal
  is attached; an existing credential goes straight to chat; scripts keep the
  demo; `recall chat --plain` remains), chat workspace with header, empty
  state, persistent composer, multiline editing and paste, scrolling with
  tail-following, streamed replies on a worker thread with request IDs,
  explicit lifecycle phases, cancellation (Escape/Ctrl+C), stale-event
  dropping, usage only when the provider returns it, slash autocomplete,
  Ctrl+K palette, and `/help /status /login /logout /clear /demo /quit`.
  Conversations stay in memory; nothing is persisted by default.
- **Evidence:** fmt, Clippy `-D warnings` and the workspace suite pass locally
  (266 tests: 262 unit, 4 CLI). Streaming states, cancellation, late events,
  new-request-after-cancel, empty input, multiline paste, scrolling, palette
  and autocomplete are covered by injected-event tests; screens at 80x24,
  100x30, 140x40 and 61x19 by TestBackend.
- **Not verified:** real terminal session and any live Savant request; no key
  is used by the development agent.
- **Next:** owner review; then silk logo rendering (PR #14) and Markdown
  (PR #15) per the revised sequence.

## 2026-12-12 · Auth UX fixes and silk identity (PR #12)

- **Status:** PR open for owner review on `fix/tui-auth-ux-and-brand`.
- **Done:** new silk infinity ribbon brand assets (banner, white and black
  marks) committed as supplied; singular tagline "a coding agent with project
  memory" in the README alt text, launch caption and tests; auth simplified to
  masked field + save checkbox + Connect + Back; explicit confirmation before
  replacing a stored credential; temporary keys never overwrite the saved one;
  feedback wraps with dynamic height; offline controls follow content.
- **Evidence:** fmt, Clippy `-D warnings` and the suite pass locally (224
  tests: 220 unit, 4 CLI). Renders checked at 80x24, 100x30, 140x40 and
  61x19 with TestBackend. No real-terminal recording; no model request.
- **Next:** owner review; then PR #13 - interactive chat workspace.

## 2026-12-12 · TUI authentication and offline screens (PR B)

- **Status:** PR open for owner review on `feat/tui-auth`.
- **Done:** dedicated auth screen (masked key field with blinking cursor,
  paste, editing, save-in-store or use-once, Connect/Use once/Back, Tab and
  Shift+Tab focus order, mouse hover and click, inline errors); existing
  credentials detected at startup and never re-asked; dedicated offline demo
  screen with summary, expandable details and Back; welcome screen keeps the
  rope mark above the heading and shows the connection status. Credentials are
  held in a `MaskedInput` whose only render path is bullets and passed to the
  auth service through a redacted `Secret` effect.
- **Evidence:** fmt, Clippy `-D warnings` and the workspace suite pass locally
  (216 tests: 212 unit, 4 CLI). The auth render test proves the sentinel key
  never reaches the terminal buffer. No model request happened.
- **Not verified:** a real terminal session on each OS (CI covers build and
  tests on Windows, macOS and Linux).
- **Next:** owner review; then PR C - the interactive TUI chat.

## 2026-12-12 · TUI launch and readability fixes

- **Status:** PR open for owner review on `fix/tui-launch-and-contrast`.
- **Observed:** the terminal screenshot showed the subtitle, hint and offline
  demo report nearly invisible (Slate is a surface color, not text), the
  launch reveal jumped in three stages over 600 ms, and the title crowded the
  first option.
- **Done:** added readable `text` and `muted` tokens; smoothed the reveal to
  ten eased stages over 800 ms plus a 400 ms hold before advancing; added
  one row of separation between title, options and the report panel; added
  mouse hover feedback.
- **Evidence:** fmt, Clippy `-D warnings` and the suite pass locally (176
  tests: 172 unit, 4 CLI). Screens verified with TestBackend; no real
  terminal recording available here.
- **Next:** owner review; then PR B (auth screen).

## 2026-12-12 · TUI foundation (PR A)

- **Status:** PR open for owner review on `feat/tui-foundation`.
- **Done:** layered Ratatui interface: design tokens (with limited-color and
  monochrome themes), shared layout geometry, rope logo art with gradient,
  pure app reducer returning effects, terminal lifecycle guard with
  restore-on-drop and panic hook, launch splash with skippable 600 ms reveal
  and reduced motion, welcome screen with keyboard and mouse selection,
  experimental `recall tui` command. The plain REPL remains the default and
  `recall chat --plain` is accepted explicitly.
- **Evidence:** fmt, Clippy `-D warnings` and the workspace suite pass
  locally (171 tests: 167 unit, 4 CLI). Screens are tested against Ratatui's
  TestBackend; the terminal guard is tested on drop and during unwind. A real
  terminal session has not been recorded yet.
- **Next:** owner review; then PR B (auth screen), PR C (TUI chat), and the
  remaining TUI PRs.

## 2026-12-12 · Session UX and streaming replies (PR #7, stacked on #6)

- **Status:** PR open for owner review on `feat/session-ux`.
- **Done:** streamed Savant replies (SSE parser with split-frame, keep-alive,
  `[DONE]` and truncation handling, plain-JSON fallback); startup panel with
  version, model, connection, project and tips; explicit "Key received"
  confirmation after the hidden prompt; clearer save prompt. ASCII-only
  session output.
- **Evidence:** fmt, Clippy `-D warnings` and the workspace suite pass
  locally (134 tests: 130 unit, 4 CLI). SSE parsing is unit-tested; a real
  streamed response has not been observed yet (no key).
- **Next:** owner review and merge after #6; then project tools.

## 2026-12-12 · Interactive session, sign-in and cross-platform groundwork (PR #6)

- **Status:** PR open for owner review on `feat/interactive-session`.
- **Done:** bare `recall` enters an interactive session on a terminal (piped
  input keeps the demo); `recall chat`; sign-in menu with hidden key prompt;
  OS credential store with session-only fallback; `/login`, `/status`,
  `/logout`, `/help`, `/clear`, `/quit`; free-form multi-turn chat with its own
  history, cancellation, truncation and error handling; per-OS path
  resolution; `recall support` matrix; macOS added to CI; ADR 0001 and 0002;
  roadmap reconciled to the 14-phase plan.
- **Evidence:** fmt, Clippy `-D warnings` and the workspace suite pass locally
  (129 tests). Interactive dispatch is tested with injected streams; no
  manual terminal run has been recorded yet.
- **Blocked:** live chat and the first live smoke test need a SubQ key entered
  by the owner; no key has been used in development.
- **Next:** owner review, then project tools (list/search/read) on the merged
  session.

## 2026-12-12 · Long-context comparison and durable recovery (PR #5)

- **Status:** PR open for owner review on `feat/phase3-evidence-replay`.
- **Done:** frozen-snapshot model with manifest digests and provenance (the
  synthetic Orion history is labeled; date-fns v4.1.0 is pinned by a committed
  hash-verified manifest with a fetch script, content not vendored); three arms
  (recent-history, BM25 + symbol neighbors following rename links, full
  context) each recording selected files, bytes and approximate tokens; a
  comparison runner scoring first-pass decisions with tie detection and a
  governing-event ablation; a scorecard in Markdown and JSON; a durable
  operation journal with write-ahead intent, recovery without re-execution, an
  uncertain outcome that is never retried, and patch-bound test evidence;
  `recall compare` and `recall journal` commands.
- **Evidence:** Clippy `-D warnings` clean; 100 tests pass locally (96 unit, 4
  CLI). Offline only: comparison outcomes are scripted and labeled as such in
  every scorecard; no model was called. Latency and cost are recorded as
  unmeasured.
- **Blocked:** the live three-arm comparison and the real date-fns evidence
  run await `SUBQ_API_KEY`.
- **Next:** owner review; then, with a key, one live A/B/C run and the
  comparison, followed by the competition demo recording.

## 2026-12-12 · Working edit loop (PR #4, merged)

- **Status:** merged as `c633652`.
- **Done:** bounded typed edits validated against a disposable workspace
  snapshot; unified diff; Atlas record with span resolution; trusted harness;
  observe/decide/edit/verify/repair-once loop; saved sanitized records;
  `recall run` and `recall replay`. 80 tests passed; remote CI green.
- **Blocked:** live A/B/C run pending (no `SUBQ_API_KEY`).
- **Next:** long-context comparison and recovery (done above).

## 2026-12-12 · Phase 2 Savant adapter (PR #3, merged)

- **Status:** merged as `4f18c2c`.
- **Done:** provider-neutral request with an opaque candidate map and strict
  schema; decision validation; secret rejection; sanitized receipts;
  `FakeTransport` plus the direct SubQ HTTP adapter; dry-run manifest;
  `recall decide`. 55 tests passed; remote CI green.
- **Blocked:** live smoke call pending (no `SUBQ_API_KEY`).
- **Next:** working edit loop (done above).

## 2026-12-12 · Phase 1 offline experiment (PR #2, merged)

- **Status:** merged as `174f0b9`.
- **Done:** Cargo workspace with one crate, SHA-256, civil time with separate
  local wall clock and UTC instant, the Orion fixture (A/B/C), an independent
  grader, `recall demo`, CI for Windows and Linux plus a link check.
- **Evidence:** fmt, Clippy and 35 tests passed; remote CI green.
- **Next:** Phase 2 Savant adapter (done above).

## 2026-12-12 · Repository foundation (PR #1, merged)

- **Status:** merged as `d7c9fd7`.
- **Done:** base commit `5ef249c` on `main`; README, CONTRIBUTING, SECURITY,
  MIT LICENSE, templates, release guidelines, architecture, roadmap and this
  file.
- **Next:** CI baseline and the offline experiment (done above).
