# 0026 · Atlas in the agent runtime and the terminal

Date: 2026-12-16
Status: Accepted (implemented by PR #35)

## Context

ADR 0019 built Atlas as an engine-owned source graph and exposed it only as an
offline CLI (`recall atlas …`). The agent runtime (ADR 0014) could list, search
and read files, but a model answering "where is this implemented / who calls
it / what would this change affect" had to reconstruct structure from raw text
reads: expensive in context, and easy to get wrong. The terminal had no way to
ask the graph a question at all.

Two boundaries had to stay intact while closing that gap:

- local workspace **trust** (ADR 0013) is separate from **provider sharing**
  (ADR 0014): a graph query is local, but its result sent to a model is not;
- the graph is **syntactic evidence** with explicit confidence, never compiler
  proof, and ambiguity must be reported rather than hidden.

## Decision

1. **One query layer** (`source_graph::query`) answers every Atlas question
   from the agent and the terminal: the agent's graph tools, the terminal
   `/atlas` command and the long-context demonstration all call it. The
   `recall atlas` CLI subcommands predate it and still print the graph's own
   sections directly. Each result is classified **exact** (the query named the
   symbol),
   **resolved** (exactly one definition matched), **ambiguous** (several
   matched; all listed, none chosen) or **heuristic** (name or fingerprint
   similarity only), and every entry cites a workspace-relative file and line
   span.
2. **One workspace graph session** (`source_graph::AtlasSession`) owns the
   index. It keeps the index current incrementally (unchanged files are skipped
   by digest, so every sync also self-heals after outside edits), refuses a
   scope from a different workspace identity, and refreshes exactly the written
   paths after an approved edit. The terminal keeps one session per open
   workspace; an agent run shares it through `AgentConfig.atlas`, or uses a
   private one when the client keeps none.
3. **Bounded graph tools in the fixed catalog** (ADR 0014's catalog, extended):
   `find_symbols`, `inspect_symbol` (definition, callers, references,
   dependencies, direct tests, change impact) and
   `find_reusable_implementations` (name matches plus measured duplicate
   candidates). Limits are host-clamped (1-20 per section); results are
   truncated with an explicit note, never silently.
4. **Atlas is a project tool**: it reads through the same `AuthorizedScope`
   and exclusion policy as list/search/read, requires the same local trust and
   is subject to the same provider-consent gate before any result is sent. A
   bare scope that has no graph session refuses an Atlas request explicitly
   (`ToolFailure::Refused`) instead of answering from another index.
5. **The terminal command** `/atlas [action] [target]` runs locally and
   read-only, shows help, offers subcommand autocomplete and a palette entry,
   and renders into the existing scrollable output panel. Browsing or querying
   grants nothing.

## Alternatives considered

- A separate index per agent run: simpler wiring, but a full re-index per
  conversation turn and no "updated graph after editing" story.
- Executing Atlas inside `ToolRequest::execute` against a bare scope: would
  either re-index per call or attach mutable graph state to the filesystem
  capability handle, blurring two contracts.
- Separate tools per edge kind (callers, references, tests, …): more catalog
  entries than the context budget justifies; one inspected symbol answers all
  of them in one bounded observation.

## Consequences

- The tool catalog grows by three entries; every request carries their schemas.
- The graph is in memory per workspace; persistence is a later, privacy-
  reviewed milestone (ADR 0019).
- Resolution remains name-and-path based: short names are often ambiguous, and
  the result says so instead of guessing.
- Duplicate candidates and name matches are evidence only; they never
  authorize, reject or modify code.
- The first Atlas query of a session pays a full scan; later queries are
  incremental. After an approved edit only the written paths are refreshed.
