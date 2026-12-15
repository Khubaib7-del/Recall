//! Full input pipeline tests: a physical crossterm event goes through
//! `input::translate` -> `app::reduce` -> layout/hit-testing -> the rendered
//! terminal buffer. Nothing here injects application events directly except
//! the two that have no physical origin (streamed deltas and viewport
//! measurements, which the renderer feeds back).

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use recall::tui::app::{self, AppEvent, AppState, ConnectionView, Screen};
use recall::tui::input;
use recall::tui::layout;
use recall::tui::render::{self, chat::TranscriptCache};
use recall::tui::theme::Theme;

struct Harness {
    state: AppState,
    cache: TranscriptCache,
    terminal: Terminal<TestBackend>,
    width: u16,
    height: u16,
}

impl Harness {
    fn chat(width: u16, height: u16) -> Self {
        let mut state = AppState::new(true, width, height);
        state.connection = ConnectionView::stored();
        app::enter_chat(&mut state);
        let long: String = (0..200)
            .map(|index| format!("line {index} of a long streamed answer"))
            .collect::<Vec<_>>()
            .join("\n");
        state
            .transcript
            .push(app::TranscriptEntry::new(app::ChatRole::User, "hello"));
        state
            .transcript
            .push(app::TranscriptEntry::new(app::ChatRole::Assistant, &long));
        Self {
            state,
            cache: TranscriptCache::default(),
            terminal: Terminal::new(TestBackend::new(width, height)).expect("terminal"),
            width,
            height,
        }
    }

    fn draw(&mut self) -> String {
        let state = &self.state;
        let cache = &mut self.cache;
        let theme = Theme::graphite();
        self.terminal
            .draw(|frame| render::draw(frame, state, &theme, cache))
            .expect("draw");
        self.terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    /// Feed one frame's measurement back exactly as the production loop does:
    /// through the shared post-render path, not a harness copy.
    fn sync_viewport(&mut self) {
        if let Some(event) = recall::tui::post_render_events(&mut self.cache) {
            app::reduce(&mut self.state, event);
        }
    }

    /// The real path: physical event -> translation -> reducer -> render.
    fn feed(&mut self, event: Event) -> String {
        self.feed_effects(event).0
    }

    /// The same path, keeping the reducer's effects for assertions.
    fn feed_effects(&mut self, event: Event) -> (String, Vec<app::Effect>) {
        self.draw();
        self.sync_viewport();
        let effects = input::translate(event)
            .map(|app_event| app::reduce(&mut self.state, app_event))
            .unwrap_or_default();
        (self.draw(), effects)
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> String {
        self.feed(Event::Key(KeyEvent::new(code, modifiers)))
    }

    /// Engine events have no physical key origin: the event loop forwards
    /// them from the worker, so they enter the reducer directly (the same
    /// path streamed deltas use).
    fn feed_app(&mut self, event: AppEvent) -> String {
        app::reduce(&mut self.state, event);
        self.draw()
    }

    /// Feed one agent event as the worker would, for an active run.
    fn agent(&mut self, request_id: u64, event: recall::agent::AgentEvent) -> String {
        self.feed_app(AppEvent::Agent {
            request_id,
            event: Box::new(event),
        })
    }

    fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) -> String {
        self.feed(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
    }
}

#[test]
fn startup_measures_the_viewport_and_follows_the_tail() {
    let mut harness = Harness::chat(80, 24);
    let screen = harness.draw();
    harness.sync_viewport();
    assert!(harness.state.max_scroll > 0, "long content overflows");
    assert!(harness.state.follow_tail);
    assert_eq!(harness.state.scroll_top, harness.state.max_scroll);
    assert!(
        screen.contains("line 199"),
        "screen tail: {}",
        &screen[screen.len().saturating_sub(400)..]
    );
    assert!(!screen.contains("↓"), "no jump control while following");
}

#[test]
fn physical_mouse_wheel_scrolls_up_and_back_down() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    let bottom = harness.state.scroll_top;

    let screen = harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    assert_eq!(
        harness.state.scroll_top,
        bottom - 3,
        "wheel up moves 3 lines"
    );
    assert!(!harness.state.follow_tail);
    assert!(screen.contains("↓ latest"), "jump control appears");

    for _ in 0..50 {
        harness.mouse(MouseEventKind::ScrollDown, 40, 10);
    }
    assert_eq!(harness.state.scroll_top, harness.state.max_scroll);
    assert!(
        harness.state.follow_tail,
        "reaching the bottom resumes following"
    );
}

#[test]
fn first_wheel_up_starts_from_the_bottom_not_the_top() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    let bottom = harness.state.scroll_top;
    assert!(bottom > 3);
    harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    assert_eq!(harness.state.scroll_top, bottom - 3);
}

#[test]
fn page_keys_scroll_by_a_page_and_home_end_are_absolute() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    let bottom = harness.state.scroll_top;
    harness.key(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(harness.state.scroll_top, bottom - 10);
    harness.key(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(harness.state.scroll_top, bottom);
    harness.key(KeyCode::PageUp, KeyModifiers::NONE);
    // Home/End now edit the composer, so transcript navigation uses the
    // dedicated Ctrl+L binding for jump-to-latest.
    harness.key(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(
        harness.state.scroll_top,
        bottom - 10,
        "Home does not move the transcript"
    );
    harness.key(KeyCode::Char('l'), KeyModifiers::CONTROL);
    assert!(harness.state.follow_tail);
    assert_eq!(harness.state.scroll_top, bottom);
}

#[test]
fn clicking_jump_to_latest_uses_the_shared_layout() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    assert!(!harness.state.follow_tail);
    let rect = layout::jump_button_rect(harness.width, harness.height, 1);
    harness.mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 1, rect.y);
    assert!(harness.state.follow_tail);
}

#[test]
fn delete_key_edits_the_composer_through_the_pipeline() {
    let mut harness = Harness::chat(100, 30);
    harness.key(KeyCode::Char('a'), KeyModifiers::NONE);
    harness.key(KeyCode::Char('b'), KeyModifiers::NONE);
    harness.key(KeyCode::Left, KeyModifiers::NONE);
    harness.key(KeyCode::Delete, KeyModifiers::NONE);
    assert_eq!(harness.state.composer.text(), "a");
    let screen = harness.key(KeyCode::Char('c'), KeyModifiers::NONE);
    assert!(
        screen.contains("ac") && !screen.contains("ab"),
        "composer renders with the edited text"
    );
}

#[test]
fn backtab_and_tab_move_focus_in_opposite_directions_on_auth() {
    let mut harness = Harness::chat(100, 30);
    harness.state.screen = Screen::Auth;
    harness.state.connection = ConnectionView::stored();
    assert_eq!(harness.state.auth_focus, app::AuthFocus::Field);
    harness.key(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(harness.state.auth_focus, app::AuthFocus::SaveToggle);
    harness.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(
        harness.state.auth_focus,
        app::AuthFocus::Field,
        "BackTab reverses"
    );
}

#[test]
fn ctrl_k_modifier_reaches_the_palette() {
    let mut harness = Harness::chat(100, 30);
    let screen = harness.key(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(harness.state.palette_open);
    assert!(screen.contains(" commands"));
}

#[test]
fn scroll_position_is_anchored_while_content_streams() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    let anchored = harness.state.scroll_top;
    // The worker delivers deltas; the renderer then measures more lines.
    app::reduce(
        &mut harness.state,
        AppEvent::ChatDelta {
            request_id: 0,
            text: String::new(),
        },
    );
    if let Some(entry) = harness.state.transcript.last_mut() {
        for index in 200..260 {
            entry
                .text
                .push_str(&format!("\nline {index} of a long streamed answer"));
        }
    }
    harness.draw();
    harness.sync_viewport();
    assert_eq!(
        harness.state.scroll_top, anchored,
        "the view stays where the user left it"
    );
    assert!(!harness.state.follow_tail);
}

#[test]
fn resize_keeps_scrolling_consistent() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    let before = harness.state.scroll_top;
    harness.feed(Event::Resize(100, 40));
    harness.state.width = 100;
    harness.state.height = 40;
    harness.draw();
    harness.sync_viewport();
    // A taller viewport means a smaller maximum offset; the offset clamps.
    assert!(harness.state.scroll_top <= before.max(harness.state.max_scroll));
    assert!(harness.state.scroll_top <= harness.state.max_scroll);
}

#[test]
fn sidebar_toggles_from_a_physical_ctrl_b_and_resizes_safely() {
    let mut harness = Harness::chat(140, 40);
    harness.draw();
    harness.sync_viewport();
    assert!(!harness.state.sidebar_open);
    harness.key(KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert!(harness.state.sidebar_open, "Ctrl+B opens the sidebar");
    assert!(harness.state.sidebar_docked(), "docked on a wide terminal");
    let screen = harness.draw();
    assert!(screen.contains("Recall"));
    assert!(screen.contains("New chat"));
    // The conversation keeps a usable width beside the docked sidebar.
    let conversation = recall::tui::render::sidebar::conversation_area(
        &harness.state,
        ratatui::layout::Rect::new(0, 0, 140, 40),
    );
    assert!(conversation.width >= 70);
    // Resizing to a narrow terminal switches to the overlay drawer.
    harness.state.width = 80;
    harness.state.height = 24;
    assert!(!harness.state.sidebar_docked());
    harness.draw();
    harness.key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!harness.state.sidebar_open, "Esc closes the sidebar");
}

#[test]
fn wheel_over_the_sidebar_scrolls_it_not_the_transcript() {
    let mut harness = Harness::chat(140, 40);
    // Enough sessions that the list is taller than the viewport.
    harness.state.sessions = (0..40)
        .map(|index| recall::session_store::StoredSession {
            id: format!("s{index}"),
            project: String::from("recall"),
            title: format!("chat {index}"),
            model: String::from("m"),
            created_at: 0,
            updated_at: 0,
        })
        .collect();
    harness.draw();
    harness.sync_viewport();
    harness.key(KeyCode::Char('b'), KeyModifiers::CONTROL);
    let transcript_before = harness.state.scroll_top;
    harness.mouse(MouseEventKind::ScrollDown, 5, 10);
    assert_eq!(harness.state.sidebar_scroll, 3, "wheel over the sidebar");
    assert_eq!(
        harness.state.scroll_top, transcript_before,
        "transcript untouched"
    );
    harness.mouse(MouseEventKind::ScrollUp, 100, 10);
    assert_eq!(
        harness.state.sidebar_scroll, 3,
        "over the transcript the sidebar stays"
    );
    // Bounded: scrolling past the end clamps to the real list length.
    for _ in 0..100 {
        harness.mouse(MouseEventKind::ScrollDown, 5, 10);
    }
    assert_eq!(
        harness.state.sidebar_scroll,
        recall::tui::render::sidebar::max_scroll(&harness.state)
    );
}

#[test]
fn paste_multiline_content_reaches_the_composer() {
    let mut harness = Harness::chat(100, 30);
    harness.feed(Event::Paste(String::from("line one\r\nline two")));
    assert_eq!(harness.state.composer.text(), "line one\nline two");
}

// ---- Responsive composer and multiline paste (PR #32) ----

#[test]
fn one_bracketed_paste_is_one_draft_and_one_submission() {
    let mut harness = Harness::chat(100, 30);
    let pasted = String::from(
        "Replace the example implementation with a calculator.\n\nRequirements:\n- use f64\n- divide returns Result\n   - handle zero\n\n\tindented code\n",
    );
    let (_screen, effects) = harness.feed_effects(Event::Paste(pasted.clone()));
    assert!(effects.is_empty(), "a paste never submits: {effects:?}");
    assert_eq!(harness.state.composer.text(), pasted);
    let (_screen, effects) = harness.feed_effects(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));
    let sends: Vec<&app::Effect> = effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                app::Effect::SendChat { .. } | app::Effect::StartAgent { .. }
            )
        })
        .collect();
    assert_eq!(sends.len(), 1, "exactly one submission: {effects:?}");
    match sends[0] {
        app::Effect::SendChat { messages, .. } => {
            assert_eq!(messages.last().unwrap().content, pasted);
        }
        app::Effect::StartAgent { question, .. } => assert_eq!(question, &pasted),
        other => panic!("unexpected effect {other:?}"),
    }
    assert!(
        harness.state.composer.is_empty(),
        "the draft was submitted once"
    );
}

#[test]
fn a_paste_split_into_key_events_keeps_its_line_breaks() {
    // A terminal without bracketed paste sends the pasted newlines as Enter
    // key events. While a request is active, those Enters must extend the
    // draft instead of silently dropping the line breaks.
    let mut harness = Harness::chat(100, 30);
    harness.feed_effects(Event::Key(KeyEvent::new(
        KeyCode::Char('g'),
        KeyModifiers::NONE,
    )));
    let (_screen, effects) = harness.feed_effects(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));
    assert!(effects
        .iter()
        .any(|effect| matches!(effect, app::Effect::SendChat { .. })));
    assert!(harness.state.chat_phase.is_active());
    for event in [
        Event::Key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
    ] {
        harness.feed(event);
    }
    assert_eq!(harness.state.composer.text(), "f\ns\n");
}

#[test]
fn the_composer_soft_wraps_grows_and_keeps_the_cursor_visible() {
    for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
        let mut harness = Harness::chat(width, height);
        let long = "word ".repeat(120) + "TAIL";
        harness.feed(Event::Paste(long.clone()));
        assert_eq!(harness.state.composer.text(), long, "no inserted newlines");
        let layout = harness.state.composer_layout();
        assert!(
            layout.visible_rows > 1,
            "{width}x{height}: the composer grew: {layout:?}"
        );
        assert!(
            layout.visible_rows <= 8,
            "{width}x{height}: bounded: {layout:?}"
        );
        assert_eq!(
            harness.state.composer_rect().height as usize,
            layout.visible_rows + 2,
            "{width}x{height}: the box follows the layout"
        );
        let screen = harness.draw();
        assert!(
            screen.contains("TAIL"),
            "{width}x{height}: the cursor end is visible"
        );
    }
}

#[test]
fn a_five_hundred_word_prompt_is_submitted_exactly_once_and_untruncated() {
    let mut harness = Harness::chat(80, 24);
    let words: Vec<String> = (0..500).map(|index| format!("w{index}")).collect();
    let prompt = words.join(" ");
    harness.feed(Event::Paste(prompt.clone()));
    assert_eq!(harness.state.composer.text(), prompt);
    let layout = harness.state.composer_layout();
    assert_eq!(layout.visible_rows, 8, "capped at eight rows");
    assert!(layout.start_row > 0, "scrolled to the cursor");
    let (_screen, effects) = harness.feed_effects(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));
    let sent = effects
        .iter()
        .find_map(|effect| match effect {
            app::Effect::SendChat { messages, .. } => messages.last().map(|m| m.content.clone()),
            _ => None,
        })
        .expect("one send");
    assert_eq!(sent, prompt, "the complete prompt, exactly once");
}

#[test]
fn unicode_wide_emoji_and_long_urls_wrap_without_losing_text() {
    let mut harness = Harness::chat(80, 24);
    let text = format!(
        "日本語のテキスト 😀 e\u{301}combining https://example.com/{}?q={}",
        "very-long-path-segment-".repeat(8),
        "x".repeat(80)
    );
    harness.feed(Event::Paste(text.clone()));
    assert_eq!(harness.state.composer.text(), text);
    let joined: String = harness
        .state
        .composer_layout()
        .rows
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    // Rows are a partition of each logical line: rejoining reproduces the
    // exact text with no inserted soft newlines.
    assert_eq!(joined, text);
}

#[test]
fn resize_and_sidebar_reflow_the_draft_without_changing_it() {
    let mut harness = Harness::chat(140, 40);
    let text = "a long draft that wraps differently at different widths ".repeat(6);
    harness.feed(Event::Paste(text.clone()));
    let wide_rows = harness.state.composer_layout().rows.len();
    // The sidebar docks and takes real width.
    harness.feed(Event::Key(KeyEvent::new(
        KeyCode::Char('b'),
        KeyModifiers::CONTROL,
    )));
    let narrow_rows = harness.state.composer_layout().rows.len();
    assert!(
        narrow_rows > wide_rows,
        "a narrower composer wraps into more rows: {wide_rows} -> {narrow_rows}"
    );
    assert_eq!(harness.state.composer.text(), text);
    // A terminal resize reflows again; the draft is untouched.
    harness.feed(Event::Resize(61, 19));
    harness.state.width = 61;
    harness.state.height = 19;
    harness.draw();
    assert_eq!(harness.state.composer.text(), text);
}

#[test]
fn clicking_a_wrapped_row_places_the_cursor_at_the_right_char() {
    let mut harness = Harness::chat(61, 19);
    let text = "alpha beta gamma delta epsilon zeta eta theta";
    harness.feed(Event::Paste(text.to_string()));
    let layout = harness.state.composer_layout();
    // A row after the first, middle column.
    let row_index = 1.min(layout.rows.len() - 1);
    let rect = harness.state.composer_rect();
    let column = rect.x + 1 + 2;
    let row = rect.y + 1 + (row_index - layout.start_row) as u16;
    harness.mouse(MouseEventKind::Down(MouseButton::Left), column, row);
    let expected = harness.state.composer.index_at_visual(
        &harness.state.composer_layout(),
        row_index - harness.state.composer_layout().start_row,
        2,
    );
    assert_eq!(harness.state.composer.cursor(), expected);
    // Typing lands at that position, not at the end.
    harness.feed(Event::Key(KeyEvent::new(
        KeyCode::Char('X'),
        KeyModifiers::NONE,
    )));
    assert!(harness.state.composer.text().contains('X'));
    assert_ne!(harness.state.composer.text(), format!("{text}X"));
}

#[test]
fn a_multiline_code_paste_is_preserved_and_edited_as_one_draft() {
    let mut harness = Harness::chat(100, 30);
    let code = "fn main() {\n\tlet values = vec![1, 2, 3];\n\n\tfor value in values {\n\t\tprintln!(\"{value}\");\n\t}\n}\n";
    harness.feed(Event::Paste(code.to_string()));
    assert_eq!(harness.state.composer.text(), code);
    // Editing an earlier line keeps every other line intact.
    harness.feed(Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
    harness.feed(Event::Key(KeyEvent::new(
        KeyCode::Char('!'),
        KeyModifiers::NONE,
    )));
    assert_eq!(
        harness.state.composer.lines().len(),
        code.split('\n').count()
    );
}

#[test]
fn arrow_keys_move_across_wrapped_rows_not_logical_lines() {
    let mut harness = Harness::chat(61, 19);
    harness.feed(Event::Paste(
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega ".to_string(),
    ));
    let before = harness.state.composer_layout();
    assert!(before.rows.len() > 2, "{before:?}");
    harness.feed(Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
    let after = harness.state.composer_layout();
    assert_eq!(after.cursor_row + 1, before.cursor_row, "one visual row up");
    assert!(harness.state.composer.cursor() < harness.state.composer.len());
}

#[test]
fn a_growing_composer_does_not_steal_the_transcript_scroll_position() {
    let mut harness = Harness::chat(80, 24);
    harness.draw();
    harness.sync_viewport();
    harness.mouse(MouseEventKind::ScrollUp, 40, 10);
    let anchored = harness.state.scroll_top;
    assert!(!harness.state.follow_tail);
    harness.feed(Event::Paste("word ".repeat(200)));
    assert_eq!(
        harness.state.scroll_top, anchored,
        "expanding the composer keeps the transcript where the reader left it"
    );
    assert!(
        !harness.state.follow_tail,
        "and does not force tail-following"
    );
}

#[test]
fn the_palette_popup_sits_above_the_actual_composer() {
    let mut harness = Harness::chat(80, 24);
    harness.feed(Event::Paste("word ".repeat(150)));
    harness.key(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(harness.state.palette_open);
    let composer = harness.state.composer_rect();
    let popup =
        recall::tui::render::chat::popup_from_state(&harness.state).expect("the palette popup");
    let rect = recall::tui::render::popup::popup_rect_in(
        harness.state.workspace_rects().conversation,
        composer.y,
        &popup,
    );
    assert!(
        rect.y + rect.height <= composer.y,
        "popup {:?} is above the composer at y {}",
        rect,
        composer.y
    );
}

#[test]
fn conversation_switch_invalidates_equal_length_renders() {
    let mut harness = Harness::chat(100, 30);
    harness.state.transcript = vec![app::TranscriptEntry::new(
        app::ChatRole::Assistant,
        "answer alpha",
    )];
    harness.draw();
    let before = harness.draw();
    assert!(before.contains("answer alpha"));
    // A different conversation whose message has the same byte length.
    harness.state.transcript = vec![app::TranscriptEntry::new(
        app::ChatRole::Assistant,
        "answer bravo",
    )];
    assert_eq!(before.len(), harness.draw().len(), "same geometry");
    let mut generation = harness.state.conversation_generation;
    harness.state.conversation_generation += 1;
    recall::tui::sync_render_cache(&mut harness.cache, &mut generation, &harness.state);
    let after = harness.draw();
    assert!(
        after.contains("answer bravo"),
        "the new conversation renders"
    );
    assert!(!after.contains("answer alpha"), "the old render is gone");
}

// ---- Coding-run acceptance through the real input-to-render pipeline ----

const ACCEPTANCE_SIZES: [(u16, u16); 4] = [(61, 19), (80, 24), (100, 30), (140, 40)];

/// A real two-file proposal prepared in a disposable workspace.
fn two_file_proposal(tag: &str) -> recall::tools::edit::EditProposal {
    let dir = std::env::temp_dir().join(format!(
        "recall-pipeline-{tag}-{}-{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "old a\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old b\n").unwrap();
    let workspace = recall::project::ProjectWorkspace::discover(&dir).unwrap();
    let authorized = workspace
        .authorize(recall::project::ProjectAccess::Trusted)
        .unwrap();
    let scope = recall::tools::AuthorizedScope::open(&authorized).unwrap();
    let patch = |path: &str, content: &str, base: &[u8]| recall::tools::edit::PatchArgs {
        path: path.to_string(),
        content: content.to_string(),
        expected_sha256: Some(recall::sha256::sha256_hex(base)),
        expected_observation: None,
    };
    let proposal = recall::tools::edit::prepare(
        &scope,
        &recall::tools::edit::EditArgs {
            patches: vec![
                patch("a.txt", "new a\n", b"old a\n"),
                patch("b.txt", "new b\n", b"old b\n"),
            ],
        },
        &recall::tools::edit::EditLimits::defaults(),
        &recall::tools::Cancellation::new(),
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    proposal
}

/// A chat with an active agent run and an empty transcript.
fn active_run(width: u16, height: u16) -> Harness {
    let mut harness = Harness::chat(width, height);
    harness.state.transcript.clear();
    harness.state.agent_active = Some(7);
    harness.state.chat_phase = app::ChatPhase::Connecting { request_id: 7 };
    harness
}

#[test]
fn repair_progress_stages_and_budget_feedback_render_at_every_size() {
    use recall::agent::{AgentStopReason, VerificationUpdate};
    for (width, height) in ACCEPTANCE_SIZES {
        let mut harness = active_run(width, height);
        harness.agent(
            7,
            recall::agent::AgentEvent::ToolStarted {
                call_id: String::from("c1"),
                label: String::from("propose_file_edits"),
            },
        );
        harness.agent(
            7,
            recall::agent::AgentEvent::Verification(Box::new(VerificationUpdate::Repairing {
                revision: 1,
                max_revisions: 2,
            })),
        );
        harness.agent(
            7,
            recall::agent::AgentEvent::ToolFinished {
                call_id: String::from("c1"),
                activity: String::from("edit failed: verification did not pass"),
                evidence_id: String::from("E1"),
            },
        );
        let screen = harness.draw();
        assert!(screen.contains("repair 1/2"), "{width}x{height}: {screen}");
        // A later budget exhaustion is reported honestly and in order.
        let mut outcome = recall::agent::AgentOutcome::failed(
            "run-1",
            AgentStopReason::BudgetExhausted(String::from(
                "repair budget: tool call budget exhausted",
            )),
        );
        outcome.task = recall::agent::TaskOutcome::VerificationFailed;
        let screen = harness.agent(7, recall::agent::AgentEvent::Finished(Box::new(outcome)));
        let lower = screen.to_lowercase();
        assert!(lower.contains("budget"), "{width}x{height}: {screen}");
    }
}

#[test]
fn the_approval_dialog_is_operable_with_the_mouse_at_every_size() {
    use recall::agent::patch_review::PatchReviewRequest;
    for (width, height) in ACCEPTANCE_SIZES {
        let mut harness = active_run(width, height);
        harness.agent(
            7,
            recall::agent::AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    two_file_proposal("pipeline-approval"),
                )),
            },
        );
        let screen = harness.draw();
        assert!(screen.contains("Include all eligible"), "{width}x{height}");
        assert!(screen.contains("Continue"), "{width}x{height}");
        let prompt = harness.state.patch_review.as_ref().unwrap().clone();
        let rect = layout::patch_rect(ratatui::layout::Rect::new(0, 0, width, height));
        let inner = ratatui::layout::Rect {
            x: rect.x + 1,
            y: rect.y + 1,
            width: rect.width.saturating_sub(2),
            height: rect.height.saturating_sub(2),
        };
        let bar_height = recall::tui::actions::row_count(&prompt.bar.buttons, inner.width);
        let area = recall::tui::actions::layout(&prompt.bar.buttons, inner.width)
            .into_iter()
            .find(|area| area.index == 0)
            .expect("the first button");
        let (_, effects) = harness.feed_effects(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + area.x + 1,
            row: inner.y + inner.height - bar_height + area.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(
            effects.is_empty(),
            "a bulk include only changes the decisions: {effects:?}"
        );
        assert_eq!(
            harness
                .state
                .patch_review
                .as_ref()
                .unwrap()
                .decision_label(0),
            "APPLY",
            "{width}x{height}"
        );
    }
}

#[test]
fn editing_while_a_run_is_active_keeps_the_draft() {
    let mut harness = Harness::chat(100, 30);
    for character in "hello".chars() {
        harness.key(KeyCode::Char(character), KeyModifiers::NONE);
    }
    harness.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(harness.state.chat_phase.is_active());
    let turns = harness.state.transcript.len();
    for character in "more".chars() {
        harness.key(KeyCode::Char(character), KeyModifiers::NONE);
    }
    harness.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(harness.state.composer.text(), "more\n");
    assert_eq!(
        harness.state.transcript.len(),
        turns,
        "nothing was submitted"
    );
}

// ---- Safe composition: split pastes, explicit send and spillover (PR #34) ----

fn submission_count(effects: &[app::Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                app::Effect::SendChat { .. } | app::Effect::StartAgent { .. }
            )
        })
        .count()
}

/// Feed text one character at a time, exactly as a terminal without bracketed
/// paste delivers a Win+V paste, and collect every effect.
fn feed_split(harness: &mut Harness, text: &str) -> Vec<app::Effect> {
    let mut all = Vec::new();
    for character in text.chars() {
        let (_, effects) = harness.feed_effects(Event::Key(KeyEvent::new(
            KeyCode::Char(character),
            KeyModifiers::NONE,
        )));
        all.extend(effects);
    }
    all
}

fn feed_key(harness: &mut Harness, code: KeyCode, modifiers: KeyModifiers) -> Vec<app::Effect> {
    harness
        .feed_effects(Event::Key(KeyEvent::new(code, modifiers)))
        .1
}

#[test]
fn a_windows_style_split_paste_never_submits_in_safe_composition() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    let turns = harness.state.transcript.len();
    let mut effects = feed_split(&mut harness, "first line");
    effects.extend(feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE));
    effects.extend(feed_split(&mut harness, "second line\r\n"));
    effects.extend(feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        submission_count(&effects),
        0,
        "a split paste can never submit: {effects:?}"
    );
    assert_eq!(harness.state.transcript.len(), turns, "nothing was sent");
    let draft = harness.state.composer.text();
    assert!(draft.starts_with("first line"), "{draft:?}");
    assert!(draft.contains("second line"), "{draft:?}");
    assert!(
        draft.ends_with('\n'),
        "the trailing newline stays: {draft:?}"
    );
}

#[test]
fn a_bracketed_paste_with_a_trailing_newline_stays_a_draft() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    let (_, effects) = harness.feed_effects(Event::Paste(String::from("one\ntwo\n")));
    assert_eq!(submission_count(&effects), 0);
    assert_eq!(harness.state.composer.text(), "one\ntwo\n");
    // Enter after the paste is a newline, not a submission.
    let effects = feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(submission_count(&effects), 0);
    assert_eq!(harness.state.composer.text(), "one\ntwo\n\n");
}

#[test]
fn explicit_send_submits_exactly_once_in_either_mode() {
    for multiline in [true, false] {
        let mut harness = Harness::chat(100, 30);
        harness.state.multiline_draft = multiline;
        harness.feed(Event::Paste(String::from("do the thing")));
        let effects = feed_key(&mut harness, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(submission_count(&effects), 1, "multiline={multiline}");
        assert!(harness.state.composer.is_empty());
        // A second send with an empty draft does nothing: no duplicate.
        let effects = feed_key(&mut harness, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(submission_count(&effects), 0, "multiline={multiline}");
    }
    // Ctrl+Enter is the same explicit send where the terminal reports it.
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    harness.feed(Event::Paste(String::from("second way")));
    let effects = feed_key(&mut harness, KeyCode::Enter, KeyModifiers::CONTROL);
    assert_eq!(submission_count(&effects), 1);
}

#[test]
fn a_pasted_slash_command_runs_only_on_an_explicit_send() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    harness.state.notice = None;
    let mut effects = feed_split(&mut harness, "/status");
    effects.extend(feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        harness.state.composer.text(),
        "/status\n",
        "Enter is a newline"
    );
    assert!(
        harness.state.notice.is_none(),
        "a split paste must not run the command: {effects:?}"
    );
    // The deliberate explicit send runs it.
    feed_key(&mut harness, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(
        harness.state.notice.is_some(),
        "the explicit send executed the command"
    );
}

#[test]
fn a_pasted_key_stream_cannot_decide_a_sharing_approval() {
    use recall::agent::consent::{ApprovalDecision, ApprovalRequest};
    use recall::tui::app::ApprovalPrompt;

    let mut harness = Harness::chat(100, 30);
    harness.state.approval = Some(ApprovalPrompt {
        request_id: 4,
        request: ApprovalRequest::new(
            "recall",
            "SubQ Savant 1.4",
            "api.subq.ai",
            "searching for \"SessionStore\"",
        ),
        selected: 0,
        scroll: 0,
        armed: false,
    });
    let mut effects = feed_split(&mut harness, "y");
    effects.extend(feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, app::Effect::ResolveApproval { .. })),
        "an unarmed key stream cannot approve sharing: {effects:?}"
    );
    assert!(harness.state.approval.is_some());
    // Explicit navigation arms the prompt; Enter then activates the focused
    // choice, and the safe decline is reachable.
    feed_key(&mut harness, KeyCode::Tab, KeyModifiers::NONE);
    let effects = feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        app::Effect::ResolveApproval {
            decision: ApprovalDecision::AllowSession,
            ..
        }
    )));
}

#[test]
fn a_resize_during_a_paste_keeps_the_whole_draft() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    feed_split(&mut harness, "before");
    harness.feed(Event::Resize(61, 19));
    feed_split(&mut harness, " after");
    let effects = feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(submission_count(&effects), 0);
    assert_eq!(harness.state.composer.text(), "before after\n");
}

#[test]
fn the_visible_send_button_submits_once_and_is_clickable() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    harness.feed(Event::Paste(String::from("click to send")));
    let screen = harness.draw();
    assert!(screen.contains("[ Send ]"), "the button is visible");
    let rect = harness.state.send_button_rect();
    let (_, effects) = harness.feed_effects(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(submission_count(&effects), 1, "{effects:?}");
    assert!(harness.state.composer.is_empty());
    // Nothing left to send: a second click is a no-op, not a duplicate.
    let (_, effects) = harness.feed_effects(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(submission_count(&effects), 0);
}

#[test]
fn clipboard_read_then_paste_only_fills_the_draft() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    let effects = feed_key(&mut harness, KeyCode::Char('v'), KeyModifiers::CONTROL);
    assert!(matches!(effects[0], app::Effect::ClipboardRead));
    harness.feed_app(AppEvent::Paste(String::from("from the clipboard")));
    assert_eq!(harness.state.composer.text(), "from the clipboard");
    assert!(!harness.state.chat_phase.is_active(), "nothing was sent");
}

#[test]
fn a_split_paste_during_an_active_run_is_kept_without_a_second_submission() {
    let mut harness = Harness::chat(100, 30);
    harness.state.multiline_draft = true;
    feed_split(&mut harness, "first request");
    let effects = feed_key(&mut harness, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(submission_count(&effects), 1);
    assert!(harness.state.chat_phase.is_active());
    let mut effects = feed_split(&mut harness, "next request");
    effects.extend(feed_key(&mut harness, KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(submission_count(&effects), 0, "no duplicate submission");
    assert_eq!(harness.state.composer.text(), "next request\n");
}
