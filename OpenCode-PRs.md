# Recall • Owner-reviewed PR workflow

Savant chooses the working conventions, CI layout, scope of each PR and release cadence. Document the decisions in CONTRIBUTING.md. These are the owner's review boundaries.

## Before the first change

Inspect the current branch, tracking status, existing repository instructions, default branch, remote owner, release tags, automation and pending edits. A missing Git repository requires a bootstrap decision. Ask for the intended existing remote or permission to create a repository and its initial base. Respect the owner’s visibility choice. Never invent a GitHub URL, overwrite an existing history or silently create a public repository. Prepare the local documentation while remote setup is pending.

Separate private planning notes from distributable project files. If an untracked folder contains research, propose a curated public subset. Preserve original notes locally. Review filenames, embeds, contact details, source rights and the actual staged diff. Never stage the entire workspace indiscriminately.

## Local commit identity

After the owner confirms the repository and it exists, apply the owner-provided identity before the first commit. Run from the Recall root in PowerShell. Skip this step on other contributors' machines where the private file is absent.

```powershell
$identity = '.opencode/commit-identity.local.gitconfig'
if (Test-Path -LiteralPath $identity) {
    git config --local user.name (git config --file $identity user.name)
    git config --local user.email (git config --file $identity user.email)
    git var GIT_AUTHOR_IDENT
    git var GIT_COMMITTER_IDENT
}
```

Verify both identities match the supplied values before committing. Keep the identity file ignored and never change global settings. The author email is visible in published commit metadata.

## Meaningful commits

Use one coherent, reviewable intent per commit. Preserve a working state where feasible. Pair implementation with its relevant tests. Split unrelated formatting, feature work and dependency changes. State the motivation when the diff cannot explain it. Use the configured author. Never invent attribution or sign on the owner's behalf.

Examples to adapt

- `docs: explain how Recall checks historical requirements`
- `test: distinguish legacy renewals from elapsed billing days`
- `feat: reject proposals tied to a stale source snapshot`
- `fix: reconcile completed checks after the observer disconnects`

Avoid blanket “update files”, noisy progress-only commits and fabricated green checks. Inspect staged changes, run scope-appropriate checks and report failures. A docs-only PR needs link, image and rendering checks. A Rust PR should show formatting, tests, Clippy and a reproducible command.

## Pull requests

Branch from the verified base for each reviewable outcome. Prefer small PRs. Name the problem, explain the change and alternatives, give reproducible verification, include risk and rollback, and distinguish local, mocked and live results. Add safe screenshots when they clarify behavior. Use only an authorized remote and publishing scope. If publication is pending, supply the branch, title and paste-ready PR body.

**The owner merges every PR.** Never self-approve, enable auto-merge or use another PR to bypass review. Resolve feedback on the same branch with meaningful follow-up commits. Avoid rewriting shared history. After the owner merges, fetch and verify the actual merged commit, including squash or rebase merges, before using it as the next base.

## Release checkpoints

After each confirmed merge, assess release readiness. Group related PRs into a tested milestone. A documentation-only merge does not require its own release. Recommend an appropriate version and explain compatibility, including prerelease status. An example first preview tag is `v0.1.0-alpha.1`. Check existing versions first.

Prepare a changelog and release notes referencing merged PRs, tested platforms, installation, known limitations, upgrade and rollback. Verify the target is the intended merged commit, release checks passed, the tag is unused locally and remotely, and automation will not publish unexpectedly. Obtain the owner's explicit release approval for the version and commit. Only then create the annotated tag against that exact commit and publish the approved release through the chosen workflow. Never move an existing tag. Verify the remote tag, release link and artifacts. Distinguish a proposed release from a published one.

## First repository PR

OpenCode owns the public README, SECURITY.md, CONTRIBUTING.md and licensing work. Use the supplied banner at docs/brand/recall-banner.svg and link the white and black logo variants. Include purpose, project maturity, verified quickstart when available, provider roles, independent evidence, limitations, contribution links, vulnerability reporting and the SubQ Contextmaxxing Competition. Make no prize or performance claims without supporting results.

Ask the owner about the license and copyright holder if unknown. Provide a short recommendation and wait for the owner's selection before adding license terms. Verify a private security contact or enabled private reporting mechanism. Never invent an email address, response SLA, badges, package releases or runnable commands. Document any pending decisions in the PR summary.
