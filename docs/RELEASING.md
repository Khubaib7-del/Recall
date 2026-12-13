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
