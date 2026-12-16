# 0027 · Budget-aware completion, evidence reuse and truthful clocks

Date: 2026-12-16
Status: Accepted (implemented by PR #36)

## Context

A real Windows session at 59d3d43 showed the agent reaching ten tool calls and
stopping with `budget exhausted: tool budget (10 calls) reached` and no final
answer, although provider requests remained. The same recording reported
"first response 100.0 s" beside a 63.2 s total run and a 163.2 s activity line
that did not move across sampled frames, and one failed search (E7) whose
activity line gave no reason.

The hard limits are deliberate (ADR 0014, 0024): they bound cost, time and
authority. The defects were what happened *at* the limit, how repeats were
handled, and which clocks the interface reported - not the limits themselves.

## Decision

1. **The limits stay; the ending changes.** Tool, request, observation-byte,
   repair and deadline budgets remain hard. Before every tool execution the
   engine checks whether the tool budget is spent or the last provider request
   must be kept for a closing answer. If so, no tool runs, every proposed call
   is answered honestly in the conversation ("not executed: <reason>"), and -
   only when a request remains and consent, cancellation and the deadline
   allow it - one bounded, tool-free synthesis request asks the model to answer
   from the evidence already collected. The synthesis reply is terminal: any
   tool call in it is never validated or executed.
2. **Exhaustion is its own outcome.** A run closed by a budget is
   `BudgetExhausted` with an answer of kind `Exhausted`, and the task outcome
   distinguishes exhausted (or partially completed when a change was applied)
   from completed. The text is labelled as a partial answer; it is never a
   claim that the task finished.
3. **No request left means a host summary.** Without a remaining request the
   host builds a deterministic summary of the collected evidence ids and the
   unresolved request, bounded in lines and length. A provider failure during
   the synthesis request falls back to the same summary.
4. **Safe evidence reuse instead of blind repetition.** An identical read-only
   call is answered from its recorded observation only when the workspace
   content generation is unchanged (any approved write increments it) and, for
   reads, the file's length and modification time are unchanged. Consent is
   re-checked before reuse, so a revoked permission can never reuse anything.
   A repeat receives a "[duplicate]" result naming the earlier evidence id; a
   third repeat stops the run as `NoProgress`. Edit proposals are excluded:
   the repair coordinator's precheck already stops an identical revision.
   A legitimate repeated read after a change always re-executes.
5. **The clock ticks on its own schedule.** The terminal event loop advances
   the animation and elapsed clock when the interval elapses, independent of
   input, so continuous key or mouse activity cannot starve it. It waits at
   most a short idle interval for terminal input and checks the worker channel
   between waits, so worker events are processed while the screen is idle.
   Before new input is reduced, a stale clock is refreshed, so a request is
   never timestamped from a stale launch-relative value.
6. **Only measured facts are reported.** The "first provider reply" is the
   engine's measured duration of the first real request, not the first
   internal agent event; the first displayed text is labelled as such. An
   owner prompt suspends active work, so the remaining-time countdown is held
   while it is open, and its silence is not called provider slowness.
7. **Streams follow their format.** SSE framing accepts LF, CRLF and CR line
   endings and multi-line `data:` fields; a stream that ends without a
   terminal marker (`[DONE]` or a finish reason) is truncated, never a
   completed answer; the UTF-8 decoder replaces genuinely invalid bytes and
   continues instead of poisoning every later chunk.
8. **A failure always states why.** The activity line of a failed tool carries
   a bounded reason, and an empty search is reported as "no matches" with the
   searched and skipped file counts and concrete next steps - distinct from a
   failure.

## Alternatives considered

- Raising the tool budget: hides the defect and weakens the cost bound the
  owner set.
- Always synthesizing on any stop: would spend a request the owner may not
  have budgeted, and would disguise cancellations.
- Re-executing repeats and relying on the unchanged-output check: costs tool
  budget and provider bytes to learn what the engine already knows.
- Reusing evidence purely by canonical arguments: wrong after a write or an
  outside edit; the generation and revision checks are what make reuse safe.
- Driving the clock only from input events: freezes under continuous input and
  while idle, which is exactly what the recording showed.

## Consequences

- A run at the tool limit now ends with an answer (model-written when a
  request remains, host-written otherwise) that is explicitly partial.
- Repeated identical calls no longer consume tool budget, but the third
  repeat still ends the run.
- The event loop wakes at least every idle interval; the cost is a few
  no-op wakeups per second when nothing animates.
- A provider stream cut without a terminal marker now surfaces as an error
  instead of a silently shortened answer.
- The activity line can name a failure reason; it never invents one.
