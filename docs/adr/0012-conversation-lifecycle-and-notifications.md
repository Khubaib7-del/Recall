# ADR 0012 · Conversation lifecycle, notifications and sidebar interaction

- **Status:** Accepted (2026-12-13)
- **Context:** `/new` cleared the transcript but kept `active_session`, so the next message was appended to the previous conversation and `/rename` renamed it. Notices were written to `state.notice` but only rendered on the welcome screen, so commands like `/history` appeared to do nothing. `/history` changed the live store without saving the preference. The sidebar's "+ New chat" row was decorative, rename targeted the active session instead of the selected one, and scroll state was global across conversations.

## Decision

1. **One new-conversation transition.** `start_new_conversation` detaches `active_session`, clears the transcript, resets phase, usage, turn, scroll, selection, palette and popup state, bumps the render generation and drops the parked draft. It preserves process-wide state: credential, monotonic request IDs, project identity and preferences. `/new`, the sidebar entry, `n`, `Ctrl+N` and Up+Enter all use it, and it refuses (with a warning) while a request is active.
2. **Boundaries are enforced by request identity.** Request IDs are never reset, and every delta and terminal event is checked against the active request ID and phase. A late event for an old request is dropped, so no state can cross a conversation boundary - even if a duplicate terminal event arrives after a switch.
3. **Viewports are per conversation.** `(scroll_top, follow_tail)` is saved under the session ID when switching away and restored when returning; a new chat always starts clean, and `max_scroll` is remeasured by the renderer. The jump-to-latest indicator is derived from the restored `follow_tail`, never inherited.
4. **The temporary New chat entry is real.** The sidebar header row is the entry: clickable, reachable with Up from the first session, openable with Enter or `n`, and highlighted as selected while focused. It stays temporary (no database row) until the first message creates the session, so empty conversations never accumulate. The sidebar list reloads from the store immediately after creation, rename and deletion. `composer_focused` records whether keys belong to the composer or the sidebar, so a mouse click and the keyboard agree.
5. **Notifications are a typed UI component.** `Notice { kind, text, expires_at }` supports success, information, warning and error, rendered by one module in the theme's colors immediately above the composer (the status row, or the gap row above the home composer). Success and information expire after three seconds - the loop keeps ticking while a deadline exists - while warnings and errors stay until Escape dismisses them. Notices are never transcript entries, never sent to the model and never stored.
6. **History commands are consistent and honest.** `/history` opens the sidebar and reports the mode, the database location and any environment override. `/history on|off` swaps the live store and saves the preference, exactly like the `/settings` overlay; `preferences.conf` precedence remains environment, then file, then default. Changing storage while a conversation is open starts a new conversation, because a session identity belongs to one store.

## Alternatives considered

- **Keep `active_session` and overwrite the title on the next message:** rejected; it still writes into the previous conversation.
- **Snapshot the transcript per request to detect boundaries:** rejected; the monotonic request-ID guard already covers late events and costs nothing per frame.
- **Render notices as transcript messages:** rejected; they would enter model context and persisted history.
- **Re-home the active session into the new store after a storage switch:** rejected; IDs and messages live in one store, so pretending otherwise invites split history.
- **Restore the previous scroll offset on every switch:** rejected; only the target conversation's own saved viewport is restored, never another's.

## Consequences

- Pre-identity and cross-store conversations are never mutated implicitly; the user sees an explicit notice whenever a boundary is crossed.
- Auto-dismiss needs ticks; the loop only polls while a notice deadline or a request exists, so idle cost is unchanged.
- The command audit is now enforceable: a test requires every registered command to produce a visible outcome, and invalid arguments produce error notices.
