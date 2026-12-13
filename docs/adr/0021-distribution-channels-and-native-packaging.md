# ADR 0021 · Distribution channels and native packaging

- **Status:** Proposed (2026-12-14). The three channels are the owner's choice; package names, the preview version and the first publication await owner approval.
- **Context:** Recall is one Rust engine with a terminal surface (`recall`). There is no published package today: users build from source. The owner wants three installation channels - a Windows PowerShell installer, npm and Cargo/crates.io - backed by versioned native artifacts on GitHub Releases. The executable name is `recall`. Native dependencies (bundled SQLite through `rusqlite`, the C sources of `tree-sitter` and `tree-sitter-rust`) mean a native toolchain is needed to build from source, which is friction the binary channels should remove. Publication is not authorized yet; the first preview is targeted only after the Atlas-in-chat milestone passes acceptance.

## Decision

1. **One engine, three thin delivery mechanisms.** The agent is never reimplemented in JavaScript or PowerShell. Cargo ships the Rust source; npm ships a small launcher plus the prebuilt executable; the PowerShell installer downloads the Windows executable. Every channel runs the same `recall` binary built from the same commit.
2. **One version source.** `[workspace.package] version` in `Cargo.toml` is the only hand-maintained version. `Cargo.lock` follows it, every in-app version surface reads `CARGO_PKG_VERSION`, npm metadata is generated from it at pack time (`packaging/npm/build.mjs`), the installer takes an explicit `-Version`, and the release workflow refuses a requested version that differs from the manifest.
3. **Cargo package identity.** crates.io already has `recall` (pimlabs) and `recall-cli` (OriginalMHV), so the registry package is `recall-agent` while `[lib] name = "recall"` and `[[bin]] name = "recall"` keep every internal import, `cargo run --bin recall` and `cargo install --path crates/recall` working. Two names remain available on crates.io and npm: `recall-agent` (recommended for consistency across channels) and `recall-code`. Availability is point-in-time evidence, not ownership.
4. **npm: launcher plus platform packages.** The main package contains a ~100-line CommonJS launcher and `optionalDependencies` on one package per platform (`<name>-win32-x64-msvc`, `-linux-x64-gnu`, `-darwin-x64`, `-darwin-arm64`, ...). Each platform package carries one native executable and declares `os`/`cpu`, so npm installs exactly the matching binary. The launcher resolves it, spawns it with inherited stdio and forwards arguments, exit codes and signals. No postinstall download, no network at first run, no engine logic in JavaScript.
5. **Windows: a verified user-level installer.** `scripts/install.ps1` (PowerShell 5.1 and 7+) downloads an explicit version over HTTPS from the official GitHub release, verifies SHA-256 against the release's `SHA256SUMS` before extracting, installs under `%LOCALAPPDATA%\Programs\Recall` without administrator rights, replaces atomically with rollback, detects other channels without touching them, and updates the user PATH without expanding or corrupting other entries. Uninstall removes only what it installed; `%APPDATA%\Recall` and `%LOCALAPPDATA%\Recall` (credentials, preferences, history) are preserved.
6. **GitHub Releases are the artifact source, not an automatic publisher.** A manual, version-checked workflow builds on native runners for Windows x64 (MSVC), Linux x64 (GNU), macOS ARM64 and macOS x86_64 (while the runner exists). Each target produces a versioned archive (`recall-<version>-<target>.zip|tar.gz`) containing the executable, `LICENSE` and `README.md`, plus a per-artifact SHA-256 and a combined `SHA256SUMS`. The workflow has read-only repository permission, uses no secrets and only uploads workflow artifacts; creating a release, tagging, npm publishing and `cargo publish` stay explicit owner actions.
7. **No unsupported claims.** Windows ARM64 and Linux ARM64 have no release artifact until one is built and verified. The docs say which channels exist, which are rehearsed locally and which are published - never that an unpublished package is available.

## Alternatives considered

- **npm postinstall download from GitHub Releases:** rejected for the primary path. It needs network access during install, duplicates integrity logic in JavaScript, and fails behind proxies or offline caches. The platform-package design gets integrity from the npm registry itself.
- **One npm package with every platform binary:** rejected - several times the download for every user.
- **One npm package containing only the current platform binary:** rejected - a package version is one tarball, so it cannot serve other platforms.
- **A JavaScript reimplementation of the CLI:** rejected; it would fork behavior and drift from the engine.
- **MSI or an always-admin machine-wide install:** rejected for the first preview. A per-user install needs no elevation; an MSI can come later if enterprises ask.
- **Publishing as `recall` on crates.io/npm:** not possible without taking over another owner's package; names are never assumed.
- **Automatic release on tag push:** rejected. The owner alone decides when a build becomes public; the workflow is manual and cannot publish.

## Consequences

- A release involves several npm packages (one launcher plus one per platform), published together with the same version. The owner checklist in `docs/RELEASING.md` records the order and the verification.
- Platform npm packages must be packed on their matching OS so file modes (the Unix executable bit) are preserved.
- `cargo install recall-agent` compiles native C dependencies, so it needs a C toolchain; the binary channels do not.
- Windows SmartScreen warns about unsigned executables. Code signing is an owner decision with a certificate cost; until then the installer verifies SHA-256 and the warning is documented honestly.
- macOS binaries are unsigned and unnotarized, so Gatekeeper blocks them until the owner decides on signing. The docs say so.
- Availability of names and of the macOS x86_64 runner is verified again before publication.
