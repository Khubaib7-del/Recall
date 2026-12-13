# ADR 0017 · Bounded edit proposals, exact diff review and owner-approved application

- **Status:** Accepted (2026-12-13)
- **Context:** ADR 0014 closed with the read-only agent loop as the boundary for edit-and-verify work: a new tool kind should join the catalog, pass the same validation, consent, budget and evidence path, and return a diff for owner review. The model can now read a real project but cannot change it. The next capability is a real file change - starting with the acceptance request "create one self-contained responsive login `index.html` with inline CSS/JS" - while keeping the user's checkout under the owner's control. The model's proposal is untrusted, the filesystem is concurrent, and a "yes" must never authorize bytes the owner did not see.

## Decision

1. **A proposal, never a write.** The model gains one tool, `propose_file_edits`, taking 1-3 whole-file patches: a workspace-relative `path`, the complete new `content`, and `expected_sha256` (the whole-file digest from an earlier read, required for an existing file; `null` for a new one). `ToolRequest::execute` stays read-only for this kind: it validates, reads the base through the authorized scope, stages the proposed bytes in a disposable copy and returns an `EditProposal` with an exact diff preview. The checkout is untouched at this point.
2. **Exact bytes, exact preview.** Proposed content is text only (UTF-8, no NUL). For an update, line endings follow the existing file's dominant convention (CRLF stays CRLF, LF stays LF) and a UTF-8 BOM is preserved; mixed endings are left exactly as proposed. The preview is a unified diff with three context lines per hunk from a bounded LCS (a prefix/suffix fallback beyond the table cap) and an explicit truncation marker. It is computed from the bytes read back out of the disposable copy, so the shown diff and the bound digest describe the same bytes.
3. **Approval is bound to the proposal.** The engine emits `PatchReviewNeeded`, enters `AwaitingPatchReview` and waits on a `PatchGate` (the terminal channel or a scripted test queue). The answer is `PatchReviewAnswer { proposal_id, decisions }`. The terminal drops late events by run identity, the worker ignores an answer for a superseded request, and the engine refuses an answer whose proposal identity or decision count does not match. A closed prompt or dropped channel is a rejection, never an implicit approval. Each patch gets its own decision.
4. **Application re-checks everything and fails closed.** Immediately before writing, each approved patch re-verifies the workspace identity, the canonical relative path (no alias resolution), the exclusion policy before and after resolution, that the final component is not a symbolic link, that a create target is still absent and an update target is still a regular file whose SHA-256 equals the base digest bound at review time. Parent directories must already exist; nothing is created implicitly, nothing is overwritten, and no path may leave the capability scope.
5. **Writes are verified, and a partial failure rolls back.** An update is staged in a sibling temporary file and swapped in (a backup step on Windows, where rename cannot replace); a create uses an exclusive create. The written digest is read back and compared to the approved digest. If a later patch fails or the run is cancelled between patches, every patch already written is rolled back in reverse order - restoring the saved original bytes or deleting the created file - and only when the file still holds this proposal's digest, so a concurrent change is never clobbered. The report names applied, rejected, rolled back and any rollback that failed.
6. **The terminal review is modal and explicit.** A full-width overlay lists every patch with its status, digests and exact diff, one decision per patch (`y` apply, `n` reject, `a`/`r` for all, Enter to confirm, Esc to reject all), scrollable by keyboard and wheel. Pending patches become rejections on confirmation; nothing is written before the confirmed answer reaches the engine.
7. **Limits are host-owned.** At most 3 patches, 48 KiB per patch, 96 KiB per proposal, 256 KiB per edited base file, 4,000 preview lines and a 15 s preparation deadline. The agent's own request, tool, observation and deadline budgets still apply.
8. **No execution.** This milestone writes files only: there is no shell, no compiler and no test runner. Verification of a written change (compiler diagnostics, real tests, repair) remains a later phase, and untrusted execution will need process isolation before it is added.

## Alternatives considered

- **Line hunks or search/replace edits supplied by the model:** rejected for this milestone. Whole-file content is unambiguous to apply and to bind by digest; fuzzy matching of a hunk is a new class of bug. The cost is that the model must return the complete file.
- **Applying automatically and offering undo:** rejected. The owner explicitly approves each patch before any mutation.
- **Trusting the modification time for drift detection:** rejected; only the content digest is authoritative.
- **Letting the model name the proposal or decision identity:** rejected; the host assigns the proposal id, and decisions are returned against it.
- **Persisting proposals across restarts or retrying an uncertain write:** deferred. An interrupted write is reported; the journal work in Phase 5 is the natural home for durable recovery.
- **Creating missing parent directories:** rejected for now; it would need directory rollback too. The failure is explicit and the model can propose a path that exists.
- **Running the project's tests after a write:** deferred to the verify phase; no arbitrary command execution is added by this ADR.

## Consequences

- Edits are limited to UTF-8 text files of at most 256 KiB base / 48 KiB proposed, with existing parent directories.
- The approval shown to the owner is the approval enforced: workspace, path, base digest, proposed bytes and proposal identity are all re-checked at apply time.
- A race between the final check and the write is still possible at the OS level; the capability handle bounds it to the workspace, and the read-back digest detects a wrong result, which then rolls back.
- Line-ending normalization means the written bytes can differ from the model's literal string; the preview and the digest always describe the normalized bytes.
- A blocking write already in progress is not interrupted by cancellation; the checkpoint stops the next patch and rolls back what was written.
- No syntax check, compiler or tests validate the content yet. A syntactically wrong file can be written with the owner's approval.
- Tool exchanges and proposals are not persisted, so a restart forgets an unapplied proposal.
