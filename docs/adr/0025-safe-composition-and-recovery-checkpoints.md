# ADR 0025 · Safe composition, honest closing turns and recovery checkpoints

- **Status:** Accepted (2026-12-15), implemented by PR #34. It extends ADR 0024's input-safety and approval decisions and ADR 0017's write-bound evidence.
- **Context:** A live Windows recording showed three separate problems. (1) A Win+V paste delivered as characters plus Enter submitted its first line; the rest stayed in the draft. Deliberate multiline mode existed but was off by default, and the only explicit send was Alt+Enter, which not every terminal reports. (2) A run that only read files was labelled "task completed" with an unverified warning and no visible answer, after the owner had asked for a change. (3) The waiting line was static text with no request number, no last progress, no remaining time and no delay notice, and the elapsed time of failed or cancelled waits disappeared. Separately, an interrupted write had no durable record: nothing could say whether it had happened.

## Decision

### 1. Safe composition is the Windows default; sending is explicit

Windows terminals commonly deliver a clipboard paste as a key stream. Timing heuristics and assumed bracketed paste cannot distinguish that from typing, so the deterministic protection is the binding itself: on Windows the composer starts in multiline mode, where Enter only ever adds a line. `Ctrl+E` keeps the single-line binding available, and `Ctrl+S` / `Ctrl+Enter` send in either mode, independent of whether Alt is reported. The composer border shows a clickable `[ Send ]` control drawn from the same rectangle the mouse handler hit-tests. A draft is executed as a slash command only when it is exactly one line, so a pasted block beginning with `/` is never run with its arguments dropped. Sharing approvals start unarmed: Enter and letter shortcuts act only after explicit navigation, like patch review and verification (ADR 0024).

### 2. A closing turn is only an answer when it is complete

The engine inspects the provider's finish reason before treating a turn with no tool calls as final:

| Reply | Treatment |
|---|---|
| `finish_reason: length` | Bounded continuation (at most 2), joined with the final text; otherwise `NoProgress` - never "completed" |
| empty or whitespace content | Bounded continuation asking for an answer or a tool; otherwise `NoProgress` |
| `finish_reason: content_filter` | Failed with the reason; nothing is shown as an answer |
| tool calls only | Normal: the loop executes them and continues |
| malformed tool calls | Existing protocol repair, bounded |

A continuation is another provider request, so it stays inside the request budget, consent and the run deadline. The task outcome is derived from evidence, not from the model's turn: when the question contains an imperative change verb and the run produced no edit observation, the outcome is the new `NoChanges` ("no changes made"), not `Completed`. Ordinary questions are unchanged. In the terminal, a `NoChanges` run shows a warning with next actions and restores the request into an empty composer for retry.

### 3. Waiting is measured, never decorative

`AgentEvent::Progress` carries the request number, the remaining run deadline and the last actual step. The activity line renders an animated silk mark (static under reduced motion), the measured state (connecting, awaiting first response, receiving, tools, approval), the request number, the deadline countdown aged from the event's own timestamp, the last progress, a delay notice after ten quiet seconds and the `Esc cancels` affordance. Failed and cancelled waits keep their measured elapsed time. The provider deadline stays finite.

### 4. Checkpoints are versioned evidence with explicit recovery

`checkpoint.rs` stores, in the private application data directory only, one digest-chained record per proposal: workspace identity and inputs digest, candidate binding, verification snapshot and evidence digests, the exact approved patches, the write operation identity and the approval binding. Every transition appends an immutable version; a missing, reordered or edited version is detected and reported as corrupt, never partially trusted.

Checkpoint availability is three distinct states, never collapsed into one: **history off** (an explicit owner choice that persists nothing), **storage available**, and **storage failed**. A failure to initialize storage or persist the write intent blocks the write with a note; it is never treated as history-off. Proposal and verification records are best-effort (nothing is written yet), but any persistence error is retained so the write path fails closed. After a write, a receipt that cannot be saved is reported as uncertainty: the record stays `applying`, so recovery shows it as needing reconciliation and never repeats it.

Recovery is read-only and idempotent:

| Recorded phase | Recovery |
|---|---|
| proposed, inputs match | resume the proposal (review again) |
| verified, inputs and candidate match | revalidate evidence and ask again; `approval_reusable` reports whether the binding still matches |
| any mismatch | stale: the approval is invalid and nothing is written |
| applying | needs reconciliation - an uncertain write is **never** repeated |
| applied | the same receipts on every call - a completed write is never repeated |
| cancelled / failed | the recorded state |

The terminal exposes this as `/recover`: workspace-scoped discovery of this workspace's checkpoints, a small prompt with the last recorded stage and status, and explicit Inspect, Resume safely and Dismiss actions (keyboard and mouse, unarmed until navigated). Resume never writes to the workspace: for an interrupted write it reads the files and either records the existing receipts (every approved byte is present), records that the write never took effect (every file is still at its base), or refuses a mixed state that only the owner can decide. It never resumes execution or repeats an effect.

Checkpoints follow history mode (nothing is written when history is off), hold no provider payloads or credentials, and refuse a patch containing a secret-like pattern. The agent records the proposal, verification and write intent; a write whose intent cannot be persisted does not happen.

## Consequences

- `Enter` sends only in the opt-in single-line mode; the README and hints state the real bindings.
- The edit path gains one durable write between the final approval and the write itself; a store failure blocks the write with a note rather than proceeding unrecorded.
- A truncated answer costs one or two extra requests within existing budgets, and its text is joined rather than dropped.
- Recovery is reachable from the terminal (`/recover`) for this workspace; cross-workspace discovery and a recovery inbox on startup remain follow-up work.

## Alternatives rejected

- **Timing-based paste detection:** unreliable, untestable and explicitly excluded by the owner.
- **Assuming bracketed paste:** the Windows terminal in the recording did not provide it.
- **Treating a truncated turn as complete:** it fabricates an answer the model never finished.
- **Auto-resuming an applying checkpoint:** the write may already have happened; repeating it is the one unrecoverable error.
- **Rewriting old versions in place:** destroys the chain that makes corruption detectable.
