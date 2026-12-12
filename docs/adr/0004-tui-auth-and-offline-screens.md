# ADR 0004 · TUI authentication screen and offline screen

- **Status:** Accepted (2026-12-12)
- **Context:** The TUI needs sign-in, and credentials are the most sensitive data
  the interface touches. The offline demo also needs a real screen instead of
  raw evaluator output under the menu.

## Decision

1. **Masked input is a dedicated type.** `MaskedInput` holds the key as
   characters with a cursor, supports insert/paste/backspace/delete/movement,
   and exposes only `mask()` (bullets) for rendering. Its `Debug` prints the
   length, never the value. Control characters are stripped from pastes.
2. **Rendering can only ever see the mask.** Components receive `&MaskedInput`
   and draw bullets plus a cursor cell; the raw value has no rendering path.
3. **Credentials travel through effects, not reducers.** The reducer returns
   `Effect::Connect { key: Secret, save }`; the loop calls the existing
   `AuthState` service. `Secret` keeps `Debug` redacted, so effects, state and
   logs cannot print the key.
4. **No plaintext fallback.** If the OS store fails, the loop retries as
   session-only and says so; it never writes a file.
5. **Existing credentials are detected, not re-asked.** `AuthState::resolve`
   populates the connection view at startup; the welcome screen shows the
   status and the auth screen announces an already-stored credential. No model
   request is made at startup.
6. **Status vocabulary is constrained.** Stored, verified, rejected and
   temporarily unavailable are distinct; only a rejection stops reuse.
7. **The offline demo gets its own screen** with a readable summary, expandable
   details and a Back control. The scriptable `recall demo` output is unchanged.
8. **Reusable components** (heading, subtitle, button, checkbox, masked field,
   feedback, navigation hint) are pure functions returning styled lines.

## Alternatives considered

- **Text in the composer for the key:** rejected; the key would enter chat
  history and the session transcript.
- **Storing the key in `AppState` as a plain `String`:** rejected; `Debug` and
  accidental formatting would leak it.
- **Verifying the key with a model request on submit:** deferred; it spends a
  request and belongs to the first real use (PR C), not to storage.
- **A rich widget library:** unnecessary; the few components are small and
  testable as lines.

## Consequences

- Auth UI tests assert the sentinel key never appears in rendered buffers.
- The blink tick is the only animation on the auth screen and is disabled under
  reduced motion.
- The offline screen duplicates no evaluator logic; it summarizes and can show
  the existing report.
