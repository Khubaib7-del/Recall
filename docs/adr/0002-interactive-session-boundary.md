# ADR 0002 · Interactive session boundary

- **Status:** Accepted (2026-12-12)
- **Context:** The CLI was subcommand-only. The roadmap now prioritizes an
  interactive interface that judges and developers can actually drive, while
  scripts and CI must keep working unchanged.

## Decision

1. **Dispatch by terminal, not by guess.** A bare `recall` enters the session
   only when stdin is a terminal; piped or redirected invocations keep the
   existing demo behavior. `recall chat` is the explicit entry point. All six
   original commands are unchanged.
2. **Never block on a prompt when input is redirected.** The sign-in menu and
   hidden key prompt appear only in interactive sessions; non-interactive
   sessions without a credential print a notice and exit.
3. **Chat is its own layer.** `Session` keeps ordinary `Message` history
   independent of the fixture's structured decision parser. `ChatTransport`
   is a separate trait; `SubqChatTransport` reuses the endpoint and HTTP
   discipline of the decision adapter but sends plain messages.
4. **No model call at startup and no silent fixture fallback.** The first
   request is announced with what will be sent. The offline demo is reachable
   from the menu but labeled as the fixture demo, never disguised as chat.
5. **Cancellation is cooperative.** A Ctrl+C handler sets a flag; a response
   that arrives after cancellation is discarded, never retried. A blocking
   HTTP call cannot be aborted synchronously, and that limitation is stated
   rather than hidden.
6. **Testable core.** The session loop takes injected reader, writer, chat
   transport and key-prompt closure, so every flow is tested without a
   terminal. A PTY check complements the unit tests in real use.

## Alternatives considered

- **Ratatui TUI now:** deferred; the roadmap keeps it for a later phase. A
  plain REPL delivers the interaction first.
- **Async runtime for cancellation:** would let an in-flight request be
  dropped cleanly, but adds a runtime to our own code for one benefit; revisit
  with the worker isolation phase.
- **Reusing `DecisionRequest` for chat:** rejected; chat text must never be
  validated or parsed as the structured decision fixture.

## Consequences

- Interactive behavior is only reachable from a terminal; CI exercises the
  injected-state path instead.
- Session history is in-memory for this PR; durable sessions are a later
  milestone.
- The menu, prompts and commands are part of the public CLI contract and need
  docs updates when they change.
