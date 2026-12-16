# 0029 · Session storage lifecycle, record replay and truthful CLI arguments

Date: 2026-12-17
Status: Accepted (implemented by PR #37)

## Context

The PR #36 audit found (R36-A2, I1-I7, M1-M5): `/clear` kept the stored session
and turn counter, so later messages were appended to the cleared conversation;
messages could restore out of order when several shared a timestamp; two
processes opening a fresh database raced the schema creation; legacy adoption
used an unescaped `LIKE` prefix; the delete confirmation resolved its target at
Enter rather than when it opened; store methods took a bare session id with no
workspace filter; switching history storage silently discarded the visible
transcript; deleted rows remained in SQLite free pages and the WAL;
`replay <run-id>` joined the id directly, so `..\..\x` read outside `runs/`;
`compare`/`longcontext` ignored record write errors; `run --dry-run` performed a
real run and wrote a record; several commands ignored extra arguments; and
there was no `-h`/`--help`.

## Decision

1. **`/clear` is a detach, not a deletion.** It runs the same transition as
   `/new`: the visible context is cleared, the stored conversation is
   detached, and conversation state (turn counter, agent state, usage,
   viewport, draft) resets. The previous conversation stays saved and can be
   reopened; only deletion removes it. Both commands leave a clean workspace;
   their notices differ in what they explain.
2. **Deterministic restore.** Messages are ordered by `turn, rowid`. Insertion
   order is the chronological truth; `created_at` has one-second resolution and
   text ids are not monotonic. No migration is needed and existing databases
   keep working.
3. **Serialize schema creation.** Migrations run inside an immediate (write
   locked) transaction, re-read `PRAGMA user_version` after the lock is
   acquired and create objects idempotently. A busy timeout waits for the
   other process instead of failing into session-only mode.
4. **Adoption is literal and unambiguous.** The prefix must use the session-id
   character set, is escaped for `LIKE`, and must match exactly one legacy
   conversation; an ambiguous prefix is refused with a request for a longer
   one.
5. **Confirmations bind their target.** The delete confirmation records the
   session id and title when it opens; a later selection change, refresh or
   late event cannot redirect it. The footer shows the target.
6. **Workspace ownership is a storage rule.** Every stored-session operation
   (load, restore, rename, delete, append, count) takes the project identity
   and enforces it in SQL, inside the same transaction as the write. Callers'
   correct selection is not the only defense.
7. **Storage switches never lose the transcript.** Changing history mode
   keeps the open conversation visible and detaches it from the old store.
   Moving to local storage *holds* writes until the owner explicitly runs
   `/history save`; a session-only transcript is never persisted without that
   permission. The old saved copy remains on disk.
8. **Deletion reduces residue, without overclaiming.** Connections enable
   `secure_delete`; deletion checkpoints and truncates the WAL and vacuums the
   database. This lowers recoverable data; backups, OS caches, snapshots,
   filesystem/SSD behavior and copies made by the user are out of scope and
   not claimed.
9. **Replay trusts only validated identifiers.** A run id must be one portable
   path component (no separators, drive letters, ADS, parent components,
   control characters, reserved device names or leading/trailing dots), is
   validated before any filesystem access, and the canonical record must stay
   inside the runs directory. The record must be a JSON object whose `run_id`
   agrees with the requested one. `save` validates ids too.
10. **Arguments are honored or rejected.** `run --dry-run` is a preview only:
    no transport, no harness, no workspace change, no record. Contradictory
    mode flags are errors. Commands with no arguments reject extras, help
    works globally and per command, and `--home` cannot combine with
    `--resume`. Persistence commands report a write failure and print a saved
    path only after the write succeeded.

## Alternatives considered

- Letting `/clear` keep the session but rename it: still appends to the
  cleared conversation, which the audit explicitly ruled out.
- Adding a sequence column: a migration for something `rowid` already
  provides.
- Saving the carried-over transcript automatically on switching to local:
  violates the explicit-permission rule.
- Trusting UI selection for workspace scoping: the audit showed the boundary
  must enforce it.
- Silently ignoring extra arguments (the previous behavior): a typo can
  trigger an unintended live or deleting action.

## Consequences

- `/clear` and `/new` are mechanically the same transition; the difference is
  the explanation shown, and deletion remains the only destructive action.
- Deletion is slower for large databases (vacuum), which is accepted for an
  explicit action.
- A conversation carried from session-only mode is not stored until
  `/history save`; the sidebar shows the storage mode so the state is visible.
- `recall replay` refuses ids it previously attempted to read; no valid
  historical record id is affected.
- Scripts that passed ignored extra arguments now get exit code 2.
