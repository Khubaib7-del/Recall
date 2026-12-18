# Contributing to Recall

Thanks for your interest. Recall is an early-stage project with a published
beta (`0.3.0-beta.1`): the engine already covers the terminal workspace,
project tools, the Atlas source graph, reviewed and compiler-verified edits
with recovery checkpoints, and three distribution channels. The most useful
contributions right now are design discussions, documentation fixes and small,
well-tested code changes.

Try the beta with `npm install -g recall-agent@beta`,
`cargo install recall-agent --version 0.3.0-beta.1 --locked`, or the Windows
installer attached to the [release](https://github.com/Khubaib7-del/Recall/releases).

## Ground rules

- Be respectful and assume good faith. Harassment or personal attacks are not
  tolerated.
- Never commit credentials, tokens, private paths, customer data or generated
  logs.
- Only the maintainer merges pull requests. Auto-merge is disabled.

## Workflow

1. **Open or find an issue.** For anything beyond a typo, describe the problem
   first so scope can be agreed before work starts.
2. **Branch from the current `main`.**
   `git switch -c feat/short-description origin/main`
3. **Make one coherent change per commit.** Use a conventional prefix:
   `feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`.
4. **Verify locally** (see Checks below).
5. **Open a pull request** using the template. Fill in the problem, the change,
   the verification commands and their real output summary, risk and rollback.
   Distinguish offline, mocked and live results.

## Checks

The workspace exists now, so these checks are mandatory for any code change:

```powershell
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo run --locked --offline --bin recall -- demo
```

CI runs the same commands on Windows, Ubuntu and macOS, plus a Markdown link
check, a runner-label check, and a Windows job that rehearses the PowerShell
installer. The first build may need network access to resolve dependencies;
runtime and the demo stay fully offline.

For documentation-only changes, verify that every relative link resolves,
images render, and Markdown still displays correctly.

Packaging changes also run the local rehearsals listed in
[docs/RELEASING.md](docs/RELEASING.md) (`cargo package`, the npm pack/install
test and the PowerShell installer test). Release workflows are manual,
read-only and never publish from a pull request, a commit or a fork.

Never report a check as passing unless you ran it. If something could not be
run, say why in the pull request.

## Commit and PR identity

Configure your own Git identity for your commits. Do not reuse or change the
maintainer's local identity. Do not add `Co-authored-by` or other attribution
that was not actually involved.

## What we expect in a good PR

- A focused diff that solves one reviewable problem.
- Tests for behavior changes, or a clear explanation of why none are possible.
- No unrelated reformatting mixed into functional work.
- Honest documentation: no fabricated benchmarks, badges or capabilities.
- Updated `PROGRESS.md` only if the change affects current project status.

## Real-time collaboration

For the current maintainer workflow, AI-assisted development happens in
OpenCode; see `AGENTS.md` and `OpenCode-PRs.md` in the repository root. Those
files describe the maintainer's process, not requirements for outside
contributors.

## License of contributions

By submitting a pull request you agree that your contribution is licensed
under the project's [MIT License](LICENSE).
