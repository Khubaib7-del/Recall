# ADR 0031 · Preview distribution: one version, a truthful MSRV and manifest-bound artifacts

- **Status:** Proposed (2026-12-18). The version (`0.3.0-beta.1`) and publication await owner approval; nothing is published.
- **Context:** PR #40 prepares the first installable preview through GitHub Releases (Windows PowerShell installer), npm and crates.io. An independent inspection of the merged tree found four inconsistencies before packaging: the workspace declared Rust 1.85 while the locked graph requires 1.90 (`tree-sitter-language` 0.1.9) and 1.88 (`globset`/`ignore`); the npm launcher advertised Linux ARM64 although the release workflow builds no such artifact; the development version was still `0.2.0-alpha.1`, past its tag; and a version string alone could not prove that an archive came from the intended commit. ADR 0021 fixed the channels; this record fixes the release identity and the minimum toolchain.

## Decision

1. **One proposed preview version.** `0.3.0-beta.1` is the proposed first packaged preview, set once in `[workspace.package] version`. The npm metadata is generated from it, the installer verifies the executable's reported version, and the release workflow refuses a requested version that differs from `Cargo.toml` or `Cargo.lock`. The existing alpha tags stay immutable. No stable-release claim is made.
2. **The MSRV is a tested claim, not an aspiration.** The declared minimum is Rust 1.90 because the locked dependency graph declares it; 1.90.0 compiles the whole workspace (all targets) and installs and runs the packaged crate. Cargo 1.85.1 refuses the same lockfile and names the incompatible crates, so the old 1.85 declaration was false. CI installs exactly the declared version, cross-checks it against `Cargo.toml`, and runs both the workspace check and the packaged-source install. Blind dependency downgrades are not used to preserve an unverified number.
3. **Only advertised platforms are dispatched.** The npm launcher and builder cover Windows x64 (MSVC), Linux x64 (glibc), macOS ARM64 and macOS x64 - exactly the release workflow's matrix. Linux ARM64 and Windows ARM64 are removed until an artifact is built and tested. Unsupported platforms and non-glibc Linux fail with a clear message. A cross-check test compares the builder, the launcher, the workflow and the documentation.
4. **A version is not tree identity.** Before building, the workflow peels any existing local or remote `v<version>` tag and refuses it unless it points at the dispatched commit; a tag at that commit is an intentional rebuild. Tags are never moved.
5. **Every archive carries a manifest.** Each native build records the version, source commit, Rust target, runner, rustc version, archive name and archive SHA-256 (plus the executable's SHA-256). The checksum job requires exactly the four expected archives - no missing, duplicated, unexpected or unsafe asset - verifies each manifest against the actual bytes, writes `SHA256SUMS` and `RELEASE-MANIFEST.json`, and re-checks the bytes independently.
6. **npm packaging distinguishes release from fixture mode.** `--release` requires the complete target set; `--fixture` is the explicit local mode. Both reject a target directory that does not belong to the matrix, a wrong executable name for the target, a binary that does not embed the requested version, and identical bytes under two targets. The install rehearsal runs offline against local tarballs only, checks that the launcher's optional dependencies exactly match the installed platform package and its version, and uses a prefix containing a space and Unicode. There is no postinstall download.
7. **User data and ownership rules are unchanged.** The PowerShell installer still verifies checksum and version before touching anything, keeps an ownership manifest, preserves modified files and unrelated data, and removes only what it owns. Matching checksums prove integrity, not publisher identity: binaries are unsigned and SmartScreen/Gatekeeper warnings are documented. Code signing and notarization remain owner decisions.

## Alternatives considered

- **Keep 1.85 and pin older dependencies:** rejected for now. It would trade a verified toolchain for an unverified one and risks losing fixes; the actual requirement comes from current tree-sitter crates. A future owner decision may revisit pinning.
- **Keep Linux ARM64 in the launcher:** rejected. It would advertise a package that cannot exist, and npm's optional-dependency resolution would fail at run time instead of install time.
- **Declare 1.90 without testing it:** rejected. The previous 1.85 claim is exactly how an untested MSRV becomes wrong.
- **Trust the version string in an archive name:** rejected. It does not bind the archive to a commit or to its bytes.
- **Move or delete the old tag when the version is reused:** rejected. Published tags are immutable.

## Consequences

- Users of the preview need Rust 1.90 or newer only for the crates.io channel; the binary channels are unaffected.
- The npm launcher has four platform packages for the preview, not five; adding another platform requires a release-workflow target first.
- A release is several artifacts that must be published together and verified against one manifest. The owner checklist in `docs/RELEASING.md` records the order.
- Intentional rebuilds of the same commit are possible; changed artifacts still require a new version.
