# Security policy

## Supported versions

Recall has one published preview (`v0.1.0-alpha.1`) and no stable release yet.
Security fixes are applied to `main` and to the latest preview.

| Version | Supported |
|---|---|
| `main` (pre-release) | Yes, best effort |
| `v0.1.0-alpha.1` | Yes, until a newer preview supersedes it |

## Reporting a vulnerability

Please do **not** open a public issue for a security problem.

1. **Preferred:** use GitHub's private vulnerability reporting on this
   repository: [Report a vulnerability](https://github.com/Khubaib7-del/Recall/security/advisories/new).
2. **Fallback:** email `khubaibnazeer8@gmail.com` with the subject line
   `Recall security report`.

A useful report includes:

- the affected file, command or component and its version or commit;
- what an attacker could do and the conditions required;
- minimal steps or a proof of concept that does not contain real secrets;
- whether the issue involves credentials, untrusted input, worker isolation,
  provider data handling or the permission model.

We will confirm receipt, investigate and coordinate a fix and disclosure
window with you. No response-time SLA is promised yet; we would rather be
honest than publish a number we cannot meet.

## Scope

The engine's threat model treats repository content, documents, tool output
and model responses as untrusted data. In scope: permission bypasses,
credential exposure, sandbox or worker escapes, unsafe operation retries,
prompt-injection paths that grant capabilities, and data sent to the wrong
provider. Out of scope for now: vulnerabilities in third-party models or
providers themselves (report those to the provider), and issues that require
an already-compromised machine account.

## Handling secrets

Never include API keys, tokens or personal data in an issue, pull request,
commit or prompt. Recall reads provider credentials at runtime and never
stores them in the repository.

### Credential handling in Recall

- The SubQ key is read with a hidden prompt and stored through one small
  interface: the OS credential store (Windows Credential Manager, macOS
  Keychain, Linux keyring) or, where that is unavailable or locked, for the
  session only. There is no plaintext fallback.
- `SUBQ_API_KEY` remains supported for automation. It is inherited by child
  processes, so prefer the credential store for interactive use.
- A rejected key (401/403) is not reused. Rate limits and timeouts do not
  invalidate a saved key.
- Logout forgets local credentials; it does not revoke them on the provider.
- Keys never appear in logs, receipts, run records, error messages or
  session output. If you find one that does, report it as a vulnerability.
