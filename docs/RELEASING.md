# Release guidelines

The maintainer alone approves, tags and publishes releases. Nothing in this
document authorizes automation to publish on its own.

## Versioning

Recall follows [Semantic Versioning](https://semver.org/) for its public
surfaces: the CLI commands and output contracts, the SDK, and on-disk state
formats.

- `MAJOR` for incompatible changes to those surfaces.
- `MINOR` for backward-compatible capabilities.
- `PATCH` for backward-compatible fixes.
- Pre-release identifiers (`-alpha.N`, `-beta.N`, `-rc.N`) until the engine
  contract is stable. `v0.1.0-alpha.1` was the first preview;
  `v0.2.0-alpha.1` is the current one.

## When a release is warranted

After each merged PR the maintainer assesses readiness:

- A documentation-only merge does not require its own release.
- Group related PRs into a tested milestone instead of tagging every merge.
- A release requires all mandatory checks to have passed on the exact merged
  commit being tagged.

## Required evidence before tagging

1. The target commit is the intended merged commit (verify after squash or
   rebase merges).
2. Formatting, Clippy, tests and any phase acceptance checks passed on it.
3. The tag is unused locally and on the remote.
4. Release notes list merged PRs, tested platforms, installation, known
   limitations, upgrade and rollback notes.
5. No unsupported benchmark or capability claims appear in the notes.
6. The maintainer gave explicit approval for the version and the commit.

## First packaged preview

The proposed preview is `0.3.0-beta.1`. The version and commit require
maintainer approval. Follow the milestones in the [roadmap](ROADMAP.md).
Prepare packages locally in PR #29, rehearse the full coding workflow
after #33 and exercise recovery in #34. Target publication after #35
once Atlas chat passes a real-project test, including stale evidence,
ambiguous results and denied sharing.

1. Confirm registry names and ownership, inspect package contents and
   match the CLI, Cargo and npm versions. Test clean install, upgrade,
   rollback and removal in disposable environments. Preserve user data.
2. If a release preparation PR is needed, repeat checks on its merged
   commit. Tag only that approved commit, using an unused annotated tag.
3. Publish the GitHub prerelease with tested Windows artifacts and
   checksums. Verify a clean PowerShell install from those assets.
4. Publish the matching npm preview under the beta channel and the
   crates.io prerelease. Test each explicit version in a clean environment
   and verify the executable path, version and offline Atlas smoke test.
5. Record working install commands and links only for verified channels.
   If a channel fails, stop promotion. Never replace the tag or silently
   substitute a different build.

This preview does not determine the stable release date.

## Procedure (maintainer)

```powershell
git fetch origin
git switch main
git pull --ff-only
git rev-parse HEAD            # must equal the approved commit
git tag -a v0.x.y-alpha.N -m "Recall v0.x.y-alpha.N"
git push origin v0.x.y-alpha.N
```

Then publish the approved release notes through GitHub Releases. Never move or
reuse an existing tag. Verify the remote tag, release link and any artifacts
afterward.

## Changelog

Release notes are compiled from merged PR titles and bodies. Every entry
states what changed and how it was verified; performance entries require
measured numbers with the environment that produced them.
