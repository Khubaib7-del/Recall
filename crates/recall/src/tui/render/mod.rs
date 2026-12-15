//! Frame rendering. Pure: reads [`AppState`], writes to the frame buffer.

pub mod account;
pub mod actions;
pub mod approval;
pub mod auth;
pub mod chat;
pub mod components;
mod home;
mod launch;
pub mod notice;
mod offline;
pub mod output;
pub mod patch;
pub mod picker;
pub mod popup;
pub mod preferences;
pub mod recovery;
pub mod sidebar;
pub mod verify;

use crate::tui::app::{AppState, Screen};
use crate::tui::theme::{Theme, MIN_HEIGHT, MIN_WIDTH};
use ratatui::layout::Alignment;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, cache: &mut chat::TranscriptCache) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = vec![
            Line::from("Terminal too small"),
            Line::from(format!(
                "{}x{} (minimum {}x{})",
                area.width, area.height, MIN_WIDTH, MIN_HEIGHT
            )),
        ];
        frame.render_widget(
            Paragraph::new(message)
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.rose)),
            area,
        );
        return;
    }
    match state.screen {
        Screen::Launch => launch::draw(frame, state, theme),
        Screen::Home => {
            home::draw(frame, state, theme);
            // The help panel reuses the read-only output surface.
            output::draw(frame, state, theme, area);
        }
        Screen::Auth => auth::draw(frame, state, theme),
        Screen::Offline => offline::draw(frame, state, theme),
        Screen::Picker => picker::draw(frame, state, theme),
        Screen::Account => account::draw(frame, state, theme),
        Screen::Chat => {
            chat::draw(frame, state, theme, cache);
            sidebar::draw(frame, state, theme);
            preferences::draw(frame, state, theme, area);
            output::draw(frame, state, theme, area);
            approval::draw(frame, state, theme, area);
            patch::draw(frame, state, theme, area);
            verify::draw(frame, state, theme, area);
            recovery::draw(frame, state, theme, area);
        }
    }
}
