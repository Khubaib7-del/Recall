# 0030 · Incremental transcript rendering and background terminal operations

Date: 2026-12-17
Status: Accepted (implemented by PR #38)

## Context

The PR #36 and #37 audits left two terminal findings (R36-B8, R36-B9) plus the
patch-review clock inconsistency (R36-T1) and a plain-REPL command leak
(R37-C1):

- Every frame re-hashed the full text of every assistant message to look it up
  in the render cache, cloned the cached lines, and materialized every entry
  before viewport clipping. The streaming answer was re-parsed in full on
  every frame, which is quadratic in the answer's length.
- SQLite work (including the checkpoint/truncate/VACUUM of a deletion added in
  PR #37), clipboard access, credential-store writes and preference saves ran
  synchronously in the event loop. A locked clipboard, credential store or a
  large vacuum froze the interface.
- The patch-review footer counted wall time against the review allowance while
  the engine's execution allowance was held during the same wait, so two
  different quantities appeared as one countdown.
- In `recall chat --plain`, `/history`, `/new` and unknown slash commands fell
  through to ordinary provider-bound text.

## Decision

1. **Entry identity, not content hashing.** Each transcript entry carries a
   stable process-unique id. Renders are keyed by id, role, text length, width,
   theme fingerprint and completion state. Entries are append-only within a
   conversation (streaming appends, or a final longer replacement), so the key
   changes whenever the content does, and a frame never re-hashes a message.
2. **Measure, then materialize only the viewport.** A first pass reads heights
   (a completed entry is measured at most once per identity and width; the
   height survives line eviction). A second pass copies rows only from the
   entries intersecting the viewport, bounded by overscan of exactly the
   screen. Code-block header rows are recorded during rendering, not searched
   for every frame.
3. **Incremental streaming tail.** The tail keeps a sanitized prefix frozen at
   the last top-level block end *confirmed by the same parser used for
   rendering*, and only when a blank line already separates it from the rest.
   Constructs that span chunks (tables, lists, block quotes, setext headings,
   partial fences) stay in the unstable remainder and are re-rendered whole
   until they close, so incomplete Markdown is never frozen half-rendered. An
   open top-level fence streams line by line, since unhighlighted code rows are
   independent. Link reference definitions can change earlier rendering, so
   their presence disables prefix freezing for that message. The incremental
   output is asserted equal to a full render at every chunk of several
   documents.
4. **Bounded caches.** Renders are capped by count and total lines; eviction is
   FIFO. When lines are evicted, the measured height is kept, so scrolling does
   not re-render a message just to learn its size. Caches are invalidated by
   key on resize and theme change and cleared on conversation change.
5. **Slow operations run on workers.** Deletion, clipboard reads and writes,
   credential-store writes and preference saves execute on the blocking pool
   and answer as bounded events. Each answer carries what the operation was
   about: a deletion is pinned to its workspace and conversation id and is
   dropped after a workspace switch; a credential write carries a generation,
   and a slower earlier write is skipped rather than allowed to overwrite a
   newer key. The synchronous path runs the same completion code, so a
   deferred answer cannot behave differently from an inline one. A failed
   write is always reported as a failure, never as a successful save.
6. **Owner decision time is not execution time.** The review footer shows the
   owner's decision time against the bounded review allowance and the engine's
   execution allowance separately; the latter is held while an owner prompt is
   open because the engine extends its deadline by exactly that wait.
7. **The plain REPL answers slash input locally.** Recognized commands run
   locally, full-screen-only commands explain where they exist, unknown
   commands get a hint, arguments are validated, and `//text` sends `/text`
   deliberately. No slash-prefixed line ever becomes provider-bound text.

## Alternatives considered

- Content fingerprints memoized per message: still O(n) per content change and
  an extra failure mode; identity plus length is exact for append-only entries.
- Caching rendered prefixes at every power-of-two length: a prefix of Markdown
  is not the Markdown of the prefix; block-boundary freezing with the real
  parser is correct by construction.
- A full Markdown parser rewrite with resumable state: larger than the defect
  justifies; unfinished constructs are simply re-rendered.
- Moving *all* SQLite calls to a store thread: would require re-architecting
  every reducer continuation; the unbounded operations (vacuum, OS calls) are
  the confirmed freeze risk and are what moved.
- Counting owner time against the engine allowance: contradicts the engine's
  deadline extension.

## Consequences

- Frame cost no longer grows with the transcript: the 1,000-message fixture
  dropped from ~150 ms to ~0.26 ms per frame on the same release build.
- The streaming answer's cost is proportional to the unfinished block, not the
  whole answer. A single enormous open paragraph is still re-rendered as it
  grows; a fence, table or list is not.
- A background deletion or clipboard access shows a pending notice and a
  truthful completion or failure; the UI never waits for it.
- The cache holds at most 256 renders / 200,000 lines; a scrolled-back message
  may be re-rendered once after eviction.
- Plain-REPL users cannot accidentally send `/history` or a typo to the model.
