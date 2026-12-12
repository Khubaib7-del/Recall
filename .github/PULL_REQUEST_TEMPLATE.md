## Problem

<!-- What is broken or missing? Link the issue if one exists. -->

## Change

<!-- What does this PR do, and why this approach over the alternatives? -->

## Verification

<!-- Paste the commands you actually ran and summarize real results.
     Distinguish offline, mocked and live checks. Never invent output. -->

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Docs-only PRs: list the links and rendering checked instead.

## Risk and rollback

<!-- What could break, who is affected, and how to revert? -->

## Scope checklist

- [ ] One coherent change; unrelated edits are in a separate PR
- [ ] No secrets, private paths, customer data or generated logs committed
- [ ] Tests added or updated for behavior changes, or explained why not
- [ ] Documentation updated where behavior or commands changed
- [ ] Claims are supported by measured results, or labeled as unverified
- [ ] `PROGRESS.md` updated if project status changed
