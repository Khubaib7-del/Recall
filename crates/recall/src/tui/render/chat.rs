//! Chat workspace: header, transcript or home composition, status, composer,
//! footer, autocomplete and palette.
//!
//! Rendering is read-only. The only mutable part is [`TranscriptCache`],
//! which keeps completed messages wrapped at the current width so streaming
//! only re-wraps the message being generated.

use crate::tui::app::{AppState, ChatPhase, ChatRole, TranscriptEntry};
use crate::tui::commands;
use crate::tui::layout;
use crate::tui::render::popup;
use crate::tui::silk::{self, GraphicsLevel};
use crate::tui::theme::{Theme, MAX_READING_WIDTH};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Stable identity of one entry's rendered form. Entries are append-only in a
/// conversation: text only grows while streaming, or is replaced by the final,
/// longer text, and `complete` flips once at the end. Width and theme are part
/// of the key, so a resize or a palette change never serves a render from
/// another geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RenderKey {
    id: u64,
    role: ChatRole,
    text_len: usize,
    width: u16,
    theme: u64,
    complete: bool,
}

/// One entry's rendered form.
#[derive(Debug)]
struct Rendered {
    lines: Vec<Line<'static>>,
    /// (line index in `lines`, block) for each fenced code block, recorded
    /// while rendering so a frame never searches for the header row.
    code_headers: Vec<(usize, crate::tui::markdown::CodeBlock)>,
}

#[derive(Debug)]
struct Cached {
    rendered: std::rc::Rc<Rendered>,
    lines: usize,
}

/// Bounded cache of rendered entries plus the last frame's measurements.
///
/// Completed entries are keyed by entry identity and text length - never by
/// re-hashing the message each frame - and only the entries that intersect the
/// viewport are materialized. Heights survive line eviction, so scrolling a
/// long conversation stays O(viewport) instead of O(transcript).
#[derive(Debug, Default)]
pub struct TranscriptCache {
    viewport: Option<(usize, usize)>,
    entries: std::collections::HashMap<RenderKey, Cached>,
    order: std::collections::VecDeque<RenderKey>,
    /// Measured height per key, kept after the lines themselves are evicted.
    heights: std::collections::HashMap<RenderKey, usize>,
    cached_lines: usize,
    /// The one entry still being streamed: rendered incrementally.
    tail: Option<StreamingTail>,
    /// Whole-entry renders performed. Diagnostics and regression tests: a
    /// completed message must never increase it twice.
    pub full_renders: usize,
    /// Bytes re-rendered in the streaming remainder. Diagnostics: it must stay
    /// proportional to the new text, not to the message length.
    pub tail_render_bytes: usize,
    /// Code blocks of the last frame with their screen rows, for copy clicks.
    pub code_blocks: Vec<(Rect, crate::tui::markdown::CodeBlock)>,
}

/// Upper bound on cached renders, so a long session cannot grow forever.
pub const MAX_CACHED_RENDERS: usize = 256;

/// Upper bound on cached rendered lines across all entries.
pub const MAX_CACHED_LINES: usize = 200_000;

/// The streaming tail: a stable rendered prefix plus the block still arriving.
///
/// The split only happens at a top-level block end confirmed by the same
/// parser used for rendering, and only when a blank line already separates it
/// from the rest. Constructs that span chunks therefore stay inside the
/// unstable remainder and are re-rendered whole until they close, so an
/// incomplete table, list or fence is never frozen half-rendered. An open
/// fenced code block is streamed line by line, because unhighlighted code rows
/// are independent of each other.
#[derive(Debug)]
struct StreamingTail {
    key: RenderKey,
    /// Sanitized text received so far (a prefix of the entry's sanitized text).
    clean: String,
    /// Bytes of the entry's original text already sanitized into `clean`.
    clean_source: usize,
    /// Rendered lines; `lines[..stable]` never changes again.
    lines: Vec<Line<'static>>,
    stable: usize,
    /// Bytes of `clean` covered by the stable prefix.
    consumed: usize,
    fence: Option<OpenFence>,
    /// A link reference definition exists: it can change earlier rendering,
    /// so no prefix may be frozen for this message.
    ref_def: bool,
    /// Bytes of `clean` already scanned for a reference definition.
    scanned: usize,
    code_headers: Vec<(usize, crate::tui::markdown::CodeBlock)>,
    /// Text length of the last incremental update, so an unchanged frame
    /// costs nothing.
    current: usize,
}

/// A top-level fenced code block streamed line by line.
#[derive(Debug)]
struct OpenFence {
    marker: char,
    len: usize,
    language: String,
    source: String,
    /// Line index of the header row in `StreamingTail::lines`.
    header: usize,
}

impl StreamingTail {
    fn new(key: RenderKey) -> Self {
        Self {
            key,
            clean: String::new(),
            clean_source: 0,
            lines: Vec::new(),
            stable: 0,
            consumed: 0,
            fence: None,
            ref_def: false,
            scanned: 0,
            code_headers: Vec::new(),
            current: 0,
        }
    }

    /// Number of display rows: trailing blank lines are not shown, exactly as
    /// the whole-document render trims them.
    fn display_len(&self) -> usize {
        let mut len = self.lines.len();
        while len > 0 && self.lines[len - 1].spans.is_empty() {
            len -= 1;
        }
        len
    }

    /// Forget the frozen prefix; the next render starts from the beginning.
    fn reset_prefix(&mut self) {
        self.lines.clear();
        self.stable = 0;
        self.consumed = 0;
        self.fence = None;
        self.code_headers.clear();
    }

    /// Append one rendered block chunk. A blank line already ending the
    /// previous chunk absorbs the next chunk's leading blanks, exactly like
    /// the whole-document renderer's `blank_line`. Returns where the chunk
    /// landed, for code-header bookkeeping.
    fn append_block(&mut self, mut chunk: Vec<Line<'static>>) -> Option<usize> {
        if chunk.is_empty() {
            return None;
        }
        if self.lines.last().map(|line| line.spans.is_empty()) == Some(true) {
            let lead = chunk
                .iter()
                .take_while(|line| line.spans.is_empty())
                .count();
            chunk.drain(..lead);
            if chunk.is_empty() {
                return None;
            }
        }
        let base = self.lines.len();
        self.lines.extend(chunk);
        Some(base)
    }

    /// Stream the open fence line by line; complete source rows are final.
    /// Returns whether the fence closed.
    fn advance_fence(&mut self, theme: &Theme, width: usize) -> bool {
        let Some(mut fence) = self.fence.take() else {
            return false;
        };
        while let Some(newline) = self.clean[self.consumed..].find('\n') {
            let line = self.clean[self.consumed..self.consumed + newline].to_string();
            if is_closing_fence(&line, fence.marker, fence.len) {
                self.consumed += newline + 1;
                self.lines
                    .push(crate::tui::markdown::code_padding_line(width, theme));
                self.lines.push(Line::from(""));
                self.code_headers.push((
                    fence.header,
                    crate::tui::markdown::CodeBlock {
                        language: fence.language.clone(),
                        source: fence.source.clone(),
                    },
                ));
                self.stable = self.lines.len();
                return true;
            }
            fence.source.push_str(&line);
            fence.source.push('\n');
            self.lines.push(crate::tui::markdown::code_source_line(
                &line, width, false, theme,
            ));
            self.consumed += newline + 1;
            self.stable = self.lines.len();
        }
        self.fence = Some(fence);
        false
    }

    /// Freeze everything up to the last confirmed top-level block end.
    fn advance_boundary(&mut self, theme: &Theme, width: usize) {
        let Some(boundary) = top_level_block_end(&self.clean[self.consumed..])
            .map(|end| self.consumed + end)
            .filter(|end| *end > self.consumed)
        else {
            return;
        };
        let chunk =
            crate::tui::markdown::render(&self.clean[self.consumed..boundary], width, theme, false);
        if let Some(base) = self.append_block(chunk.lines) {
            for (block, index) in chunk.code_blocks.into_iter().zip(chunk.code_header_lines) {
                self.code_headers.push((base + index, block));
            }
        }
        self.consumed = boundary;
        self.stable = self.lines.len();
    }

    /// If the remainder starts with a fenced code block, stream it by line.
    fn try_open_fence(&mut self, theme: &Theme, width: usize) -> bool {
        let mut start = self.consumed;
        loop {
            let Some(newline) = self.clean[start..].find('\n') else {
                return false;
            };
            let line = &self.clean[start..start + newline];
            if line.trim().is_empty() {
                start += newline + 1;
                continue;
            }
            let Some((marker, len, info)) = fence_opener(line) else {
                return false;
            };
            let language = match info.split_whitespace().next().unwrap_or("") {
                "" => String::from("code"),
                language => language.to_string(),
            };
            self.lines.push(crate::tui::markdown::code_header_line(
                &language, width, theme,
            ));
            let header = self.lines.len() - 1;
            self.consumed = start + newline + 1;
            self.stable = self.lines.len();
            self.fence = Some(OpenFence {
                marker,
                len,
                language,
                source: String::new(),
                header,
            });
            return true;
        }
    }
}

/// Byte offset of the last top-level block end in `text`, when a blank line
/// already separates it from the rest. `None` while the last block is still
/// open - an incomplete paragraph, list, table or fence has no end event yet.
fn top_level_block_end(text: &str) -> Option<usize> {
    use pulldown_cmark::{Options, Parser};
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let mut depth = 0usize;
    let mut last = None;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            pulldown_cmark::Event::Start(_) => depth += 1,
            pulldown_cmark::Event::End(_) => {
                depth = depth.saturating_sub(1);
                last = if depth == 0 { Some(range.end) } else { last };
            }
            pulldown_cmark::Event::Rule if depth == 0 => {
                last = Some(range.end);
            }
            _ => {}
        }
    }
    // Only a boundary already followed by a blank line is safe: the next block
    // could otherwise still extend the block that just "ended" (a setext
    // underline or a table delimiter row continues the previous lines).
    last.filter(|end| text[*end..].starts_with("\n\n"))
}

/// Whether a line is a link reference definition (`[label]: target`), which
/// can change the rendering of links anywhere in the document.
fn is_reference_definition(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('[') && line.contains("]:")
}

/// Opening fence of a fenced code block at top level, with its info string.
fn fence_opener(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start().len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let run = rest.chars().take_while(|c| *c == marker).count();
    if run < 3 {
        return None;
    }
    let info = &rest[run..];
    // A backtick fence's info string can never contain a backtick.
    if marker == '`' && info.contains('`') {
        return None;
    }
    Some((marker, run, info))
}

/// Whether a line closes a fence: same marker, at least as long, nothing but
/// whitespace after it, and at most three spaces of indentation.
fn is_closing_fence(line: &str, marker: char, len: usize) -> bool {
    let trimmed = line.trim_end();
    let run = trimmed
        .bytes()
        .take_while(|byte| *byte == marker as u8)
        .count();
    run >= len && trimmed[run..].trim().is_empty()
}

/// FNV-1a fingerprint of the theme, so a theme change invalidates renders.
pub fn theme_fingerprint(theme: &Theme) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{theme:?}").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// Render one entry to lines. `complete` is false only for the streaming tail,
/// which the incremental path handles; this is the whole-entry render.
fn render_entry(entry: &TranscriptEntry, width: usize, theme: &Theme, complete: bool) -> Rendered {
    match entry.role {
        ChatRole::User => Rendered {
            lines: user_message(entry, width, theme),
            code_headers: Vec::new(),
        },
        ChatRole::Assistant => {
            let rendered = crate::tui::markdown::render(&entry.text, width, theme, complete);
            let mut lines = vec![Line::from(vec![
                silk::inline_mark(theme),
                Span::styled(
                    " Recall",
                    Style::default()
                        .fg(theme.assistant)
                        .add_modifier(Modifier::BOLD),
                ),
            ])];
            lines.extend(rendered.lines);
            if entry.cancelled {
                lines.push(Line::from(Span::styled(
                    " [cancelled]",
                    Style::default().fg(theme.rose),
                )));
            }
            Rendered {
                lines,
                // The model header row is prepended above the Markdown lines.
                code_headers: rendered
                    .code_blocks
                    .into_iter()
                    .zip(rendered.code_header_lines)
                    .map(|(block, line)| (line + 1, block))
                    .collect(),
            }
        }
        ChatRole::Activity => {
            // Compact operation lines: plain text, no Markdown, no model
            // identity. Only real execution appears here.
            let mut lines = Vec::new();
            for line in entry.text.lines() {
                let style = if line.contains('✓') {
                    Style::default().fg(theme.mint)
                } else if line.contains('✗') || line.trim_start().starts_with("stopped:") {
                    Style::default().fg(theme.peach)
                } else if line.trim_start().starts_with('…') {
                    Style::default().fg(theme.muted)
                } else {
                    Style::default().fg(theme.text)
                };
                lines.push(Line::from(Span::styled(format!(" {line}"), style)));
            }
            if lines.is_empty() {
                lines.push(Line::from(""));
            }
            Rendered {
                lines,
                code_headers: Vec::new(),
            }
        }
    }
}

impl TranscriptCache {
    /// Drop everything. Called when the conversation identity changes
    /// (session switch, /new, /clear), never on ordinary streaming.
    pub fn reset(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.heights.clear();
        self.cached_lines = 0;
        self.tail = None;
        self.code_blocks.clear();
        self.viewport = None;
    }

    pub fn viewport(&self) -> Option<(usize, usize)> {
        self.viewport
    }

    fn key(entry: &TranscriptEntry, width: u16, theme: u64, complete: bool) -> RenderKey {
        RenderKey {
            id: entry.id,
            role: entry.role,
            text_len: entry.text.len(),
            width,
            theme,
            complete,
        }
    }

    /// Height of one entry in rows. Completed entries render at most once per
    /// identity; afterwards the measured height is served without touching the
    /// content. The streaming tail is updated incrementally.
    pub fn height(
        &mut self,
        entry: &TranscriptEntry,
        width: u16,
        theme_id: u64,
        theme: &Theme,
        complete: bool,
    ) -> usize {
        let key = Self::key(entry, width, theme_id, complete);
        if !complete {
            return self.update_tail(entry, key, theme);
        }
        if let Some(height) = self.heights.get(&key) {
            return *height;
        }
        let rendered = std::rc::Rc::new(render_entry(entry, width as usize, theme, complete));
        self.full_renders += 1;
        let height = rendered.lines.len();
        self.heights.insert(key, height);
        if self.heights.len() > MAX_CACHED_RENDERS * 32 {
            // The keys only exist to skip re-measuring; a rare full reset is
            // better than unbounded growth across resizes and sessions.
            self.heights.clear();
            self.heights.insert(key, height);
        }
        self.insert(key, rendered);
        height
    }

    /// Materialize the rows of one entry that fall in `window` (a row range
    /// within the entry) and its code block header rows in the same
    /// coordinates. Never copies content outside the window.
    #[allow(clippy::too_many_arguments)]
    pub fn entry_rows(
        &mut self,
        entry: &TranscriptEntry,
        width: u16,
        theme_id: u64,
        theme: &Theme,
        complete: bool,
        window: std::ops::Range<usize>,
        rows: &mut Vec<Line<'static>>,
        blocks: &mut Vec<(usize, crate::tui::markdown::CodeBlock)>,
    ) -> usize {
        if !complete {
            let height =
                self.update_tail(entry, Self::key(entry, width, theme_id, complete), theme);
            let tail = self.tail.as_ref().expect("updated above");
            for (index, block) in &tail.code_headers {
                if window.contains(index) {
                    blocks.push((*index, block.clone()));
                }
            }
            for line in tail.lines.get(window).unwrap_or_default() {
                rows.push(line.clone());
            }
            return height;
        }
        let key = Self::key(entry, width, theme_id, complete);
        if let Some(cached) = self.entries.get(&key) {
            let rendered = cached.rendered.clone();
            for (index, block) in &rendered.code_headers {
                if window.contains(index) {
                    blocks.push((*index, block.clone()));
                }
            }
            for line in rendered.lines.get(window).unwrap_or_default() {
                rows.push(line.clone());
            }
            return rendered.lines.len();
        }
        let rendered = std::rc::Rc::new(render_entry(entry, width as usize, theme, complete));
        self.full_renders += 1;
        let height = rendered.lines.len();
        self.heights.insert(key, height);
        self.insert(key, rendered.clone());
        for (index, block) in &rendered.code_headers {
            if window.contains(index) {
                blocks.push((*index, block.clone()));
            }
        }
        for line in rendered.lines.get(window).unwrap_or_default() {
            rows.push(line.clone());
        }
        height
    }

    fn insert(&mut self, key: RenderKey, rendered: std::rc::Rc<Rendered>) {
        let lines = rendered.lines.len();
        if let Some(existing) = self.entries.remove(&key) {
            self.cached_lines = self.cached_lines.saturating_sub(existing.lines);
        }
        while !self.order.is_empty()
            && (self.entries.len() >= MAX_CACHED_RENDERS
                || self.cached_lines + lines > MAX_CACHED_LINES)
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(cached) = self.entries.remove(&oldest) {
                self.cached_lines = self.cached_lines.saturating_sub(cached.lines);
            }
        }
        self.cached_lines += lines;
        self.order.push_back(key);
        self.entries.insert(key, Cached { rendered, lines });
    }

    /// Update the incremental render of the streaming entry; returns its
    /// display height.
    fn update_tail(&mut self, entry: &TranscriptEntry, key: RenderKey, theme: &Theme) -> usize {
        let width = key.width as usize;
        let restart = match &self.tail {
            Some(tail) => {
                tail.key.id != key.id
                    || tail.key.role != key.role
                    || tail.key.width != key.width
                    || tail.key.theme != key.theme
                    || entry.text.len() < tail.clean_source
            }
            None => true,
        };
        if restart {
            self.tail = Some(StreamingTail::new(key));
        }
        let tail = self.tail.as_mut().expect("just ensured");
        tail.key.text_len = entry.text.len();
        if tail.current == entry.text.len() {
            return tail.display_len();
        }
        // Sanitize only the new bytes: sanitizing is per character, so the
        // concatenation equals sanitizing the whole text.
        tail.clean.push_str(&crate::tui::markdown::sanitize(
            &entry.text[tail.clean_source..],
        ));
        tail.clean_source = entry.text.len();
        // Latch reference definitions: they can change earlier rendering.
        let mut latched = tail.ref_def;
        while let Some(newline) = tail.clean[tail.scanned..].find('\n') {
            if is_reference_definition(&tail.clean[tail.scanned..tail.scanned + newline]) {
                latched = true;
            }
            tail.scanned += newline + 1;
        }
        if latched && !tail.ref_def {
            tail.ref_def = true;
            tail.reset_prefix();
        }
        if tail.fence.is_some() {
            tail.advance_fence(theme, width);
        }
        if tail.fence.is_none() {
            if !tail.ref_def {
                tail.advance_boundary(theme, width);
            }
            if tail.try_open_fence(theme, width) {
                tail.advance_fence(theme, width);
            }
        }
        // The unstable remainder is always re-rendered whole.
        tail.lines.truncate(tail.stable);
        let mut rendered_bytes = 0;
        if tail.fence.is_none() {
            let rest_text = &tail.clean[tail.consumed..];
            rendered_bytes += rest_text.len();
            let rest = crate::tui::markdown::render(rest_text, width, theme, false);
            tail.append_block(rest.lines);
        } else if !tail.clean[tail.consumed..].contains('\n')
            && !tail.clean[tail.consumed..].is_empty()
        {
            let partial = tail.clean[tail.consumed..].to_string();
            rendered_bytes += partial.len();
            tail.lines.push(crate::tui::markdown::code_source_line(
                &partial, width, false, theme,
            ));
        }
        self.tail_render_bytes += rendered_bytes;
        tail.current = entry.text.len();
        tail.display_len()
    }
}
/// Word-wrap text by display width, preserving explicit newlines and
/// hard-splitting words that do not fit. Unicode-width aware.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_width = 0usize;
        for word in raw.split_inclusive(' ') {
            let word_width = UnicodeWidthStr::width(word);
            if line_width + word_width <= width {
                line.push_str(word);
                line_width += word_width;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
                line_width = 0;
            }
            let mut rest = word;
            loop {
                let rest_width = UnicodeWidthStr::width(rest);
                if rest_width <= width {
                    line.push_str(rest);
                    line_width = rest_width;
                    break;
                }
                let mut taken = 0usize;
                let mut split = 0usize;
                for (index, character) in rest.char_indices() {
                    let char_width = UnicodeWidthChar::width(character).unwrap_or(0);
                    if taken + char_width > width {
                        break;
                    }
                    taken += char_width;
                    split = index + character.len_utf8();
                }
                if split == 0 {
                    break;
                }
                out.push(rest[..split].to_string());
                rest = &rest[split..];
            }
        }
        out.push(line);
    }
    out
}

fn header_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let mut spans = vec![
        silk::inline_mark(theme),
        Span::styled(
            " Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  /  ", Style::default().fg(theme.muted)),
        Span::styled(state.project.clone(), Style::default().fg(theme.text)),
    ];
    if let Some(branch) = &state.branch {
        spans.push(Span::styled("  ", Style::default()));
        spans.push(Span::styled(
            branch.clone(),
            Style::default().fg(theme.iris),
        ));
    }
    spans.push(Span::styled(
        format!("  ·  Savant 1.4  ·  {}", state.connection.label),
        Style::default().fg(theme.muted),
    ));
    Line::from(spans)
}

/// User-facing label for the engine's agent state. Approval is its own state,
/// never "waiting for response".
pub fn agent_activity_label(state: crate::agent::AgentState) -> &'static str {
    use crate::agent::AgentState;
    match state {
        AgentState::Idle => "Idle",
        AgentState::Preparing => "Connecting",
        AgentState::WaitingForProvider | AgentState::ReceivingDecision => "Waiting for model",
        AgentState::AwaitingAuthorization => "Awaiting your approval",
        AgentState::AwaitingPatchReview => "Awaiting your review",
        AgentState::AwaitingFinalReview => "Awaiting final approval",
        AgentState::AwaitingExecutionApproval => "Awaiting execution approval",
        AgentState::AwaitingIsolationOptIn => "Awaiting isolation decision",
        AgentState::Verifying => "Verifying changes",
        AgentState::ApplyingChanges => "Applying approved changes",
        AgentState::ExecutingTool | AgentState::ReceivingObservation => "Inspecting project",
        AgentState::GeneratingAnswer => "Generating answer",
        AgentState::Completed => "Completed",
        AgentState::Cancelled => "Cancelled",
        AgentState::Failed => "Failed",
        AgentState::BudgetExhausted => "Budget exhausted",
    }
}

/// A waiting period with no new engine event for this long is called out.
pub const DELAY_NOTICE_MS: u64 = 10_000;

/// How long one conversational phrase stays before the next one in the same
/// phase. Rotation never crosses a phase boundary.
const PHRASE_ROTATE_MS: u64 = 4_000;

/// Short conversational wording for the current engine state. Every phrase is
/// backed by the state it describes: a tool name only appears once the engine
/// reported that tool, and approval or silence never animates as if work were
/// happening. Reduced motion keeps the first phrase.
fn conversational_label(state: &AppState, base: &str) -> String {
    use crate::agent::AgentState;
    let Some(agent) = state.agent_state else {
        return base.to_string();
    };
    let rotate = |variants: &[&'static str]| -> String {
        if state.reduced_motion || variants.len() == 1 {
            return variants[0].to_string();
        }
        variants[((state.elapsed_ms / PHRASE_ROTATE_MS) as usize) % variants.len()].to_string()
    };
    match agent {
        AgentState::WaitingForProvider | AgentState::ReceivingDecision => {
            match state.agent_tool_stream.as_ref() {
                // A tool call is being generated: say which one, once known.
                Some(stream) => match stream.name.as_deref() {
                    Some(crate::agent::decision::PROPOSE_EDIT_TOOL) => {
                        rotate(&["Receiving a change"])
                    }
                    Some(crate::agent::decision::READ_TOOL) => rotate(&["Reading a file"]),
                    Some(crate::agent::decision::SEARCH_TOOL) => rotate(&["Searching the source"]),
                    Some(crate::agent::decision::LIST_TOOL) => rotate(&["Surveying the files"]),
                    Some(crate::agent::decision::FIND_SYMBOLS_TOOL) => {
                        rotate(&["Following the threads"])
                    }
                    Some(crate::agent::decision::INSPECT_SYMBOL_TOOL) => {
                        rotate(&["Inspecting an implementation"])
                    }
                    Some(crate::agent::decision::FIND_REUSABLE_TOOL) => {
                        rotate(&["Looking for existing code"])
                    }
                    Some(crate::agent::decision::CLARIFY_TOOL) => rotate(&["Preparing a question"]),
                    Some(_) => rotate(&["Receiving a tool request"]),
                    None => rotate(&["Receiving a tool request"]),
                },
                None => rotate(&["Thinking it over", "Connecting the dots"]),
            }
        }
        AgentState::ExecutingTool => match state.agent_tool_label.as_deref() {
            Some(label) if label.starts_with("inspecting existing implementation") => rotate(&[
                "Inspecting existing implementations",
                "Following the threads",
            ]),
            Some(label) if label.starts_with("looking for reusable") => {
                rotate(&["Looking for what already exists"])
            }
            Some(label) if label.starts_with("searching the graph") => {
                rotate(&["Following the threads"])
            }
            Some(label) if label.starts_with("searching") => rotate(&["Searching the project"]),
            Some(label) if label.starts_with("listing") => rotate(&["Surveying the project"]),
            Some(label) if label.starts_with("reading") => rotate(&["Reading the relevant code"]),
            Some(label) if label.starts_with("edit") => rotate(&["Drafting a change"]),
            _ => rotate(&["Working on it"]),
        },
        AgentState::ReceivingObservation => rotate(&["Checking the details"]),
        AgentState::GeneratingAnswer => rotate(&["Putting it together"]),
        AgentState::Verifying => rotate(&["Checking the details"]),
        AgentState::ApplyingChanges => rotate(&["Applying verified changes"]),
        _ => base.to_string(),
    }
}

pub fn format_remaining(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

/// Whether an owner prompt is open. An owner prompt suspends active work: the
/// engine extends the run deadline by exactly the time the owner spends
/// deciding, so no countdown of the execution allowance may drain meanwhile.
pub fn awaiting_owner(state: &AppState) -> bool {
    state.approval.is_some()
        || state.patch_review.is_some()
        || state.verification.is_some()
        || state.isolation.is_some()
}

/// The engine execution allowance still available, as the latest progress
/// report said, aged by the quiet time since it arrived. While the owner is
/// deciding the wait is not charged, so the figure is held.
pub fn execution_remaining_ms(state: &AppState) -> Option<u64> {
    let remaining = state.agent_progress.as_ref()?.remaining_ms?;
    let quiet = if awaiting_owner(state) {
        0
    } else {
        state.elapsed_ms.saturating_sub(state.agent_last_event_ms)
    };
    Some(remaining.saturating_sub(quiet))
}

/// One row of the activity indicator: an animated silk mark, the measured
/// state, the request number, the engine's last actual step, remaining time,
/// a delay notice and the cancel affordance. Only real engine facts are shown.
pub fn activity_line(state: &AppState, theme: &Theme) -> Option<Line<'static>> {
    let active = state.chat_phase.is_active();
    // Once a run ends, what is shown is what the task achieved - not the
    // model's turn lifecycle, which always says "Completed".
    let agent_label = match (state.agent_active, state.last_task_outcome) {
        (None, Some(task)) => Some(task.label()),
        _ => state.agent_state.map(agent_activity_label),
    };
    let mut label = match agent_label {
        Some(label) => label,
        None => match &state.chat_phase {
            ChatPhase::Idle => return None,
            ChatPhase::Connecting { .. } => "Connecting",
            ChatPhase::Waiting { .. } => "Waiting for response",
            ChatPhase::Generating { .. } => "Generating",
            ChatPhase::Completed { .. } => "Completed",
            ChatPhase::Cancelled { .. } => "Cancelled",
            ChatPhase::Failed { .. } => "Failed",
        },
    };
    // Receiving real streamed text is a distinct measured state from waiting
    // for the first response.
    if active && matches!(state.chat_phase, ChatPhase::Generating { .. }) {
        if let Some(crate::agent::AgentState::WaitingForProvider) = state.agent_state {
            label = "Receiving answer";
        }
    }
    // Conversational wording only within a known phase; approvals and
    // completed states keep their exact labels.
    let label = if active {
        conversational_label(state, label)
    } else {
        label.to_string()
    };
    // Travelling shimmer between brand colors; blue only in the text accent.
    // Reduced motion keeps the mark static and removes the waiting dots.
    let step = if state.reduced_motion {
        0
    } else {
        (state.elapsed_ms / 160) % 6
    };
    let mark_color = match step {
        0 | 1 => theme.peach,
        2 | 3 => theme.assistant,
        _ => theme.mint,
    };
    let text_color = match step {
        0 | 1 => theme.text,
        2 | 3 => theme.assistant,
        _ => theme.iris,
    };
    let dots = if active && !state.reduced_motion {
        ".".repeat(((state.elapsed_ms / 400) % 4) as usize)
    } else {
        String::new()
    };
    let muted = |text: String| Span::styled(text, Style::default().fg(theme.muted));
    let elapsed = match (&state.chat_phase, state.agent_started_ms) {
        // A running agent is timed from its submission, across requests.
        (_, Some(started)) => Some(format!(
            "  {:.1}s",
            state.elapsed_ms.saturating_sub(started) as f64 / 1000.0
        )),
        (
            ChatPhase::Waiting { started_ms, .. } | ChatPhase::Generating { started_ms, .. },
            None,
        ) => Some(format!(
            "  {:.1}s",
            state.elapsed_ms.saturating_sub(*started_ms) as f64 / 1000.0
        )),
        (ChatPhase::Completed { elapsed_ms, .. }, None) => {
            Some(format!("  {:.1}s", *elapsed_ms as f64 / 1000.0))
        }
        // A failed or cancelled wait still shows how long it actually took.
        (ChatPhase::Cancelled { .. } | ChatPhase::Failed { .. }, None) => state
            .last_request_elapsed_ms
            .or(state
                .request_started_ms
                .map(|started| state.elapsed_ms.saturating_sub(started)))
            .map(|ms| format!("  {:.1}s", ms as f64 / 1000.0)),
        _ => None,
    };
    let mut spans = vec![
        Span::styled(format!(" ∞{dots} "), Style::default().fg(mark_color)),
        Span::styled(label, Style::default().fg(text_color)),
    ];
    // Optional segments, most valuable first. On a narrow terminal they are
    // dropped from the end of this list before the cancel affordance can be
    // pushed off screen.
    let mut optional: Vec<Span<'static>> = Vec::new();
    if let Some(progress) = &state.agent_progress {
        if active {
            optional.push(muted(format!("  request {}", progress.request)));
            if let Some(remaining) = execution_remaining_ms(state) {
                optional.push(muted(format!(" · {} left", format_remaining(remaining))));
            }
            if !progress.detail.is_empty() {
                optional.push(muted(format!(" · {}", progress.detail)));
            }
        }
    }
    // Bounded, content-free: how much tool-argument payload arrived, never
    // what it says.
    if active {
        if let Some(stream) = &state.agent_tool_stream {
            if stream.argument_bytes > 0 {
                optional.push(muted(format!(
                    " · {} B of tool arguments",
                    stream.argument_bytes
                )));
            }
        }
    }
    // Lowest value is dropped first; only segments that fit are kept.
    if let Some(elapsed) = elapsed {
        spans.push(muted(elapsed));
    }
    let mut tail: Vec<Span<'static>> = Vec::new();
    if active {
        let quiet = state.elapsed_ms.saturating_sub(state.agent_last_event_ms);
        // Silence while the owner is being asked something is not provider
        // slowness; the prompt itself is the explanation.
        if !awaiting_owner(state) && quiet >= DELAY_NOTICE_MS {
            tail.push(Span::styled(
                format!(" · quiet {}s - provider slow", quiet / 1000),
                Style::default().fg(theme.rose),
            ));
        }
        tail.push(muted(String::from(" · Esc cancels")));
    }
    if let ChatPhase::Failed { message, .. } = &state.chat_phase {
        tail.push(Span::styled(
            format!("  {message}"),
            Style::default().fg(theme.rose),
        ));
    }
    // Cumulative usage when a provider actually reported it.
    let usage_text = if state.agent_usage.reports > 0 {
        Some(format!(
            "in {} out {}",
            state
                .agent_usage
                .prompt_tokens
                .map(|v| v.to_string())
                .unwrap_or_else(|| String::from("?")),
            state
                .agent_usage
                .completion_tokens
                .map(|v| v.to_string())
                .unwrap_or_else(|| String::from("?"))
        ))
    } else {
        state.last_usage.as_ref().map(|usage| {
            format!(
                "in {} out {}",
                usage
                    .prompt_tokens
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| String::from("unmeasured")),
                usage
                    .completion_tokens
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| String::from("unmeasured"))
            )
        })
    };
    if let Some(usage_text) = usage_text {
        // The figure is this run's cumulative provider-reported usage, not a
        // single request's: say so.
        tail.push(Span::styled(
            format!("  · run tokens {usage_text}"),
            Style::default().fg(theme.muted),
        ));
    }
    let width_of = |span: &Span<'_>| {
        use unicode_width::UnicodeWidthStr;
        UnicodeWidthStr::width(span.content.as_ref())
    };
    // Keep the required parts (mark, label, elapsed, cancel) on screen: drop
    // optional segments from the least valuable end until they fit.
    let required: usize = spans.iter().chain(&tail).map(width_of).sum();
    let budget = state.width as usize;
    let mut kept = optional.len();
    while kept > 0 && required + optional[..kept].iter().map(width_of).sum::<usize>() > budget {
        kept -= 1;
    }
    if kept < optional.len() {
        optional.truncate(kept);
    }
    spans.extend(optional);
    spans.extend(tail);
    Some(Line::from(spans))
}

/// A full-width surface row: content plus padding, all carrying the
/// background, so the message background is one rectangle rather than a
/// jagged text-length shape.
fn surface_row(
    mut spans: Vec<Span<'static>>,
    width: usize,
    background: ratatui::style::Color,
) -> Line<'static> {
    let used: usize = spans.iter().map(|span| span.content.chars().count()).sum();
    if used < width {
        spans.push(Span::styled(
            " ".repeat(width - used),
            Style::default().bg(background),
        ));
    }
    Line::from(spans).style(Style::default().bg(background))
}

fn user_message(entry: &TranscriptEntry, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let wrapped = wrap_text(&entry.text, width.saturating_sub(4));
    let mut lines = vec![surface_row(
        vec![Span::styled(
            " You",
            Style::default()
                .fg(theme.peach)
                .bg(theme.user_bg)
                .add_modifier(Modifier::BOLD),
        )],
        width,
        theme.user_bg,
    )];
    for row in wrapped {
        lines.push(surface_row(
            vec![Span::styled(
                format!("  {row}"),
                Style::default().fg(theme.text).bg(theme.user_bg),
            )],
            width,
            theme.user_bg,
        ));
    }
    lines
}

fn composer_content(
    state: &AppState,
    layout: &crate::tui::text::ComposerLayout,
    theme: &Theme,
) -> Vec<Line<'static>> {
    use crate::tui::text::char_cells;
    let selection = state.composer.selection();
    let mut out = Vec::new();
    for (offset, row) in layout.visible().enumerate() {
        let row_index = layout.start_row + offset;
        let base = state.composer.line_base(row.line) + row.start;
        let cursor_here = row_index == layout.cursor_row;
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut text = String::new();
        let mut style = Style::default().fg(theme.text);
        let mut cells = 0usize;
        let mut cursor_drawn = !cursor_here;
        fn flush(spans: &mut Vec<Span<'static>>, text: &mut String, style: Style) {
            if !text.is_empty() {
                spans.push(Span::styled(std::mem::take(text), style));
            }
        }
        for (index_in_row, character) in row.text.chars().enumerate() {
            if !cursor_drawn && cells >= layout.cursor_column as usize {
                flush(&mut spans, &mut text, style);
                spans.push(Span::styled(" ", Style::default().bg(theme.peach)));
                cursor_drawn = true;
            }
            let index = base + index_in_row;
            let selected = selection.is_some_and(|(start, end)| index >= start && index < end);
            let wanted = if selected {
                Style::default().fg(theme.ink).bg(theme.assistant)
            } else {
                Style::default().fg(theme.text)
            };
            if wanted != style {
                flush(&mut spans, &mut text, style);
                style = wanted;
            }
            text.push(character);
            cells += char_cells(character, cells);
        }
        flush(&mut spans, &mut text, style);
        if !cursor_drawn {
            spans.push(Span::styled(" ", Style::default().bg(theme.peach)));
        }
        out.push(Line::from(spans));
    }
    out
}

fn draw_composer_at(
    frame: &mut Frame,
    state: &AppState,
    theme: &Theme,
    rect: ratatui::layout::Rect,
    composer_layout: &crate::tui::text::ComposerLayout,
) {
    let border = if state.palette_open {
        theme.iris
    } else {
        theme.peach
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(theme.slate));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(
        Paragraph::new(composer_content(state, composer_layout, theme)),
        inner,
    );
    draw_send_button(frame, state, theme, rect);
}

/// The visible Send control on the composer's bottom border. It is the same
/// rectangle the mouse handler hit-tests, so what is drawn is what is clickable.
fn draw_send_button(
    frame: &mut Frame,
    state: &AppState,
    theme: &Theme,
    composer: ratatui::layout::Rect,
) {
    let width = crate::tui::app::SEND_BUTTON_WIDTH.min(composer.width.saturating_sub(2));
    if width == 0 || composer.height < 2 {
        return;
    }
    let rect = ratatui::layout::Rect::new(
        composer.x + composer.width.saturating_sub(1 + width),
        composer.y + composer.height - 1,
        width,
        1,
    );
    let enabled = !state.composer.is_empty();
    let style = match (enabled, state.send_hover) {
        (true, true) => Style::default()
            .fg(theme.ink)
            .bg(theme.iris)
            .add_modifier(Modifier::BOLD),
        (true, false) => Style::default()
            .fg(theme.ink)
            .bg(theme.peach)
            .add_modifier(Modifier::BOLD),
        (false, _) => Style::default().fg(theme.muted).bg(theme.slate),
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("[ Send ]", style))),
        rect,
    );
}

fn footer_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let hint = if state.palette_open {
        "type to filter · ↑/↓ choose · Enter run · Esc close"
    } else if state.chat_phase.is_active() {
        "Esc cancel · PgUp/PgDn scroll · End jump to latest"
    } else if state.multiline_draft {
        "multiline · Enter newline · Ctrl+S send · Ctrl+E single-line"
    } else {
        "Enter send · Ctrl+S send · Alt+Enter newline · Ctrl+E multiline · / commands · Ctrl+K palette"
    };
    Line::from(Span::styled(
        format!(" {hint}"),
        Style::default().fg(theme.muted),
    ))
}

/// Centered home composition: silk mark, wordmark, version, tagline and the
/// composer directly beneath - one cohesive block, not a logo floating far
/// above an input field.
fn draw_home(
    frame: &mut Frame,
    state: &AppState,
    theme: &Theme,
    level: GraphicsLevel,
    home: layout::HomeLayout,
    composer_layout: &crate::tui::text::ComposerLayout,
) {
    let mark = silk::large(level, layout::HOME_MARK_WIDTH as usize, None);
    frame.render_widget(Paragraph::new(mark), home.mark);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                "Recall",
                Style::default()
                    .fg(theme.peach)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!("v{}", env!("CARGO_PKG_VERSION")),
                Style::default().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "A coding agent with project memory",
                Style::default().fg(theme.text),
            )),
        ])
        .alignment(Alignment::Center),
        home.text,
    );
    draw_composer_at(frame, state, theme, home.composer, composer_layout);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "/ commands · Ctrl+K palette · type to begin",
            Style::default().fg(theme.muted),
        )))
        .alignment(Alignment::Center),
        home.hint,
    );
}

fn draw_conversation(
    frame: &mut Frame,
    state: &AppState,
    theme: &Theme,
    rects: layout::WorkspaceRects,
    cache: &mut TranscriptCache,
    _level: GraphicsLevel,
    composer_layout: &crate::tui::text::ComposerLayout,
) {
    let transcript_rect = rects.transcript;
    let reading = (transcript_rect.width.saturating_sub(6)).min(MAX_READING_WIDTH) as usize;
    let left = (transcript_rect.width - reading as u16) / 2;

    let last = state.transcript.len().saturating_sub(1);
    let streaming = state.chat_phase.is_active();
    let complete_at = |index: usize| !(streaming && index == last);
    // One fingerprint per frame, not one per message.
    let theme_id = theme_fingerprint(theme);

    // First pass: heights only. A completed entry is measured once per
    // identity and width; nothing off screen is ever materialized again.
    let mut heights: Vec<usize> = Vec::with_capacity(state.transcript.len());
    for (index, entry) in state.transcript.iter().enumerate() {
        heights.push(cache.height(entry, reading as u16, theme_id, theme, complete_at(index)) + 2);
    }
    let total: usize = heights.iter().sum();
    let view = transcript_rect.height as usize;
    let max_offset = total.saturating_sub(view);
    let offset = if state.follow_tail {
        max_offset
    } else {
        state.scroll_top.min(max_offset)
    };
    cache.viewport = Some((total, view));

    // Second pass: only the rows inside the viewport are copied, and only
    // from the entries that intersect it.
    let mut rows: Vec<Line> = Vec::new();
    let mut position = 0usize;
    let mut code_targets: Vec<(Rect, crate::tui::markdown::CodeBlock)> = Vec::new();
    for (index, entry) in state.transcript.iter().enumerate() {
        let height = heights[index];
        if position + height <= offset {
            position += height;
            continue;
        }
        if position >= offset + view {
            break;
        }
        let start = offset.max(position);
        let end = (offset + view).min(position + height);
        // The window applies to the entry's own rows, not its trailing margin.
        let entry_height = height.saturating_sub(2);
        let from = start.saturating_sub(position).min(entry_height);
        let to = end.saturating_sub(position).min(entry_height);
        let mut blocks = Vec::new();
        cache.entry_rows(
            entry,
            reading as u16,
            theme_id,
            theme,
            complete_at(index),
            from..to,
            &mut rows,
            &mut blocks,
        );
        // Map code block header lines to their on-screen row for copying.
        for (line_index, block) in blocks {
            code_targets.push((
                Rect {
                    x: transcript_rect.x + left,
                    y: transcript_rect.y + (position + line_index - offset) as u16,
                    width: reading as u16,
                    height: 1,
                },
                block,
            ));
        }
        if position + height > offset && position + height <= offset + view {
            rows.push(Line::from(""));
        }
        position += height;
    }
    cache.code_blocks = code_targets;

    frame.render_widget(
        Paragraph::new(rows),
        Rect {
            x: transcript_rect.x + left,
            y: transcript_rect.y,
            width: reading as u16,
            height: transcript_rect.height,
        },
    );

    // Restrained scrollbar: muted track, subdued thumb, accent while the user
    // is navigating away from the tail.
    if total > view && view > 0 {
        let track_x = transcript_rect.x + transcript_rect.width.saturating_sub(1);
        let thumb = (view * view / total).max(1);
        let thumb_top = offset
            .saturating_mul(view - thumb)
            .checked_div(max_offset)
            .unwrap_or(0);
        let thumb_color = if state.follow_tail {
            theme.muted
        } else {
            theme.iris
        };
        for row in 0..view {
            let in_thumb = row >= thumb_top && row < thumb_top + thumb;
            let (symbol, style) = if in_thumb {
                ("┃", Style::default().fg(thumb_color))
            } else {
                ("│", Style::default().fg(theme.slate))
            };
            frame
                .buffer_mut()
                .set_string(track_x, transcript_rect.y + row as u16, symbol, style);
        }
    }

    // Jump-to-latest appears only when the user scrolled away.
    if !state.follow_tail {
        frame.render_widget(
            Paragraph::new(Span::styled(
                " ↓ latest  ",
                Style::default()
                    .fg(theme.ink)
                    .bg(theme.peach)
                    .add_modifier(Modifier::BOLD),
            )),
            layout::jump_button_in(rects.transcript),
        );
    }

    draw_composer_at(frame, state, theme, rects.composer, composer_layout);
    frame.render_widget(Paragraph::new(footer_line(state, theme)), rects.footer);
}

/// The one-row notification area for the current state. Shared by rendering
/// and pointer hit-testing so a click always lands on the notice it shows.
pub fn notice_rect(state: &AppState, area: Rect) -> Rect {
    let composer_layout = state.composer_layout();
    let rects = layout::workspace(
        area.width,
        area.height,
        state.sidebar_open,
        state.sidebar_docked(),
        composer_layout.visible_rows as u16,
    );
    if state.transcript.is_empty() && state.composer.is_empty() {
        let home_rects =
            layout::home_layout(rects.conversation, composer_layout.visible_rows as u16);
        Rect {
            x: rects.conversation.x,
            y: home_rects.composer.y.saturating_sub(1),
            width: rects.conversation.width,
            height: 1,
        }
    } else {
        rects.status
    }
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, cache: &mut TranscriptCache) {
    // One geometry for rendering and hit-testing: a docked sidebar shrinks the
    // conversation column, an overlay drawer floats above it. The composer's
    // visual layout is shared with the reducer's hit-testing.
    let composer_layout = state.composer_layout();
    let rects = layout::workspace(
        frame.area().width,
        frame.area().height,
        state.sidebar_open,
        state.sidebar_docked(),
        composer_layout.visible_rows as u16,
    );
    let level = GraphicsLevel::from_env(theme).unwrap_or(GraphicsLevel::Mono);
    let home = state.transcript.is_empty() && state.composer.is_empty();
    let home_rects =
        home.then(|| layout::home_layout(rects.conversation, composer_layout.visible_rows as u16));

    frame.render_widget(Paragraph::new(header_line(state, theme)), rects.header);

    match home_rects {
        Some(home_rects) => draw_home(frame, state, theme, level, home_rects, &composer_layout),
        None => draw_conversation(frame, state, theme, rects, cache, level, &composer_layout),
    }

    // One notification row immediately above the composer, wherever the
    // composer is; the activity line takes the status row otherwise.
    let notice_rect = notice_rect(state, frame.area());
    if let Some(notice) = &state.notice {
        frame.render_widget(
            Paragraph::new(crate::tui::render::notice::line(
                notice,
                theme,
                notice_rect.width,
            )),
            notice_rect,
        );
    } else if let Some(activity) = activity_line(state, theme) {
        frame.render_widget(Paragraph::new(activity), rects.status);
    }

    if let Some(popup) = popup_from_state(state) {
        let rect = popup::popup_rect_in(rects.conversation, rects.composer.y, &popup);
        popup::draw(frame, &popup, rect, theme);
    }
}

/// Build the autocomplete popup from the current state. One popup serves the
/// slash menu and the command palette.
pub fn popup_from_state(state: &AppState) -> Option<popup::Popup> {
    use popup::{Popup, PopupItem};
    if state.palette_open {
        let query = state.palette_query.trimmed();
        let prefix = if query.is_empty() || query.starts_with('/') {
            query
        } else {
            return {
                let items = commands::COMMANDS
                    .iter()
                    .filter(|command| command.name.contains(&query))
                    .map(|command| PopupItem::new(command.name, command.description))
                    .collect();
                let mut popup = Popup::new("commands", items);
                popup.query = state.palette_query.text();
                popup.selected = state.palette_selected;
                Some(popup)
            };
        };
        let items = commands::matching(&prefix)
            .into_iter()
            .map(|command| PopupItem::new(command.name, command.description))
            .collect();
        let mut popup = Popup::new("commands", items);
        popup.query = state.palette_query.text();
        popup.selected = state.palette_selected;
        Some(popup)
    } else if state.suggestions_dismissed {
        None
    } else {
        let suggestions = crate::tui::app::slash_suggestions(state);
        if suggestions.is_empty() {
            return None;
        }
        let items = suggestions
            .into_iter()
            .map(|command| PopupItem::new(command.name, command.description))
            .collect();
        let mut popup = Popup::new("commands", items);
        popup.selected = state.slash_selected;
        Some(popup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::TranscriptEntry;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render_at(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut cache = TranscriptCache::default();
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), &mut cache))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn chat_state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.connection = crate::tui::app::ConnectionView::stored();
        state.branch = Some(String::from("main"));
        state
    }

    #[test]
    fn home_shows_brand_version_tagline_and_composer_together() {
        let text = render_at(&chat_state(), 100, 30);
        assert!(text.contains("Recall"));
        assert!(text.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("A coding agent with project memory"));
        assert!(
            text.contains('▀') || text.contains('█'),
            "silk mark present"
        );
        assert!(text.contains("main"));
    }

    #[test]
    fn home_collapses_once_a_draft_begins() {
        let mut state = chat_state();
        state.composer.insert("h");
        let text = render_at(&state, 100, 30);
        assert!(
            !text.contains("A coding agent with project memory"),
            "branding collapsed"
        );
        assert!(text.contains('h'), "the typed character is visible");
    }

    #[test]
    fn home_returns_when_the_conversation_is_cleared() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello"));
        let conversation = render_at(&state, 100, 30);
        assert!(!conversation.contains("A coding agent with project memory"));
        state.transcript.clear();
        assert!(render_at(&state, 100, 30).contains("A coding agent with project memory"));
    }

    #[test]
    fn messages_have_distinct_roles() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello there"));
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::Assistant, "general answer"));
        let text = render_at(&state, 80, 24);
        assert!(text.contains("You"));
        assert!(text.contains("Recall"));
        assert!(text.contains("hello there"));
        assert!(text.contains("general answer"));
    }

    #[test]
    fn long_prose_respects_the_reading_measure() {
        let mut state = chat_state();
        state.transcript.push(TranscriptEntry::new(
            ChatRole::Assistant,
            &"word ".repeat(200),
        ));
        let text = render_at(&state, 140, 40);
        assert!(text.contains("word"));
        // Measure per rendered row: the buffer is flattened row by row, so a
        // row is a fixed-width slice.
        let row_width = 140usize;
        let chars: Vec<char> = text.chars().collect();
        for row in chars.chunks(row_width) {
            let row: String = row.iter().collect();
            let words = row.matches("word").count();
            assert!(
                words * 5 <= MAX_READING_WIDTH as usize + 5,
                "a row shows {words} words, beyond the reading measure"
            );
        }
    }

    #[test]
    fn renders_at_preview_sizes() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello"));
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::Assistant, "hi"));
        for (w, h) in [
            (61, 19),
            (80, 24),
            (100, 30),
            (120, 35),
            (140, 40),
            (180, 50),
        ] {
            let text = render_at(&state, w, h);
            assert!(text.contains("hello"), "{w}x{h}");
        }
    }

    #[test]
    fn wrap_is_unicode_width_aware() {
        let lines = wrap_text("ab 日本語 cd", 6);
        for line in &lines {
            assert!(UnicodeWidthStr::width(line.as_str()) <= 6, "{line:?}");
        }
        assert_eq!(lines.concat().replace(' ', ""), "ab日本語cd");
    }

    #[test]
    fn long_words_are_hard_split() {
        let lines = wrap_text(&"x".repeat(25), 10);
        assert_eq!(lines, vec!["xxxxxxxxxx", "xxxxxxxxxx", "xxxxx"]);
    }

    fn rows_of(
        cache: &mut TranscriptCache,
        entry: &TranscriptEntry,
        width: u16,
        theme: &Theme,
        complete: bool,
    ) -> Vec<Line<'static>> {
        let theme_id = theme_fingerprint(theme);
        let height = cache.height(entry, width, theme_id, theme, complete);
        let mut rows = Vec::new();
        let mut blocks = Vec::new();
        cache.entry_rows(
            entry,
            width,
            theme_id,
            theme,
            complete,
            0..height,
            &mut rows,
            &mut blocks,
        );
        rows
    }

    #[test]
    fn cache_identity_is_content_not_index_or_length() {
        // The reproduced bug: two sessions whose assistant messages have the
        // same byte length showed the first one's text in the second session.
        let theme = Theme::graphite();
        let mut cache = TranscriptCache::default();
        let first = TranscriptEntry::new(ChatRole::Assistant, "answer alpha");
        let second = TranscriptEntry::new(ChatRole::Assistant, "answer bravo");
        assert_eq!(
            first.text.len(),
            second.text.len(),
            "the trap is equal length"
        );
        let rendered_first = rows_of(&mut cache, &first, 40, &theme, true);
        let rendered_second = rows_of(&mut cache, &second, 40, &theme, true);
        assert_ne!(rendered_first, rendered_second);
        assert_eq!(
            rendered_second[1..],
            crate::tui::markdown::render(&second.text, 40, &theme, true).lines
        );
        // And the first entry is still served correctly afterwards.
        assert_eq!(
            rows_of(&mut cache, &first, 40, &theme, true),
            rendered_first
        );
    }

    #[test]
    fn cache_key_accounts_for_width_theme_and_completion() {
        let theme = Theme::graphite();
        let mut cache = TranscriptCache::default();
        let entry =
            TranscriptEntry::new(ChatRole::Assistant, "# heading with a long line that wraps");
        let narrow = rows_of(&mut cache, &entry, 12, &theme, true);
        let wide = rows_of(&mut cache, &entry, 80, &theme, true);
        assert_ne!(narrow.len(), wide.len(), "width changes the render");
        let mono = rows_of(&mut cache, &entry, 12, &Theme::mono(), true);
        assert_ne!(mono, narrow, "theme changes the render");
        // Completion affects code highlighting: the streaming tail is plain.
        let code = TranscriptEntry::new(
            ChatRole::Assistant,
            "```rust\nfn main() { let x = 1; }\n```",
        );
        let styled = |lines: &[Line<'static>]| {
            lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .filter(|span| span.style.fg.is_some())
                .count()
        };
        let streaming = rows_of(&mut cache, &code, 60, &theme, false);
        let finished = rows_of(&mut cache, &code, 60, &theme, true);
        assert!(
            styled(&finished) > styled(&streaming),
            "completion enables highlighting"
        );
    }

    #[test]
    fn cache_is_bounded_and_reset_drops_everything() {
        let theme = Theme::graphite();
        let mut cache = TranscriptCache::default();
        for index in 0..(MAX_CACHED_RENDERS + 20) {
            let entry = TranscriptEntry::new(ChatRole::Assistant, &format!("message {index}"));
            rows_of(&mut cache, &entry, 40, &theme, true);
        }
        assert!(cache.entries.len() <= MAX_CACHED_RENDERS);
        assert!(cache.cached_lines <= MAX_CACHED_LINES);
        cache.reset();
        assert!(cache.entries.is_empty());
        assert!(cache.order.is_empty());
        assert!(cache.heights.is_empty());
        assert!(cache.tail.is_none());
    }

    #[test]
    fn a_completed_message_is_rendered_once() {
        let theme = Theme::graphite();
        let mut cache = TranscriptCache::default();
        let entry = TranscriptEntry::new(ChatRole::Assistant, "# Title\n\n```rust\nfn f() {}\n```");
        let first = rows_of(&mut cache, &entry, 40, &theme, true);
        let renders = cache.full_renders;
        assert!(renders >= 1);
        for _ in 0..5 {
            assert_eq!(rows_of(&mut cache, &entry, 40, &theme, true), first);
        }
        assert_eq!(
            cache.full_renders, renders,
            "a completed message is never re-rendered"
        );
        // A resize is a different geometry: it renders once, then caches.
        rows_of(&mut cache, &entry, 60, &theme, true);
        let resized = cache.full_renders;
        rows_of(&mut cache, &entry, 60, &theme, true);
        assert_eq!(cache.full_renders, resized);
    }

    /// The incremental tail must produce exactly what a full render of the
    /// same text produces at every step of a stream - including while a
    /// construct spans chunks, and when it becomes complete.
    #[test]
    fn incremental_streaming_matches_a_full_render_at_every_step() {
        let documents = [
            "# Heading\n\nA paragraph with **bold** and `code` that keeps going\nand wraps.\n\n```rust\nfn main() {\n    let x = 1;\n}\n```\n\nAfter the block.\n",
            "| Name | Value |\n|---|---|\n| a | 1 |\n| longer | 22 |\n\n- one\n- two\n  - nested\n\n> quote\n\n---\n\nTail paragraph.\n",
            "Intro\r\n\r\nUnicode: 日本語 and 😀 emoji\r\n\r\n```python\r\ndef f():\r\n    return 1\r\n```\r\n",
            "[link]: https://example.com\n\nSee [link] and [other](https://x.y).\n\nDone.\n",
        ];
        let theme = Theme::graphite();
        for document in documents {
            // Stream in irregular chunks so constructs are split mid-token.
            let mut cache = TranscriptCache::default();
            let mut entry = TranscriptEntry::new(ChatRole::Assistant, "");
            let mut text = String::new();
            let mut offset = 0;
            let mut step = 1;
            while offset < document.len() {
                let end = (offset + step).min(document.len());
                let end = document
                    .char_indices()
                    .map(|(index, _)| index)
                    .take_while(|index| *index <= end)
                    .last()
                    .unwrap_or(offset)
                    .max(offset);
                let end = if end == offset { document.len() } else { end };
                text.push_str(&document[offset..end]);
                offset = end;
                step = step * 3 % 17 + 1;
                entry.text = text.clone();
                let streamed = rows_of(&mut cache, &entry, 48, &theme, false);
                let full = crate::tui::markdown::render(&text, 48, &theme, false).lines;
                // The frame trims trailing blank rows like the full render.
                let mut trimmed = streamed.clone();
                while trimmed.last().map(|line| line.spans.is_empty()) == Some(true) {
                    trimmed.pop();
                }
                assert_eq!(
                    trimmed,
                    full,
                    "stream diverged at {} bytes of {document:?}",
                    text.len()
                );
            }
        }
    }

    #[test]
    fn a_long_fence_streams_line_by_line() {
        let theme = Theme::graphite();
        let mut cache = TranscriptCache::default();
        let mut entry = TranscriptEntry::new(ChatRole::Assistant, "```rust\n");
        let mut last_bytes = 0;
        for index in 0..500 {
            entry
                .text
                .push_str(&format!("let value_{index} = {index};\n"));
            rows_of(&mut cache, &entry, 80, &theme, false);
            // Only the newly arrived line is re-rendered, never the fence.
            let bytes = cache.tail_render_bytes - last_bytes;
            last_bytes = cache.tail_render_bytes;
            assert!(
                bytes <= 64,
                "line {index} re-rendered {bytes} bytes of the fence"
            );
        }
    }

    #[test]
    fn palette_shows_filtered_commands() {
        let mut state = chat_state();
        state.palette_open = true;
        state.palette_query.insert("lo");
        let text = render_at(&state, 100, 30);
        assert!(text.contains("/login"));
        assert!(text.contains("/logout"));
        assert!(!text.contains("/demo"));
        assert!(text.contains(" commands"));
        // The popup is opaque: no conversation content shows inside it.
        assert!(!text.contains("What are we building?"));
    }

    #[test]
    fn cancelled_marker_is_visible() {
        let mut state = chat_state();
        let mut entry = TranscriptEntry::new(ChatRole::Assistant, "partial answer");
        entry.cancelled = true;
        state.transcript.push(entry);
        assert!(render_at(&state, 100, 30).contains("[cancelled]"));
    }

    #[test]
    fn activity_line_reports_only_real_states() {
        let mut state = chat_state();
        assert!(
            activity_line(&state, &Theme::graphite()).is_none(),
            "idle shows nothing"
        );
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.elapsed_ms = 1500;
        let line = activity_line(&state, &Theme::graphite()).expect("activity");
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("Waiting for response"));
        assert!(text.contains("1.5s"));
    }

    fn line_text(state: &AppState) -> String {
        activity_line(state, &Theme::graphite())
            .expect("activity")
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn activity_line_shows_the_request_number_progress_remaining_time_and_cancel() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Waiting {
            request_id: 2,
            started_ms: 0,
        };
        state.elapsed_ms = 12_000;
        state.agent_last_event_ms = 12_000;
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 2,
            remaining_ms: Some(90_000),
            detail: String::from("tool 2/10 · read src/main.rs"),
        });
        let text = line_text(&state);
        assert!(text.contains("request 2"), "{text}");
        assert!(text.contains("1m 30s left"), "{text}");
        assert!(text.contains("tool 2/10"), "{text}");
        assert!(text.contains("Esc cancels"), "{text}");
        assert!(!text.contains("delay:"), "{text}");
    }

    #[test]
    fn a_quiet_wait_shows_a_delay_notice_and_remaining_time_keeps_ticking() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_last_event_ms = 0;
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 1,
            remaining_ms: Some(60_000),
            detail: String::from("request 1 sent · awaiting the response"),
        });
        state.elapsed_ms = 15_000;
        let text = line_text(&state);
        assert!(text.contains("quiet 15s"), "{text}");
        // The deadline snapshot ages with the quiet time: 60s - 15s.
        assert!(text.contains("45s left"), "{text}");
    }

    #[test]
    fn the_remaining_time_is_held_while_the_owner_decides() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_last_event_ms = 0;
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 1,
            remaining_ms: Some(60_000),
            detail: String::from("awaiting your sharing approval"),
        });
        state.elapsed_ms = 15_000;
        // Without a prompt, the snapshot ages with the quiet time.
        assert!(line_text(&state).contains("45s left"));
        // An owner prompt suspends active work: the engine extends the run
        // deadline by the wait, so the countdown must not keep draining - and
        // the silence is not provider slowness.
        state.approval = Some(crate::tui::app::ApprovalPrompt {
            request_id: 1,
            request: crate::agent::consent::ApprovalRequest::new(
                "demo",
                "Savant 1.4",
                "subq.example",
                "read src/main.rs",
            ),
            selected: 0,
            scroll: 0,
            armed: false,
        });
        let text = line_text(&state);
        assert!(text.contains("1m 00s left"), "{text}");
        assert!(!text.contains("quiet"), "{text}");
    }

    #[test]
    fn conversational_phrases_rotate_only_within_a_known_phase() {
        let mut state = chat_state();
        state.reduced_motion = false;
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_active = Some(1);
        state.agent_state = Some(crate::agent::AgentState::WaitingForProvider);
        state.elapsed_ms = 0;
        assert!(line_text(&state).contains("Thinking it over"));
        state.elapsed_ms = PHRASE_ROTATE_MS;
        assert!(line_text(&state).contains("Connecting the dots"));
        // Reduced motion keeps the first phrase.
        state.reduced_motion = true;
        assert!(line_text(&state).contains("Thinking it over")); // An approval is its own exact state, never a work phrase.
        state.agent_state = Some(crate::agent::AgentState::AwaitingAuthorization);
        let text = line_text(&state);
        assert!(text.contains("Awaiting your approval"), "{text}");
        assert!(!text.contains("Thinking it over"), "{text}");
    }

    #[test]
    fn tool_fragments_show_a_content_free_receiving_state() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_active = Some(1);
        state.agent_state = Some(crate::agent::AgentState::WaitingForProvider);
        state.agent_tool_stream = Some(crate::tui::app::ToolStreamProgress {
            index: 0,
            name: None,
            argument_bytes: 1024,
        });
        let text = line_text(&state);
        assert!(text.contains("Receiving a tool request"), "{text}");
        assert!(text.contains("1024 B of tool arguments"), "{text}");
        // A known tool gets its own honest verb.
        state.agent_tool_stream = Some(crate::tui::app::ToolStreamProgress {
            index: 0,
            name: Some(String::from(crate::agent::decision::READ_TOOL)),
            argument_bytes: 2048,
        });
        assert!(line_text(&state).contains("Reading a file"));
        // An identified edit proposal is "Receiving a change".
        state.agent_tool_stream = Some(crate::tui::app::ToolStreamProgress {
            index: 0,
            name: Some(String::from(crate::agent::decision::PROPOSE_EDIT_TOOL)),
            argument_bytes: 4096,
        });
        assert!(line_text(&state).contains("Receiving a change"));
    }

    #[test]
    fn an_executing_atlas_tool_says_it_is_inspecting_implementations() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_active = Some(1);
        state.agent_state = Some(crate::agent::AgentState::ExecutingTool);
        state.agent_tool_label = Some(String::from(
            "inspecting existing implementation crate::app::total",
        ));
        let text = line_text(&state);
        assert!(
            text.contains("Inspecting existing implementations"),
            "{text}"
        );
        // A plain read never claims Atlas work.
        state.agent_tool_label = Some(String::from("reading src/lib.rs"));
        let text = line_text(&state);
        assert!(text.contains("Reading the relevant code"), "{text}");
        assert!(
            !text.contains("Inspecting existing implementations"),
            "{text}"
        );
    }

    #[test]
    fn the_activity_row_fits_sixty_one_columns_with_cancel() {
        let mut state = chat_state();
        state.width = 61;
        state.height = 19;
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        state.agent_active = Some(1);
        state.agent_state = Some(crate::agent::AgentState::WaitingForProvider);
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 1,
            remaining_ms: Some(120_000),
            detail: String::from("request 1 sent"),
        });
        state.elapsed_ms = 5_000;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(61, 19)).expect("terminal");
        terminal
            .draw(|frame| {
                let line = activity_line(&state, &Theme::graphite()).expect("activity");
                frame.render_widget(line, frame.area());
            })
            .expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Esc cancels"), "{text}");
        assert!(text.contains("Thinking it over"), "{text}");
    }

    #[test]
    fn reduced_motion_freezes_the_mark_but_keeps_the_state() {
        let mut state = chat_state();
        state.reduced_motion = true;
        state.chat_phase = ChatPhase::Waiting {
            request_id: 1,
            started_ms: 0,
        };
        let mark = |state: &AppState| {
            activity_line(state, &Theme::graphite())
                .expect("activity")
                .spans[0]
                .content
                .to_string()
        };
        state.elapsed_ms = 400;
        let first = mark(&state);
        state.elapsed_ms = 900;
        let second = mark(&state);
        assert_eq!(first, second, "no animation without motion");
        assert_eq!(first, " ∞ ", "no animated dots either");
        assert!(line_text(&state).contains("Waiting for response"));
    }

    #[test]
    fn a_cancelled_wait_keeps_its_measured_elapsed_time() {
        let mut state = chat_state();
        state.chat_phase = ChatPhase::Cancelled {
            request_id: 1,
            reason: crate::tui::app::CancelReason::Escape,
        };
        state.last_request_elapsed_ms = Some(2_500);
        state.elapsed_ms = 10_000;
        let text = line_text(&state);
        assert!(text.contains("Cancelled"), "{text}");
        assert!(text.contains("2.5s"), "{text}");
    }

    fn buffer_rows(state: &AppState, width: u16, height: u16) -> Vec<Vec<ratatui::buffer::Cell>> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut cache = TranscriptCache::default();
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), &mut cache))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.to_vec())
            .collect()
    }

    fn render_rows(state: &AppState, width: u16, height: u16) -> Vec<String> {
        buffer_rows(state, width, height)
            .iter()
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn home_composer_sits_directly_under_the_branding() {
        let rows = render_rows(&chat_state(), 100, 30);
        let tagline = rows
            .iter()
            .position(|row| row.contains("A coding agent with project memory"))
            .expect("tagline");
        let border = rows
            .iter()
            .enumerate()
            .skip(tagline)
            .find(|(_, row)| row.contains('┌'))
            .map(|(index, _)| index)
            .expect("composer border");
        assert!(
            border <= tagline + 2,
            "composer begins right under the branding (tagline {tagline}, border {border})"
        );
        assert!(
            rows[border..].iter().any(|row| row.contains('└')),
            "composer is fully visible"
        );
    }

    #[test]
    fn notifications_render_above_the_composer_not_in_the_transcript() {
        let mut state = chat_state();
        state.notify(
            crate::tui::app::NoticeKind::Error,
            "history error: disk full",
        );
        let rows = render_rows(&state, 100, 30);
        let composer = state.composer_rect();
        let above = rows[composer.y.saturating_sub(1) as usize].clone();
        assert!(above.contains("history error: disk full"), "{above:?}");
        assert!(state.transcript.is_empty(), "never a conversation message");
    }

    #[test]
    fn a_notice_never_obscures_the_transcript_or_composer() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "VISIBLE TRANSCRIPT"));
        state.notify(crate::tui::app::NoticeKind::Warning, "heads up");
        let text = render_rows(&state, 100, 30).join("\n");
        assert!(text.contains("VISIBLE TRANSCRIPT"));
        assert!(text.contains("heads up"));
        assert!(text.contains('┌'), "composer border still drawn");
    }

    #[test]
    fn docked_sidebar_keeps_the_conversation_inside_its_column() {
        let mut state = chat_state();
        state.width = 140;
        state.height = 40;
        state.sidebar_open = true;
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "COLUMN CHECK"));
        let rows = render_rows(&state, 140, 40);
        let sidebar_width = state.workspace_rects().sidebar.width as usize;
        assert!(rows.iter().any(|row| row.contains("COLUMN CHECK")));
        for row in &rows {
            let left: String = row.chars().take(sidebar_width).collect();
            assert!(
                !left.contains("COLUMN"),
                "conversation crosses into the sidebar: {left:?}"
            );
        }
    }

    #[test]
    fn user_message_background_is_a_uniform_rectangle() {
        let theme = Theme::graphite();
        let mut state = chat_state();
        state.transcript.push(TranscriptEntry::new(
            ChatRole::User,
            "a short question that wraps onto a second line because it is long enough to exceed the narrow reading column of this small terminal size",
        ));
        let rows = buffer_rows(&state, 80, 24);
        let user_rows: Vec<&Vec<ratatui::buffer::Cell>> = rows
            .iter()
            .filter(|row| row.iter().any(|cell| cell.bg == theme.user_bg))
            .collect();
        assert!(user_rows.len() >= 3, "label plus wrapped body rows");
        for row in user_rows {
            let first = row
                .iter()
                .position(|cell| cell.bg == theme.user_bg)
                .unwrap();
            let last = row
                .iter()
                .rposition(|cell| cell.bg == theme.user_bg)
                .unwrap();
            for cell in &row[first..=last] {
                assert_eq!(cell.bg, theme.user_bg, "no gaps inside the surface");
            }
        }
    }

    #[test]
    fn code_block_background_is_uniform_across_rows() {
        let theme = Theme::graphite();
        let mut state = chat_state();
        state.transcript.push(TranscriptEntry::new(
            ChatRole::Assistant,
            "```rust\nfn main() {\n\n    let x = 1;\n}\n```",
        ));
        let rows = buffer_rows(&state, 80, 24);
        let code_rows: Vec<&Vec<ratatui::buffer::Cell>> = rows
            .iter()
            .filter(|row| row.iter().any(|cell| cell.bg == theme.code_bg))
            .collect();
        // Header + 5 source lines (including the blank one) + trailing pad.
        assert!(code_rows.len() >= 6, "got {}", code_rows.len());
        // The header's label chip uses the accent background; measure the
        // full painted span (code background or the label chip).
        let widths: Vec<usize> = code_rows
            .iter()
            .map(|row| {
                let painted = |cell: &ratatui::buffer::Cell| {
                    cell.bg == theme.code_bg || cell.bg == theme.iris
                };
                let first = row.iter().position(painted).unwrap();
                let last = row.iter().rposition(painted).unwrap();
                last - first + 1
            })
            .collect();
        let first = widths[1];
        assert!(
            widths.iter().all(|width| *width == first),
            "every code row has the same width: {widths:?}"
        );
    }

    #[test]
    fn assistant_prose_has_no_background_surface() {
        let theme = Theme::graphite();
        let mut state = chat_state();
        state.transcript.push(TranscriptEntry::new(
            ChatRole::Assistant,
            "plain prose without code",
        ));
        let rows = buffer_rows(&state, 80, 24);
        let prose_rows: Vec<&Vec<ratatui::buffer::Cell>> = rows
            .iter()
            .filter(|row| row.iter().any(|cell| cell.symbol() == "p"))
            .collect();
        assert!(!prose_rows.is_empty());
        for row in prose_rows {
            assert!(row
                .iter()
                .all(|cell| cell.bg != theme.code_bg && cell.bg != theme.user_bg));
        }
    }
}
