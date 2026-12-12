# ADR 0005 · Auth flow refinement

- **Status:** Accepted (2026-12-12). Refines ADR 0004.
- **Context:** Real-terminal testing showed truncated feedback and a crowded action row. The owner also asked for simpler actions and safer replacement semantics.

## Decision

1. **One primary action.** The auth screen has a masked field, a `Save in <store>` checkbox, **Connect** and **Back**. There is no separate "Use once" button: unchecked storage *is* session-only, and the screen says so.
2. **Explicit replacement.** If a credential is already stored and storage is checked, Connect enters a confirmation stage ("Press Enter to replace it, or Esc to cancel"). Nothing is overwritten before that second key. Typing and paste are ignored during confirmation.
3. **Temporary keys never touch the store.** Session-only login leaves the saved credential intact; a later launch loads it again. Covered by a test.
4. **Feedback wraps and is never clipped.** The feedback area takes all remaining rows, and the paragraph wraps. The layout is recomputed from the current terminal size every frame, so resizing is correct by construction.
5. **Controls follow content.** On the offline screen the controls sit under the summary until details are expanded; the geometry is shared by drawing and hit-testing.

## Alternatives considered

- **Keeping "Use once":** redundant with the checkbox and added a third button to a small screen.
- **Replacing silently on Connect:** rejected; overwriting a working credential is destructive.
- **Fixed feedback height with more rows:** still clips at some width; wrapping plus dynamic height is the actual fix.

## Consequences

- `AuthFocus` has four controls; Tab order is Field → Save → Connect → Back.
- Tests assert long messages are fully visible and the sentinel key never renders.
- A stored credential stays "stored (unverified)" until a real provider call succeeds.
