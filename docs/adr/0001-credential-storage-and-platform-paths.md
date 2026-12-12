# ADR 0001 · Credential storage and platform paths

- **Status:** Accepted (2026-12-12)
- **Context:** Recall must run on Windows, macOS and Linux with one engine.
  Provider keys are the most sensitive state it touches, and a locked or
  missing keyring must not degrade into a plaintext file.

## Decision

1. **One small interface.** `CredentialStore` exposes `get`, `set`, `delete`,
   `is_persistent` and `label`. `AuthState` sits above it and tracks one
   `CredentialStatus`: absent, present, verified, rejected or temporarily
   unavailable.
2. **Native store, session fallback.** `KeyringStore` uses the OS facility
   through the `keyring` crate: Windows Credential Manager, macOS Keychain,
   Linux kernel keyring (`linux-native`, no D-Bus dependency). Where the store
   is unavailable or locked, credentials live for the session only and the
   limitation is stated. There is no plaintext fallback and no hand-edited
   JSON.
3. **Secrets are wrapped.** `Secret` has a redacted `Debug`. No error, log or
   record prints the value. Tests use a sentinel and assert it never appears.
4. **Status semantics.** A 401/403 marks the credential rejected and it is not
   reused. A 429, timeout, network error or 5xx marks the provider temporarily
   unavailable and keeps the credential. Verification success marks it
   verified.
5. **No-echo input** comes from `rpassword`; a key is never accepted as a
   command argument or parsed as chat.
6. **Platform directories** (`PlatformPaths`) follow each OS convention
   (APPDATA/LOCALAPPDATA, Application Support, XDG) with `RECALL_CONFIG_DIR`
   and `RECALL_DATA_DIR` overrides. The OS family is an explicit input so each
   convention is testable from any host.

## Alternatives considered

- **Plaintext config file:** rejected; violates the security requirement.
- **Environment variable only:** kept as an automation option
  (`SUBQ_API_KEY`), but it is inherited by child processes and unsuitable as
  the primary store.
- **Own credential encryption:** rejected; reinventing OS key storage adds
  risk without benefit.
- **`dirs` crate for paths:** unnecessary for four env lookups; a small
  resolver keeps the dependency count down.

## Consequences

- `keyring`, `rpassword` and `ctrlc` join the dependency set; `keyring` is
  pinned to 3.x because 4.x requires rustc 1.88 while the project supports 1.85.
- Linux desktop/session keyrings vary; headless sessions fall back to
  session-only credentials, which is documented rather than hidden.
- Logout forgets local state only and never claims remote revocation.
