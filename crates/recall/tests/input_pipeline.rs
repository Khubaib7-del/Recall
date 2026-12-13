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
        self.draw();
        self.sync_viewport();
        if let Some(app_event) = input::translate(event) {
            app::reduce(&mut self.state, app_event);
        }
        self.draw()
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> String {
        self.feed(Event::Key(KeyEvent::new(code, modifiers)))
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
