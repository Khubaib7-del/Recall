# ADR 0011 · Workspace identity, render-cache identity and preferences

- **Status:** Accepted (2026-12-13)
- **Context:** Five related identity bugs survived the session/sidebar PR. History was scoped by folder name, so two unrelated checkouts named the same shared conversations. The Markdown cache keyed entries by index and text length, so a different message of equal length could reuse another conversation's render. Sidebar hit-testing used its own arithmetic, off by one against the header and blind to interleaved date labels, and its scroll offset was unbounded. Chat rectangles were computed separately from mouse hit-testing, the empty-state composer sat at the bottom away from the branding, and storage mode was a flag that did not actually swap the store.

## Decision

1. **Workspace identity is the root, not the name.** The identity is the normalized repository root: canonicalized (symlinks and junctions resolved), the Windows `\\?\` verbatim prefix stripped, `/` separators, and case-folded on Windows. A digest of it (`p-<16 hex>`) is the persistent ID; the folder name is only a display label. A Git worktree contributes its checkout root, so separate checkouts never share history implicitly.
2. **Schema v2 separates identity from labels.** `sessions.project_id` carries the identity and the legacy `project` column stays as the human label. A `projects` registry records `id → name, root, last_seen`. Rows written before identity existed keep `project_id NULL` and are invisible to every project, including one with the same name; `/legacy` lists them and `/legacy adopt <id-prefix>` is the only way in. Nothing is deleted automatically.
3. **Render caches are keyed by content.** One cache entry is identified by the SHA-256 of the message text plus width, a theme fingerprint and completion state. The cache is bounded (256 entries, FIFO eviction) and reset whenever the conversation identity changes (`/new`, `/clear`, session switch) through a generation counter.
4. **One geometry.** `layout::WorkspaceRects` computes the sidebar, conversation column, header, transcript, status, composer and footer once; rendering, wheel routing, composer hit-testing, the jump button and the popup (offset by the conversation column) all consume it. The empty-state home composition is a shared `HomeLayout`, so the composer is drawn and clicked directly under the branding.
5. **The sidebar list is one row sequence.** Date labels and sessions are grouped once, and both drawing and hit-testing walk that sequence, so a label is never selectable and the session after it keeps its true index. Buckets use calendar days, not elapsed hours. Scroll is clamped to the list length, the selection is kept visible, and the mouse can hover and click rows; clicking the composer returns keyboard focus to it.
6. **Preferences are explicit and local.** `/settings` opens an accessible overlay for history storage and reduced motion. Values persist as `key=value` text in `preferences.conf` with documented precedence: environment override, then saved file, then default. Changing storage swaps the live `SessionStore` (disk SQLite or in-memory), and a failed disk open reports session-only instead of claiming persistence.

## Alternatives considered

- **Keep the folder name as the key and hash the path into the title:** rejected; listing and search would still mix unrelated projects.
- **Auto-adopt legacy sessions on first run:** rejected; it could attach another project's history to the current one.
- **Key the Markdown cache by entry index and text length (the old behavior):** rejected; the collision was reproduced with two equal-length messages.
- **Separate layout math for drawing and hit-testing:** rejected; it produced the sidebar off-by-one and the popup mismatch.
- **Persist preferences in the database:** rejected; preferences are needed before any store is opened, including in session-only mode.

## Consequences

- Existing history stays on disk but is not listed until adopted; adoption is explicit and prefix-based.
- A read-only config directory produces a notice, never a failed session.
- Search still matches conversation titles; full-text search remains future work.
- Theme selection remains an environment setting for now; only storage and motion are in the overlay.
