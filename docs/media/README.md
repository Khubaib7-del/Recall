# Demonstration media

Genuine terminal recordings and screenshots live here. Nothing in this folder
is fabricated: every asset is captured from a real Recall session and is named
after the section of the README that uses it.

## Current assets

| File | What it is | Source |
|---|---|---|
| `recall-demo-preview.gif` | 15 s looping preview, 960×540, 6 fps | Selected excerpts of `recall-demo.mp4` at double speed |
| `recall-demo.mp4` | 60.6 s edited demonstration, 1920x1080, 30 fps, H.264, 1.63 MB | The owner's recorded Windows session, edited for time |
| `recall-demo-poster.png` | 1920x1080 still from the demonstration (the apply review with the verification receipt) | A frame of `recall-demo.mp4` |

The README links the preview and its caption to the full MP4. Viewers that
honor the reduced-motion media query show the poster instead. A separate
link opens the still image directly.

## What the demonstration shows

One real interaction with SubQ Savant 1.4 on a small Rust ticket-pricing
project, recorded in the Windows terminal workspace:

1. two failing tests in `src/lib.rs` (five tickets charged at the single-ticket price);
2. a request to fix `ticket_total` while keeping the signature and the tests unchanged;
3. the proposed code as a reviewable diff;
4. separate approvals for provider sharing, for the staged Cargo verification and for applying the change;
5. the verified patch applied to the checkout;
6. three passing tests and a clean Clippy run in the same PowerShell window.

A separate offline Atlas demonstration (`recall longcontext`, no model
request) measured context construction on this repository's source: 106 indexed source files,
4,421 symbols, 27,718 edges, 9,016 bytes of focused evidence across 11 files,
3,021,676 bytes of full indexed context and 74 files skipped by the index.
Those are measurements of that recorded snapshot of the repository, taken at a
4,194,304-byte full-context budget. Bytes are not tokens, the 3 MB figure is
the size of the assembled full-context packet and not of anything sent to
Savant, and the two approaches were not compared for answer quality.

## Recording checklist (private)

- Terminal at 140x40 or larger, dark theme; no personal paths, keys or notifications.
- Show the empty state, a first message, the streamed Markdown reply, a code
  block, the sidebar with saved sessions, resuming one, `/settings` and Escape.
- Never show the key prompt's content or any credential.
- Keep it under about two minutes; the approved recording is 60.6 s.
- Extract the poster from a stable moment, not a transition frame:
  `ffmpeg -ss 50 -i recording.mp4 -frames:v 1 recall-demo-poster.png`
