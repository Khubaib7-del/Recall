# ADR 0007 · Silk mark rasterization and workspace home

- **Status:** Accepted (2026-12-12)
- **Context:** The approved identity is a vector silk ribbon supplied as SVG. The TUI must show it at several sizes and color depths without a heavy runtime dependency, and the chat surface needed a visual hierarchy beyond a prompt on a background.

## Decision

1. **Templates generated from the real artwork.** `scripts/generate-silk-data.ps1` parses the actual path geometry (M/L/C/Z), fills it with even-odd scanline coverage, samples the authored gradients, and emits a compact half-block palette template into `crates/recall/src/tui/silk_data.rs` (56x22 cells large, 10x4 small, one 14-color warm palette). No generic figure-eight, no bracket art, no rope texture, and no blue or purple inside the mark.
2. **Three rendering levels.** Truecolor half blocks, reduced color (nearest ANSI-16), and monochrome block density. `RECALL_GRAPHICS=auto|truecolor|limited|mono|none`, with `NO_COLOR` forcing mono. Native graphics protocols are deferred: they need a much heavier dependency for a launch mark, and no terminal query is performed because no such mode exists.
3. **Animation is a travelling highlight**, a moving brightness bump along the diagonal of the mark. The shape and the over-under crossing never change, nothing spins, and reduced motion renders a static frame.
4. **Message components.** User messages carry a Peach label and the warm user background; assistant messages carry a compact silk-and-Recall identity with no surrounding box. Prose is capped at a 90-column reading measure and centered; the transcript stays full width for scrolling.
5. **Home composition.** The mark, wordmark, real package version, tagline and composer form one centered block with a one-row gap. The branding collapses as soon as a draft begins, and returns when the conversation is genuinely empty.
6. **`/new` semantics.** It refuses while a request is active, never submits a pending draft, and restarts the transcript while request IDs keep increasing, so histories cannot mix. Commands remain executable while a request runs.

## Alternatives considered

- **Runtime SVG parsing:** unnecessary; the templates are precomputed and verified.
- **Using the embedded raster from earlier artwork:** the current artwork is vector; rasterizing the real paths is more faithful and smaller.
- **Native graphics protocols now:** rejected for dependency weight and benefit.
- **Keeping the box-drawing mark:** rejected by the owner; it does not represent the identity.

## Consequences

- The generated file is checked in and reproducible; changing the artwork means rerunning the script.
- The mark is an approximation at terminal resolution, not the primary brand asset.
- Scrollbar and viewport math from the input fix are preserved; message padding is accounted for in wrapped heights.
- Actual HTTP request abortion is not solved here: the blocking transport can only discard a response. A dedicated async-transport PR will address real abortion.
