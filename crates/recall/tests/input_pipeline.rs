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

    /// Feed one frame's measurement back to the reducer, like the event loop.
    fn sync_viewport(&mut self) {
        if let Some((total_lines, view_height)) = self.cache.viewport.take() {
            app::reduce(
                &mut self.state,
                AppEvent::ViewportInfo {
                    total_lines,
                    view_height,
                },
            );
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
fn narrow_and_wide_terminals_render_without_panicking() {
    for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
        let mut harness = Harness::chat(width, height);
        harness.draw();
        harness.sync_viewport();
        let screen = harness.mouse(MouseEventKind::ScrollUp, width / 2, height / 2);
        assert!(screen.contains("Recall"), "{width}x{height}");
    }
}
