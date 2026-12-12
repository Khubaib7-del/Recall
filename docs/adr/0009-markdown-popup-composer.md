# ADR 0009 · Markdown rendering, popup component and composer editing

- **Status:** Accepted (2026-12-12)
- **Context:** Responses were displayed as literal Markdown, the autocomplete panel was ad-hoc and visually inconsistent, and the composer lacked selection, undo and standard editing keys. All three sit between the engine and the user, so their boundaries matter for the future desktop client.

## Decision

1. **Markdown is a display projection.** `tui/markdown.rs` parses with pulldown-cmark (tables, strikethrough, task lists) into styled Ratatui lines. The transcript keeps the original response text; copying uses the original, never the render. Completed messages are cached by text length in `TranscriptCache`; only the streaming tail is re-rendered per frame, and highlighting is skipped for it because its fences are often unfinished. Code blocks over 100 KB stay unhighlighted to keep the UI thread responsive.
2. **Model output is untrusted text.** Control characters and escape sequences are stripped before rendering, and raw HTML is shown literally, never interpreted.
3. **Syntax highlighting** uses syntect with the pure-Rust `fancy-regex` backend (no C/onig dependency), the bundled `base16-ocean.dark` theme colors, and an explicit language alias map. Unknown languages render plain.
4. **One popup component.** `render/popup.rs` renders fully opaque menus (every cell written), at one uniform width, with a fixed label column, internal padding, bounded height with scrolling, hover/selected states and mouse hit-testing. Slash commands and the command palette both use it; file mentions, model pickers and session search will reuse it.
5. **Composer editing lives in the pure buffer.** `TextBuffer` gained selection (anchor plus cursor), bounded undo/redo that coalesces consecutive typing, word navigation and deletion, line and draft boundaries, click mapping and word selection. Modifier keys are explicit `Key` variants (Ctrl/Shift combinations) so the reducer stays a plain match.
6. **Ctrl+C precedence is explicit:** copy a selection, else cancel an active request, else quit only with an empty draft. A non-empty draft is never destroyed by Ctrl+C.
7. **Clipboard is an effect.** The reducer returns `ClipboardRead`/`ClipboardWrite`; the loop performs them through the `Clipboard` trait (system clipboard via arboard, a fake in tests) and feeds results back as events. Credential entry remains a separate `MaskedInput` with no shared history, undo buffer or clipboard path.
8. **Home and conversation are one layout with two states.** Empty transcript and empty composer show the branded home; the first keystroke collapses branding; clearing restores it.

## Alternatives considered

- Re-parsing the whole transcript each token: rejected for cost; cached per message.
- A stateful textarea widget: the pure buffer is smaller, testable in the reducer and needs no extra crate (tui-textarea was evaluated and dropped since it pins older ratatui).
- Terminal-native popup backgrounds: not honored by all terminals; filling every cell is portable.
- Interpreting HTML in model output: rejected for safety.

## Consequences

- Dependencies added: `pulldown-cmark`, `syntect` (pure-Rust backend), `arboard`. All support the declared MSRV 1.85; CI uses stable.
- Horizontal scrolling inside the composer is not implemented; long lines are edited with word/line movement, and the cursor stays within the visible width.
- Mouse text selection inside the composer is supported by drag; the terminal's own selection remains available with Shift.
- Code block copy is a click on the header row or `/copy [n]`; there is no per-block floating button.
- Shortcut availability depends on the terminal host forwarding the key (for example Ctrl+Shift combos vary); the fallback is documented in `/help`.
