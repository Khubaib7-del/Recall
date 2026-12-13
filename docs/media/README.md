# Demonstration media

Genuine terminal recordings and screenshots live here. Nothing in this folder
is fabricated: every asset is captured from a real Recall session and is named
after the section of the README that uses it.

## Current assets

| File | What it is | Source |
|---|---|---|
| `demo-poster.png` | 1280x719 frame taken at 00:50 of the approved recording | `Screen Recording 2026-12-13 055432.mp4` (kept outside the repository) |

## The demonstration recording

- Original: 72.2 s, 1918x1078, 30 fps, MP4 (H.264), about 79 MB.
- Not committed: the repository should stay small and GitHub warns above
  50 MB per file. The original stays outside the repository.
- Owner-approved as the interactive terminal workspace demonstration.

## Recommended hosting (GitHub-native)

Upload the MP4 to a GitHub issue or pull request comment (drag and drop in the
web editor). GitHub stores it on its user-attachments CDN and returns a stable
URL that Markdown can link to.

1. Obtain owner approval for the upload - nothing is uploaded without it.
2. Drag the MP4 into a comment on the PR.
3. Copy the `https://github.com/user-attachments/...` URL.
4. Replace the poster image in `README.md` with the link-wrapped version in the
   HTML comment there.

Alternatives, in order of preference: a GitHub Release asset (downloadable, not
embeddable) or a short compressed clip committed as GIF/WebP (only with owner
approval for its size).

## Recommended filenames and formats

| Asset | Filename | Format | Dimensions |
|---|---|---|---|
| Video poster (committed) | `docs/media/demo-poster.png` | PNG | 1280 wide |
| Hosted recording | not in the repository | MP4 H.264 | original 1918x1078 |
| Optional screenshots | `docs/media/workspace.png`, `sidebar.png`, `preferences.png` | PNG | 1600x1000 or the native terminal size |

## Recording checklist (private)

- Terminal at 140x40 or larger, dark theme; no personal paths, keys or notifications.
- Show the empty state, a first message, the streamed Markdown reply, a code
  block, the sidebar with saved sessions, resuming one, `/settings` and Escape.
- Never show the key prompt's content or any credential.
- Keep it under about two minutes; the approved recording is 72 s.
- Extract the poster from a stable moment, not a transition frame:
  `ffmpeg -ss 50 -i recording.mp4 -frames:v 1 demo-poster.png`
