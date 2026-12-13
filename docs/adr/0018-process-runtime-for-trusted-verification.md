# ADR 0018 · Process runtime for trusted verification programs

- **Status:** Accepted (2026-12-13)
- **Context:** ADR 0017 gave the engine owner-approved file edits but no way to check them: "no shell, no compiler and no test runner", and untrusted execution needs process isolation first. The next capability is the smallest honest one: run a *trusted, host-selected* program (a compiler or test harness) over a disposable copy, capture its output with bounds, and produce measured evidence - without exposing model-selected shell execution or claiming a sandbox that does not exist.

## Decision

1. **The host selects the program; the model never does.** A [`ProcessSpec`] is an executable plus an explicit argument vector. There is no command string anywhere: the program and each argument are passed to the OS separately, so no shell parses, splits or expands anything. A `VerificationProgram` can only be registered by host code from a validated spec; no type in this module can be constructed from model output, a tool-call argument or a proposal. `Debug`/`Display` of a spec omit argument values; `describe` is the explicit, owner-facing summary for an approval prompt.
2. **Environment is rebuilt, not inherited.** The child starts from `env_clear` plus a small allowlist of ordinary host variables (`PATH`, `SYSTEMROOT`, `TEMP`, `HOME`, locale, …) and whatever the spec sets explicitly. Provider credentials and unrelated secrets in the parent environment never reach a child by accident. This complements, and does not replace, the rule that a credential is never placed in an environment a tool inherits.
3. **Working directories are authorized and disposable.** `DisposableDir` creates a fresh tree under a caller-chosen base (the system temporary directory by default, or a disposable copy of a staged edit), canonicalizes it, and removes it with everything inside on drop. A child runs only in that directory; nothing runs in the user's checkout.
4. **Streams are drained concurrently and bounded.** stdout and stderr each get a reader thread, so a child flooding one pipe can never deadlock on the other. Bytes kept per stream are capped (1 MiB by default), while total bytes and a SHA-256 of the kept bytes are recorded. A truncated stream can never claim success.
5. **Timeouts and cancellation are host-owned and cooperative.** The wait loop polls the child against a deadline and a `Cancellation` token; on either it kills the child and reaps it. The outcome is a structured `ProcessStatus` (`succeeded`, `failed`, `timed out`, `cancelled`) plus an `ExitKind` (exit code, signal, timeout, cancellation).
6. **Receipts are measured and redacted.** A `ProcessReceipt` records the operation ID, program name, argument *count*, status, exit, measured duration, per-stream bytes kept/total and digests - never an argument value, environment value, path or output text. It is suitable for journals and evidence records; the output itself stays in the outcome for display.
7. **Integration boundary with the edit workflow.** The verify step prepares a proposal, obtains the owner's decision (ADR 0017), stages the approved bytes, and runs a registered verification program over that disposable tree. The `ProcessOutcome` receipt becomes evidence attached to the proposal. Evidence is not approval: a passing program never widens what the owner authorized, and a failing one never writes to the checkout.
8. **No dependencies.** The implementation uses `std::process` with piped stdio, `std` threads and channels, and the existing SHA-256 module.

## Known limitations

- **Descendants are not contained.** Stopping a run kills the direct child only. A process that spawns children (a build system, a shell script run by a compiler wrapper) may leave them running; the receipt says `descendants_may_survive: true`. Process-group/job-object containment is the containment gate's job.
- **No filesystem or network isolation.** The disposable directory is organization, not a sandbox: the child can read anything the host user can and reach the network. Only trusted programs may run until the containment gate exists.
- **A pipe held open by a descendant** costs a one-second grace period; the stream is then reported as incomplete instead of blocking the run.
- **Cancellation is polled** (10 ms interval), so a kill happens shortly after, not instantly, and a blocking OS call in the child is not interruptible from inside.
- Output is captured in memory, bounded; it is not streamed to a terminal yet.

## Alternatives considered

- **A shell string (`cmd /c`, `sh -c`):** rejected. It re-introduces quoting, injection and model-selected commands, and makes the executed program ambiguous.
- **Inheriting the full environment:** rejected. It leaks credentials silently and makes behavior depend on the parent's state.
- **Unbounded capture or `wait_with_output`:** rejected. `wait_with_output` reads both pipes sequentially and a cap is needed anyway; unbounded memory from an untrusted-output program is a denial-of-service.
- **Killing the whole process tree now:** deferred to the containment gate; a best-effort tree walk is not a guarantee and would invite a false claim.
- **tokio::process:** not chosen. The worker already runs blocking jobs on dedicated threads, and a synchronous API keeps the runtime usable from tests and the CLI without an async executor.

## Consequences

- The engine can verify a staged edit with a real compiler or test runner offline, with honest, content-free receipts.
- A child can still touch the network or files outside its working directory; the documentation says so everywhere, and only host-trusted programs are run.
- The receipt format is stable enough for journals and future replay, and contains nothing that needs redaction later.
