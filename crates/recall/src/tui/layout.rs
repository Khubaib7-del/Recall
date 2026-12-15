//! Pure geometry shared by the renderer and the reducer.
//!
//! Mouse hit-testing and drawing must agree on where things are, so the
//! layout math lives here, independent of both.

use crate::agent::consent::ApprovalRequest;
use crate::tui::app::AuthFocus;
use ratatui::layout::Rect;

pub const WORKSPACE_HOME_OPTION_WIDTH: u16 = 40;
pub const WORKSPACE_HOME_OPTION_GAP: u16 = 2;
/// Widest the Silk mark is drawn on the workspace home.
pub const HOME_MARK_MAX_WIDTH: u16 = 32;
/// Below this width the mark is illegible; it is omitted instead.
pub const HOME_MARK_MIN_WIDTH: u16 = 16;
pub const AUTH_PANEL_WIDTH: u16 = 50;

/// Columns of home actions: two on wide terminals, one otherwise.
pub fn workspace_home_columns(width: u16) -> usize {
    if width >= 90 {
        2
    } else {
        1
    }
}

fn workspace_home_option_width(width: u16, columns: usize) -> u16 {
    let total = width.saturating_sub(4);
    let per =
        (total.saturating_sub(WORKSPACE_HOME_OPTION_GAP * (columns as u16 - 1))) / columns as u16;
    per.min(WORKSPACE_HOME_OPTION_WIDTH)
}

/// The whole workspace-home composition, measured once from the terminal
/// size. Rendering, mouse hit-testing and keyboard focus all consume it, so
/// the mark, the text rows and the actions can never disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceHomeLayout {
    /// The Silk mark; zero height when it does not fit and is omitted.
    pub mark: Rect,
    pub title: Rect,
    pub directory: Rect,
    pub status: Rect,
    /// The project-selection prompt; drawn only when the location is broad.
    pub prompt: Rect,
    pub options: Vec<Rect>,
    pub notice: Rect,
    pub hint: Rect,
}

impl WorkspaceHomeLayout {
    /// Whether the mark row is part of this layout.
    pub fn has_mark(&self) -> bool {
        self.mark.height > 0
    }
}

/// Largest mark width whose measured height fits in `available` rows,
/// or zero when even the minimum does not.
fn home_mark_width(available: u16, max_width: u16) -> u16 {
    if available == 0 {
        return 0;
    }
    let widest = HOME_MARK_MAX_WIDTH.min(max_width);
    if widest < HOME_MARK_MIN_WIDTH {
        return 0;
    }
    (HOME_MARK_MIN_WIDTH..=widest)
        .rev()
        .find(|candidate| crate::tui::silk::large_height(*candidate as usize) as u16 <= available)
        .unwrap_or(0)
}

pub fn workspace_home(area: Rect, count: usize) -> WorkspaceHomeLayout {
    let width = area.width;
    let height = area.height;
    let columns = workspace_home_columns(width);
    let option_width = workspace_home_option_width(width, columns);
    let total_width =
        option_width * columns as u16 + WORKSPACE_HOME_OPTION_GAP * (columns as u16 - 1);
    let x0 = width.saturating_sub(total_width) / 2;
    let option_rows = count.div_ceil(columns) as u16;

    // Rows above the hint: title, directory, status, prompt, the actions and
    // one blank row under the mark.
    let fixed = 4;
    let space_above_hint = height.saturating_sub(1);
    let available_for_mark = space_above_hint.saturating_sub(fixed + option_rows + 1);
    let mark_width = home_mark_width(available_for_mark, width);
    let mark_height = if mark_width == 0 {
        0
    } else {
        crate::tui::silk::large_height(mark_width as usize) as u16
    };
    let gap = u16::from(mark_height > 0);
    let content_height = mark_height + gap + fixed + option_rows;
    // Vertically centered above the hint row.
    let top = area.y + space_above_hint.saturating_sub(content_height) / 2;
    let mark = Rect {
        x: area.x + width.saturating_sub(mark_width) / 2,
        y: top,
        width: mark_width,
        height: mark_height,
    };
    let title_y = top + mark_height + gap;
    let row = |y: u16| Rect {
        x: area.x,
        y,
        width,
        height: 1,
    };
    let options_top = title_y + fixed;
    let options = (0..count)
        .map(|index| Rect {
            x: x0 + (index % columns) as u16 * (option_width + WORKSPACE_HOME_OPTION_GAP),
            y: options_top + (index / columns) as u16,
            width: option_width,
            height: 1,
        })
        .collect();
    WorkspaceHomeLayout {
        mark,
        title: row(title_y),
        directory: row(title_y + 1),
        status: row(title_y + 2),
        prompt: row(title_y + 3),
        options,
        notice: Rect {
            x: area.x,
            y: area.y + height.saturating_sub(2),
            width,
            height: 1,
        },
        hint: row(area.y + height.saturating_sub(1)),
    }
}

/// One row per action (row-major across columns), centered as a block.
pub fn workspace_home_option_rects(width: u16, height: u16, count: usize) -> Vec<Rect> {
    workspace_home(
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
        count,
    )
    .options
}

/// Which home action, if any, is under the pointer.
pub fn workspace_home_option_at(
    width: u16,
    height: u16,
    count: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    workspace_home_option_rects(width, height, count)
        .iter()
        .position(|rect| {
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
/// renderer and by mouse hit-testing; the formula lives with the composer
/// layout so both can never disagree.
pub fn composer_view_start(cursor_line: usize, visible_rows: usize) -> usize {
    crate::tui::text::view_start(cursor_line, visible_rows)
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
    let rows = composer_rows(composer_lines, conversation.height);
    Rect {
        x: conversation.x,
        y: conversation.y + conversation.height.saturating_sub(rows + 1),
        width: conversation.width,
        height: rows,
    }
}

/// Width of the large silk mark on the empty-state home screen.
pub const HOME_MARK_WIDTH: u16 = 30;

/// The empty-state home composition: mark, wordmark block, composer and hint
/// as one vertically centered group. Rendering and mouse hit-testing both use
/// this so the composer sits with the branding, not at the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeLayout {
    pub mark: Rect,
    pub text: Rect,
    pub composer: Rect,
    pub hint: Rect,
}

pub fn home_layout(area: Rect, composer_lines: u16) -> HomeLayout {
    let mark_height = crate::tui::silk::large_height(HOME_MARK_WIDTH as usize) as u16;
    let rows = composer_rows(composer_lines, area.height);
    // mark, three text rows, a gap, the composer and two rows of breathing room.
    let block_height = mark_height + 4 + rows + 2;
    let top = area.y + area.height.saturating_sub(block_height) / 2;
    let mark_width = HOME_MARK_WIDTH.min(area.width);
    let mark = Rect {
        x: area.x + area.width.saturating_sub(HOME_MARK_WIDTH) / 2,
        y: top,
        width: mark_width,
        height: mark_height,
    };
    let text = Rect {
        x: area.x,
        y: top + mark_height,
        width: area.width,
        height: 3,
    };
    HomeLayout {
        mark,
        text,
        composer: Rect {
            x: area.x,
            // Keep the hint row free even in a short terminal.
            y: (text.y + text.height + 1).min(area.y + area.height.saturating_sub(rows + 1)),
            width: area.width,
            height: rows,
        },
        hint: Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(1),
            width: area.width,
            height: 1,
        },
    }
}

/// Composer grows with content up to this many visible rows.
pub const COMPOSER_MAX_ROWS: u16 = 8;

/// How many visible composer rows a terminal can show: at most eight, and
/// always leaving the header, status, footer and a usable transcript.
pub fn composer_visible_rows(terminal_height: u16) -> u16 {
    let available = terminal_height.saturating_sub(3 + 4 + 2);
    COMPOSER_MAX_ROWS.min(available.max(1))
}

/// Rows available to the composer box (borders included) for `lines` visible
/// text rows.
pub fn composer_rows(lines: u16, terminal_height: u16) -> u16 {
    lines.clamp(1, composer_visible_rows(terminal_height)) + 2
}

/// Transcript area without a sidebar. Delegates to [`workspace`] so there is
/// exactly one layout implementation.
pub fn chat_transcript_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    workspace(width, height, false, false, composer_lines).transcript
}

pub fn chat_status_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    workspace(width, height, false, false, composer_lines).status
}

pub fn chat_composer_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    workspace(width, height, false, false, composer_lines).composer
}

pub fn chat_footer_rect(width: u16, height: u16) -> Rect {
    workspace(width, height, false, false, 0).footer
}

/// Clickable "jump to latest" control at the bottom-right of a transcript.
pub fn jump_button_in(transcript: Rect) -> Rect {
    Rect {
        x: transcript.x + transcript.width.saturating_sub(13),
        y: transcript.y + transcript.height.saturating_sub(1),
        width: 12,
        height: 1,
    }
}

pub fn jump_button_at_in(transcript: Rect, column: u16, row: u16) -> bool {
    let rect = jump_button_in(transcript);
    column >= rect.x && column < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

pub fn jump_button_rect(width: u16, height: u16, composer_lines: u16) -> Rect {
    jump_button_in(workspace(width, height, false, false, composer_lines).transcript)
}

pub fn jump_button_at(width: u16, height: u16, composer_lines: u16, column: u16, row: u16) -> bool {
    jump_button_at_in(
        workspace(width, height, false, false, composer_lines).transcript,
        column,
        row,
    )
}

/// Preferences overlay: centered panel, one row per preference.
pub const PREFERENCES_WIDTH: u16 = 54;

pub fn preferences_rect(area: Rect, rows: u16) -> Rect {
    let box_width = PREFERENCES_WIDTH.min(area.width.saturating_sub(4));
    let box_height = (rows + 3).min(area.height.saturating_sub(2));
    Rect {
        x: area.x + area.width.saturating_sub(box_width) / 2,
        y: area.y + area.height.saturating_sub(box_height) / 2,
        width: box_width,
        height: box_height,
    }
}

/// Preference row under the pointer, inside the border.
pub fn preferences_row_at(area: Rect, rows: u16, column: u16, row: u16) -> Option<usize> {
    let rect = preferences_rect(area, rows);
    if column < rect.x + 1 || column >= rect.x + rect.width.saturating_sub(1) {
        return None;
    }
    if row < rect.y + 1 || row >= rect.y + 1 + rows {
        return None;
    }
    Some((row - rect.y - 1) as usize)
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

/// Output panel: an opaque, bordered overlay inset from the conversation
/// column so the workspace stays visible around it.
pub fn output_rect(conversation: Rect) -> Rect {
    let margin_x = 2u16.min(conversation.width.saturating_sub(20) / 2);
    let margin_y = 1u16.min(conversation.height.saturating_sub(5) / 2);
    Rect {
        x: conversation.x + margin_x,
        y: conversation.y + margin_y,
        width: conversation.width.saturating_sub(margin_x * 2).max(1),
        height: conversation.height.saturating_sub(margin_y * 2).max(1),
    }
}

/// Content rows inside the output panel's border.
pub fn output_inner_rows(conversation: Rect) -> usize {
    output_rect(conversation).height.saturating_sub(2) as usize
}

// ---- Provider-consent approval prompt ----

/// Widest the approval panel gets.
pub const APPROVAL_WIDTH: u16 = 76;
/// Number of approval options.
pub const APPROVAL_OPTIONS: u16 = 3;

/// Wrap text to `width` display columns, breaking at spaces and preserving
/// leading indentation. Always returns at least one line.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if width == 0 {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            if let Some(index) = current.rfind(' ') {
                let rest: String = current[index + 1..].to_string();
                current.truncate(index);
                lines.push(std::mem::take(&mut current));
                current = rest;
                used = UnicodeWidthStr::width(current.as_str());
            } else {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
        }
        current.push(ch);
        used += w;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// The approval details wrapped for a content width.
pub fn approval_content_lines(request: &ApprovalRequest, width: usize) -> Vec<String> {
    request
        .lines()
        .iter()
        .flat_map(|line| wrap_text(line, width))
        .collect()
}

/// Centered consent panel sized to the wrapped details plus the options.
pub fn approval_rect(area: Rect, request: &ApprovalRequest) -> Rect {
    let width = APPROVAL_WIDTH.min(area.width.saturating_sub(4)).max(24);
    let inner_width = width.saturating_sub(3) as usize;
    let content = approval_content_lines(request, inner_width).len() as u16 + 1 + APPROVAL_OPTIONS;
    let height = (content + 2).min(area.height.saturating_sub(2)).max(6);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

/// Rows of the panel available for wrapped details (options stay fixed).
pub fn approval_detail_rows(area: Rect, request: &ApprovalRequest) -> usize {
    approval_rect(area, request)
        .height
        .saturating_sub(2 + APPROVAL_OPTIONS + 1) as usize
}

// ---- Patch review ----

/// Widest the patch review panel gets.
pub const PATCH_WIDTH: u16 = 110;

/// Centered review panel: nearly the whole terminal, bounded.
pub fn patch_rect(area: Rect) -> Rect {
    let width = PATCH_WIDTH.min(area.width.saturating_sub(2)).max(24);
    let height = area.height.saturating_sub(2).max(6);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

/// The recovery prompt: a centered panel over the workspace.
pub fn recovery_rect(area: Rect) -> Rect {
    let width = PATCH_WIDTH.min(area.width.saturating_sub(2)).max(24);
    let height = area.height.saturating_sub(4).clamp(8, 30);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

/// Rows of the entry list above the details and the action bar.
pub fn recovery_list_rows(rect: Rect) -> usize {
    (rect.height.saturating_sub(4) as usize / 3).max(1)
}

/// The list entry under a pointer position.
pub fn recovery_row_at(rect: Rect, entries: usize, column: u16, row: u16) -> Option<usize> {
    let inner_x = rect.x + 1;
    let inner_right = rect.x + rect.width.saturating_sub(1);
    let first_row = rect.y + 2;
    if column < inner_x || column >= inner_right || row < first_row {
        return None;
    }
    let index = (row - first_row) as usize;
    (index < entries.min(recovery_list_rows(rect))).then_some(index)
}

/// Where the action bar is drawn inside the recovery panel.
pub fn recovery_bar_rect(rect: Rect) -> Rect {
    Rect {
        x: rect.x + 1,
        y: rect.y + rect.height.saturating_sub(2),
        width: rect.width.saturating_sub(2),
        height: 1,
    }
}

/// Rows available for review lines (borders and two footer rows are fixed).
pub fn patch_visible_rows(width: u16, height: u16) -> usize {
    patch_rect(Rect::new(0, 0, width, height))
        .height
        .saturating_sub(4) as usize
}

/// Columns available for review text inside the panel borders.
pub fn patch_content_width(width: u16) -> usize {
    patch_rect(Rect::new(0, 0, width, 6))
        .width
        .saturating_sub(2) as usize
}

// ---- Folder picker ----

/// Nearly full-screen panel so long paths and listings fit.
pub fn picker_rect(width: u16, height: u16) -> Rect {
    Rect {
        x: 2.min(width),
        y: 1.min(height),
        width: width.saturating_sub(4).max(1),
        height: height.saturating_sub(2).max(1),
    }
}

/// Clickable controls of the folder picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerButton {
    /// Commit the folder on screen as the workspace.
    Open,
    /// Leave the picker without changing the workspace.
    Cancel,
}

/// One geometry for the folder picker, shared by drawing and hit-testing:
/// path field, listing, the fixed button row and the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickerLayout {
    pub rect: Rect,
    pub path: Rect,
    pub list: Rect,
    pub open: Rect,
    pub cancel: Rect,
    pub footer: Rect,
}

pub fn picker_layout(width: u16, height: u16) -> PickerLayout {
    let rect = picker_rect(width, height);
    let inner_x = rect.x + 1;
    let inner_width = rect.width.saturating_sub(2);
    let inner_top = rect.y + 1;
    let footer_y = rect.y + rect.height.saturating_sub(2);
    let buttons_y = footer_y.saturating_sub(1);
    PickerLayout {
        rect,
        path: Rect {
            x: inner_x,
            y: inner_top,
            width: inner_width,
            height: 1,
        },
        // Under the path field and its blank row, above the buttons.
        list: Rect {
            x: inner_x,
            y: inner_top + 2,
            width: inner_width,
            height: buttons_y.saturating_sub(inner_top + 2),
        },
        open: Rect {
            x: inner_x,
            y: buttons_y,
            width: 21.min(inner_width),
            height: 1,
        },
        cancel: Rect {
            x: (inner_x + 22).min(inner_x + inner_width),
            y: buttons_y,
            width: 10.min(inner_width),
            height: 1,
        },
        footer: Rect {
            x: inner_x,
            y: footer_y,
            width: inner_width,
            height: 1,
        },
    }
}

/// Listing rows inside the picker.
pub fn picker_list_rows(width: u16, height: u16) -> usize {
    picker_layout(width, height).list.height as usize
}

/// Entry index under the pointer, accounting for scroll.
pub fn picker_row_at(
    width: u16,
    height: u16,
    entry_count: usize,
    scroll: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    let list = picker_layout(width, height).list;
    if column < list.x || column >= list.x + list.width {
        return None;
    }
    if row < list.y || row >= list.y + list.height {
        return None;
    }
    let index = scroll + (row - list.y) as usize;
    (index < entry_count).then_some(index)
}

/// Button under the pointer, if any.
pub fn picker_button_at(width: u16, height: u16, column: u16, row: u16) -> Option<PickerButton> {
    let layout = picker_layout(width, height);
    for (rect, button) in [
        (layout.open, PickerButton::Open),
        (layout.cancel, PickerButton::Cancel),
    ] {
        if column >= rect.x && column < rect.x + rect.width && row == rect.y {
            return Some(button);
        }
    }
    None
}

// ---- Recent projects ----

pub const RECENT_WIDTH: u16 = 72;

pub fn recent_rect(width: u16, height: u16, count: usize) -> Rect {
    let box_width = RECENT_WIDTH.min(width.saturating_sub(4)).max(24);
    let box_height = (count as u16 + 3).min(height.saturating_sub(4)).max(6);
    Rect {
        x: width.saturating_sub(box_width) / 2,
        y: height.saturating_sub(box_height) / 2,
        width: box_width,
        height: box_height,
    }
}

pub fn recent_row_at(
    width: u16,
    height: u16,
    count: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    let rect = recent_rect(width, height, count);
    if column < rect.x + 1 || column >= rect.x + rect.width.saturating_sub(1) {
        return None;
    }
    if row < rect.y + 2
        || row >= rect.y + 2 + count.min(rect.height.saturating_sub(3) as usize) as u16
    {
        return None;
    }
    Some((row - rect.y - 2) as usize)
}

// ---- Account ----

pub const ACCOUNT_WIDTH: u16 = 72;

pub fn account_rect(width: u16, height: u16, count: usize) -> Rect {
    let box_width = ACCOUNT_WIDTH.min(width.saturating_sub(4)).max(24);
    let box_height = (count as u16 + 4).min(height.saturating_sub(4)).max(6);
    Rect {
        x: width.saturating_sub(box_width) / 2,
        y: height.saturating_sub(box_height) / 2,
        width: box_width,
        height: box_height,
    }
}

pub fn account_row_at(
    width: u16,
    height: u16,
    count: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    let rect = account_rect(width, height, count);
    if column < rect.x + 1 || column >= rect.x + rect.width.saturating_sub(1) {
        return None;
    }
    // Two status rows sit between the border and the actions.
    if row < rect.y + 3 || row >= rect.y + 3 + count as u16 {
        return None;
    }
    Some((row - rect.y - 3) as usize)
}

/// Option rows at the bottom of the panel, one full-width row each.
pub fn approval_option_rects(width: u16, height: u16, request: &ApprovalRequest) -> Vec<Rect> {
    let area = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let rect = approval_rect(area, request);
    (0..APPROVAL_OPTIONS as usize)
        .map(|index| Rect {
            x: rect.x + 2,
            y: rect.y + rect.height - 1 - APPROVAL_OPTIONS + index as u16,
            width: rect.width.saturating_sub(4),
            height: 1,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_home_actions_fit_every_supported_size() {
        for (width, height) in [(61u16, 19u16), (80, 24), (100, 30), (140, 40)] {
            let rects = workspace_home_option_rects(width, height, 10);
            assert_eq!(rects.len(), 10);
            for rect in &rects {
                assert!(rect.x + rect.width <= width, "{width}x{height}: {rect:?}");
                assert!(rect.y + rect.height < height, "{width}x{height}: {rect:?}");
            }
            // No two actions share a cell.
            for (index, first) in rects.iter().enumerate() {
                for second in rects.iter().skip(index + 1) {
                    assert!(
                        first.y != second.y
                            || first.x + first.width <= second.x
                            || second.x + second.width <= first.x,
                        "{width}x{height}: {first:?} overlaps {second:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_mark_is_measured_and_omitted_before_controls_are_clipped() {
        let area = |width: u16, height: u16| Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        // Short terminal: no mark, every action still visible.
        let short = workspace_home(area(61, 19), 10);
        assert!(!short.has_mark());
        assert!(short.options.iter().all(|rect| rect.y + rect.height < 19));
        // Taller: the mark appears at exactly its measured height.
        let roomy = workspace_home(area(100, 30), 10);
        assert!(roomy.has_mark());
        assert_eq!(
            roomy.mark.height as usize,
            crate::tui::silk::large_height(roomy.mark.width as usize)
        );
        assert!(roomy.mark.y + roomy.mark.height <= roomy.title.y);
        assert!(roomy.title.y < roomy.directory.y);
        assert!(roomy.directory.y < roomy.status.y);
        assert!(roomy.status.y < roomy.prompt.y);
        assert!(roomy.prompt.y < roomy.options[0].y);
        // Around the old 25/26-row threshold nothing overlaps either way.
        for height in [24u16, 25, 26, 27] {
            let layout = workspace_home(area(80, height), 10);
            let mut rows: Vec<u16> = Vec::new();
            rows.extend(layout.options.iter().map(|rect| rect.y));
            if layout.has_mark() {
                rows.push(layout.mark.y);
            }
            rows.extend([
                layout.title.y,
                layout.directory.y,
                layout.status.y,
                layout.prompt.y,
            ]);
            let max_row = *rows.iter().max().unwrap();
            assert!(max_row < height - 1, "{height}: overlaps the hint");
        }
    }

    #[test]
    fn wide_terminals_use_two_columns_and_short_ones_one() {
        assert_eq!(workspace_home_columns(61), 1);
        assert_eq!(workspace_home_columns(80), 1);
        assert_eq!(workspace_home_columns(89), 1);
        assert_eq!(workspace_home_columns(90), 2);
        assert_eq!(workspace_home_columns(100), 2);
        assert_eq!(workspace_home_columns(140), 2);
        let narrow = workspace_home_option_rects(61, 19, 10);
        assert!(narrow.windows(2).all(|pair| pair[0].x == pair[1].x));
        let wide = workspace_home_option_rects(100, 30, 10);
        assert_eq!(wide[0].y, wide[1].y, "two actions share the first row");
        assert_eq!(wide[2].y, wide[0].y + 1);
        // The 89/90 column threshold moves the actions into two columns.
        let before = workspace_home_option_rects(89, 30, 10);
        let after = workspace_home_option_rects(90, 30, 10);
        assert_eq!(before[1].y, before[0].y + 1);
        assert_eq!(after[1].y, after[0].y);
    }

    #[test]
    fn hit_testing_agrees_with_rects() {
        let rects = workspace_home_option_rects(100, 30, 10);
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!(
                workspace_home_option_at(100, 30, 10, rect.x, rect.y),
                Some(index),
                "row {index}"
            );
        }
        assert_eq!(workspace_home_option_at(100, 30, 10, 0, 0), None);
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

    #[test]
    fn workspace_docked_sidebar_shifts_every_conversation_rect() {
        let rects = workspace(140, 40, true, true, 1);
        assert_eq!(rects.sidebar.width, SIDEBAR_WIDTH);
        assert_eq!(rects.conversation.x, SIDEBAR_WIDTH);
        for part in [
            rects.header,
            rects.transcript,
            rects.status,
            rects.composer,
            rects.footer,
        ] {
            assert_eq!(part.x, SIDEBAR_WIDTH, "part crosses into the sidebar");
            assert!(part.x + part.width <= 140);
        }
        assert_eq!(rects.conversation.width, 140 - SIDEBAR_WIDTH);
    }

    #[test]
    fn workspace_overlay_keeps_the_conversation_full_width() {
        let rects = workspace(80, 24, true, false, 1);
        assert_eq!(rects.conversation.x, 0);
        assert_eq!(rects.conversation.width, 80);
        assert_eq!(rects.sidebar.width, 30);
    }

    #[test]
    fn workspace_never_overlaps_the_docked_sidebar() {
        let rects = workspace(100, 30, true, true, 3);
        for part in [
            rects.header,
            rects.transcript,
            rects.status,
            rects.composer,
            rects.footer,
        ] {
            assert!(
                part.x >= rects.sidebar.x + rects.sidebar.width,
                "overlap at {part:?}"
            );
        }
    }

    #[test]
    fn workspace_ignores_the_sidebar_when_it_is_closed() {
        assert_eq!(
            workspace(100, 30, false, false, 1),
            workspace(100, 30, false, true, 1)
        );
    }

    #[test]
    fn home_composer_follows_the_branding_block() {
        let area = Rect::new(0, 0, 100, 30);
        let home = home_layout(area, 1);
        assert!(home.mark.y + home.mark.height <= home.text.y);
        assert_eq!(home.composer.y, home.text.y + home.text.height + 1);
        assert!(home.composer.y + home.composer.height <= home.hint.y);
        assert_eq!(home.composer.width, area.width);
    }

    #[test]
    fn home_composer_stays_on_screen_in_a_short_terminal() {
        for height in [18u16, 19, 24, 40] {
            let area = Rect::new(0, 0, 61, height);
            let home = home_layout(area, 1);
            assert!(
                home.composer.y + home.composer.height <= home.hint.y,
                "composer overlaps the hint at {height}"
            );
        }
    }
}
