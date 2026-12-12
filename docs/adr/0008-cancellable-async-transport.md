# ADR 0008 · Cancellable asynchronous transport and worker lifecycle

- **Status:** Accepted (2026-12-12)
- **Context:** The blocking `reqwest` transport could only stop consuming a response. A blocked read cannot observe an atomic flag, and `Worker::dispatch` synchronously joined the previous thread, so a cancelled but stalled request delayed the next one until its timeout.

## Decision

1. **One shared Tokio runtime, owned by the worker** (in `tui/mod.rs`), never by the renderer. The runtime has two worker threads, is created once per session, and shuts down with a bounded `shutdown_timeout`.
2. **Cancellation is per request generation.** Every dispatch creates its own `watch` channel; the handle of the previous generation is signalled and dropped, never awaited. No flag is reused across generations.
3. **Cancellation cancels the future.** `tokio::select!` races the request future (headers) or each response chunk against the cancellation receiver, so dropping the future closes the connection. Cancellation is checked while connecting, waiting for headers, waiting for the first token, streaming, stalled, in the non-streaming fallback, and while blocked on event-queue backpressure.
4. **Explicit timeout policy** (`TimeoutPolicy`): connect, first response, stream inactivity, overall deadline and shutdown, each with its own budget. Defaults are generous for long-context work (10 s connect, 120 s first response, 120 s inactivity, 900 s overall, 2 s shutdown); tests use a short policy.
5. **Bounded queues with interruptible backpressure.** Stream deltas go through a 256-slot async channel; sends race against cancellation. The UI queue is bounded at 1024. Normal backpressure loses nothing.
6. **Incremental UTF-8 decoding.** Split multibyte characters are reassembled before SSE parsing.
7. **Cancellation is local.** It stops the client from consuming the response. It does not guarantee the provider stopped generating or billing; only a provider guarantee could claim that. The distinction from timeout, network error, 401 and 429 is explicit in `ProviderError`.

## Alternatives

- **Continuing with the blocking transport:** cannot interrupt a blocked read; rejected.
- **Async everywhere:** would spread through unrelated modules; only the transport and worker are async.
- **A runtime per request:** wasteful and hard to shut down; rejected.

## Consequences

- MSRV: `tokio` and async `reqwest` support the declared 1.85 minimum (CI uses stable); no MSRV bump was needed.
- The UI loop stays synchronous; it drains the async queue with `try_recv` once per frame.
- The plain REPL still uses the blocking transport; it is cancellable by process exit only, which is acceptable for a line-based interface.
- Tool jobs, checkpoints and recovery can later reuse the same runtime and per-generation cancellation.
