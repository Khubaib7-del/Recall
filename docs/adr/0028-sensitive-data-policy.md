# 0028 · One sensitive-data policy for outgoing and persisted text

Date: 2026-12-17
Status: Accepted (implemented by PR #37)

## Context

The blocking decision transport refused request text matching a short list of
substrings (`sk-`, `Bearer `, `api_key=`…). The asynchronous chat and agent
transports - the terminal workspace, the plain chat adapter and the
long-context live arm - did not apply it, so a key pasted into chat was sent
and saved. The same list also flagged ordinary source and documentation:
`sk-` occurs inside "risk-free" and "task-management", and `-----BEGIN` occurs
in any text about PEM files (audit finding R36-K2).

## Decision

1. **One engine-owned policy, many boundaries.** `privacy.rs` is the single
   detector. It is applied before transmission (blocking decision transport,
   async chat stream, async agent stream including tool results and tool-call
   arguments) and before persistence (terminal composer, plain REPL, session
   store, run records). Checkpoints already refuse secret-like payloads.
2. **Shape, not substring.** Recognized categories are: API key (well-known
   provider prefixes with a realistic body length), private key (a PEM header
   *with* an encoded body), bearer token (a long token after `Bearer `), and
   assigned credential (a credential-named field with a literal-looking
   value). Placeholders, templates, short examples and values containing
   `<`, `>`, `{`, `}`, `$`, `%`, `…` or `*` are not credentials.
3. **Category-only reporting.** A refusal returns `SecretInRequest(SecretKind)`;
   the message names the category and never the value. `Debug` for
   `DecisionRequest` and `AgentMessage` redacts matches, so diagnostics and
   error paths cannot reprint what was refused.
4. **Refuse, do not rewrite.** A request that fails the check is not sent with
   content silently removed or altered. The owner is told what to do (edit the
   draft or use `/login`) and the draft is kept.
5. **Authentication is separate.** The API key travels in the authorization
   header from the credential interface; it is never part of scanned content
   and is never blocked or echoed.
6. **Honest limits.** Detection is pattern-based. A passphrase, an arbitrary
   opaque secret, a credential split across messages or an unusual shape may
   not be recognized. A clean scan is not proof. The policy errs toward
   accepting ambiguous text so real source code and documentation stay
   usable, and a self-scan test keeps this repository's own source accepted.

## Alternatives considered

- Keeping substring matching and applying it everywhere: would refuse ordinary
  code and documentation, which the owner explicitly ruled out.
- Redacting automatically and sending the altered request: the model would
  silently answer a different question than the one asked.
- Blocking only at the HTTP boundary: the pasted value would still be stored
  in local history and the transcript.
- Entropy heuristics over all text: high false-positive rates on code,
  digests and identifiers.

## Consequences

- A credential-shaped paste is refused with an actionable warning in the
  terminal, the REPL and the CLI, and is neither sent nor saved.
- Provider-bound tool observations are checked too: if a project file contains
  a credential-shaped value, the run stops with a category-only error rather
  than transmitting it.
- Short examples (`sk-test-123`) remain usable; a real key is much longer.
- Detection cannot be complete; the limitation is documented in README and
  SECURITY.md.
