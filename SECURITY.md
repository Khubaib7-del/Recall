# Security policy

## Supported versions

Recall has no published releases yet. Security fixes are applied to the
`main` branch. This table will be updated when releases begin.

| Version | Supported |
|---|---|
| `main` (pre-release) | Yes, best effort |
| Tagged releases | None yet |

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
commit or prompt. Recall reads provider credentials from the environment at
runtime and never stores them in the repository.
