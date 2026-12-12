# ADR 0006 · Chat workspace, streaming lifecycle and learning-ready boundaries

- **Status:** Accepted (2026-12-12)
- **Context:** The TUI needs a real conversation workspace with streamed replies that can be cancelled without corrupting state. The long-term architecture also anticipates continual learning and harness optimization, so the event and identity boundaries must be ready for that without collecting anything today.

## Decision

1. **Request identity.** Every session has a stable `session_id`, every user turn a `turn_id`, and every model request a monotonic `request_id`. Streamed deltas and terminal events carry the request ID and are dropped unless that request is the current, still-active one. A cancelled request is terminal: late events change nothing, and the next request gets a new ID.
2. **Explicit lifecycle.** `idle → connecting → waiting for response → generating → completed | cancelled | failed`. The phase carries the request ID and the start time; elapsed time is measured, not simulated. Provider usage is shown only when the receipt contains it, and cost only when known (it is not).
3. **Non-blocking worker.** The HTTP call runs on a worker thread writing into a bounded channel; the UI thread drains the channel once per frame (batching), so it never blocks on the network and streamed text is never dropped. Cancellation sets the shared flag the transport checks between reads; the in-flight HTTP request cannot be aborted synchronously, so its response is discarded, not retried. The worker handle is detached after a terminal event (bounded cleanup).
4. **Pure application layer.** The reducer owns all transitions and returns effects (`SendChat`, `CancelRequest`, `Logout`, `Connect`). Only the loop performs I/O. UI events and engine events are separate variants of one `AppEvent` enum.
5. **Composer.** A pure `TextBuffer` (multiline, cursor, unicode-safe editing) instead of a stateful widget, so editing is testable in the reducer. `tui-textarea` is therefore not added; revisit only if the buffer becomes a maintenance burden.
6. **No persistence by default.** Conversations live in memory for the session. Nothing is written to disk unless a future feature explicitly opts in.
7. **Learning-ready, not learning.** Structured outcomes (`ChatOutcome`), cancellation reasons, latency and usage are recorded in memory so a later, consented pipeline can consume them. No training data is collected, no analytics sent, no conversation stored, and no learning system can ever override permissions, sandboxing, credential boundaries or user approval.

## The five classes, kept distinct

| Term | Meaning here | Status |
|---|---|---|
| Project memory | Stored, scoped decisions and evidence for a project | Designed (Atlas); not implemented |
| Continuous evaluation | Measuring a frozen system on fixed tasks; learns nothing from results | Experiment backlog exists |
| Continual learning | Updating stored experience, retrieval or preferences from outcomes (not weights) | Long-term direction only |
| Reinforcement learning | Updating a policy from rewards inside an approved sandbox and data set | Long-term direction only |
| Optional model training | Changing model weights on licensed, consented data | Out of scope |

None of the last four exists in Recall today, and no result in this repository claims otherwise.

## Alternatives considered

- **Blocking the UI thread during the request:** rejected; freezing the terminal is the failure this design prevents.
- **Async runtime:** unnecessary while the transport is blocking; the worker thread plus cancel flag is simpler and testable.
- **Unbounded channel:** rejected; it can grow without limit on a fast stream. A bounded queue with backpressure loses nothing.
- **Persisting conversations for future learning:** rejected; explicit authorization would be required, and silence is not consent.

## Consequences

- Tests inject events directly and use a fake transport; no real network is involved in the suite.
- The worker can outlive a cancelled request by its remaining HTTP timeout; documented as a limitation.
- A future learning pipeline must go through its own privacy and consent gates before touching any of this data.
