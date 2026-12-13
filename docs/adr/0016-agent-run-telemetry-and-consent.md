# ADR 0016 · Request-owned transcripts, run telemetry and consent presentation

- **Status:** Accepted (2026-12-13)
- **Context:** Live testing of the merged agent loop found four presentation and accounting defects. Cancelling a new question marked the *previous* completed answer `[cancelled]`, because cancellation looked for "the last assistant entry" rather than one belonging to the request. `finish_agent` reported zero elapsed time. Usage was per provider call with no cumulative run accounting. The approval dialog clipped permission text at 80 columns, and the status line said "waiting for response" while it was actually waiting for the user's consent. `/evidence` after a denial suggested trusting a project that was already trusted.

## Decision

1. **Transcript entries have request ownership.** Assistant and activity entries record the request or run that produced them; user input and restored history have none. Cancellation, completion and persistence only touch entries they own. A late event is dropped by the same identity, and provider history reconstruction excludes cancelled partials while keeping earlier completed answers.
2. **Run telemetry is measured, never invented.** The engine records monotonic run duration plus provider-wait, tool-execution and approval-wait durations, and per-request elapsed time and usage. The terminal reports the measured total in the status line, a compact telemetry line in the activity group, and full detail in `/status`. Missing measurements stay absent.
3. **Usage is accumulated once per provider response.** A provider-neutral `UsageAccumulator` sums only measured fields; a streamed usage frame replaces the previous frame inside the transport so it can never be added twice, and a request that reports nothing contributes nothing. Cached tokens are tracked when reported; no monetary cost is derived.
4. **The lifecycle shown is the engine's.** The status line reads the agent state (connecting, waiting for model, awaiting approval, inspecting project, generating answer, completed, cancelled, failed, budget exhausted) instead of inferring from the chat phase, so approval is never labelled as waiting.
5. **The consent prompt is responsive.** Details wrap to the actual content width with a dynamic panel height; the three options stay fixed at the bottom; the wheel, PgUp/PgDn, Home and End scroll when the text does not fit. Keyboard and mouse selection are unchanged, and no authorization rule moved.
6. **Evidence feedback distinguishes outcomes.** `/evidence` reports whether there is no run, a run without tools, a denied or revoked transmission, a cancelled or failed run, an empty search, or actual evidence references - and never conflates local workspace trust with provider-data sharing.

## Alternatives considered

- **Marking the last assistant entry (the old behavior):** rejected; it mutates completed history.
- **Deriving elapsed time from the activity line's first timestamp:** rejected; the engine already knows the true run boundaries.
- **Showing the last provider call's usage as the run total:** rejected; it silently under-reports.
- **Estimating cost from published prices:** rejected; unpriced, unmeasured and easily wrong.
- **Truncating permission text:** rejected; the user must be able to read what they approve.

## Consequences

- Cancellation cannot rewrite an earlier answer, and stored conversations stay consistent across restarts.
- Totals remain honest when providers omit usage: the field is unknown, not zero.
- A blocking provider call already in flight is still not hard-cancelled; only the client stops consuming it.
- The consent prompt can scroll, so every detail is reachable at 61×19 without weakening the boundary.
