# ADR 0015 · Workspace home, switching and navigation

- **Status:** Accepted (2026-12-13)
- **Context:** A saved credential used to drop the user straight into chat with the PowerShell directory as the project. There was no way to see or change the workspace without restarting, the welcome screen offered three options unrelated to workspace work, and the sidebar only listed conversations. The owner asked for a coherent workspace management experience before real code editing.

## Decision

1. **The workspace home is the default surface.** After the launch reveal, bare `recall` shows a home screen: Continue in current folder, Open folder, Recent projects, New conversation, Resume conversation, Manage connection, Settings, Help, Offline demo, Quit. It displays the current folder and the connection state, performs no model request and no filesystem scan, and keeps the existing silk identity. A stored credential no longer skips it.
2. **Broad locations are navigable but not usable.** Discovery still records the location and its identity, but workspace actions (continue, new conversation, resume) are disabled with an explanation when the location cannot be a workspace. Opening a folder remains available.
3. **One workspace transition.** `switch_workspace` enumerates everything workspace-scoped - identity, root, branch, sessions, active conversation, transcript, drafts, saved viewports, tool output, agent state, evidence, local trust and provider sharing - and resets it. Credentials and unrelated preferences are untouched. It refuses while a chat or tool operation is active, preserves the previous workspace when an open fails, and drops late results from earlier attempts by request identity. The process working directory is never changed; explicit roots are threaded through the engine.
4. **Validation is engine-owned and off the UI thread.** `project::WorkspaceHandle::open` canonicalizes the root, applies the existing identity algorithm, reads the Git branch and refuses broad locations; the terminal runs it on the blocking pool and applies the result in the reducer.
5. **The folder picker is user navigation, not authorization.** A terminal-native browser enumerates one directory at a time (never recursively), with an editable path field, parent navigation, Windows drives, keyboard and mouse, Unicode paths and friendly errors. It never grants project trust or provider consent, and its metadata never enters model context.
6. **Recent projects reuse the registry.** The existing `projects` table (id, name, root, last_seen) is listed and removable. Removal deletes only the reference. Availability is a directory check; the latest conversation title comes from the existing session query. Session-only history means an in-memory registry, so nothing leaks to disk.
7. **Account management is a real screen.** `/account` and the home action show provider, model, verification and credential-storage type, and route to the existing secure flows: continue, replace (with confirmation), temporary credential (no save), sign out. No raw key is ever rendered and no provider was added.
8. **The sidebar becomes a workspace navigator.** Two views: Chats (unchanged behavior) and Files - a lazy, expandable tree over the existing `AuthorizedScope`, listing directories on demand through the same tool pipeline, with bounded file previews in the read-only output panel, binary/oversized feedback, independent scrolling and keyboard/mouse navigation. Rendering never touches the filesystem directly.
9. **Launch forms stay explicit.** `recall`, `recall .`, `recall <path>`, `recall --home`, `recall --resume`, `recall --project <path>` and every existing subcommand are supported. Subcommands always win over a same-named folder; `--project` disambiguates. A startup preference (home, current directory, previous workspace) is saved in the existing preferences file with an environment override.

## Alternatives considered

- **Keep auto-entering chat and add a `/workspace` command:** rejected; it hides the workspace concept and forces directory navigation in a shell.
- **Mutate the process working directory on switch:** rejected; it makes every module's behavior depend on hidden global state and breaks concurrent work.
- **Persist trust or provider sharing with recent projects:** rejected; both are per-session decisions.
- **Recursive scan for the picker/tree:** rejected; lazy enumeration keeps huge directories usable.
- **A second recent-projects store:** rejected in favor of the existing registry.
- **Graphical folder dialog:** rejected; it would add desktop dependencies to a terminal product.

## Consequences

- Users can change projects without restarting, and can never inherit another workspace's conversations, evidence, trust or consent.
- A draft is discarded on a successful switch, with an explicit notice.
- The Files preview is bounded and plain-numbered; syntax highlighting in the preview is deferred (the Markdown conversation renderer already highlights code).
- The startup preference only affects the interactive workspace; scriptable commands are unchanged.
