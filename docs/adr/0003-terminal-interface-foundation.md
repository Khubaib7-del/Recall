# ADR 0003 · Terminal interface foundation

- **Status:** Accepted (2026-12-12). Supersedes the earlier "defer TUI" guidance.
- **Context:** The product needs a premium interactive terminal experience. The
  owner authorized pulling the terminal-interface phase forward while keeping
  the shared engine and the plain REPL.

## Decision

1. **Layered architecture.**
   `engine (chat/provider/auth) -> pure app reducer -> effects -> event loop -> render`.
   `tui/app.rs` holds state and a pure `reduce(state, event) -> Vec<Effect>`.
   The loop executes effects; the reducer performs no I/O. The same application
   layer is intended to serve the desktop client later.
2. **Ratatui 0.29 + Crossterm 0.28** (Crossterm used through Ratatui's
   re-export so only one version exists). Ratatui 0.30 is newer, but
   `tui-textarea` 0.7 (latest) requires Ratatui 0.29, and the composer does not
   exist without it. One consistent set beats a mixed one.
3. **Event loop without an async runtime.** The worker-thread approach stays.
   The loop polls at the frame interval only while an animation is in flight
   and blocks on input otherwise - no idle rendering.
4. **Design tokens in one module** (`tui/theme.rs`): Ink, Slate, Peach, Iris,
   Mint, Rose, a spacing scale, and explicit limited-color and monochrome
   themes. `NO_COLOR` forces monochrome; structure never depends on color.
5. **Terminal lifecycle.** `RestoreGuard` restores the terminal on drop and a
   panic hook restores it before the panic message. Restoration is injectable
   and tested during unwind.
6. **Launch and welcome screens first.** The rope mark reveals in 600 ms
   (180/360/600 stages), any key skips it, and reduced motion
   (`RECALL_REDUCED_MOTION`) starts directly on the welcome screen.
7. **The REPL stays the default** until the TUI chat is fully functional; the
   TUI is reachable through the explicit `recall tui` command, and
   `recall chat --plain` remains permanently available.
8. **No fabricated content.** No fake tools, invented context metrics or
   placeholder progress percentages; unavailable features are labeled.

## Alternatives considered

- **Ratatui 0.30 with a custom multiline composer:** more code and risk than a
  maintained editor widget; revisit only if `tui-textarea` becomes a problem.
- **Async runtime (Tokio in the UI):** unnecessary while the transport is
  blocking; the worker thread plus cancel flag is simpler and already tested.
- **Switching bare `recall` to the TUI now:** premature while chat is not
  implemented in it; it would regress working functionality.

## Consequences

- `ratatui` and `unicode-width` join the dependency set; markdown rendering,
  highlighting, clipboard and the composer add their own crates in later PRs,
  each verified for license, MSRV and platform support first.
- Mouse is opt-in by terminal capability; every mouse action needs a keyboard
  equivalent.
- The TUI is experimental until PR C; its presence is declared in the support
  matrix, not implied.
