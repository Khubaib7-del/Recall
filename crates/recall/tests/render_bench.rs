//! Reproducible, bounded render fixtures for the terminal transcript.
//!
//! Timings are printed, never asserted: CI machines differ. Operation counts
//! that are deterministic are asserted by the library's own unit tests.
//!
//! Run with:
//! `cargo test --release --test render_bench -- --nocapture --test-threads=1`

use ratatui::backend::TestBackend;
use ratatui::Terminal;
use recall::tui::app::{self, AppState, ChatPhase, ChatRole, TranscriptEntry};
use recall::tui::render;
use recall::tui::render::chat::TranscriptCache;
use recall::tui::theme::Theme;

fn answer(index: usize) -> String {
    format!(
        "# Answer {index}\n\nSessions are **scoped** by project identity, so one\nworkspace can never read another one's rows.\n\n```rust\nfn scope(id: &str) -> String {{\n    id.to_string()\n}}\n```\n\n- first point\n- second point with `code`\n  - nested item\n\n| Name | Value |\n|---|---|\n| alpha | 1 |\n| longer | 22 |\n\nUnicode: 日本語 😀 done.\n"
    )
}

fn conversation(messages: usize) -> AppState {
    let mut state = AppState::new(true, 120, 35);
    app::enter_chat(&mut state);
    for index in 0..messages {
        if index % 2 == 0 {
            state.transcript.push(TranscriptEntry::new(
                ChatRole::User,
                &format!("Question {index}: how does the session store scope conversations?"),
            ));
        } else {
            state
                .transcript
                .push(TranscriptEntry::new(ChatRole::Assistant, &answer(index)));
        }
    }
    state
}

fn terminal(width: u16, height: u16) -> Terminal<TestBackend> {
    Terminal::new(TestBackend::new(width, height)).expect("terminal")
}

fn draw(state: &AppState, cache: &mut TranscriptCache, terminal: &mut Terminal<TestBackend>) {
    terminal
        .draw(|frame| render::draw(frame, state, &Theme::graphite(), cache))
        .expect("draw");
}

/// Warm up, then report the distribution of `count` frames. The tail is the
/// point: quadratic rendering grows with the message, not with the frame.
fn measure(name: &str, count: usize, mut frame: impl FnMut()) {
    for _ in 0..3 {
        frame();
    }
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        let started = std::time::Instant::now();
        frame();
        samples.push(started.elapsed());
    }
    samples.sort();
    let at = |fraction: f64| samples[((samples.len() - 1) as f64 * fraction) as usize];
    println!(
        "{name}: median {:.3} ms · p95 {:.3} ms · max {:.3} ms ({count} frames)",
        at(0.5).as_secs_f64() * 1000.0,
        at(0.95).as_secs_f64() * 1000.0,
        at(1.0).as_secs_f64() * 1000.0,
    );
}

#[test]
fn empty_workspace() {
    let state = AppState::new(true, 120, 35);
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    measure("empty workspace", 60, || {
        draw(&state, &mut cache, &mut terminal)
    });
}

#[test]
fn conversation_100_messages() {
    let state = conversation(100);
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    measure("100-message conversation", 30, || {
        draw(&state, &mut cache, &mut terminal)
    });
}

#[test]
fn conversation_1000_messages() {
    let state = conversation(1000);
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    measure("1,000-message conversation", 10, || {
        draw(&state, &mut cache, &mut terminal)
    });
}

#[test]
fn long_streaming_markdown_answer() {
    let mut state = conversation(2);
    let request_id = 1;
    state.chat_phase = ChatPhase::Generating {
        request_id,
        started_ms: 0,
    };
    state
        .transcript
        .push(TranscriptEntry::owned(ChatRole::Assistant, "", request_id));
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    let chunk = "The engine keeps the exact source and renders a projection of it. ";
    measure("streaming Markdown answer", 400, || {
        if let Some(entry) = state.transcript.last_mut() {
            entry.text.push_str(chunk);
        }
        draw(&state, &mut cache, &mut terminal);
    });
}

#[test]
fn large_fenced_code_block_streaming() {
    let mut state = conversation(2);
    let request_id = 1;
    state.chat_phase = ChatPhase::Generating {
        request_id,
        started_ms: 0,
    };
    state.transcript.push(TranscriptEntry::owned(
        ChatRole::Assistant,
        "```rust\n",
        request_id,
    ));
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    let mut line = 0;
    measure("large fenced code block", 400, || {
        line += 1;
        if let Some(entry) = state.transcript.last_mut() {
            entry
                .text
                .push_str(&format!("let value_{line} = compute({line});\n"));
        }
        draw(&state, &mut cache, &mut terminal);
    });
}

#[test]
fn repeated_scrolling_during_generation() {
    let mut state = conversation(400);
    let request_id = 1;
    state.chat_phase = ChatPhase::Generating {
        request_id,
        started_ms: 0,
    };
    state
        .transcript
        .push(TranscriptEntry::owned(ChatRole::Assistant, "", request_id));
    state.follow_tail = false;
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    let mut offset = 0usize;
    measure("scrolling during generation", 200, || {
        offset = (offset + 7) % 4000;
        state.scroll_top = offset;
        if let Some(entry) = state.transcript.last_mut() {
            entry
                .text
                .push_str("streamed text while the owner scrolls. ");
        }
        draw(&state, &mut cache, &mut terminal);
    });
}

#[test]
fn large_sidebar_conversation_list() {
    let mut state = conversation(50);
    state.sidebar_open = true;
    state.sessions = (0..300)
        .map(|index| recall::session_store::StoredSession {
            id: format!("session-{index}"),
            project: String::from("myapp"),
            title: format!("Conversation number {index} about the session store"),
            model: String::from("subq-savant-1.4"),
            created_at: 1_700_000_000 + index as i64,
            updated_at: 1_700_000_500 + index as i64,
        })
        .collect();
    state.sidebar_selected = 120;
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    measure("300-session sidebar", 60, || {
        draw(&state, &mut cache, &mut terminal)
    });
}

#[test]
fn resizing_during_streaming() {
    let mut state = conversation(100);
    let request_id = 1;
    state.chat_phase = ChatPhase::Generating {
        request_id,
        started_ms: 0,
    };
    state
        .transcript
        .push(TranscriptEntry::owned(ChatRole::Assistant, "", request_id));
    let sizes = [
        (61, 19),
        (80, 24),
        (100, 30),
        (120, 35),
        (140, 40),
        (180, 50),
    ];
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    let mut index = 0usize;
    measure("resizing during streaming", 60, || {
        let (width, height) = sizes[index % sizes.len()];
        index += 1;
        terminal = self::terminal(width, height);
        if let Some(entry) = state.transcript.last_mut() {
            entry.text.push_str("more streamed text across a resize. ");
        }
        draw(&state, &mut cache, &mut terminal);
    });
}

#[test]
fn markdown_tables_nested_lists_and_unicode() {
    let mut state = conversation(2);
    let mut text = String::new();
    for index in 0..60 {
        text.push_str(&answer(index));
        text.push_str(
            "\n> quote with │ box drawing and 全角 text\n\n1. one\n2. two\n   - inner\n\n",
        );
    }
    state
        .transcript
        .push(TranscriptEntry::new(ChatRole::Assistant, &text));
    let mut terminal = terminal(120, 35);
    let mut cache = TranscriptCache::default();
    measure("tables, nested lists and Unicode", 20, || {
        draw(&state, &mut cache, &mut terminal)
    });
}
