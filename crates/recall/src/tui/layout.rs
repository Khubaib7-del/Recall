//! Pure geometry shared by the renderer and the reducer.
//!
//! Mouse hit-testing and drawing must agree on where things are, so the
//! layout math lives here, independent of both.

use crate::tui::app::AuthFocus;
use ratatui::layout::Rect;

pub const WELCOME_OPTION_WIDTH: u16 = 40;
pub const WELCOME_OPTION_GAP: u16 = 1;
pub const LOGO_ROWS: u16 = 5;
pub const AUTH_PANEL_WIDTH: u16 = 50;

/// Vertical space the welcome block needs: logo, blank, title, subtitle,
/// blank, then the three options.
pub fn welcome_block_height() -> u16 {
    LOGO_ROWS + 1 + 3 + 3 + (2 * WELCOME_OPTION_GAP)
}

fn welcome_top(height: u16) -> u16 {
    height.saturating_sub(welcome_block_height()) / 2
}

/// First row of the rope mark.
pub fn welcome_logo_row(height: u16) -> u16 {
    welcome_top(height)
}

/// Row of the "Welcome to Recall" heading.
pub fn welcome_title_row(height: u16) -> u16 {
    welcome_top(height) + LOGO_ROWS + 1
}

/// One row per option, stacked with a one-row gap, centered horizontally.
pub fn welcome_option_rects(width: u16, height: u16) -> Vec<Rect> {
    let option_width = WELCOME_OPTION_WIDTH.min(width.saturating_sub(4));
    let x = width.saturating_sub(option_width) / 2;
    let options_top = welcome_title_row(height) + 3;
    (0..3)
        .map(|index| Rect {
            x,
            y: options_top + index * (1 + WELCOME_OPTION_GAP),
            width: option_width,
            height: 1,
        })
        .collect()
}

/// Which welcome option, if any, is under the pointer.
pub fn welcome_option_at(width: u16, height: u16, column: u16, row: u16) -> Option<usize> {
    welcome_option_rects(width, height).iter().position(|rect| {
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    })
}

/// Control rectangles on the authentication screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthLayout {
    pub field: Rect,
    pub save: Rect,
    pub connect: Rect,
    pub back: Rect,
    pub feedback: Rect,
}

impl AuthLayout {
    pub fn rect(&self, focus: AuthFocus) -> Rect {
        match focus {
            AuthFocus::Field => self.field,
            AuthFocus::SaveToggle => self.save,
            AuthFocus::Connect => self.connect,
            AuthFocus::Back => self.back,
        }
    }
}

pub fn auth_control_rects(width: u16, height: u16) -> AuthLayout {
    let panel = AUTH_PANEL_WIDTH.min(width.saturating_sub(4));
    let x = width.saturating_sub(panel) / 2;
    // Wide panels place the buttons on one row; narrow ones stack them.
    let stacked = panel < 45;
    let button_rows = if stacked { 3 } else { 1 };
    // field, gap, save, gap, buttons, gap, at least two feedback rows
    let block = 1 + 1 + 1 + 1 + button_rows + 1 + 2;
    let top = height.saturating_sub(block) / 2;
    let buttons_y = top + 4;
    let (connect, back) = if stacked {
        (
            Rect {
                x,
                y: buttons_y,
                width: panel.min(12),
                height: 1,
            },
            Rect {
                x,
                y: buttons_y + 1,
                width: panel.min(9),
                height: 1,
            },
        )
    } else {
        (
            Rect {
                x,
                y: buttons_y,
                width: 12,
                height: 1,
            },
            Rect {
                x: x + 14,
                y: buttons_y,
                width: 9,
                height: 1,
            },
        )
    };
    let feedback_y = buttons_y + button_rows + 1;
    AuthLayout {
        field: Rect {
            x,
            y: top,
            width: panel,
            height: 1,
        },
        save: Rect {
            x,
            y: top + 2,
            width: panel,
            height: 1,
        },
        connect,
        back,
        // The feedback gets every remaining row so wrapped text is never clipped.
        feedback: Rect {
            x,
            y: feedback_y,
            width: width.saturating_sub(x * 2).max(panel),
            height: height.saturating_sub(feedback_y + 2).max(1),
        },
    }
}

pub fn auth_control_at(width: u16, height: u16, column: u16, row: u16) -> Option<AuthFocus> {
    let controls = auth_control_rects(width, height);
    AuthFocus::ORDER.into_iter().find(|focus| {
        let rect = controls.rect(*focus);
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    })
}
/// Sidebar geometry, shared by the renderer and wheel routing.
pub const SIDEBAR_WIDTH: u16 = 30;
pub const MIN_CONVERSATION_WIDTH: u16 = 70;

/// The sidebar occupies the left edge: docked it takes a column, as an
/// overlay it floats over the conversation at the same position.
pub fn sidebar_rect_for(width: u16, height: u16, docked: bool) -> Rect {
    let sidebar = if docked {
        SIDEBAR_WIDTH.min(width.saturating_sub(MIN_CONVERSATION_WIDTH))
    } else {
        SIDEBAR_WIDTH.min(width.saturating_sub(10))
    };
    Rect {
        x: 0,
        y: 0,
        width: sidebar,
        height,
    }
}

/// Clickable controls on the offline screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineControl {
    Details,
    Back,
}

/// One geometry for the offline screen, shared by drawing and hit-testing.
/// When details are hidden the controls sit right under the summary instead
/// of floating at the bottom of an empty screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineLayout {
    pub summary: Rect,
    pub details: Rect,
    pub details_button: Rect,
    pub back_button: Rect,
}

pub fn offline_layout(width: u16, height: u16, details_open: bool) -> OfflineLayout {
    let summary = Rect {
        x: width / 6,
        y: 5,
        width: width.saturating_sub(width / 3),
        height: 4,
    };
    let controls_y = if details_open {
        height.saturating_sub(3)
    } else {
        // Right under the summary and its one-line details hint.
        summary.y + summary.height + 3
    };
    let details_top = summary.y + summary.height + 1;
    let details = Rect {
        x: summary.x,
        y: details_top,
        width: summary.width,
        height: controls_y.saturating_sub(details_top + 1),
    };
    let left = Rect {
        x: width.saturating_sub(30) / 2,
        y: controls_y,
        width: 16,
        height: 1,
    };
    let right = Rect {
        x: left.x + 18,
        y: controls_y,
        width: 10,
        height: 1,
    };
    OfflineLayout {
        summary,
        details,
        details_button: left,
        back_button: right,
    }
}

pub fn offline_control_at(
    width: u16,
    height: u16,
    details_open: bool,
    column: u16,
    row: u16,
) -> Option<OfflineControl> {
    let layout = offline_layout(width, height, details_open);
    for (rect, control) in [
        (layout.details_button, OfflineControl::Details),
        (layout.back_button, OfflineControl::Back),
    ] {
        if column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
        {
            return Some(control);
        }
    }
    None
}
/// First composer line shown so the cursor stays visible. Shared by the
/// renderer and by mouse hit-testing.
pub fn composer_view_start(cursor_line: usize, visible_rows: usize) -> usize {
    cursor_line.saturating_sub(visible_rows.saturating_sub(1))
}

/// Every rectangle of the chat workspace, computed once from the terminal
/// size and sidebar state. Rendering and mouse hit-testing both consume this,
/// so a component can never disagree with its hit region or cross into the
/// sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceRects {
    pub sidebar: Rect,
    /// Conversation column: starts after a docked sidebar.
    pub conversation: Rect,
    pub header: Rect,
    pub transcript: Rect,
    pub status: Rect,
    pub composer: Rect,
    pub footer: Rect,
}

/// Compute the workspace rectangles.
///
/// A docked sidebar takes real horizontal space; an overlay drawer floats on
/// top and the conversation keeps its full width underneath.
pub fn workspace(
    width: u16,
    height: u16,
    sidebar_open: bool,
    sidebar_docked: bool,
    composer_lines: u16,
) -> WorkspaceRects {
    let sidebar = if sidebar_open {
        sidebar_rect_for(width, height, sidebar_docked)
    } else {
        Rect::new(0, 0, 0, height)
    };
    let offset = if sidebar_open && sidebar_docked {
        sidebar.width
    } else {
        0
    };
    let conversation = Rect {
        x: offset,
        y: 0,
        width: width.saturating_sub(offset),
        height,
    };
    let composer = composer_box(conversation, composer_lines);
    let status = Rect {
        x: conversation.x,
        y: composer.y.saturating_sub(1),
        width: conversation.width,
        height: 1,
    };
    let transcript = Rect {
        x: conversation.x,
        y: 1,
        width: conversation.width,
        height: status.y.saturating_sub(1),
    };
    WorkspaceRects {
        sidebar,
        conversation,
        header: Rect {
            x: conversation.x,
            y: 0,
            width: conversation.width,
            height: 1,
        },
        transcript,
        status,
        composer,
        footer: Rect {
            x: conversation.x,
            y: height.saturating_sub(1),
            width: conversation.width,
            height: 1,
        },
    }
}

/// Composer box (border included) at the bottom of the conversation column.
fn composer_box(conversation: Rect, composer_lines: u16) -> Rect {
    let rows = composer_rows(composer_lines);
    Rect {
        x: conversation.x,
        y: conversation.y + conversation.height.saturating_sub(rows + 1),
        width: conversation.width,
        height: rows,
    }
}

/// Composer grows with content up to this many rows.
pub const COMPOSER_MAX_ROWS: u16 = 5;

/// Rows available to the composer for `lines` lines of text.
pub fn composer_rows(lines: u16) -> u16 {
    lines.clamp(1, COMPOSER_MAX_ROWS) + 2
}

/// Transcript area: below the header, above the status, composer and footer.
pub fn chat_transcript_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    let composer = composer_rows(composer_lines);
    let bottom = 1 + composer + 2; // footer + composer + status + gap
    Rect {
        x: 0,
        y: 1,
        width,
        height: height.saturating_sub(1 + bottom.saturating_sub(1)),
    }
}

pub fn chat_status_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    let composer = composer_rows(composer_lines);
    Rect {
        x: 0,
        y: height.saturating_sub(composer + 2),
        width,
        height: 1,
    }
}

pub fn chat_composer_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    let composer = composer_rows(composer_lines);
    Rect {
        x: 0,
        y: height.saturating_sub(composer + 1),
        width,
        height: composer,
    }
}

pub fn chat_footer_rect(width: u16, height: u16) -> Rect {
    Rect {
        x: 0,
        y: height.saturating_sub(1),
        width,
        height: 1,
    }
}

/// Palette overlay, centered, one row per command plus a query row.
pub fn palette_rect(width: u16, height: u16, rows: u16) -> Rect {
    let box_height = (rows + 3).min(height.saturating_sub(2));
    let box_width = 46.min(width.saturating_sub(4));
    Rect {
        x: width.saturating_sub(box_width) / 2,
        y: height.saturating_sub(box_height) / 2,
        width: box_width,
        height: box_height,
    }
}

/// Which palette row is under the pointer, if any.
pub fn palette_row_at(width: u16, height: u16, rows: u16, column: u16, row: u16) -> Option<usize> {
    let rect = palette_rect(width, height, rows);
    if column < rect.x || column >= rect.x + rect.width || row < rect.y + 2 {
        return None;
    }
    let index = (row - rect.y - 2) as usize;
    if index < rows as usize {
        Some(index)
    } else {
        None
    }
}

/// Clickable "jump to latest" control at the bottom-right of the transcript.
pub fn jump_button_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    let transcript = chat_transcript_rect(width, height, composer_lines);
    Rect {
        x: width.saturating_sub(13),
        y: transcript.y + transcript.height.saturating_sub(1),
        width: 12,
        height: 1,
    }
}

pub fn jump_button_at(width: u16, height: u16, composer_lines: u16, column: u16, row: u16) -> bool {
    let rect = jump_button_rect(width, height, composer_lines);
    column >= rect.x && column < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

/// Autocomplete popup sits directly above the composer.
pub fn autocomplete_rect(width: u16, height: u16, composer_lines: u16, rows: u16) -> Rect {
    let composer = chat_composer_rect(width, height, composer_lines);
    let box_height = rows.min(composer.y.saturating_sub(2));
    Rect {
        x: (width / 6).min(composer.x + 2),
        y: composer.y.saturating_sub(box_height),
        width: width.saturating_sub(width / 3),
        height: box_height,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_rows_are_ordered_logo_then_title_then_options() {
        let height = 40;
        assert!(welcome_logo_row(height) < welcome_title_row(height));
        for rect in welcome_option_rects(100, height) {
            assert!(rect.y > welcome_title_row(height) + 1);
        }
    }

    #[test]
    fn option_rects_are_centered_and_stacked() {
        let rects = welcome_option_rects(100, 30);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].x, 30);
        assert!(rects.windows(2).all(|pair| pair[1].y == pair[0].y + 2));
        for rect in &rects {
            assert!(rect.y + rect.height <= 30);
        }
    }

    #[test]
    fn narrow_terminal_clamps_the_option_width() {
        let rects = welcome_option_rects(20, 10);
        assert!(rects
            .iter()
            .all(|rect| rect.width <= 16 && rect.x + rect.width <= 20));
    }

    #[test]
    fn hit_testing_agrees_with_rects() {
        let rects = welcome_option_rects(100, 30);
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!(
                welcome_option_at(100, 30, rect.x, rect.y),
                Some(index),
                "row {index}"
            );
        }
        assert_eq!(welcome_option_at(100, 30, 0, 0), None);
    }

    #[test]
    fn auth_controls_fit_and_are_hit_testable() {
        let controls = auth_control_rects(100, 30);
        for focus in AuthFocus::ORDER {
            let rect = controls.rect(focus);
            assert!(rect.x + rect.width <= 100);
            assert!(rect.y + rect.height <= 30);
            assert_eq!(auth_control_at(100, 30, rect.x, rect.y), Some(focus));
        }
        assert_eq!(auth_control_at(100, 30, 0, 0), None);
    }

    #[test]
    fn auth_controls_stay_inside_a_narrow_terminal() {
        let controls = auth_control_rects(30, 20);
        for focus in AuthFocus::ORDER {
            let rect = controls.rect(focus);
            assert!(rect.x + rect.width <= 30, "{focus:?} overflows");
        }
    }

    #[test]
    fn jump_button_is_inside_the_transcript_and_hit_testable() {
        let rect = jump_button_rect(100, 30, 1);
        assert!(rect.x + rect.width <= 100);
        assert!(jump_button_at(100, 30, 1, rect.x, rect.y));
        assert!(!jump_button_at(100, 30, 1, 0, 0));
    }

    #[test]
    fn offline_controls_are_hit_testable() {
        let layout = offline_layout(100, 30, false);
        assert_eq!(
            offline_control_at(
                100,
                30,
                false,
                layout.details_button.x,
                layout.details_button.y
            ),
            Some(OfflineControl::Details)
        );
        assert_eq!(
            offline_control_at(100, 30, false, layout.back_button.x, layout.back_button.y),
            Some(OfflineControl::Back)
        );
        assert_eq!(offline_control_at(100, 30, false, 0, 0), None);
    }

    #[test]
    fn offline_controls_sit_under_the_summary_until_details_open() {
        let closed = offline_layout(100, 30, false);
        assert_eq!(
            closed.details_button.y,
            closed.summary.y + closed.summary.height + 3
        );
        let open = offline_layout(100, 30, true);
        assert_eq!(open.details_button.y, 27);
        assert!(open.details.height > closed.details.height);
    }
}
