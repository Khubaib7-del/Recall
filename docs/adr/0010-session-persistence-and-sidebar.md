# ADR 0010 · Local session persistence and the conversation sidebar

- **Status:** Accepted (2026-12-12)
- **Context:** Conversations were memory-only, so every restart lost them, and the sidebar had no data to show. The interface also regressed on scrolling because the production loop stopped feeding post-render measurements back to the reducer.

## Decision

1. **Post-render feedback is one shared function.** `tui::post_render_events` drains the renderer's measured viewport into a `ViewportInfo` event. Both the production loop and the integration harness call it, so a missing step fails the tests instead of only the user.
2. **SQLite via `rusqlite` (bundled)** at `<data dir>/history.db`. It gives atomic transactions, crash recovery (WAL + NORMAL), indexes for project-scoped listing and search, and a versioned schema (`PRAGMA user_version`) with explicit migrations. A newer schema is refused rather than corrupted. `rusqlite` 0.40 supports MSRV 1.85; the bundled engine needs no system SQLite.
3. **The store is engine-level** (`session_store.rs`), independent of the TUI, so the desktop client can reuse it. Sessions carry stable IDs, project, title, model and timestamps; messages carry IDs, turn numbers, role, the **original Markdown**, a completed/cancelled/failed state and provider usage JSON when available.
4. **Privacy is explicit.** No API keys, credential values, headers, reasoning or raw provider payloads are stored - there are no columns for them and a test checks the schema. Local history is opt-in/out via `RECALL_HISTORY=off` or `/history`, and session-only mode uses an in-memory store so nothing touches disk. Local history is never training data, analytics or an export path; the learning contract's gates apply before any future use.
5. **Titles are deterministic** from the first user message (no model call), with manual renaming.
6. **The sidebar is presentation over the store.** It is docked when the terminal is at least 100 columns wide and an overlay drawer otherwise; conversation layout is computed from the remaining area. It supports search, resume, rename (confirm), delete (confirm), keyboard and mouse, and its own scrolling.
7. **Session switches are refused during streaming**, and request IDs plus session IDs prevent a late response from landing in another conversation. Cancelled partial answers are marked and excluded from provider history by default.
8. **Mouse wheel routes by pointer position** - overlays first, then sidebar, composer, transcript - because a direction-only event cannot know which panel the user pointed at.

## Alternatives considered

- **JSONL files per session:** simple, but search, grouping and atomic multi-row writes would be hand-built; SQLite is the established local choice and the requirement asked to evaluate it.
- **In-memory only with export commands:** loses history on crash, which the recovery requirement rejects.
- **Persisting by default in session-only mode:** rejected; history mode is an explicit preference.
- **Storing rendered Markdown:** rejected; presentation is derived and can change, the original text cannot be reconstructed from it.

## Consequences

- The default is local history with an explicit off switch; nothing leaves the machine.
- The bundled SQLite adds build time (a C compile) but no system dependency.
- `Operation::attempt` accounting and full-text search remain future work; search matches titles today.
- The sidebar's Settings and Account rows appear only when those features exist.
