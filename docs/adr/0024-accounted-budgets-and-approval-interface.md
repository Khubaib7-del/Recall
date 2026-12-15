# ADR 0024 · Accounted repair budgets, honest failure classes and one approval interface

- **Status:** Accepted (2026-12-15), implemented by PR #33. It refines ADR 0023's repair budget and final review, and ADR 0020's outcome vocabulary, without changing either outcome set.
- **Context:** Independent QA of PR #32 reproduced three defects. A repair limit with `max_tool_calls = 0` still let a revised proposal be reviewed, verified and applied: the repair cost type had the field, but no production path charged it. `max_process_launches = 1` stopped repair before any revision because the *original* candidate's two stage receipts were charged to the repair cycle, while `2` let the revision launch two more uncharged processes - a successful revision was never charged at all. Two live recordings added more: Clippy was invoked with cargo options after the `--` separator, so the lint stage failed with "Unrecognized option: message-format" and the failure was offered to the model as a source repair; a three-minute diff review consumed the entire 180 s run deadline, and the owner's rejection was later displayed as a run-deadline failure; Enter during a pending review silently rejected every undecided file, and clicks on review choices were ignored; a paste delivered as key events submitted its first line.

## Decision

### 1. Repair limits are repair-only and every bound is charged exactly once

`RepairLimits` bound the **repair cycle**: the work that happens after an actionable compiler or test failure engaged repair. The original candidate's tool calls and verification are ordinary run work, bounded by `AgentLimits` (requests, tool calls, observation bytes, deadline), and are never charged to the repair budget.

Each repair bound is charged **before** the operation it bounds and reconciled after:

| Bound | Charged |
|---|---|
| model requests | before each request made while the cycle is active (retries included) |
| tokens | after the reply, only when the provider reports them |
| tool calls | before each tool execution while the cycle is active |
| edit patches | before a revision is reviewed or verified |
| diagnostic bytes | before the repair note enters the observation |
| program launches | reserved before each stage is dispatched (after approval, before spawn); a reservation that never dispatches is released |
| wall time | cumulative across the cycle |

A revision is charged whether it fails or succeeds, and a changed-subset re-verification during a cycle is charged the same way. An exhausted bound is the run's stop reason (`BudgetExhausted`), not an unrepairable verification outcome.

### 2. An invalid host invocation is infrastructure, never a source problem

Cargo's own options (`--offline`, `--message-format`, `--color`, `--locked`) always precede the `--` separator; everything after it belongs to the lint driver. An invocation error ("unexpected argument", "unrecognized option", "no such command") is a typed cargo problem classified as `Infrastructure`: the write is blocked, and the model is never asked to repair source code for the host's command line.

### 3. Owner decision time is not active work

Every owner prompt (provider consent, candidate review, final write approval, unconfined opt-in, per-stage execution approval) has its own bounded allowance. The measured wait is added back to the run deadline, so a careful review does not consume the agent's active-work budget, and the review footer shows the allowance remaining. The task outcome is derived from the evidence, not the last event: an explicit owner rejection is reported as blocked even if a later model turn times out.

### 4. One approval interface for every owner decision

Provider-consent, candidate review, final write approval, unconfined execution and per-stage verification share one control: a pinned action bar of labelled buttons with keyboard focus, hover, disabled reasons, a textual focus marker and wrapped narrow layouts. Actions are explicit and named by effect (`Allow once`, `Allow for session`, `Deny`, `Verify this change`, `Reject`, `Apply verified change`, `Discard`, `Include all eligible`, `Exclude all`, `Reject all`, `Continue`).

- Enter activates only the focused enabled action; it never implies a rejection. With undecided files the dialog stays open and says so.
- Escape is the explicit safe decline and says what it did.
- A new approval starts **unarmed**: letter shortcuts and row toggles only act after explicit navigation, so a split paste that arrives as characters and Enter cannot decide anything.
- Pointer targets come from the same geometry as the drawing. Hover never changes a decision. A disabled action explains itself and does nothing.
- Permissions stay independent: a stage approval is not a final write approval, a click is not project trust, and no action is preselected for unconfined execution or persistent sharing.

## Alternatives considered

- **Charging the original verification to the repair cycle** (as PR #32 did): rejected. It stops repair before the revision for spending the repair budget on non-repair work, and it hides the revision's real launches.
- **Charging launches only from receipts after the fact:** rejected. A budget that is checked after dispatch cannot prevent the overrun it exists to bound; receipts remain the evidence, not the reservation.
- **Treating the lint failure as a compile error to repair:** rejected by observation - the model cannot fix a wrong cargo argument by editing Rust, and the attempt produced a misleading "unauthorized" result.
- **Enter as "confirm with defaults":** rejected. A default rejection or approval is an implied decision the owner did not make.
- **Timing heuristics to detect split pastes:** rejected. They are unreliable and untestable; an explicit multiline mode (Ctrl+E: Enter adds a line, Alt+Enter sends) and unarmed approvals are deterministic.

## Consequences

- Repair stops exactly when a repair bound is reached, and the evidence says which one; the original candidate is bounded by the run limits instead.
- A lint invocation defect now blocks the write and is visible as infrastructure rather than being sent to the model as a source bug.
- A long review no longer turns into a deadline failure, and a rejection keeps its meaning.
- The approval flow is usable with the mouse alone or the keyboard alone at every supported size, and the same component will serve later autonomy modes without changing their semantics.
