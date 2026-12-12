# Recall · OpenCode operating agreement

The owner chooses direct **SubQ Savant 1.4 / Max** for development. Keep this chat model for design, code, reviews, research synthesis and writing. If the provider visibly says OpenCode Free or a different model is required, alert the owner before proceeding and identify the intended provider. If you cannot inspect the picker, do not claim you verified it.

## Development and runtime

Use direct SubQ Savant 1.4 throughout development, including planning, code, reviews, documentation and PR work. Never invoke /snap or request a model switch for development. Snap 1.3 is a future Recall runtime integration through the Decisions API. Preserve its Phase 4 design and keep secrets outside source control.

The designated repository is https://github.com/Khubaib7-del/Recall. Verify origin and remote history before working. If the remote remains empty, propose the smallest base commit and obtain owner approval before the first push to main. All substantive changes go through owner-merged PRs.

## Collaboration

Read the current user request and [the PR guide](OpenCode-PRs.md). Choose a workflow and PR boundaries that fit the actual repository. The owner alone merges. Never enable auto-merge, push directly to the default branch, publish a release or create a tag without explicit authority for that action. Preserve unrelated edits. Keep internal research, personal paths, keys, raw prompts and generated logs out of public commits.

The first assignment is repository preparation. Savant-Build.md governs subsequent engineering phases. The terminal interface is authorized (owner decision, Phase 11 pulled forward): build it in Rust with Ratatui and Crossterm on the shared engine, and keep the plain REPL available as `recall chat --plain`. Report the proposed branch, intended changes, checks, resulting commit IDs if any, PR status and the next owner action. Never invent test outcomes, user identities, remotes or deployment status.

