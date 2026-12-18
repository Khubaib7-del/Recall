//! Pure application state for the terminal interface.
//!
//! All transitions happen in [`reduce`], which returns explicit [`Effect`]s
//! for I/O. The event loop executes effects; the reducer never touches the
//! terminal, the network, the filesystem or the credential store. This keeps
//! the same application layer reusable by the desktop client later.

use crate::agent::consent::{ApprovalDecision, ApprovalRequest, ProviderConsent};
use crate::agent::patch_review::PatchReviewRequest;
use crate::agent::{AgentEvent, AgentOutcome, AgentStopReason, VerificationUpdate};
use crate::auth::Secret;
use crate::project::{ProjectAccess, ProjectKind};
use crate::provider::Usage;
use crate::tools::edit::{DiffLineKind, PatchDecision, PatchReviewAnswer};
use crate::tools::{
    ListArgs, ReadArgs, SearchArgs, ToolKind, ToolOutcome, ToolRequest, ToolStatus,
};
use crate::tui::actions::{ActionBar, ActionButton, ApprovalAction};
use crate::tui::commands::{self, Command};
use crate::tui::layout;
use crate::tui::masked::MaskedInput;
use crate::tui::text::TextBuffer;
use crate::verification::{VerificationApproval, VerificationReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Launch,
    Home,
    Auth,
    Offline,
    Chat,
    Picker,
    Account,
}

/// Duration of one reveal step.
pub const REVEAL_STEP_MS: u64 = 80;
/// Number of reveal steps before the mark is complete.
pub const REVEAL_STAGES: usize = 10;
/// Hold on the completed mark before moving on.
pub const REVEAL_HOLD_MS: u64 = 400;
/// Total launch duration: steps plus hold.
pub const REVEAL_TOTAL_MS: u64 = REVEAL_STEP_MS * REVEAL_STAGES as u64 + REVEAL_HOLD_MS;
/// Cursor blink half-period.
pub const BLINK_INTERVAL_MS: u64 = 500;
/// Cells reserved for the clickable Send button on the composer border.
pub const SEND_BUTTON_WIDTH: u16 = 8;

/// Whether a terminal cell lies inside a rectangle.
pub fn rect_contains(rect: ratatui::layout::Rect, column: u16, row: u16) -> bool {
    column >= rect.x && column < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

pub const HOME_OPTIONS: [&str; 10] = [
    "Continue in current folder",
    "Open folder…",
    "Recent projects",
    "New conversation",
    "Resume conversation",
    "Manage connection",
    "Settings",
    "Help",
    "Offline demo",
    "Quit",
];

/// Actions that need a usable workspace; disabled in broad locations.
pub const HOME_WORKSPACE_ACTIONS: [usize; 3] = [0, 3, 4];

/// Whether a home action can run in the current location.
pub fn home_action_enabled(state: &AppState, index: usize) -> bool {
    if HOME_WORKSPACE_ACTIONS.contains(&index) {
        return state.project_blocked.is_none();
    }
    true
}

/// The visible label of one home action in the current state. Continue names
/// the actual project; the fixed list stays the fallback.
pub fn home_action_label(state: &AppState, index: usize) -> String {
    match index {
        0 if state.project_blocked.is_none() && !state.project.trim().is_empty() => {
            format!("Continue in {}", state.project)
        }
        _ => HOME_OPTIONS[index].to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    /// Enter with Alt (or Shift where the terminal reports it): newline.
    AltEnter,
    /// Enter with Ctrl where the terminal reports it: explicit send.
    CtrlEnter,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Backspace,
    Delete,
    CtrlC,
    CtrlK,
    CtrlL,
    CtrlB,
    CtrlF,
    CtrlE,
    /// Explicit send that does not depend on Alt being reported.
    CtrlS,
    CtrlN,
    CtrlO,
    CtrlA,
    CtrlV,
    CtrlX,
    CtrlZ,
    CtrlY,
    CtrlShiftZ,
    CtrlLeft,
    CtrlRight,
    CtrlBackspace,
    CtrlDelete,
    CtrlHome,
    CtrlEnd,
    ShiftLeft,
    ShiftRight,
    ShiftUp,
    ShiftDown,
    ShiftHome,
    ShiftEnd,
    CtrlShiftLeft,
    CtrlShiftRight,
    ShiftEnter,
    F1,
    F2,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// Time advanced; carries total milliseconds since launch started.
    Tick {
        elapsed_ms: u64,
    },
    /// Cursor blink half-period elapsed.
    Blink,
    Key(Key),
    Mouse {
        column: u16,
        row: u16,
        pressed: bool,
    },
    MouseMove {
        column: u16,
        row: u16,
    },
    /// Left button held and moved: extend a selection.
    MouseDrag {
        column: u16,
        row: u16,
    },
    Paste(String),
    Resize {
        width: u16,
        height: u16,
    },
    MouseScroll {
        column: u16,
        row: u16,
        up: bool,
    },
    /// After a frame: how many wrapped lines exist and how many fit. The
    /// renderer measures; the reducer uses it to clamp scrolling exactly.
    ViewportInfo {
        total_lines: usize,
        view_height: usize,
    },
    /// Streamed text for one request. Dropped unless the request is current.
    ChatDelta {
        request_id: u64,
        text: String,
    },
    /// Usage reported mid-stream. Dropped unless the request is current.
    ChatUsage {
        request_id: u64,
        usage: Usage,
    },
    /// Terminal event for one request. Dropped unless the request is current.
    ChatFinished {
        request_id: u64,
        outcome: ChatOutcome,
        usage: Option<Usage>,
        elapsed_ms: u64,
    },
    /// A short status message for the user (copy results, command notes).
    Notice {
        kind: NoticeKind,
        text: String,
    },
    /// Copy the code block at this index of the last rendered frame.
    CopyCode {
        index: usize,
        code: String,
        language: String,
    },
    /// Session list after a refresh.
    SessionsLoaded(Vec<crate::session_store::StoredSession>),
    /// A stored conversation was loaded.
    SessionRestored {
        session: crate::session_store::StoredSession,
        messages: Vec<crate::session_store::StoredMessage>,
    },
    /// The store assigned an ID to the active session.
    SessionAssigned(crate::session_store::StoredSession),
    /// A project tool finished. Dropped unless the request is current.
    ToolFinished {
        request_id: u64,
        /// Boxed: the structured outcome is much larger than other events.
        outcome: Box<ToolOutcome>,
    },
    /// An engine agent event for one run. Dropped unless the run is current.
    Agent {
        request_id: u64,
        event: Box<AgentEvent>,
    },
    /// A folder-picker listing finished. Dropped unless the request is current.
    DirectoryListed {
        request_id: u64,
        path: std::path::PathBuf,
        entries: Vec<(String, bool)>,
        error: Option<String>,
    },
    /// A workspace open finished. Dropped unless the request is current.
    WorkspaceOpened {
        request_id: u64,
        result: Result<crate::project::WorkspaceHandle, String>,
    },
    /// Recent-project references for the home screen.
    RecentLoaded(Vec<RecentProject>),
    /// Durable checkpoints loaded for the recovery prompt.
    RecoveriesLoaded {
        entries: Vec<crate::checkpoint::RecoveryInspection>,
        error: Option<String>,
    },
    /// One checkpoint after inspection or reconciliation.
    RecoveryUpdated(Box<crate::checkpoint::RecoveryInspection>),
    /// A slow operation finished on a worker thread.
    Background(Box<BackgroundResult>),
}

/// A slow operation that ran off the interface thread. The UI thread never
/// waits for the OS clipboard, the credential store or a database vacuum; it
/// applies the answer when it arrives and shows the truthful outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundResult {
    ClipboardRead(Result<String, String>),
    ClipboardWrite {
        label: String,
        shown: usize,
        result: Result<(), String>,
    },
    /// A background credential write finished. `generation` drops a late
    /// answer after a newer credential decision.
    CredentialSaved {
        generation: u64,
        result: Result<(), String>,
    },
    CredentialDeleted {
        generation: u64,
        result: Result<(), String>,
    },
    /// A stored conversation was deleted, including its disk cleanup.
    /// `project_id` pins the workspace it belongs to.
    SessionDeleted {
        project_id: String,
        id: String,
        result: Result<(), String>,
    },
    PreferencesSaved(Result<(), String>),
}

/// The consent prompt shown while a run waits for provider authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPrompt {
    pub request_id: u64,
    pub request: ApprovalRequest,
    pub selected: usize,
    /// First visible detail line when the wrapped content does not fit.
    pub scroll: usize,
    /// Enter and letter shortcuts only act after explicit navigation: a split
    /// paste arriving as a key stream cannot approve sharing by itself.
    pub armed: bool,
}

impl ApprovalPrompt {
    pub fn options(&self) -> [(&'static str, ApprovalDecision); 3] {
        ApprovalDecision::options()
    }

    pub fn selected_decision(&self) -> ApprovalDecision {
        self.options()
            .get(self.selected.min(2))
            .map(|(_, decision)| *decision)
            .unwrap_or(ApprovalDecision::Deny)
    }

    /// Largest useful detail scroll offset for a terminal size.
    pub fn max_scroll(&self, width: u16, height: u16) -> usize {
        let area = ratatui::layout::Rect::new(0, 0, width, height);
        let rows = layout::approval_detail_rows(area, &self.request);
        let inner_width = layout::approval_rect(area, &self.request)
            .width
            .saturating_sub(3) as usize;
        layout::approval_content_lines(&self.request, inner_width)
            .len()
            .saturating_sub(rows)
    }
}

/// The per-patch review of a prepared edit proposal. Nothing is written until
/// the decisions are confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchReviewPrompt {
    pub request_id: u64,
    pub request: PatchReviewRequest,
    /// Present when this is the final, post-verification write approval.
    pub final_request: Option<crate::agent::patch_review::FinalReviewRequest>,
    /// One decision per patch; `None` is still undecided.
    pub decisions: Vec<Option<PatchDecision>>,
    /// The patch the keyboard acts on.
    pub selected: usize,
    /// First visible display row.
    pub scroll: usize,
    /// The shared, clickable action bar.
    pub bar: ActionBar,
    /// Letter shortcuts and row toggles only act after explicit navigation:
    /// a pasted key stream can never approve or reject anything by itself.
    pub armed: bool,
    /// Whether the diff region (rather than the action bar) owns the arrows.
    pub details_focus: bool,
    /// The patch row under the pointer.
    pub hover_patch: Option<usize>,
    /// When the prompt opened (elapsed milliseconds since launch), for the
    /// bounded review allowance display.
    pub opened_ms: u64,
}

/// One line of the patch review surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchDisplayLine {
    /// Index of the patch this line belongs to.
    pub patch: usize,
    pub kind: PatchDisplayKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchDisplayKind {
    Section,
    Hunk,
    Context,
    Added,
    Removed,
    Note,
}

impl PatchReviewPrompt {
    pub fn new(request_id: u64, request: PatchReviewRequest) -> Self {
        let count = request.proposal.patch_count();
        let mut prompt = Self {
            request_id,
            request,
            final_request: None,
            decisions: vec![None; count],
            selected: 0,
            scroll: 0,
            bar: ActionBar::default(),
            armed: false,
            details_focus: true,
            hover_patch: None,
            opened_ms: 0,
        };
        prompt.refresh_bar();
        prompt
    }

    /// The post-verification approval: same diff surface, bound to evidence.
    pub fn final_review(
        request_id: u64,
        request: crate::agent::patch_review::FinalReviewRequest,
    ) -> Self {
        let count = request.proposal.patch_count();
        let mut prompt = Self {
            request_id,
            request: PatchReviewRequest {
                workspace: request.workspace.clone(),
                stage: crate::agent::patch_review::ReviewStage::Final,
                proposal: request.proposal.clone(),
            },
            final_request: Some(request),
            decisions: vec![None; count],
            selected: 0,
            scroll: 0,
            bar: ActionBar::default(),
            armed: false,
            details_focus: true,
            hover_patch: None,
            opened_ms: 0,
        };
        prompt.refresh_bar();
        prompt
    }

    /// How many patches still have no decision.
    pub fn pending_count(&self) -> usize {
        self.decisions
            .iter()
            .filter(|decision| decision.is_none())
            .count()
    }

    /// How many patches would currently be included.
    pub fn included_count(&self) -> usize {
        self.decisions
            .iter()
            .filter(|decision| **decision == Some(PatchDecision::Apply))
            .count()
    }

    /// The buttons this dialog offers. One file stays a two-action flow;
    /// several files get per-file choices plus explicit bulk actions.
    pub fn review_actions(&self) -> Vec<ActionButton> {
        let count = self.patch_count();
        if count > 1 {
            let pending = self.pending_count();
            let included = self.included_count();
            let continue_button = if pending > 0 {
                ActionButton::disabled(
                    ApprovalAction::Continue,
                    format!("{pending} file(s) still pending"),
                )
            } else if included == 0 {
                ActionButton::disabled(
                    ApprovalAction::Continue,
                    String::from("include at least one file"),
                )
            } else {
                ActionButton::enabled(ApprovalAction::Continue)
            };
            return vec![
                ActionButton::enabled(ApprovalAction::IncludeAll),
                ActionButton::enabled(ApprovalAction::ExcludeAll),
                ActionButton::enabled(ApprovalAction::RejectAll),
                continue_button,
            ];
        }
        let approvable = self.can_approve(0);
        let reason =
            String::from("the diff preview is truncated, so this change cannot be verified");
        if self.is_final() {
            vec![
                ActionButton::enabled(ApprovalAction::Discard),
                if approvable {
                    ActionButton::enabled(ApprovalAction::ApplyVerified)
                } else {
                    ActionButton::disabled(ApprovalAction::ApplyVerified, reason)
                },
            ]
        } else {
            vec![
                ActionButton::enabled(ApprovalAction::Reject),
                if approvable {
                    ActionButton::enabled(ApprovalAction::VerifyChange)
                } else {
                    ActionButton::disabled(ApprovalAction::VerifyChange, reason)
                },
            ]
        }
    }

    /// Rebuild the bar after the decisions changed, keeping focus valid.
    pub fn refresh_bar(&mut self) {
        let buttons = self.review_actions();
        self.bar.refresh(buttons);
    }

    /// Include every patch whose preview is complete.
    pub fn include_all(&mut self) {
        for index in 0..self.decisions.len() {
            if self.can_approve(index) {
                self.decisions[index] = Some(PatchDecision::Apply);
            }
        }
    }

    /// Give every patch an explicit exclusion.
    pub fn exclude_all(&mut self) {
        self.decisions.fill(Some(PatchDecision::Reject));
    }

    /// Toggle one patch between included and excluded (no decision counts as
    /// excluded-input: the first toggle includes an eligible patch).
    pub fn toggle_included(&mut self, index: usize) {
        if index >= self.decisions.len() {
            return;
        }
        if self.decisions[index] == Some(PatchDecision::Apply) {
            self.decisions[index] = Some(PatchDecision::Reject);
        } else if self.can_approve(index) {
            self.decisions[index] = Some(PatchDecision::Apply);
        } else {
            self.decisions[index] = Some(PatchDecision::Reject);
        }
    }

    pub fn is_final(&self) -> bool {
        self.final_request.is_some()
    }

    pub fn workspace(&self) -> &str {
        &self.request.workspace
    }

    pub fn proposal(&self) -> &crate::tools::edit::EditProposal {
        match &self.final_request {
            Some(request) => &request.proposal,
            None => &self.request.proposal,
        }
    }

    pub fn proposal_id(&self) -> &str {
        &self.proposal().proposal_id
    }

    pub fn patch_count(&self) -> usize {
        self.decisions.len()
    }

    pub fn decision_label(&self, index: usize) -> &'static str {
        match self.decisions.get(index).copied().flatten() {
            Some(PatchDecision::Apply) => "APPLY",
            Some(PatchDecision::Reject) => "REJECT",
            None => "pending",
        }
    }

    /// Whether every patch has a decision.
    pub fn is_complete(&self) -> bool {
        self.decisions.iter().all(Option::is_some)
    }

    /// Approve every patch whose diff is fully reviewable.
    pub fn approve_all(&mut self) {
        for index in 0..self.decisions.len() {
            if self.can_approve(index) {
                self.decisions[index] = Some(PatchDecision::Apply);
            }
        }
    }

    pub fn reject_all(&mut self) {
        self.decisions.fill(Some(PatchDecision::Reject));
    }

    /// Everything the overlay shows, in order. Pure: the renderer only styles
    /// these lines.
    pub fn display_lines(&self) -> Vec<PatchDisplayLine> {
        let mut lines = Vec::new();
        if let Some(final_request) = &self.final_request {
            let context = &final_request.context;
            let mut note = |text: String| {
                lines.push(PatchDisplayLine {
                    patch: usize::MAX,
                    kind: PatchDisplayKind::Note,
                    text,
                });
            };
            note(context.title());
            for line in &context.stage_lines {
                note(format!("stage · {line}"));
            }
            for line in &context.diagnostic_lines {
                note(format!("diagnostic · {line}"));
            }
            if !context.attempt_lines.is_empty() {
                for line in &context.attempt_lines {
                    note(format!("repair · {line}"));
                }
            } else {
                note(String::from("repair · no repair attempts"));
            }
            for line in &context.warnings {
                note(format!("WARNING · {line}"));
            }
            note(format!(
                "evidence · {} · selection {:?}",
                context.evidence_digest.chars().take(12).collect::<String>(),
                context.verified_selection
            ));
            note(String::new());
        }
        for (index, patch) in self.proposal().patches.iter().enumerate() {
            lines.push(PatchDisplayLine {
                patch: index,
                kind: PatchDisplayKind::Section,
                text: format!(
                    "[{}] {} · {} · +{}/-{} · {} · {}",
                    index + 1,
                    patch.path,
                    patch.kind.label(),
                    patch.added_lines,
                    patch.removed_lines,
                    crate::tools::human_bytes(patch.new_bytes),
                    self.decision_label(index),
                ),
            });
            for line in &patch.diff {
                let kind = match line.kind {
                    DiffLineKind::File => continue,
                    DiffLineKind::Hunk => PatchDisplayKind::Hunk,
                    DiffLineKind::Context => PatchDisplayKind::Context,
                    DiffLineKind::Added => PatchDisplayKind::Added,
                    DiffLineKind::Removed => PatchDisplayKind::Removed,
                    DiffLineKind::Note => PatchDisplayKind::Note,
                };
                lines.push(PatchDisplayLine {
                    patch: index,
                    kind,
                    text: line.text.clone(),
                });
            }
        }
        lines
    }

    /// Display lines wrapped to the terminal: every character of every line is
    /// reachable by scrolling, even on a narrow terminal or for a very long
    /// line. Concatenating the wrapped rows of one logical line reproduces it
    /// exactly; only the layout changes, never the text.
    pub fn wrapped_lines(&self, width: u16) -> Vec<PatchDisplayLine> {
        let content = layout::patch_content_width(width);
        let mut rows = Vec::new();
        for line in self.display_lines() {
            for chunk in crate::tui::text::wrap_cells(&line.text, content) {
                rows.push(PatchDisplayLine {
                    patch: line.patch,
                    kind: line.kind,
                    text: chunk,
                });
            }
        }
        rows
    }

    /// Whether the complete diff of this patch is shown. A truncated preview
    /// cannot be approved: the owner must be able to inspect what is written.
    pub fn can_approve(&self, index: usize) -> bool {
        self.proposal()
            .patches
            .get(index)
            .is_some_and(|patch| !patch.diff_truncated)
    }

    /// Footer rows: one status line plus the wrapped action bar.
    pub fn footer_rows(&self, width: u16) -> u16 {
        1 + crate::tui::actions::row_count(
            &self.bar.buttons,
            layout::patch_content_width(width) as u16,
        )
    }

    /// Visible diff rows for a terminal size (borders and footer excluded).
    pub fn body_rows(&self, width: u16, height: u16) -> usize {
        let inner = layout::patch_rect(ratatui::layout::Rect::new(0, 0, width, height))
            .height
            .saturating_sub(2);
        inner.saturating_sub(self.footer_rows(width)) as usize
    }

    /// Largest useful scroll offset for a terminal size.
    pub fn max_scroll(&self, width: u16, height: u16) -> usize {
        self.wrapped_lines(width)
            .len()
            .saturating_sub(self.body_rows(width, height))
    }

    /// The inner area of the review panel.
    fn inner_rect(width: u16, height: u16) -> ratatui::layout::Rect {
        let rect = layout::patch_rect(ratatui::layout::Rect::new(0, 0, width, height));
        ratatui::layout::Rect {
            x: rect.x + 1,
            y: rect.y + 1,
            width: rect.width.saturating_sub(2),
            height: rect.height.saturating_sub(2),
        }
    }

    fn contains(rect: ratatui::layout::Rect, column: u16, row: u16) -> bool {
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    }

    /// The patch whose wrapped row is at a terminal position in the diff
    /// region, if any.
    pub fn patch_at(&self, width: u16, height: u16, column: u16, row: u16) -> Option<usize> {
        let inner = Self::inner_rect(width, height);
        if !Self::contains(inner, column, row) {
            return None;
        }
        let local = (row - inner.y) as usize;
        if local >= self.body_rows(width, height) {
            return None;
        }
        self.wrapped_lines(width)
            .get(self.scroll + local)
            .map(|line| line.patch)
            .filter(|patch| *patch != usize::MAX)
    }

    /// The action-bar button at a terminal position.
    pub fn action_at(&self, width: u16, height: u16, column: u16, row: u16) -> Option<usize> {
        let inner = Self::inner_rect(width, height);
        let bar_height = crate::tui::actions::row_count(
            &self.bar.buttons,
            layout::patch_content_width(width) as u16,
        );
        let bar = ratatui::layout::Rect {
            x: inner.x,
            y: inner.y + inner.height.saturating_sub(bar_height),
            width: inner.width,
            height: bar_height,
        };
        crate::tui::actions::action_at(&self.bar.buttons, bar, column, row)
    }
}

/// Scrollable read-only output panel for project tool results and project
/// information. It is presentation only: nothing here enters the transcript,
/// model context or conversation history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPanel {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
    /// `None` while the operation is still running or for an informational
    /// panel.
    pub status: Option<ToolStatus>,
    pub running: bool,
}

impl OutputPanel {
    pub fn info(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            scroll: 0,
            status: None,
            running: false,
        }
    }

    pub fn status_label(&self) -> String {
        match (self.running, self.status) {
            (true, _) => String::from("running · local · read-only"),
            (false, Some(status)) => format!("{} · local · read-only", status.label()),
            (false, None) => String::from("local · read-only"),
        }
    }
}

/// What arrived so far for one streamed tool call. Content-free by design:
/// the name once the provider sent it and the accumulated argument bytes -
/// never any argument text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStreamProgress {
    pub index: usize,
    pub name: Option<String>,
    pub argument_bytes: usize,
}

/// Explicit outcome of one model request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatOutcome {
    Completed,
    Cancelled(CancelReason),
    Failed { message: String, kind: FailureKind },
}

/// Coarse failure class, so credential status can be updated without
/// parsing error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Unauthorized,
    Throttled,
    Timeout,
    Network,
    Server,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    Escape,
    CtrlC,
    Superseded,
}

/// Severity of a transient interface notification. It is presentation only:
/// notices never enter the transcript, model context or storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Success,
    Info,
    Warning,
    Error,
}

impl NoticeKind {
    /// Ordinary confirmations expire; actionable problems stay.
    pub fn expires(self) -> bool {
        matches!(self, NoticeKind::Success | NoticeKind::Info)
    }

    pub fn label(self) -> &'static str {
        match self {
            NoticeKind::Success => "success",
            NoticeKind::Info => "info",
            NoticeKind::Warning => "warning",
            NoticeKind::Error => "error",
        }
    }
}

/// How long an ordinary confirmation stays on screen.
pub const NOTICE_TTL_MS: u64 = 3_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
    /// Auto-dismiss deadline in milliseconds since launch; `None` stays until
    /// the user dismisses it.
    pub expires_at: Option<u64>,
}

impl Notice {
    pub fn new(kind: NoticeKind, text: impl Into<String>, now_ms: u64) -> Self {
        Self {
            kind,
            text: text.into(),
            expires_at: kind.expires().then(|| now_ms + NOTICE_TTL_MS),
        }
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at.is_some_and(|at| now_ms >= at)
    }
}

impl CancelReason {
    pub fn label(self) -> &'static str {
        match self {
            CancelReason::Escape => "escape",
            CancelReason::CtrlC => "ctrl-c",
            CancelReason::Superseded => "superseded",
        }
    }
}

/// Lifecycle of the current request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPhase {
    Idle,
    Connecting {
        request_id: u64,
    },
    Waiting {
        request_id: u64,
        started_ms: u64,
    },
    Generating {
        request_id: u64,
        started_ms: u64,
    },
    Completed {
        request_id: u64,
        elapsed_ms: u64,
    },
    Cancelled {
        request_id: u64,
        reason: CancelReason,
    },
    Failed {
        request_id: u64,
        message: String,
    },
}

impl ChatPhase {
    pub fn request_id(&self) -> Option<u64> {
        match self {
            ChatPhase::Idle => None,
            ChatPhase::Connecting { request_id }
            | ChatPhase::Waiting { request_id, .. }
            | ChatPhase::Generating { request_id, .. }
            | ChatPhase::Completed { request_id, .. }
            | ChatPhase::Cancelled { request_id, .. }
            | ChatPhase::Failed { request_id, .. } => Some(*request_id),
        }
    }

    /// A request is in flight and may still produce events.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            ChatPhase::Connecting { .. } | ChatPhase::Waiting { .. } | ChatPhase::Generating { .. }
        )
    }

    pub fn started_ms(&self) -> Option<u64> {
        match self {
            ChatPhase::Waiting { started_ms, .. } | ChatPhase::Generating { started_ms, .. } => {
                Some(*started_ms)
            }
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ChatPhase::Idle => "idle",
            ChatPhase::Connecting { .. } => "connecting",
            ChatPhase::Waiting { .. } => "waiting for response",
            ChatPhase::Generating { .. } => "generating",
            ChatPhase::Completed { .. } => "completed",
            ChatPhase::Cancelled { .. } => "cancelled",
            ChatPhase::Failed { .. } => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatRole {
    User,
    Assistant,
    /// Engine activity for one agent run: compact operation lines. Never a
    /// model message and never persisted.
    Activity,
}

impl ChatRole {
    pub fn label(self) -> &'static str {
        match self {
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Activity => "activity",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptEntry {
    pub role: ChatRole,
    pub text: String,
    pub cancelled: bool,
    /// The request or agent run that produced this entry. Cancellation and
    /// persistence only ever touch entries they own; `None` is user input or
    /// restored history.
    pub request_id: Option<u64>,
    /// Stable identity for the render cache, unique for the process lifetime.
    /// Entries are never reordered into a different identity: the cache can
    /// key on it without hashing the message content every frame. The text of
    /// an entry only grows (streaming) or is replaced by a longer final text,
    /// so the cached key also includes the text length.
    pub id: u64,
}

fn next_transcript_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl TranscriptEntry {
    pub fn new(role: ChatRole, text: &str) -> Self {
        Self {
            role,
            text: text.to_string(),
            cancelled: false,
            request_id: None,
            id: next_transcript_id(),
        }
    }

    /// An entry owned by one request generation.
    pub fn owned(role: ChatRole, text: &str, request_id: u64) -> Self {
        Self {
            request_id: Some(request_id),
            ..Self::new(role, text)
        }
    }

    pub fn owned_by(&self, request_id: u64) -> bool {
        self.request_id == Some(request_id)
    }
}

/// The owner's answer to one verification execution prompt.
pub use crate::verification::VerificationDecision as VerificationChoice;

/// One pending execution approval for a verification stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationPrompt {
    pub request_id: u64,
    pub approval: VerificationApproval,
    /// The shared action bar: buttons, keyboard focus and hover.
    pub bar: ActionBar,
    /// Letter shortcuts only act after explicit navigation, never from a
    /// pasted key stream.
    pub armed: bool,
    pub scroll: usize,
}

/// The separate, informed decision to run agent-generated code without
/// filesystem/network confinement. Defaults to refusing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationPrompt {
    pub request_id: u64,
    pub request: crate::verification::UnconfinedOptIn,
    pub bar: ActionBar,
    pub armed: bool,
    pub scroll: usize,
}

impl IsolationPrompt {
    /// The safe option is first: Enter never opts in by accident.
    pub const OPTIONS: [(&'static str, bool); 2] = [
        (
            "Do not run (stay confined; verification is unsupported)",
            false,
        ),
        ("Run unconfined anyway (trusted project only)", true),
    ];

    pub fn new(request_id: u64, request: crate::verification::UnconfinedOptIn) -> Self {
        Self {
            request_id,
            request,
            bar: ActionBar::new(vec![
                ActionButton::enabled(ApprovalAction::Deny),
                ActionButton::enabled(ApprovalAction::AllowOnce),
            ]),
            armed: false,
            scroll: 0,
        }
    }

    pub fn selected_choice(&self) -> bool {
        self.bar.focused_action() == Some(ApprovalAction::AllowOnce)
    }

    pub fn display_lines(&self) -> Vec<String> {
        self.request.describe()
    }
}

/// The owner-facing recovery prompt for this workspace's interrupted tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPrompt {
    pub entries: Vec<crate::checkpoint::RecoveryInspection>,
    pub selected: usize,
    /// Full details for the selected entry (Inspect).
    pub details: bool,
    pub scroll: usize,
    pub bar: ActionBar,
    /// Enter and letter shortcuts act only after explicit navigation, so a
    /// pasted key stream cannot reconcile anything by itself.
    pub armed: bool,
    /// A reconcile request is in flight.
    pub busy: bool,
}

impl RecoveryPrompt {
    pub fn new(entries: Vec<crate::checkpoint::RecoveryInspection>) -> Self {
        let mut prompt = Self {
            entries,
            selected: 0,
            details: false,
            scroll: 0,
            bar: ActionBar::default(),
            armed: false,
            busy: false,
        };
        prompt.refresh_bar();
        prompt
    }

    pub fn selected_entry(&self) -> Option<&crate::checkpoint::RecoveryInspection> {
        self.entries.get(self.selected)
    }

    pub fn refresh_bar(&mut self) {
        let buttons = match self.selected_entry() {
            None => vec![ActionButton::disabled(
                ApprovalAction::Inspect,
                "nothing selected",
            )],
            Some(entry) => vec![
                ActionButton::enabled(ApprovalAction::Inspect),
                if self.busy {
                    ActionButton::disabled(ApprovalAction::Resume, "reconciling")
                } else if entry.can_resume() {
                    ActionButton::enabled(ApprovalAction::Resume)
                } else {
                    ActionButton::disabled(
                        ApprovalAction::Resume,
                        "nothing to resume - re-run the request",
                    )
                },
                ActionButton::enabled(ApprovalAction::Dismiss),
            ],
        };
        self.bar.refresh(buttons);
    }
}

/// The shared action for a verification decision.
fn verification_action(choice: VerificationChoice) -> ApprovalAction {
    match choice {
        VerificationChoice::AllowOnce => ApprovalAction::AllowOnce,
        VerificationChoice::AllowSession => ApprovalAction::AllowSession,
        VerificationChoice::Skip => ApprovalAction::Skip,
        VerificationChoice::Deny => ApprovalAction::Deny,
    }
}

fn verification_choice(action: ApprovalAction) -> Option<VerificationChoice> {
    match action {
        ApprovalAction::AllowOnce => Some(VerificationChoice::AllowOnce),
        ApprovalAction::AllowSession => Some(VerificationChoice::AllowSession),
        ApprovalAction::Skip => Some(VerificationChoice::Skip),
        ApprovalAction::Deny => Some(VerificationChoice::Deny),
        _ => None,
    }
}

impl VerificationPrompt {
    /// The safe decline is first: Enter never allows execution by accident.
    pub const OPTIONS: [(&'static str, VerificationChoice); 4] = [
        ("Deny", VerificationChoice::Deny),
        ("Allow once", VerificationChoice::AllowOnce),
        ("Allow for session", VerificationChoice::AllowSession),
        ("Skip verification", VerificationChoice::Skip),
    ];

    pub fn new(request_id: u64, approval: VerificationApproval) -> Self {
        Self {
            request_id,
            approval,
            bar: ActionBar::new(
                Self::OPTIONS
                    .iter()
                    .map(|(_, choice)| ActionButton::enabled(verification_action(*choice)))
                    .collect(),
            ),
            armed: false,
            scroll: 0,
        }
    }

    pub fn selected_choice(&self) -> VerificationChoice {
        self.bar
            .focused_action()
            .and_then(verification_choice)
            .unwrap_or(VerificationChoice::Deny)
    }

    /// Everything the overlay shows. Already owner-facing and secret-free:
    /// the approval binds only names, digests and counts.
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines = self.approval.describe();
        lines.push(String::new());
        lines.push(format!(
            "{} patch(es) selected; the program runs in a disposable copy and nothing",
            self.approval.selected.len()
        ));
        lines.push(String::from(
            "is written to your project until you separately approve the final diff.",
        ));
        if !self.approval.isolation.requires_filesystem_isolation() {
            lines.push(String::from(
                "WARNING: no filesystem confinement was requested for this execution;",
            ));
            lines.push(String::from(
                "only verify a project you trust, and only with a trusted toolchain.",
            ));
        }
        if !self.approval.isolation_capabilities.network.is_available()
            && self.approval.isolation.requires_network_isolation()
        {
            lines.push(String::from(
                "Network isolation is not enforceable on this host; the run will be refused.",
            ));
        }
        lines
    }
}

/// What a background tool operation is for. Results are routed by this
/// purpose, never by guessing from the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolPurpose {
    /// The `/files`, `/read` and `/search-code` output panel.
    Panel,
    /// One directory listing for the project explorer.
    Explorer { path: String },
    /// A bounded file preview.
    Preview,
}

/// I/O the event loop must perform outside the reducer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Quit,
    /// Store the credential and return to the welcome screen. The key is a
    /// redacted wrapper; it never prints through `Debug`.
    Connect {
        key: Secret,
        save: bool,
    },
    /// Hand a conversation to the worker. The worker owns the network call.
    SendChat {
        request_id: u64,
        messages: Vec<crate::chat::Message>,
    },
    /// Ask the worker to stop consuming the current request.
    CancelRequest {
        request_id: u64,
    },
    /// Forget the locally stored credential.
    Logout,
    /// Read the system clipboard; the loop feeds the result back as a Paste
    /// or a Notice event.
    ClipboardRead,
    /// Copy exact text; the loop reports success or failure as a Notice.
    ClipboardWrite {
        text: String,
        label: String,
    },
    /// Reload the session list for this project (optionally filtered).
    RefreshSessions {
        query: String,
    },
    /// Restore a stored conversation into the workspace.
    OpenSession {
        id: String,
    },
    /// Persist a finished turn. `session_id` is created first when absent.
    AppendHistory {
        session_id: Option<String>,
        title: Option<String>,
        turn: u32,
        role: &'static str,
        content: String,
        state: crate::session_store::MessageState,
        usage_json: Option<String>,
    },
    RenameSession {
        id: String,
        title: String,
    },
    DeleteSession {
        id: String,
    },
    /// Count sessions saved before project identity existed.
    ListLegacy {
        name: String,
    },
    /// Move legacy sessions (ID prefix) into the current project.
    AdoptLegacy {
        prefix: String,
        project_id: String,
    },
    /// Switch where conversation history is stored.
    SetHistoryMode(crate::session_store::HistoryMode),
    /// Explicitly save the in-memory conversation to local history. Only
    /// produced by `/history save`, never automatically.
    SaveConversation {
        title: String,
        messages: Vec<SaveMessage>,
    },
    /// Turn animation on or off.
    SetReducedMotion(bool),
    /// Write the current preferences to the user's config directory.
    SavePreferences,
    /// Execute a read-only project tool off the interface thread.
    RunTool {
        request_id: u64,
        request: ToolRequest,
        purpose: ToolPurpose,
    },
    /// Ask the worker to stop the active project tool.
    CancelTool {
        request_id: u64,
    },
    /// Start one model-driven read-only agent run off the interface thread.
    StartAgent {
        request_id: u64,
        question: String,
        history: Vec<crate::chat::Message>,
    },
    /// Answer the pending provider-consent prompt.
    ResolveApproval {
        request_id: u64,
        decision: ApprovalDecision,
    },
    /// Answer the pending patch review with decisions bound to its proposal.
    ResolvePatchReview {
        request_id: u64,
        answer: PatchReviewAnswer,
    },
    /// Answer the final write approval, bound to the reviewed bytes and
    /// evidence.
    ResolveFinalReview {
        request_id: u64,
        answer: crate::agent::patch_review::FinalReviewAnswer,
    },
    /// Answer the separate unconfined-execution opt-in.
    ResolveIsolation {
        request_id: u64,
        allow: bool,
    },
    /// Answer the pending verification execution prompt.
    ResolveVerification {
        request_id: u64,
        decision: VerificationChoice,
    },
    /// Enumerate one directory for the folder picker (user-directed, not
    /// model-authorized inspection).
    ListDirectory {
        request_id: u64,
        path: std::path::PathBuf,
    },
    /// Validate and open a workspace without mutating process-wide state.
    OpenWorkspace {
        request_id: u64,
        path: std::path::PathBuf,
    },
    /// Reload recent-project references from the existing project registry.
    LoadRecentProjects,
    /// Forget a recent-project reference (never deletes anything on disk).
    RemoveRecentProject {
        id: String,
    },
    /// Record the current workspace in the project registry.
    RegisterProject {
        id: String,
        name: String,
        root: String,
    },
    /// Read the durable checkpoints of this workspace.
    DiscoverRecoveries {
        workspace_id: String,
        workspace_root: std::path::PathBuf,
    },
    /// Establish the truth of one interrupted write and record it. Never
    /// writes to the workspace.
    ReconcileRecovery {
        run_id: String,
        workspace_root: std::path::PathBuf,
    },
}

/// Focusable controls on the authentication screen, in tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFocus {
    Field,
    SaveToggle,
    Connect,
    Back,
}

impl AuthFocus {
    pub const ORDER: [AuthFocus; 4] = [
        AuthFocus::Field,
        AuthFocus::SaveToggle,
        AuthFocus::Connect,
        AuthFocus::Back,
    ];

    pub fn next(self) -> Self {
        let index = Self::ORDER
            .iter()
            .position(|focus| *focus == self)
            .unwrap_or(0);
        Self::ORDER[(index + 1) % Self::ORDER.len()]
    }

    pub fn previous(self) -> Self {
        let index = Self::ORDER
            .iter()
            .position(|focus| *focus == self)
            .unwrap_or(0);
        Self::ORDER[(index + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }
}

/// Two-step confirmation before a stored credential is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStage {
    Editing,
    ConfirmReplace,
}

/// Connection state shown in headers. Never claims more than is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionView {
    pub has_credential: bool,
    pub label: String,
}

impl ConnectionView {
    pub fn offline() -> Self {
        Self {
            has_credential: false,
            label: String::from("offline"),
        }
    }

    pub fn stored() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: stored (unverified)"),
        }
    }

    pub fn verified() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: verified"),
        }
    }

    pub fn rejected() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: credential rejected"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    pub screen: Screen,
    pub should_quit: bool,
    pub elapsed_ms: u64,
    pub blink_elapsed_ms: u64,
    pub blink_on: bool,
    pub reduced_motion: bool,
    pub selected: usize,
    pub hover: Option<usize>,
    pub width: u16,
    pub height: u16,
    pub notice: Option<Notice>,
    pub offline_report: Option<String>,
    pub offline_details: bool,
    pub auth_input: MaskedInput,
    pub auth_focus: AuthFocus,
    pub auth_stage: AuthStage,
    pub auth_hover: Option<AuthFocus>,
    pub auth_save: bool,
    pub auth_error: Option<String>,
    pub auth_notice: Option<String>,
    pub auth_existing: bool,
    pub connection: ConnectionView,
    /// Human-readable credential store name for the auth screen.
    pub credential_store_label: String,

    // ---- Chat workspace ----
    /// Stable identifier for this process session (no content persisted).
    pub session_id: String,
    /// Monotonic request identity; stale events are dropped by this ID.
    pub next_request_id: u64,
    /// Monotonic turn identity within the session.
    pub turn_id: u64,
    pub chat_phase: ChatPhase,
    pub transcript: Vec<TranscriptEntry>,
    pub composer: TextBuffer,
    /// Auto-scroll to the newest line unless the user scrolled away.
    pub follow_tail: bool,
    /// Absolute scroll offset in wrapped lines from the top.
    pub scroll_top: usize,
    /// Largest useful offset, measured by the renderer for the last frame.
    pub max_scroll: usize,
    pub last_usage: Option<Usage>,
    pub last_model: Option<String>,
    pub palette_open: bool,
    pub palette_query: TextBuffer,
    pub palette_selected: usize,
    pub slash_selected: usize,
    /// Escape closed the suggestion popup; typing reopens it.
    pub suggestions_dismissed: bool,
    /// Last click (ms, column, row) for double-click detection.
    pub last_click: Option<(u64, u16, u16)>,
    pub project: String,
    /// Stable workspace identity (normalized root digest), not just a name.
    pub project_id: String,
    /// Normalized workspace root, for display and the project registry.
    pub project_root: String,
    pub branch: Option<String>,
    /// Where the offline screen returns to.
    pub offline_return: Screen,
    /// Where the auth screen returns to.
    pub auth_return: Screen,

    // ---- Session history ----
    pub history_mode: crate::session_store::HistoryMode,
    /// The open conversation is intentionally not being written: it began in
    /// session-only mode and has not been saved with explicit permission.
    pub history_hold: bool,
    /// Local history database used when switching storage back to disk.
    /// Injected by the launcher; `None` in contexts without a durable store.
    pub history_db_path: Option<std::path::PathBuf>,
    pub sessions: Vec<crate::session_store::StoredSession>,
    pub sidebar_open: bool,
    pub sidebar_selected: usize,
    pub sidebar_scroll: usize,
    pub sidebar_search: TextBuffer,
    pub sidebar_hover: Option<usize>,
    pub sidebar_mode: SidebarMode,
    /// Session being renamed, fixed when rename mode opens so editing the
    /// title cannot change which session is renamed.
    pub sidebar_rename_id: Option<String>,
    /// Conversation a pending delete confirmation is bound to, fixed when the
    /// confirmation opens so a selection change cannot redirect the delete.
    pub sidebar_delete: Option<DeleteTarget>,
    /// Keyboard focus: the sidebar captures keys while it is open unless the
    /// user clicked back into the composer.
    pub composer_focused: bool,
    /// Deliberate multiline draft mode: Enter adds a line, Ctrl+S (or
    /// Alt+Enter) sends. On by default on Windows; Ctrl+E toggles it. A split
    /// paste can never submit the first line while it is on.
    pub multiline_draft: bool,
    /// Pointer is over the visible Send button.
    pub send_hover: bool,
    /// Launch-relative time the in-flight provider request started.
    pub request_started_ms: Option<u64>,
    /// Measured duration of the last request that failed or was cancelled, so
    /// the elapsed time is reconciled instead of silently disappearing.
    pub last_request_elapsed_ms: Option<u64>,
    /// Latest engine progress report for the active run.
    pub agent_progress: Option<crate::agent::ProgressUpdate>,
    /// Launch-relative time of the last engine event or streamed delta, for
    /// the delay notice.
    pub agent_last_event_ms: u64,
    /// The tool call currently executing, as the engine labelled it.
    pub agent_tool_label: Option<String>,
    /// Streamed tool-call fragment progress: content-free (name and bytes).
    pub agent_tool_stream: Option<ToolStreamProgress>,
    /// Measured firsts of the active run, launch-relative.
    pub agent_first_event_ms: Option<u64>,
    pub agent_first_text_ms: Option<u64>,
    /// Measured time from the first worker event of a frame to the frame
    /// being drawn.
    pub agent_render_latency_ms: Option<u64>,
    /// A repair announcement that belongs after the failed tool's result
    /// line, so the activity log stays chronological.
    pub pending_repair: Option<String>,
    pub active_session: Option<crate::session_store::StoredSession>,
    /// Draft text set aside when switching conversations.
    pub parked_draft: Option<String>,
    /// Incremented whenever the conversation identity changes (session
    /// switch, /new, /clear). The render cache resets on a change.
    pub conversation_generation: u64,
    /// Latest background credential decision. A slower earlier write is
    /// skipped and its answer dropped, so it can never overwrite a newer key.
    pub auth_generation: u64,
    /// Conversations whose deletion is running in the background; a second
    /// delete of the same id is refused until the first answers.
    pub pending_deletes: Vec<String>,

    // ---- Preferences overlay ----
    pub preferences_open: bool,
    pub preferences_selected: usize,
    pub preferences_hover: Option<usize>,

    // ---- Conversation lifecycle ----
    /// Viewport of each stored conversation, saved when switching away so a
    /// switch never inherits another conversation's offset.
    pub saved_viewports: std::collections::HashMap<String, (usize, bool)>,
    /// Keyboard focus on the temporary New chat entry in the sidebar.
    pub sidebar_new_selected: bool,

    // ---- Project tools ----
    /// Canonical project directory used by the authorized filesystem scope.
    pub project_dir: std::path::PathBuf,
    /// How the workspace root was discovered; `None` when tools are blocked.
    pub project_kind: Option<ProjectKind>,
    /// Why project tools are unavailable, when they are.
    pub project_blocked: Option<String>,
    /// Explicit authorization for this session. Starts untrusted.
    pub project_access: ProjectAccess,
    /// Monotonic identity of the active tool operation.
    pub tool_active: Option<u64>,
    /// Scrollable output of the last tool or project information.
    pub tool_output: Option<OutputPanel>,

    // ---- Workspace home and navigation ----
    pub home_hover: Option<usize>,
    /// Folder picker, when open.
    pub picker: Option<PickerState>,
    /// Where the picker returns when cancelled.
    pub picker_return: Screen,
    /// Recent-project list, when open.
    pub recent: Option<RecentState>,
    pub account_selected: usize,
    pub account_hover: Option<usize>,
    pub account_return: Screen,
    pub sidebar_view: SidebarView,
    pub explorer: ExplorerState,
    /// A workspace open is in flight; late results from other requests are
    /// dropped by this identity.
    pub pending_workspace: Option<u64>,
    /// Where the next interactive launch starts.
    pub startup: crate::tui::preferences::StartupPreference,

    // ---- Agent ----
    /// Consent to send selected project content to the configured provider.
    pub provider_consent: ProviderConsent,
    /// Request identity of the active agent run.
    pub agent_active: Option<u64>,
    /// Conversation generation the active run belongs to. A run detached by a
    /// conversation switch can never deliver events into the new one.
    pub agent_generation: u64,
    /// The current answer entry is open and can receive deltas.
    pub agent_answer_open: bool,
    /// Pending provider-consent prompt.
    pub approval: Option<ApprovalPrompt>,
    /// Pending per-patch review of an edit proposal.
    pub patch_review: Option<PatchReviewPrompt>,
    /// Pending execution approval for a verification stage.
    pub verification: Option<VerificationPrompt>,
    /// Pending separate opt-in for unconfined execution.
    pub isolation: Option<IsolationPrompt>,
    /// Pending recovery prompt for interrupted tasks.
    pub recovery: Option<RecoveryPrompt>,
    /// The last verification result, for display.
    pub last_verification: Option<VerificationReport>,
    /// Evidence references from the last completed agent run, in order.
    pub last_agent_evidence: Vec<String>,
    /// Last reported engine state of the active run, for the status line.
    pub agent_state: Option<crate::agent::AgentState>,
    /// Launch-relative time the active run started.
    pub agent_started_ms: Option<u64>,
    /// Cumulative provider usage of the active or last run.
    pub agent_usage: crate::provider::UsageAccumulator,
    /// Summary of the last finished run, for `/evidence`.
    pub last_agent_run: Option<LastAgentRun>,
    /// What the last run's task actually achieved, distinct from its lifecycle.
    pub last_task_outcome: Option<crate::agent::TaskOutcome>,
}

/// The conversation a pending delete confirmation is bound to. Fixed when
/// the confirmation opens: a later selection change, refresh or late event
/// must never redirect the deletion to another conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteTarget {
    pub id: String,
    pub title: String,
}

/// One transcript entry offered for explicit saving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveMessage {
    pub turn: u32,
    pub role: &'static str,
    pub content: String,
    pub state: crate::session_store::MessageState,
}

/// What the last agent run did, without its raw output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastAgentRun {
    pub stop: AgentStopReason,
    pub observations: Vec<String>,
    pub requests: usize,
    pub tool_calls: usize,
    pub total_ms: u64,
    pub usage: crate::provider::UsageAccumulator,
}

/// What the sidebar is doing with keyboard input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMode {
    Browse,
    Search,
    Rename,
    ConfirmDelete,
}

/// Primary views of the workspace sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarView {
    Chats,
    Files,
}

impl SidebarView {
    pub fn label(self) -> &'static str {
        match self {
            SidebarView::Chats => "Chats",
            SidebarView::Files => "Files",
        }
    }
}

/// One entry of a folder-picker listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerEntry {
    pub name: String,
    pub path: std::path::PathBuf,
    pub kind: PickerEntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerEntryKind {
    Parent,
    Directory,
    Drive,
    /// "Use this folder" action.
    Action,
}

/// Folder picker: one lazily enumerated directory at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerState {
    pub current: std::path::PathBuf,
    pub path_input: TextBuffer,
    pub editing_path: bool,
    pub entries: Vec<PickerEntry>,
    pub selected: usize,
    pub scroll: usize,
    pub hover: Option<usize>,
    pub error: Option<String>,
    pub loading: bool,
    /// Identity of the latest directory request; older replies are dropped.
    pub request_id: u64,
    pub drives: Vec<std::path::PathBuf>,
}

impl PickerState {
    pub fn new(current: std::path::PathBuf) -> Self {
        let drives = if cfg!(windows) {
            (b'A'..=b'Z')
                .map(|letter| format!("{}:\\", letter as char))
                .map(std::path::PathBuf::from)
                .filter(|path| path.exists())
                .collect()
        } else {
            Vec::new()
        };
        Self {
            path_input: TextBuffer::with_text(&current.to_string_lossy()),
            current,
            editing_path: false,
            entries: Vec::new(),
            selected: 0,
            scroll: 0,
            hover: None,
            error: None,
            loading: false,
            request_id: 0,
            drives,
        }
    }

    pub fn visible_rows(&self) -> usize {
        self.entries.len()
    }

    pub fn selected_entry(&self) -> Option<&PickerEntry> {
        self.entries.get(self.selected)
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(len)) as usize;
    }

    /// Wheel-style movement: clamps at both ends instead of wrapping.
    pub fn scroll_selection(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let last = self.entries.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }

    pub fn clamp_scroll(&mut self, rows: usize) {
        let rows = rows.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + rows {
            self.scroll = self.selected + 1 - rows;
        }
        self.scroll = self.scroll.min(self.entries.len().saturating_sub(rows));
    }
}

/// One recent workspace, derived from the existing project registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    pub id: String,
    pub name: String,
    pub root: String,
    pub last_seen: i64,
    pub available: bool,
    pub latest_chat: Option<String>,
}

/// Selectable recent-projects list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecentState {
    pub entries: Vec<RecentProject>,
    pub selected: usize,
    pub scroll: usize,
    pub loading: bool,
}

impl RecentState {
    pub fn loading() -> Self {
        Self {
            loading: true,
            ..Self::default()
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(len)) as usize;
    }
}

/// One row of the expanded project tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
}

/// Lazy project tree plus bounded file preview state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplorerState {
    /// Expanded workspace-relative directories.
    pub expanded: std::collections::BTreeSet<String>,
    /// Loaded listings by workspace-relative directory (`.` is the root).
    pub listings: std::collections::HashMap<String, Vec<ExplorerEntry>>,
    pub selected: usize,
    pub scroll: usize,
    pub hover: Option<usize>,
    /// The listing request in flight: (request id, directory).
    pub pending: Option<(u64, String)>,
    /// The preview read in flight.
    pub preview_pending: Option<u64>,
    pub error: Option<String>,
}

impl ExplorerState {
    /// Forget everything: used on workspace switch and conversation reset.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// Flatten the tree depth-first in display order.
pub fn explorer_rows(explorer: &ExplorerState) -> Vec<ExplorerRow> {
    fn walk(explorer: &ExplorerState, dir: &str, depth: usize, rows: &mut Vec<ExplorerRow>) {
        let Some(entries) = explorer.listings.get(dir) else {
            return;
        };
        for entry in entries {
            let expanded = explorer.expanded.contains(&entry.path);
            rows.push(ExplorerRow {
                path: entry.path.clone(),
                name: entry.name.clone(),
                depth,
                is_dir: entry.is_dir,
                expanded,
            });
            if entry.is_dir && expanded {
                walk(explorer, &entry.path, depth + 1, rows);
            }
        }
    }
    let mut rows = Vec::new();
    walk(explorer, ".", 0, &mut rows);
    rows
}

impl AppState {
    pub fn new(reduced_motion: bool, width: u16, height: u16) -> Self {
        Self {
            // Reduced motion skips the reveal entirely.
            screen: if reduced_motion {
                Screen::Home
            } else {
                Screen::Launch
            },
            should_quit: false,
            elapsed_ms: 0,
            blink_elapsed_ms: 0,
            blink_on: true,
            reduced_motion,
            selected: 0,
            hover: None,
            width,
            height,
            notice: None,
            offline_report: None,
            offline_details: false,
            auth_input: MaskedInput::new(),
            auth_focus: AuthFocus::Field,
            auth_stage: AuthStage::Editing,
            auth_hover: None,
            auth_save: true,
            auth_error: None,
            auth_notice: None,
            auth_existing: false,
            connection: ConnectionView::offline(),
            credential_store_label: String::from("OS credential store"),
            session_id: new_session_id(),
            next_request_id: 1,
            turn_id: 1,
            chat_phase: ChatPhase::Idle,
            transcript: Vec::new(),
            composer: TextBuffer::new(),
            follow_tail: true,
            scroll_top: 0,
            max_scroll: 0,
            last_usage: None,
            last_model: None,
            palette_open: false,
            palette_query: TextBuffer::new(),
            palette_selected: 0,
            slash_selected: 0,
            suggestions_dismissed: false,
            last_click: None,
            project: std::env::current_dir()
                .ok()
                .and_then(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| String::from(".")),
            project_id: String::from("p-local"),
            project_root: String::new(),
            branch: None,
            offline_return: Screen::Home,
            auth_return: Screen::Home,
            history_mode: crate::session_store::HistoryMode::from_env(),
            history_hold: false,
            history_db_path: None,
            sessions: Vec::new(),
            sidebar_open: false,
            sidebar_selected: 0,
            sidebar_scroll: 0,
            sidebar_search: TextBuffer::new(),
            sidebar_hover: None,
            sidebar_mode: SidebarMode::Browse,
            sidebar_rename_id: None,
            sidebar_delete: None,
            composer_focused: true,
            multiline_draft: false,
            send_hover: false,
            request_started_ms: None,
            last_request_elapsed_ms: None,
            agent_progress: None,
            agent_last_event_ms: 0,
            agent_tool_label: None,
            agent_tool_stream: None,
            agent_first_event_ms: None,
            agent_first_text_ms: None,
            agent_render_latency_ms: None,
            pending_repair: None,
            active_session: None,
            parked_draft: None,
            conversation_generation: 0,
            auth_generation: 0,
            pending_deletes: Vec::new(),
            preferences_open: false,
            preferences_selected: 0,
            preferences_hover: None,
            saved_viewports: std::collections::HashMap::new(),
            sidebar_new_selected: false,
            project_dir: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
            project_kind: None,
            project_blocked: None,
            project_access: ProjectAccess::Untrusted,
            tool_active: None,
            tool_output: None,
            home_hover: None,
            picker: None,
            picker_return: Screen::Home,
            recent: None,
            account_selected: 0,
            account_hover: None,
            account_return: Screen::Home,
            sidebar_view: SidebarView::Chats,
            explorer: ExplorerState::default(),
            pending_workspace: None,
            startup: crate::tui::preferences::StartupPreference::Home,
            provider_consent: ProviderConsent::new(),
            agent_active: None,
            agent_generation: 0,
            agent_answer_open: false,
            approval: None,
            patch_review: None,
            verification: None,
            isolation: None,
            recovery: None,
            last_verification: None,
            last_agent_evidence: Vec::new(),
            agent_state: None,
            agent_started_ms: None,
            agent_usage: crate::provider::UsageAccumulator::default(),
            last_agent_run: None,
            last_task_outcome: None,
        }
    }

    /// Show a notification. Presentation only: never a transcript entry.
    pub fn notify(&mut self, kind: NoticeKind, text: impl Into<String>) {
        self.notice = Some(Notice::new(kind, text, self.elapsed_ms));
    }

    /// Apply the platform's safe composition default once at startup.
    ///
    /// Windows terminals deliver Win+V style pastes as a character and Enter
    /// key stream, so Enter must not send there by default. Ctrl+E still
    /// toggles the single-line binding, and an explicit send (Ctrl+S,
    /// Ctrl+Enter, Alt+Enter or the Send button) always works.
    pub fn apply_terminal_defaults(&mut self) {
        self.multiline_draft = cfg!(windows);
    }

    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.text.as_str())
    }

    /// A notice with a deadline still needs ticks so it can expire.
    pub fn notice_pending(&self) -> bool {
        self.notice
            .as_ref()
            .is_some_and(|notice| notice.expires_at.is_some())
    }

    /// The sidebar is docked on wide terminals and an overlay on narrow ones.
    pub fn sidebar_docked(&self) -> bool {
        self.width >= 100
    }

    /// Whether conversation text may be written right now. Local history
    /// must also be released: a transcript carried over from session-only
    /// mode stays in memory until the owner explicitly saves it.
    pub fn history_writes_enabled(&self) -> bool {
        self.history_mode == crate::session_store::HistoryMode::Local && !self.history_hold
    }

    /// One geometry for rendering and hit-testing.
    pub fn workspace_rects(&self) -> layout::WorkspaceRects {
        layout::workspace(
            self.width,
            self.height,
            self.sidebar_open,
            self.sidebar_docked(),
            self.composer_layout().visible_rows as u16,
        )
    }

    /// The one visual layout of the composer for the current terminal size.
    /// Rendering, the cursor, scrolling and mouse hit-testing all read it.
    pub fn composer_layout(&self) -> crate::tui::text::ComposerLayout {
        let probe = layout::workspace(
            self.width,
            self.height,
            self.sidebar_open,
            self.sidebar_docked(),
            1,
        );
        let inner_width = probe.composer.width.saturating_sub(2);
        self.composer
            .visual_layout(inner_width, layout::composer_visible_rows(self.height))
    }

    /// Whether the empty-state home composition is showing.
    pub fn at_home(&self) -> bool {
        self.transcript.is_empty() && self.composer.is_empty()
    }

    /// The visible Send button: the right end of the composer's bottom border.
    /// Rendering and hit-testing both use this one rectangle.
    pub fn send_button_rect(&self) -> ratatui::layout::Rect {
        let composer = self.composer_rect();
        let width = SEND_BUTTON_WIDTH.min(composer.width.saturating_sub(2));
        ratatui::layout::Rect::new(
            composer.x + composer.width.saturating_sub(1 + width),
            composer.y + composer.height.saturating_sub(1),
            width,
            1,
        )
    }

    /// The composer rectangle in the current state: part of the home
    /// composition when empty, docked at the bottom otherwise.
    pub fn composer_rect(&self) -> ratatui::layout::Rect {
        let rects = self.workspace_rects();
        if self.at_home() {
            layout::home_layout(
                rects.conversation,
                self.composer_layout().visible_rows as u16,
            )
            .composer
        } else {
            rects.composer
        }
    }

    /// Sessions after applying the sidebar search filter. While renaming,
    /// the buffer holds the new title, so it must not filter the list.
    pub fn filtered_sessions(&self) -> Vec<&crate::session_store::StoredSession> {
        let query = if self.sidebar_mode == SidebarMode::Rename {
            String::new()
        } else {
            self.sidebar_search.trimmed().to_lowercase()
        };
        self.sessions
            .iter()
            .filter(|session| query.is_empty() || session.title.to_lowercase().contains(&query))
            .collect()
    }

    /// 0..=REVEAL_STAGES; the final value means the reveal is complete.
    pub fn reveal_stage(&self) -> usize {
        if self.reduced_motion {
            return REVEAL_STAGES;
        }
        ((self.elapsed_ms / REVEAL_STEP_MS) as usize).min(REVEAL_STAGES)
    }

    /// Fraction of the mark revealed, eased out so the rope settles instead
    /// of stopping abruptly.
    pub fn reveal_fraction(&self) -> f32 {
        let linear = self.reveal_stage() as f32 / REVEAL_STAGES as f32;
        1.0 - (1.0 - linear).powi(3)
    }

    /// Whether the loop must keep ticking for the launch reveal.
    pub fn needs_animation(&self) -> bool {
        self.screen == Screen::Launch && !self.reduced_motion && self.elapsed_ms < REVEAL_TOTAL_MS
    }

    /// Frame interval while something animates, `None` when the loop can
    /// block on input instead of redrawing.
    pub fn animation_interval(&self) -> Option<std::time::Duration> {
        if self.needs_animation() {
            Some(std::time::Duration::from_millis(16))
        } else if self.screen == Screen::Auth && !self.reduced_motion {
            // Only the cursor blinks; a slow tick is enough.
            Some(std::time::Duration::from_millis(250))
        } else if self.screen == Screen::Chat && self.chat_phase.is_active() {
            // Elapsed time and batching while a request is in flight.
            Some(std::time::Duration::from_millis(100))
        } else if self.notice_pending() {
            // A transient notice needs ticks to expire.
            Some(std::time::Duration::from_millis(100))
        } else {
            None
        }
    }

    /// A project tool is running.
    pub fn tool_busy(&self) -> bool {
        self.tool_active.is_some()
    }

    /// Largest useful scroll offset for the output panel.
    pub fn output_max_scroll(&self) -> usize {
        let Some(panel) = &self.tool_output else {
            return 0;
        };
        let rows = layout::output_inner_rows(self.workspace_rects().conversation);
        panel.lines.len().saturating_sub(rows)
    }

    /// Scroll the output panel with clamping and tail-friendly behavior.
    pub fn scroll_output(&mut self, delta: i64) {
        let max = self.output_max_scroll() as i64;
        if let Some(panel) = &mut self.tool_output {
            panel.scroll = (panel.scroll as i64 + delta).clamp(0, max) as usize;
        }
    }
}

pub(crate) fn enter_home(state: &mut AppState) {
    state.screen = Screen::Home;
    // In a broad location (drive root, profile, system directory) only Open
    // folder can start anything: focus it instead of a disabled Continue.
    if !home_action_enabled(state, state.selected) {
        state.selected = (0..HOME_OPTIONS.len())
            .find(|index| home_action_enabled(state, *index))
            .unwrap_or(0);
    }
}

fn enter_offline(state: &mut AppState) {
    state.screen = Screen::Offline;
    state.offline_details = false;
    if state.offline_report.is_none() {
        state.offline_report = Some(crate::demo::render_report());
    }
}

fn enter_auth(state: &mut AppState) {
    state.screen = Screen::Auth;
    state.auth_focus = AuthFocus::Field;
    state.auth_stage = AuthStage::Editing;
    state.auth_error = None;
    state.auth_existing = state.connection.has_credential;
    state.blink_on = true;
    state.blink_elapsed_ms = 0;
}

fn leave_auth(state: &mut AppState) {
    state.screen = state.auth_return;
    state.auth_input.clear();
    state.auth_error = None;
    state.auth_focus = AuthFocus::Field;
    state.auth_stage = AuthStage::Editing;
}

fn submit_auth(state: &mut AppState) -> Vec<Effect> {
    if state.auth_input.is_empty() {
        state.auth_error = Some(String::from("Enter a SubQ API key first."));
        return Vec::new();
    }
    // Replacing a stored credential needs an explicit second step.
    if state.auth_save && state.auth_existing && state.auth_stage == AuthStage::Editing {
        state.auth_stage = AuthStage::ConfirmReplace;
        return Vec::new();
    }
    vec![Effect::Connect {
        key: Secret::new(state.auth_input.expose()),
        save: state.auth_save,
    }]
}

fn activate_auth(state: &mut AppState) -> Vec<Effect> {
    if state.auth_stage == AuthStage::ConfirmReplace {
        // Enter confirms the replacement; anything else is handled in reduce.
        return submit_auth(state);
    }
    match state.auth_focus {
        AuthFocus::Field | AuthFocus::Connect => submit_auth(state),
        AuthFocus::SaveToggle => {
            state.auth_save = !state.auth_save;
            Vec::new()
        }
        AuthFocus::Back => {
            leave_auth(state);
            Vec::new()
        }
    }
}

/// The single transition function.
pub fn reduce(state: &mut AppState, event: AppEvent) -> Vec<Effect> {
    match event {
        AppEvent::Resize { width, height } => {
            state.width = width;
            state.height = height;
            if state.sidebar_open {
                keep_sidebar_selection_visible(state);
            }
            Vec::new()
        }
        AppEvent::Tick { elapsed_ms } => {
            state.elapsed_ms = elapsed_ms;
            if state
                .notice
                .as_ref()
                .is_some_and(|notice| notice.is_expired(elapsed_ms))
            {
                state.notice = None;
            }
            if state.screen == Screen::Launch && state.elapsed_ms >= REVEAL_TOTAL_MS {
                enter_home(state);
            }
            Vec::new()
        }
        AppEvent::Blink => {
            if state.screen == Screen::Auth && !state.reduced_motion {
                state.blink_on = !state.blink_on;
            }
            Vec::new()
        }
        AppEvent::Paste(text) => {
            match state.screen {
                Screen::Auth
                    if state.auth_focus == AuthFocus::Field
                        && state.auth_stage == AuthStage::Editing =>
                {
                    state.auth_input.insert(&text);
                    state.auth_error = None;
                }
                Screen::Chat if state.approval.is_some() => {}
                Screen::Chat if state.isolation.is_some() => {}
                Screen::Chat if state.verification.is_some() => {}
                Screen::Chat if state.patch_review.is_some() => {}
                Screen::Chat if state.recovery.is_some() => {}
                Screen::Chat if state.preferences_open => {}
                Screen::Chat if state.palette_open => state.palette_query.insert(&text),
                // A paste while the sidebar filter or rename field is active
                // edits that field, never the hidden composer.
                Screen::Chat
                    if state.sidebar_open
                        && !state.composer_focused
                        && matches!(
                            state.sidebar_mode,
                            SidebarMode::Search | SidebarMode::Rename
                        ) =>
                {
                    state.sidebar_search.insert(&text);
                    if state.sidebar_mode == SidebarMode::Search {
                        normalize_sidebar(state);
                    }
                }
                Screen::Chat => state.composer.insert(&text),
                // A pasted path is one insertion; it never navigates by itself.
                Screen::Picker
                    if state
                        .picker
                        .as_ref()
                        .is_some_and(|picker| picker.editing_path) =>
                {
                    if let Some(picker) = &mut state.picker {
                        picker.path_input.insert(&text);
                    }
                }
                _ => {}
            }
            Vec::new()
        }
        AppEvent::MouseDrag { column, row } => {
            if state.screen == Screen::Chat && !state.preferences_open {
                composer_pointer(state, column, row, true);
            }
            Vec::new()
        }
        AppEvent::MouseMove { column, row } => {
            match state.screen {
                Screen::Home => {
                    state.home_hover = layout::workspace_home_option_at(
                        state.width,
                        state.height,
                        HOME_OPTIONS.len(),
                        column,
                        row,
                    )
                }
                Screen::Auth => {
                    state.auth_hover =
                        layout::auth_control_at(state.width, state.height, column, row)
                }
                Screen::Picker => {
                    if let Some(picker) = &state.picker {
                        let rows = layout::picker_list_rows(state.width, state.height);
                        let visible = picker.entries.len().min(rows);
                        state.picker.as_mut().unwrap().hover = layout::picker_row_at(
                            state.width,
                            state.height,
                            visible,
                            picker.scroll,
                            column,
                            row,
                        );
                    }
                }
                Screen::Account => {
                    state.account_hover = layout::account_row_at(
                        state.width,
                        state.height,
                        ACCOUNT_ACTIONS.len(),
                        column,
                        row,
                    );
                }
                Screen::Chat => {
                    let (width, height) = (state.width, state.height);
                    if let Some(prompt) = &mut state.patch_review {
                        let hover = prompt.action_at(width, height, column, row);
                        prompt.bar.set_hover(hover);
                        prompt.hover_patch = prompt.patch_at(width, height, column, row);
                    } else if let Some(prompt) = &mut state.verification {
                        let hover = modal_action_at(&prompt.bar, width, height, column, row);
                        prompt.bar.set_hover(hover);
                    } else if let Some(prompt) = &mut state.isolation {
                        let hover = modal_action_at(&prompt.bar, width, height, column, row);
                        prompt.bar.set_hover(hover);
                    } else if let Some(prompt) = &mut state.recovery {
                        let rect =
                            layout::recovery_rect(ratatui::layout::Rect::new(0, 0, width, height));
                        let hover = crate::tui::actions::action_at(
                            &prompt.bar.buttons,
                            layout::recovery_bar_rect(rect),
                            column,
                            row,
                        );
                        prompt.bar.set_hover(hover);
                    } else if state.preferences_open {
                        let rects = state.workspace_rects();
                        state.preferences_hover = layout::preferences_row_at(
                            rects.conversation,
                            crate::tui::render::preferences::ROWS,
                            column,
                            row,
                        );
                    } else if state.sidebar_open {
                        state.sidebar_hover =
                            crate::tui::render::sidebar::session_row_at(state, column, row);
                    }
                    let no_modal = state.patch_review.is_none()
                        && state.verification.is_none()
                        && state.isolation.is_none()
                        && state.approval.is_none()
                        && !state.preferences_open;
                    state.send_hover =
                        no_modal && rect_contains(state.send_button_rect(), column, row);
                }
                _ => {}
            }
            Vec::new()
        }
        AppEvent::Mouse {
            column,
            row,
            pressed,
        } => {
            if !pressed {
                return Vec::new();
            }
            match state.screen {
                Screen::Launch => {
                    state.elapsed_ms = state.elapsed_ms.max(REVEAL_TOTAL_MS);
                    enter_home(state);
                    Vec::new()
                }
                Screen::Home => {
                    if let Some(recent) = &state.recent {
                        if let Some(index) = layout::recent_row_at(
                            state.width,
                            state.height,
                            recent.entries.len(),
                            column,
                            row,
                        ) {
                            if let Some(recent) = &mut state.recent {
                                recent.selected = index;
                            }
                            return reduce(state, AppEvent::Key(Key::Enter));
                        }
                        return Vec::new();
                    }
                    state.home_hover = layout::workspace_home_option_at(
                        state.width,
                        state.height,
                        HOME_OPTIONS.len(),
                        column,
                        row,
                    );
                    match layout::workspace_home_option_at(
                        state.width,
                        state.height,
                        HOME_OPTIONS.len(),
                        column,
                        row,
                    ) {
                        Some(index) => activate_home(state, index),
                        None => Vec::new(),
                    }
                }
                Screen::Auth => {
                    match layout::auth_control_at(state.width, state.height, column, row) {
                        Some(AuthFocus::Field) => {
                            state.auth_focus = AuthFocus::Field;
                            Vec::new()
                        }
                        Some(control) => {
                            state.auth_focus = control;
                            activate_auth(state)
                        }
                        None => Vec::new(),
                    }
                }
                Screen::Offline => {
                    if let Some(control) = layout::offline_control_at(
                        state.width,
                        state.height,
                        state.offline_details,
                        column,
                        row,
                    ) {
                        return activate_offline(state, control);
                    }
                    Vec::new()
                }
                Screen::Picker => picker_mouse(state, column, row),
                Screen::Account => {
                    if let Some(index) = layout::account_row_at(
                        state.width,
                        state.height,
                        ACCOUNT_ACTIONS.len(),
                        column,
                        row,
                    ) {
                        state.account_selected = index;
                        return activate_account(state);
                    }
                    Vec::new()
                }
                Screen::Chat => {
                    if state.recovery.is_some() {
                        return recovery_mouse(state, column, row);
                    }
                    if state.patch_review.is_some() {
                        return patch_review_mouse(state, column, row);
                    }
                    if state.verification.is_some() {
                        return verification_mouse(state, column, row);
                    }
                    if state.approval.is_some() {
                        // The consent prompt is modal: only its options react.
                        let rects = match &state.approval {
                            Some(prompt) => layout::approval_option_rects(
                                state.width,
                                state.height,
                                &prompt.request,
                            ),
                            None => Vec::new(),
                        };
                        if let Some(index) = rects.iter().position(|rect| {
                            column >= rect.x
                                && column < rect.x + rect.width
                                && row >= rect.y
                                && row < rect.y + rect.height
                        }) {
                            if let Some(prompt) = &mut state.approval {
                                prompt.selected = index;
                            }
                            let decision = state
                                .approval
                                .as_ref()
                                .map(ApprovalPrompt::selected_decision)
                                .unwrap_or(ApprovalDecision::Deny);
                            return resolve_approval(state, decision);
                        }
                        return Vec::new();
                    }
                    if state.preferences_open {
                        let rects = state.workspace_rects();
                        return match layout::preferences_row_at(
                            rects.conversation,
                            crate::tui::render::preferences::ROWS,
                            column,
                            row,
                        ) {
                            Some(index) => {
                                state.preferences_selected = index;
                                toggle_preference(state)
                            }
                            None => {
                                state.preferences_open = false;
                                Vec::new()
                            }
                        };
                    }
                    if state.tool_output.is_some() {
                        let panel = layout::output_rect(state.workspace_rects().conversation);
                        let inside_panel = column >= panel.x
                            && column < panel.x + panel.width
                            && row >= panel.y
                            && row < panel.y + panel.height;
                        if inside_panel {
                            // The panel is a read-only overlay: clicks on it
                            // never reach the conversation underneath.
                            return Vec::new();
                        }
                    }
                    if state.notice.is_some() && (!state.sidebar_open || state.sidebar_docked()) {
                        // A truncated notice keeps its full text one click away.
                        let area = ratatui::layout::Rect::new(0, 0, state.width, state.height);
                        let notice = crate::tui::render::chat::notice_rect(state, area);
                        if column >= notice.x
                            && column < notice.x + notice.width
                            && row >= notice.y
                            && row < notice.y + notice.height
                        {
                            if let Some(notice) = state.notice.take() {
                                state.tool_output = Some(OutputPanel::info(
                                    "notice · full text",
                                    vec![notice.text],
                                ));
                            }
                            return Vec::new();
                        }
                    }
                    if state.sidebar_open {
                        let sidebar = state.workspace_rects().sidebar;
                        let inside_sidebar = column >= sidebar.x
                            && column < sidebar.x + sidebar.width
                            && row >= sidebar.y
                            && row < sidebar.y + sidebar.height;
                        if inside_sidebar {
                            state.composer_focused = false;
                            if state.sidebar_view == SidebarView::Files {
                                if let Some(index) = explorer_row_at(state, column, row) {
                                    let double = state
                                        .last_click
                                        .map(|(at, last_column, last_row)| {
                                            state.elapsed_ms.saturating_sub(at) < 400
                                                && last_row == row
                                                && last_column.abs_diff(column) <= 2
                                        })
                                        .unwrap_or(false);
                                    state.last_click = Some((state.elapsed_ms, column, row));
                                    state.explorer.selected = index;
                                    if double {
                                        return explorer_activate(state);
                                    }
                                }
                                return Vec::new();
                            }
                            if row == crate::tui::render::sidebar::NEW_CHAT_ROW {
                                return new_chat_from_sidebar(state);
                            }
                            if crate::tui::render::sidebar::search_row_at(state, column, row) {
                                // The visible × is the mouse clear action; an
                                // empty search row focuses deliberate search.
                                if state.sidebar_search.trimmed().is_empty() {
                                    state.sidebar_mode = SidebarMode::Search;
                                    return Vec::new();
                                }
                                clear_sidebar_filter(state);
                                return vec![Effect::RefreshSessions {
                                    query: String::new(),
                                }];
                            }
                            if let Some(index) =
                                crate::tui::render::sidebar::session_row_at(state, column, row)
                            {
                                state.sidebar_selected = index;
                                return open_selected_session(state);
                            }
                            return Vec::new();
                        }
                        // An overlay drawer closes when the pointer acts elsewhere.
                        if !state.sidebar_docked() {
                            state.sidebar_open = false;
                            state.composer_focused = true;
                        }
                    }
                    if rect_contains(state.send_button_rect(), column, row) {
                        // The visible button is an explicit send, exactly like
                        // the keyboard one.
                        state.composer_focused = true;
                        return chat_send(state);
                    }
                    if composer_pointer(state, column, row, false) {
                        state.composer_focused = true;
                        return Vec::new();
                    }
                    let rects = state.workspace_rects();
                    if layout::jump_button_at_in(rects.transcript, column, row) {
                        state.follow_tail = true;
                        state.scroll_top = state.max_scroll;
                        return Vec::new();
                    }
                    if state.palette_open {
                        if let Some(popup) = crate::tui::render::chat::popup_from_state(state) {
                            let rect = crate::tui::render::popup::popup_rect_in(
                                rects.conversation,
                                rects.composer.y,
                                &popup,
                            );
                            if let Some(index) =
                                crate::tui::render::popup::item_at(rect, &popup, column, row)
                            {
                                state.palette_selected = index;
                                if let Some(command) = popup.items.get(index) {
                                    let name = command.label.clone();
                                    state.palette_open = false;
                                    return execute_command(state, &name);
                                }
                            }
                        }
                    }
                    Vec::new()
                }
            }
        }
        AppEvent::MouseScroll { column, row, up } => {
            match state.screen {
                Screen::Chat => route_wheel(state, column, row, up),
                Screen::Picker => {
                    let rows = layout::picker_list_rows(state.width, state.height);
                    if let Some(picker) = &mut state.picker {
                        picker.scroll_selection(if up { -3 } else { 3 });
                        picker.clamp_scroll(rows);
                    }
                }
                _ => {}
            }
            Vec::new()
        }
        AppEvent::ViewportInfo {
            total_lines,
            view_height,
        } => {
            state.max_scroll = total_lines.saturating_sub(view_height);
            if state.follow_tail {
                state.scroll_top = state.max_scroll;
            } else {
                state.scroll_top = state.scroll_top.min(state.max_scroll);
            }
            Vec::new()
        }
        AppEvent::ChatDelta { request_id, text } => chat_delta(state, request_id, &text),
        AppEvent::ChatUsage { request_id, usage } => {
            if state.chat_phase.request_id() == Some(request_id) && state.chat_phase.is_active() {
                state.last_usage = Some(usage);
            }
            Vec::new()
        }
        AppEvent::Notice { kind, text } => {
            state.notify(kind, text);
            Vec::new()
        }
        AppEvent::SessionsLoaded(sessions) => {
            replace_sessions(state, sessions);
            Vec::new()
        }
        AppEvent::RecoveriesLoaded { entries, error } => {
            if let Some(error) = error {
                state.notify(
                    NoticeKind::Warning,
                    format!("Recovery unavailable: {error}"),
                );
            } else if entries.is_empty() {
                state.notify(NoticeKind::Info, "No interrupted tasks for this workspace.");
            } else {
                state.recovery = Some(RecoveryPrompt::new(entries));
            }
            Vec::new()
        }
        AppEvent::RecoveryUpdated(inspection) => {
            let inspection = *inspection;
            if let Some(prompt) = &mut state.recovery {
                prompt.busy = false;
                if let Some(entry) = prompt
                    .entries
                    .iter_mut()
                    .find(|entry| entry.run_id == inspection.run_id)
                {
                    *entry = inspection.clone();
                }
                prompt.refresh_bar();
            }
            let kind = match inspection.status {
                crate::checkpoint::RecoveryStatus::AlreadyApplied => NoticeKind::Success,
                crate::checkpoint::RecoveryStatus::NeedsReconciliation
                | crate::checkpoint::RecoveryStatus::Corrupt
                | crate::checkpoint::RecoveryStatus::Stale => NoticeKind::Warning,
                crate::checkpoint::RecoveryStatus::Failed
                | crate::checkpoint::RecoveryStatus::Cancelled => NoticeKind::Info,
                _ => NoticeKind::Info,
            };
            state.notify(
                kind,
                format!(
                    "Recovery · {} · {}",
                    inspection.proposal_id,
                    inspection.status.label()
                ),
            );
            Vec::new()
        }
        AppEvent::SessionRestored { session, messages } => {
            remember_viewport(state);
            state.conversation_generation += 1;
            // Park the current draft so switching conversations never loses it.
            if !state.composer.is_empty() {
                state.parked_draft = Some(state.composer.text());
            }
            state.transcript = messages
                .into_iter()
                .map(|message| {
                    let role = if message.role == "user" {
                        ChatRole::User
                    } else {
                        ChatRole::Assistant
                    };
                    let mut entry = TranscriptEntry::new(role, &message.content);
                    entry.cancelled =
                        message.state == crate::session_store::MessageState::Cancelled;
                    entry
                })
                .collect();
            state.turn_id = (state.transcript.len() as u64) + 1;
            state.active_session = Some(session);
            // A restored conversation is stored history by definition.
            state.history_hold = false;
            state.chat_phase = ChatPhase::Idle;
            // A previous conversation's run is detached: its late events
            // belong to a transcript that is no longer displayed.
            state.agent_active = None;
            state.last_usage = None;
            state.sidebar_new_selected = false;
            restore_viewport(state);
            state.composer = state
                .parked_draft
                .take()
                .map(|draft| TextBuffer::with_text(&draft))
                .unwrap_or_default();
            Vec::new()
        }
        AppEvent::SessionAssigned(session) => {
            state.active_session = Some(session);
            // The temporary New chat entry became a real conversation.
            state.sidebar_new_selected = false;
            Vec::new()
        }
        AppEvent::CopyCode {
            index,
            code,
            language,
        } => vec![Effect::ClipboardWrite {
            text: code,
            label: format!("code block {} ({})", index + 1, language),
        }],
        AppEvent::ChatFinished {
            request_id,
            outcome,
            usage,
            elapsed_ms,
        } => chat_finished(state, request_id, outcome, usage, elapsed_ms),
        AppEvent::ToolFinished {
            request_id,
            outcome,
        } => tool_finished(state, request_id, &outcome),
        AppEvent::Agent { request_id, event } => agent_event(state, request_id, *event),
        AppEvent::DirectoryListed {
            request_id,
            path,
            entries,
            error,
        } => directory_listed(state, request_id, path, entries, error),
        AppEvent::WorkspaceOpened { request_id, result } => {
            workspace_opened(state, request_id, result)
        }
        AppEvent::RecentLoaded(entries) => {
            if let Some(recent) = &mut state.recent {
                recent.entries = entries;
                recent.loading = false;
                recent.selected = recent.selected.min(recent.entries.len().saturating_sub(1));
            }
            Vec::new()
        }
        AppEvent::Background(result) => background_result(state, *result),
        AppEvent::Key(key) => match state.screen {
            Screen::Chat => chat_key(state, key),
            Screen::Launch => {
                // Any key skips the reveal.
                state.elapsed_ms = state.elapsed_ms.max(REVEAL_TOTAL_MS);
                enter_home(state);
                // Workspace-first: a printable keystroke that dismisses the
                // splash is preserved for the composer, never swallowed.
                if state.connection.has_credential {
                    enter_chat(state);
                    if let Key::Char(character) = key {
                        state.composer.insert(&character.to_string());
                    }
                }
                Vec::new()
            }
            Screen::Home => activate_home_key(state, key),
            Screen::Auth => match key {
                Key::Esc => {
                    if state.auth_stage == AuthStage::ConfirmReplace {
                        state.auth_stage = AuthStage::Editing;
                    } else {
                        leave_auth(state);
                    }
                    Vec::new()
                }
                Key::CtrlC => vec![Effect::Quit],
                Key::Tab => {
                    state.auth_focus = state.auth_focus.next();
                    Vec::new()
                }
                Key::BackTab => {
                    state.auth_focus = state.auth_focus.previous();
                    Vec::new()
                }
                Key::Down => {
                    state.auth_focus = state.auth_focus.next();
                    Vec::new()
                }
                Key::Up => {
                    state.auth_focus = state.auth_focus.previous();
                    Vec::new()
                }
                Key::Enter => activate_auth(state),
                _ if state.auth_focus == AuthFocus::Field
                    && state.auth_stage == AuthStage::Editing =>
                {
                    edit_auth_field(state, key);
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Screen::Offline => match key {
                Key::Esc | Key::Backspace | Key::Char('b') => {
                    state.screen = state.offline_return;
                    Vec::new()
                }
                Key::Enter | Key::Char(' ') => {
                    state.offline_details = !state.offline_details;
                    Vec::new()
                }
                Key::CtrlC => vec![Effect::Quit],
                _ => Vec::new(),
            },
            Screen::Picker => picker_key(state, key),
            Screen::Account => account_key(state, key),
        },
    }
}

/// Take the next monotonic request identity.
fn next_identity(state: &mut AppState) -> u64 {
    let id = state.next_request_id;
    state.next_request_id += 1;
    id
}

// ---- Recent projects ----

fn recent_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(recent) = &mut state.recent else {
        return Vec::new();
    };
    match key {
        Key::Esc | Key::Char('q') => {
            state.recent = None;
            Vec::new()
        }
        Key::Up | Key::Char('k') => {
            recent.move_selection(-1);
            Vec::new()
        }
        Key::Down | Key::Char('j') => {
            recent.move_selection(1);
            Vec::new()
        }
        Key::Delete | Key::Char('d') => {
            let Some(entry) = recent.entries.get(recent.selected) else {
                return Vec::new();
            };
            // Only the reference is removed; the project and its
            // conversations stay on disk.
            vec![Effect::RemoveRecentProject {
                id: entry.id.clone(),
            }]
        }
        Key::Enter => {
            let Some(entry) = recent.entries.get(recent.selected) else {
                return Vec::new();
            };
            if !entry.available {
                let root = entry.root.clone();
                state.recent = None;
                state.notify(
                    NoticeKind::Warning,
                    format!("That project is no longer available at {root}."),
                );
                return Vec::new();
            }
            let path = std::path::PathBuf::from(&entry.root);
            state.recent = None;
            open_workspace(state, path)
        }
        _ => Vec::new(),
    }
}

/// Start a validated workspace open; the reducer never touches the disk.
fn open_workspace(state: &mut AppState, path: std::path::PathBuf) -> Vec<Effect> {
    if state.chat_phase.is_active() || state.tool_busy() {
        state.notify(
            NoticeKind::Warning,
            "Wait for the active operation or cancel it before switching workspaces.",
        );
        return Vec::new();
    }
    let request_id = next_identity(state);
    state.pending_workspace = Some(request_id);
    state.notify(NoticeKind::Info, format!("Opening {}…", path.display()));
    vec![Effect::OpenWorkspace { request_id, path }]
}

fn workspace_opened(
    state: &mut AppState,
    request_id: u64,
    result: Result<crate::project::WorkspaceHandle, String>,
) -> Vec<Effect> {
    // A late result from an earlier attempt never changes the current one.
    if state.pending_workspace != Some(request_id) {
        return Vec::new();
    }
    state.pending_workspace = None;
    match result {
        Err(error) => {
            state.notify(
                NoticeKind::Error,
                format!("Could not open workspace: {error}"),
            );
            Vec::new()
        }
        Ok(handle) => switch_workspace(state, &handle),
    }
}

/// The one workspace transition. Every workspace-scoped piece of state is
/// reset here and nothing from the previous workspace survives: identity,
/// conversation, sessions, tool output, evidence, agent state, local trust
/// and provider consent. Credentials and unrelated preferences are kept.
pub fn switch_workspace(
    state: &mut AppState,
    handle: &crate::project::WorkspaceHandle,
) -> Vec<Effect> {
    if state.chat_phase.is_active() || state.tool_busy() {
        state.notify(
            NoticeKind::Warning,
            "Wait for the active operation or cancel it before switching workspaces.",
        );
        return Vec::new();
    }
    let had_draft = !state.composer.is_empty();

    // Conversation-scoped state of the old workspace.
    state.conversation_generation += 1;
    state.active_session = None;
    state.transcript.clear();
    state.chat_phase = ChatPhase::Idle;
    state.turn_id = 1;
    state.last_usage = None;
    state.scroll_top = 0;
    state.max_scroll = 0;
    state.follow_tail = true;
    // The draft is the owner's own text, not workspace state: it stays in the
    // composer for explicit review and is never sent by a switch.
    state.parked_draft = None;
    state.saved_viewports.clear();
    state.sessions.clear();
    state.sidebar_selected = 0;
    state.sidebar_scroll = 0;
    state.sidebar_hover = None;
    state.sidebar_search.clear();
    state.sidebar_mode = SidebarMode::Browse;
    state.sidebar_open = false;
    state.sidebar_new_selected = false;
    state.composer_focused = true;
    state.explorer.reset();
    state.sidebar_view = SidebarView::Chats;

    // Operations and their presentation.
    state.tool_active = None;
    state.tool_output = None;
    state.agent_active = None;
    state.agent_answer_open = false;
    state.approval = None;
    state.patch_review = None;
    state.verification = None;
    state.isolation = None;
    state.last_verification = None;
    state.agent_state = None;
    state.agent_started_ms = None;
    state.agent_usage = crate::provider::UsageAccumulator::default();
    state.last_agent_run = None;
    state.last_agent_evidence.clear();

    // Identity and the two authorization boundaries start fresh.
    state.project = handle.workspace.name().to_string();
    state.project_id = handle.workspace.id().to_string();
    state.project_root = handle.workspace.identity.root.clone();
    state.project_dir = handle.workspace.root.clone();
    state.project_kind = Some(handle.workspace.kind);
    state.project_blocked = None;
    state.project_access = ProjectAccess::Untrusted;
    state.provider_consent = ProviderConsent::new();
    state.branch = handle.branch.clone();
    state.pending_workspace = None;
    state.picker = None;
    state.recent = None;

    enter_chat(state);
    if had_draft {
        state.notify(
            NoticeKind::Warning,
            format!(
                "Workspace: {} ({}). Your draft was kept for review and was not sent.",
                state.project,
                state.project_dir.display()
            ),
        );
    } else {
        state.notify(
            NoticeKind::Info,
            format!(
                "Workspace: {} ({})",
                state.project,
                state.project_dir.display()
            ),
        );
    }
    vec![
        Effect::RegisterProject {
            id: state.project_id.clone(),
            name: state.project.clone(),
            root: state.project_root.clone(),
        },
        Effect::RefreshSessions {
            query: String::new(),
        },
    ]
}

// ---- Folder picker ----

fn picker_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(editing) = state.picker.as_ref().map(|picker| picker.editing_path) else {
        return Vec::new();
    };
    if editing {
        let Some(picker) = &mut state.picker else {
            return Vec::new();
        };
        match key {
            Key::Esc => {
                picker.editing_path = false;
                picker.path_input = TextBuffer::with_text(&picker.current.to_string_lossy());
                Vec::new()
            }
            Key::Enter => {
                let path = std::path::PathBuf::from(picker.path_input.trimmed());
                picker.editing_path = false;
                navigate_picker(state, path)
            }
            Key::Backspace => {
                picker.path_input.backspace();
                Vec::new()
            }
            Key::Delete => {
                picker.path_input.delete();
                Vec::new()
            }
            Key::Left => {
                picker.path_input.move_left();
                Vec::new()
            }
            Key::Right => {
                picker.path_input.move_right();
                Vec::new()
            }
            Key::Home => {
                picker.path_input.home();
                Vec::new()
            }
            Key::End => {
                picker.path_input.end();
                Vec::new()
            }
            // Paste through the same clipboard path the composer uses.
            Key::CtrlV => vec![Effect::ClipboardRead],
            Key::Char(character) => {
                picker.path_input.insert(&character.to_string());
                Vec::new()
            }
            _ => Vec::new(),
        }
    } else {
        let rows = layout::picker_list_rows(state.width, state.height);
        let current = state
            .picker
            .as_ref()
            .map(|picker| picker.current.clone())
            .unwrap_or_default();
        let scroll_by = |state: &mut AppState, delta: isize| {
            if let Some(picker) = &mut state.picker {
                picker.move_selection(delta);
                picker.clamp_scroll(rows);
            }
        };
        match key {
            Key::Esc => {
                state.picker = None;
                state.screen = state.picker_return;
                Vec::new()
            }
            Key::Backspace | Key::Left => {
                match current.parent().map(std::path::Path::to_path_buf) {
                    Some(parent) => navigate_picker(state, parent),
                    None => Vec::new(),
                }
            }
            Key::Up | Key::Char('k') => {
                scroll_by(state, -1);
                Vec::new()
            }
            Key::Down | Key::Char('j') => {
                scroll_by(state, 1);
                Vec::new()
            }
            Key::PageUp => {
                scroll_by(state, -10);
                Vec::new()
            }
            Key::PageDown => {
                scroll_by(state, 10);
                Vec::new()
            }
            Key::Home => {
                if let Some(picker) = &mut state.picker {
                    picker.selected = 0;
                    picker.clamp_scroll(rows);
                }
                Vec::new()
            }
            Key::End => {
                if let Some(picker) = &mut state.picker {
                    picker.selected = picker.entries.len().saturating_sub(1);
                    picker.clamp_scroll(rows);
                }
                Vec::new()
            }
            Key::Tab => {
                if let Some(picker) = &mut state.picker {
                    picker.editing_path = true;
                    picker.path_input = TextBuffer::with_text(&current.to_string_lossy());
                }
                Vec::new()
            }
            Key::Enter | Key::Char(' ') => activate_picker_entry(state),
            Key::Char('o') => open_workspace(state, current),
            Key::CtrlC => vec![Effect::Quit],
            _ => Vec::new(),
        }
    }
}

/// Mouse interaction for the folder picker: the fixed buttons first, then
/// hover selects, double-click and parent/drive rows navigate, the action row
/// opens on one click.
fn picker_mouse(state: &mut AppState, column: u16, row: u16) -> Vec<Effect> {
    if let Some(button) = layout::picker_button_at(state.width, state.height, column, row) {
        return match button {
            layout::PickerButton::Open => {
                let current = state
                    .picker
                    .as_ref()
                    .map(|picker| picker.current.clone())
                    .unwrap_or_default();
                open_workspace(state, current)
            }
            layout::PickerButton::Cancel => {
                state.picker = None;
                state.screen = state.picker_return;
                Vec::new()
            }
        };
    }
    // Clicking the path field starts editing it (paste target).
    let path_field = layout::picker_layout(state.width, state.height).path;
    if rect_contains(path_field, column, row) {
        if let Some(picker) = &mut state.picker {
            picker.editing_path = true;
            picker.path_input = TextBuffer::with_text(&picker.current.to_string_lossy());
        }
        return Vec::new();
    }
    let Some(picker) = &state.picker else {
        return Vec::new();
    };
    let visible = picker.entries.len();
    let Some(index) = layout::picker_row_at(
        state.width,
        state.height,
        visible,
        picker.scroll,
        column,
        row,
    ) else {
        return Vec::new();
    };
    let double = state
        .last_click
        .map(|(at, last_column, last_row)| {
            state.elapsed_ms.saturating_sub(at) < 400
                && last_row == row
                && last_column.abs_diff(column) <= 2
        })
        .unwrap_or(false);
    state.last_click = Some((state.elapsed_ms, column, row));
    let entry = {
        let Some(picker) = &mut state.picker else {
            return Vec::new();
        };
        picker.selected = index;
        picker.entries.get(index).cloned()
    };
    match entry {
        Some(entry) if entry.kind == PickerEntryKind::Action => activate_picker_entry(state),
        Some(entry)
            if double
                || entry.kind == PickerEntryKind::Parent
                || entry.kind == PickerEntryKind::Drive =>
        {
            navigate_picker(state, entry.path)
        }
        _ => Vec::new(),
    }
}

fn activate_picker_entry(state: &mut AppState) -> Vec<Effect> {
    let Some(picker) = &state.picker else {
        return Vec::new();
    };
    let Some(entry) = picker.selected_entry().cloned() else {
        return Vec::new();
    };
    match entry.kind {
        PickerEntryKind::Action => open_workspace(state, entry.path),
        PickerEntryKind::Parent | PickerEntryKind::Directory | PickerEntryKind::Drive => {
            navigate_picker(state, entry.path)
        }
    }
}

/// Lexically normalize a path: resolve `.` and `..` without touching the disk.
fn normalize_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn navigate_picker(state: &mut AppState, path: std::path::PathBuf) -> Vec<Effect> {
    // A relative entry is relative to the folder being browsed, not to the
    // process directory; `.`/`..` are resolved lexically. A bare Windows
    // drive ("D:") means the drive root, which is what the owner means.
    let base = state
        .picker
        .as_ref()
        .map(|picker| picker.current.clone())
        .unwrap_or_default();
    let joined = if path.is_absolute() {
        path
    } else {
        base.join(path)
    };
    #[cfg(windows)]
    let joined = drive_root(joined);
    let path = normalize_path(&joined);
    let request_id = next_identity(state);
    let Some(picker) = &mut state.picker else {
        return Vec::new();
    };
    picker.current = path.clone();
    picker.path_input = TextBuffer::with_text(&path.to_string_lossy());
    picker.request_id = request_id;
    picker.loading = true;
    picker.error = None;
    picker.selected = 0;
    picker.scroll = 0;
    vec![Effect::ListDirectory { request_id, path }]
}

/// A bare drive ("D:") is drive-relative; navigating there shows the root.
#[cfg(windows)]
fn drive_root(mut path: std::path::PathBuf) -> std::path::PathBuf {
    use std::path::Component;
    let mut components = path.components();
    let bare_drive = matches!(
        (components.next(), components.next()),
        (Some(Component::Prefix(prefix)), None)
            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
    );
    if bare_drive {
        path.push(String::from(std::path::MAIN_SEPARATOR));
    }
    path
}

fn directory_listed(
    state: &mut AppState,
    request_id: u64,
    path: std::path::PathBuf,
    mut entries: Vec<(String, bool)>,
    error: Option<String>,
) -> Vec<Effect> {
    let Some(picker) = &mut state.picker else {
        return Vec::new();
    };
    // Only the newest request for the directory on screen is applied.
    if picker.request_id != request_id || picker.current != path {
        return Vec::new();
    }
    picker.loading = false;
    picker.error = error;
    entries.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut rows = Vec::new();
    if let Some(parent) = path.parent() {
        rows.push(PickerEntry {
            name: String::from(".."),
            path: parent.to_path_buf(),
            kind: PickerEntryKind::Parent,
        });
    } else if cfg!(windows) {
        for drive in &picker.drives {
            if *drive != path {
                rows.push(PickerEntry {
                    name: drive.display().to_string(),
                    path: drive.clone(),
                    kind: PickerEntryKind::Drive,
                });
            }
        }
    }
    for (name, is_dir) in entries {
        if is_dir {
            rows.push(PickerEntry {
                path: path.join(&name),
                name,
                kind: PickerEntryKind::Directory,
            });
        }
    }
    rows.push(PickerEntry {
        name: String::from("Use this folder"),
        path: path.clone(),
        kind: PickerEntryKind::Action,
    });
    picker.entries = rows;
    picker.selected = picker.selected.min(picker.entries.len().saturating_sub(1));
    Vec::new()
}

// ---- Account and connection ----

pub const ACCOUNT_ACTIONS: [&str; 5] = [
    "Continue with existing credential",
    "Connect a replacement credential",
    "Use a temporary credential",
    "Sign out",
    "Back",
];

fn account_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let last = ACCOUNT_ACTIONS.len() - 1;
    match key {
        Key::Up | Key::Char('k') => {
            state.account_selected = state.account_selected.saturating_sub(1);
            Vec::new()
        }
        Key::Down | Key::Char('j') | Key::Tab => {
            state.account_selected = (state.account_selected + 1).min(last);
            Vec::new()
        }
        Key::Enter | Key::Char(' ') => activate_account(state),
        Key::Esc => {
            state.screen = state.account_return;
            Vec::new()
        }
        Key::CtrlC => vec![Effect::Quit],
        _ => Vec::new(),
    }
}

fn activate_account(state: &mut AppState) -> Vec<Effect> {
    match state.account_selected {
        0 => {
            if state.connection.has_credential {
                state.screen = state.account_return;
            } else {
                state.notify(
                    NoticeKind::Warning,
                    "No credential is available; connect one or use a temporary credential.",
                );
            }
            Vec::new()
        }
        1 => {
            state.auth_return = Screen::Account;
            state.auth_save = true;
            enter_auth(state);
            Vec::new()
        }
        2 => {
            state.auth_return = Screen::Account;
            state.auth_save = false;
            enter_auth(state);
            Vec::new()
        }
        3 => vec![Effect::Logout],
        _ => {
            state.screen = state.account_return;
            Vec::new()
        }
    }
}

// ---- Project file explorer ----

/// Request the root listing the first time the Files view opens.
fn explorer_ensure_root(state: &mut AppState) -> Vec<Effect> {
    if state.project_access != ProjectAccess::Trusted {
        state.notify(
            NoticeKind::Warning,
            "Project inspection is not authorized. Run /project trust first.",
        );
        return Vec::new();
    }
    if state.explorer.listings.contains_key(".") || state.explorer.pending.is_some() {
        return Vec::new();
    }
    explorer_list(state, ".")
}

fn explorer_list(state: &mut AppState, dir: &str) -> Vec<Effect> {
    if state.project_access != ProjectAccess::Trusted {
        state.notify(
            NoticeKind::Warning,
            "Project inspection is not authorized. Run /project trust first.",
        );
        return Vec::new();
    }
    let request_id = next_identity(state);
    state.explorer.pending = Some((request_id, dir.to_string()));
    state.explorer.error = None;
    let request = ToolRequest::list(
        crate::tools::new_operation_id(ToolKind::List),
        ListArgs {
            path: Some(dir.to_string()),
            depth: Some(1),
        },
        crate::tools::ToolLimits::listing(),
    );
    vec![Effect::RunTool {
        request_id,
        request,
        purpose: ToolPurpose::Explorer {
            path: dir.to_string(),
        },
    }]
}

fn explorer_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let rows = explorer_rows(&state.explorer);
    let visible = crate::tui::render::sidebar::list_rows(state).max(1);
    match key {
        Key::Esc => {
            if state.tool_output.is_some() {
                state.tool_output = None;
            } else {
                state.sidebar_open = false;
                state.composer_focused = true;
            }
            Vec::new()
        }
        Key::Tab | Key::Char('c') => {
            state.sidebar_view = SidebarView::Chats;
            Vec::new()
        }
        Key::Up | Key::Char('k') => {
            state.explorer.selected = state.explorer.selected.saturating_sub(1);
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::Down | Key::Char('j') => {
            state.explorer.selected =
                (state.explorer.selected + 1).min(rows.len().saturating_sub(1));
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::PageUp => {
            state.explorer.selected = state.explorer.selected.saturating_sub(10);
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::PageDown => {
            state.explorer.selected =
                (state.explorer.selected + 10).min(rows.len().saturating_sub(1));
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::Home => {
            state.explorer.selected = 0;
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::End => {
            state.explorer.selected = rows.len().saturating_sub(1);
            explorer_clamp(state, visible);
            Vec::new()
        }
        Key::Right | Key::Enter | Key::Char(' ') => explorer_activate(state),
        Key::Left => explorer_collapse(state),
        _ => Vec::new(),
    }
}

fn explorer_clamp(state: &mut AppState, visible: usize) {
    let rows = explorer_rows(&state.explorer).len();
    state.explorer.selected = state.explorer.selected.min(rows.saturating_sub(1));
    if state.explorer.selected < state.explorer.scroll {
        state.explorer.scroll = state.explorer.selected;
    } else if state.explorer.selected >= state.explorer.scroll + visible {
        state.explorer.scroll = state.explorer.selected + 1 - visible;
    }
    state.explorer.scroll = state.explorer.scroll.min(rows.saturating_sub(visible));
}

fn explorer_activate(state: &mut AppState) -> Vec<Effect> {
    let rows = explorer_rows(&state.explorer);
    let Some(row) = rows.get(state.explorer.selected) else {
        return Vec::new();
    };
    if row.is_dir {
        if state.explorer.expanded.contains(&row.path) {
            state.explorer.expanded.remove(&row.path);
            Vec::new()
        } else {
            state.explorer.expanded.insert(row.path.clone());
            if state.explorer.listings.contains_key(&row.path) {
                Vec::new()
            } else {
                explorer_list(state, &row.path)
            }
        }
    } else {
        explorer_preview(state, &row.path)
    }
}

fn explorer_collapse(state: &mut AppState) -> Vec<Effect> {
    let rows = explorer_rows(&state.explorer);
    let Some(row) = rows.get(state.explorer.selected) else {
        return Vec::new();
    };
    if row.is_dir && state.explorer.expanded.contains(&row.path) {
        state.explorer.expanded.remove(&row.path);
        return Vec::new();
    }
    // Move to the parent row.
    if let Some(parent) = rows[..state.explorer.selected]
        .iter()
        .rposition(|candidate| row.path.starts_with(&format!("{}/", candidate.path)))
    {
        state.explorer.selected = parent;
    }
    Vec::new()
}

fn explorer_preview(state: &mut AppState, path: &str) -> Vec<Effect> {
    if state.project_access != ProjectAccess::Trusted {
        state.notify(
            NoticeKind::Warning,
            "Project inspection is not authorized. Run /project trust first.",
        );
        return Vec::new();
    }
    let request_id = next_identity(state);
    state.explorer.preview_pending = Some(request_id);
    let request = ToolRequest::read(
        crate::tools::new_operation_id(ToolKind::Read),
        ReadArgs {
            path: path.to_string(),
            start_line: None,
            end_line: None,
        },
        crate::tools::ToolLimits::reading(),
    );
    vec![Effect::RunTool {
        request_id,
        request,
        purpose: ToolPurpose::Preview,
    }]
}

/// Explorer row under the pointer.
pub fn explorer_row_at(state: &AppState, column: u16, row: u16) -> Option<usize> {
    let rect = crate::tui::render::sidebar::sidebar_rect(
        state,
        ratatui::layout::Rect::new(0, 0, state.width, state.height),
    );
    if column >= rect.width || row < rect.y + crate::tui::render::sidebar::LIST_TOP {
        return None;
    }
    let offset = (row - rect.y - crate::tui::render::sidebar::LIST_TOP) as usize;
    if offset >= crate::tui::render::sidebar::list_rows(state) {
        return None;
    }
    let index = state.explorer.scroll + offset;
    (index < explorer_rows(&state.explorer).len()).then_some(index)
}

fn activate_home_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    if state.recent.is_some() {
        return recent_key(state, key);
    }
    if let Some(effects) = output_panel_scroll_key(state, key) {
        return effects;
    }
    let columns = layout::workspace_home_columns(state.width);
    let count = HOME_OPTIONS.len();
    match key {
        Key::Up | Key::Char('k') => {
            state.selected = (state.selected + count - columns) % count;
            Vec::new()
        }
        Key::Down | Key::Char('j') => {
            state.selected = (state.selected + columns) % count;
            Vec::new()
        }
        Key::Left | Key::BackTab => {
            state.selected = state.selected.checked_sub(1).unwrap_or(count - 1);
            Vec::new()
        }
        Key::Right | Key::Tab => {
            state.selected = (state.selected + 1) % count;
            Vec::new()
        }
        Key::Enter | Key::Char(' ') => activate_home(state, state.selected),
        Key::CtrlO => open_picker(state),
        Key::Esc => {
            // A visible notification is dismissed first; with none, Esc quits.
            if state.notice.is_some() {
                state.notice = None;
                Vec::new()
            } else {
                vec![Effect::Quit]
            }
        }
        Key::CtrlC | Key::Char('q') => vec![Effect::Quit],
        _ => Vec::new(),
    }
}

fn activate_home(state: &mut AppState, index: usize) -> Vec<Effect> {
    state.selected = index;
    if !home_action_enabled(state, index) {
        state.notify(
            NoticeKind::Warning,
            format!(
                "{} is unavailable here: {}. Open a project folder instead.",
                HOME_OPTIONS[index],
                state
                    .project_blocked
                    .as_deref()
                    .unwrap_or("no usable workspace")
            ),
        );
        return Vec::new();
    }
    match index {
        // Continue in the current folder.
        0 => {
            enter_chat(state);
            Vec::new()
        }
        1 => open_picker(state),
        2 => {
            state.recent = Some(RecentState::loading());
            vec![Effect::LoadRecentProjects]
        }
        3 => {
            start_new_conversation(state);
            enter_chat(state);
            Vec::new()
        }
        4 => {
            enter_chat(state);
            state.sidebar_open = true;
            state.composer_focused = false;
            vec![Effect::RefreshSessions {
                query: String::new(),
            }]
        }
        5 => {
            state.account_return = Screen::Home;
            state.screen = Screen::Account;
            Vec::new()
        }
        6 => {
            enter_chat(state);
            state.preferences_open = true;
            Vec::new()
        }
        7 => {
            state.tool_output = Some(OutputPanel::info("help", home_help_lines(state)));
            Vec::new()
        }
        8 => {
            state.offline_return = Screen::Home;
            enter_offline(state);
            Vec::new()
        }
        _ => vec![Effect::Quit],
    }
}

fn home_help_lines(state: &AppState) -> Vec<String> {
    let mut lines = vec![
        format!(
            "workspace  {} · {}",
            state.project,
            state.project_access.label()
        ),
        String::from("project tools (after /project trust):"),
        String::from("  /project [trust|untrust|share session|off]"),
        String::from(
            "  /files [path] [--depth N]   /search-code <query>   /read <path> [start end]",
        ),
        String::from(
            "  /atlas [symbols|inspect|callers|deps|tests|impact|duplicates|reuse|stats] [target]",
        ),
        String::from("  /evidence                  references from the last agent run"),
        String::from("conversations: /new /chats /resume /search /rename /history"),
        String::from("workspace: /home /open /projects /explorer /account"),
        String::from("other: /settings /status /copy /legacy /login /logout /demo /quit"),
        String::from(
            "keys: Ctrl+O open folder · Ctrl+B sidebar · Ctrl+N new chat · Ctrl+K palette",
        ),
    ];
    if let Some(blocked) = &state.project_blocked {
        lines.insert(
            0,
            format!("note: this location cannot be a workspace ({blocked})."),
        );
    }
    lines
}

/// Open the folder picker at the current workspace directory.
fn open_picker(state: &mut AppState) -> Vec<Effect> {
    let request_id = state.next_request_id;
    state.next_request_id += 1;
    let mut picker = PickerState::new(state.project_dir.clone());
    picker.request_id = request_id;
    picker.loading = true;
    picker.entries.push(PickerEntry {
        name: String::from("Use this folder"),
        path: picker.current.clone(),
        kind: PickerEntryKind::Action,
    });
    let path = picker.current.clone();
    state.picker = Some(picker);
    state.picker_return = state.screen;
    state.screen = Screen::Picker;
    vec![Effect::ListDirectory { request_id, path }]
}

/// Scroll keys for the read-only output panel. `None` when the key is not a
/// panel key or no panel is open.
fn output_panel_scroll_key(state: &mut AppState, key: Key) -> Option<Vec<Effect>> {
    state.tool_output.as_ref()?;
    match key {
        Key::Up => {
            state.scroll_output(-1);
            Some(Vec::new())
        }
        Key::Down => {
            state.scroll_output(1);
            Some(Vec::new())
        }
        Key::PageUp => {
            state.scroll_output(-10);
            Some(Vec::new())
        }
        Key::PageDown => {
            state.scroll_output(10);
            Some(Vec::new())
        }
        Key::Home => {
            if let Some(panel) = &mut state.tool_output {
                panel.scroll = 0;
            }
            Some(Vec::new())
        }
        Key::End => {
            let max = state.output_max_scroll();
            if let Some(panel) = &mut state.tool_output {
                panel.scroll = max;
            }
            Some(Vec::new())
        }
        _ => None,
    }
}

/// Map a pointer position to a composer index, applying click, extend or
/// double-click semantics. Returns true when the pointer was over the
/// composer (so the click is consumed).
/// Route a wheel event by pointer position. Overlays win over underlying
/// controls; the composer scrolls the draft; the sidebar scrolls its list;
/// everything else scrolls the transcript.
fn route_wheel(state: &mut AppState, column: u16, row: u16, up: bool) {
    let (width, height) = (state.width, state.height);
    let _ = width;
    if let Some(prompt) = &mut state.verification {
        // The approval panel scrolls; nothing under it moves.
        let max = prompt.display_lines().len().saturating_sub(8);
        prompt.scroll = if up {
            prompt.scroll.saturating_sub(3)
        } else {
            (prompt.scroll + 3).min(max)
        };
        return;
    }
    if let Some(prompt) = &mut state.patch_review {
        // The review panel scrolls; nothing under it moves.
        let max = prompt.max_scroll(width, height);
        prompt.scroll = if up {
            prompt.scroll.saturating_sub(3)
        } else {
            (prompt.scroll + 3).min(max)
        };
        return;
    }
    if let Some(prompt) = &mut state.approval {
        // A long permission text scrolls; the options never move.
        let max = prompt.max_scroll(width, height);
        prompt.scroll = if up {
            prompt.scroll.saturating_sub(3)
        } else {
            (prompt.scroll + 3).min(max)
        };
        return;
    }
    if state.preferences_open {
        return;
    }
    if state.tool_output.is_some() {
        state.scroll_output(if up { -3 } else { 3 });
        return;
    }
    let inside = |rect: ratatui::layout::Rect| {
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    };
    if state.palette_open {
        let matches = palette_matches(state).len();
        if matches > 0 {
            state.palette_selected = if up {
                state.palette_selected.checked_sub(1).unwrap_or(matches - 1)
            } else {
                (state.palette_selected + 1) % matches
            };
        }
        return;
    }
    if state.sidebar_open {
        let sidebar = state.workspace_rects().sidebar;
        if inside(sidebar) {
            if up {
                state.sidebar_scroll = state.sidebar_scroll.saturating_sub(3);
            } else {
                state.sidebar_scroll += 3;
            }
            clamp_sidebar_scroll(state);
            return;
        }
    }
    let composer = state.composer_rect();
    if inside(composer) {
        if up {
            state.composer.move_up();
        } else {
            state.composer.move_down();
        }
        return;
    }
    scroll_by(state, if up { -3 } else { 3 });
}
fn composer_pointer(state: &mut AppState, column: u16, row: u16, extend: bool) -> bool {
    let rect = state.composer_rect();
    // Inside the border.
    let inner_x = rect.x + 1;
    let inner_y = rect.y + 1;
    let inner_w = rect.width.saturating_sub(2);
    let inner_h = rect.height.saturating_sub(2);
    if column < inner_x || column >= inner_x + inner_w || row < inner_y || row >= inner_y + inner_h
    {
        return false;
    }
    let composer_layout = state.composer_layout();
    let column = (column - inner_x) as usize;
    let index = state
        .composer
        .index_at_visual(&composer_layout, (row - inner_y) as usize, column);
    if extend {
        state.composer.set_cursor(index, true);
        return true;
    }
    let now = state.elapsed_ms;
    let double_click = state
        .last_click
        .map(|(at, last_column, last_row)| {
            now.saturating_sub(at) < 400
                && last_row.abs_diff(row) <= 1
                && last_column.abs_diff(column as u16) <= 2
        })
        .unwrap_or(false);
    state.last_click = Some((now, column as u16, row));
    if double_click {
        state.composer.select_word_at(index);
    } else {
        state.composer.set_cursor(index, false);
    }
    true
}
fn toggle_preference(state: &mut AppState) -> Vec<Effect> {
    match state.preferences_selected {
        0 => {
            use crate::session_store::HistoryMode;
            let next = match state.history_mode {
                HistoryMode::Local => HistoryMode::SessionOnly,
                HistoryMode::SessionOnly => HistoryMode::Local,
            };
            vec![Effect::SetHistoryMode(next), Effect::SavePreferences]
        }
        1 => vec![
            Effect::SetReducedMotion(!state.reduced_motion),
            Effect::SavePreferences,
        ],
        2 => {
            state.startup = state.startup.next();
            vec![Effect::SavePreferences]
        }
        _ => Vec::new(),
    }
}

fn preferences_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let last = crate::tui::render::preferences::ROWS.saturating_sub(1) as usize;
    match key {
        Key::Esc | Key::Char('q') | Key::CtrlK => {
            state.preferences_open = false;
            Vec::new()
        }
        Key::Up | Key::Char('k') | Key::BackTab => {
            state.preferences_selected = state.preferences_selected.saturating_sub(1);
            Vec::new()
        }
        Key::Down | Key::Char('j') | Key::Tab => {
            state.preferences_selected = (state.preferences_selected + 1).min(last);
            Vec::new()
        }
        Key::Enter | Key::Char(' ') | Key::Left | Key::Right => toggle_preference(state),
        _ => Vec::new(),
    }
}

fn toggle_sidebar(state: &mut AppState) -> Vec<Effect> {
    state.sidebar_open = !state.sidebar_open;
    state.sidebar_mode = SidebarMode::Browse;
    state.composer_focused = !state.sidebar_open;
    if state.sidebar_open {
        // An unsaved conversation is the temporary New chat entry.
        state.sidebar_new_selected = state.active_session.is_none();
        keep_sidebar_selection_visible(state);
        vec![Effect::RefreshSessions {
            query: state.sidebar_search.trimmed(),
        }]
    } else {
        state.sidebar_new_selected = false;
        Vec::new()
    }
}

/// Clamp the sidebar scroll to the real list length.
fn clamp_sidebar_scroll(state: &mut AppState) {
    state.sidebar_scroll = state
        .sidebar_scroll
        .min(crate::tui::render::sidebar::max_scroll(state));
}

/// Keep the selected session's row inside the visible window.
fn keep_sidebar_selection_visible(state: &mut AppState) {
    use crate::tui::render::sidebar::{list_rows, sidebar_rows, SidebarRow};
    let rows = sidebar_rows(state);
    let Some(position) = rows.iter().position(
        |row| matches!(row, SidebarRow::Session(index) if *index == state.sidebar_selected),
    ) else {
        clamp_sidebar_scroll(state);
        return;
    };
    let visible = list_rows(state).max(1);
    if position < state.sidebar_scroll {
        state.sidebar_scroll = position;
    } else if position >= state.sidebar_scroll + visible {
        state.sidebar_scroll = position + 1 - visible;
    }
    clamp_sidebar_scroll(state);
}

/// Re-clamp selection, scroll and hover after the list content changes.
pub fn normalize_sidebar(state: &mut AppState) {
    let count = state.filtered_sessions().len();
    state.sidebar_selected = state.sidebar_selected.min(count.saturating_sub(1));
    state.sidebar_hover = state.sidebar_hover.filter(|index| *index < count);
    keep_sidebar_selection_visible(state);
}

/// Replace the sidebar list while keeping the highlighted conversation the
/// same one. Selection is an identity, not a row number: a refresh that
/// reorders or inserts conversations must never redirect what the next
/// Enter would open.
pub fn replace_sessions(state: &mut AppState, sessions: Vec<crate::session_store::StoredSession>) {
    let selected_id = state
        .filtered_sessions()
        .get(state.sidebar_selected)
        .map(|session| session.id.clone());
    state.sessions = sessions;
    if let Some(id) = selected_id {
        if let Some(index) = state
            .filtered_sessions()
            .iter()
            .position(|session| session.id == id)
        {
            state.sidebar_selected = index;
        }
    }
    normalize_sidebar(state);
}

/// Start a new conversation from the sidebar; the sidebar stays open so the
/// temporary entry is visible.
fn new_chat_from_sidebar(state: &mut AppState) -> Vec<Effect> {
    if start_new_conversation(state) {
        state.notify(NoticeKind::Info, "New conversation.");
        vec![Effect::RefreshSessions {
            query: String::new(),
        }]
    } else {
        Vec::new()
    }
}

fn open_selected_session(state: &mut AppState) -> Vec<Effect> {
    let filtered = state.filtered_sessions();
    let Some(session) = filtered.get(state.sidebar_selected) else {
        return Vec::new();
    };
    let id = session.id.clone();
    // A switch during streaming is refused: a late response must never land
    // in another conversation.
    if state.chat_phase.is_active() {
        state.notify(
            NoticeKind::Warning,
            "Cancel the active request before switching conversations.",
        );
        return Vec::new();
    }
    if state.tool_busy() {
        state.notify(
            NoticeKind::Warning,
            "Wait for the project tool or press Esc to cancel it before switching conversations.",
        );
        return Vec::new();
    }
    vec![Effect::OpenSession { id }]
}

fn sidebar_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    if state.sidebar_view == SidebarView::Files {
        return explorer_key(state, key);
    }
    match state.sidebar_mode {
        SidebarMode::Search => match key {
            Key::Esc => {
                state.sidebar_mode = SidebarMode::Browse;
                state.sidebar_search.clear();
                vec![Effect::RefreshSessions {
                    query: String::new(),
                }]
            }
            Key::Enter => {
                state.sidebar_mode = SidebarMode::Browse;
                vec![Effect::RefreshSessions {
                    query: state.sidebar_search.trimmed(),
                }]
            }
            Key::Backspace => {
                state.sidebar_search.backspace();
                normalize_sidebar(state);
                Vec::new()
            }
            Key::Char(character) => {
                state.sidebar_search.insert(&character.to_string());
                normalize_sidebar(state);
                Vec::new()
            }
            _ => Vec::new(),
        },
        SidebarMode::Rename => match key {
            Key::Esc => {
                state.sidebar_mode = SidebarMode::Browse;
                state.sidebar_search.clear();
                state.sidebar_rename_id = None;
                Vec::new()
            }
            Key::Enter => {
                let title = state.sidebar_search.trimmed();
                state.sidebar_mode = SidebarMode::Browse;
                state.sidebar_search.clear();
                match (state.sidebar_rename_id.take(), title.is_empty()) {
                    (Some(id), false) => vec![Effect::RenameSession { id, title }],
                    _ => Vec::new(),
                }
            }
            Key::Backspace => {
                state.sidebar_search.backspace();
                Vec::new()
            }
            Key::Char(character) => {
                state.sidebar_search.insert(&character.to_string());
                Vec::new()
            }
            _ => Vec::new(),
        },
        SidebarMode::ConfirmDelete => match key {
            Key::Enter | Key::Char('y') => {
                state.sidebar_mode = SidebarMode::Browse;
                // The target was fixed when the confirmation opened: a
                // changed selection, a refreshed list or a late event can
                // never redirect the deletion to another conversation.
                let Some(target) = state.sidebar_delete.take() else {
                    return Vec::new();
                };
                if state
                    .active_session
                    .as_ref()
                    .map(|active| active.id == target.id)
                    == Some(true)
                    && state.chat_phase.is_active()
                {
                    state.notify(
                        NoticeKind::Warning,
                        "Cannot delete the active streaming session.",
                    );
                    return Vec::new();
                }
                vec![Effect::DeleteSession { id: target.id }]
            }
            _ => {
                state.sidebar_mode = SidebarMode::Browse;
                state.sidebar_delete = None;
                Vec::new()
            }
        },
        SidebarMode::Browse => match key {
            Key::Esc => {
                // With a filter applied, Escape clears it (the visible state)
                // before it closes the sidebar; Ctrl+B always closes.
                if !state.sidebar_search.trimmed().is_empty() {
                    clear_sidebar_filter(state);
                    return vec![Effect::RefreshSessions {
                        query: String::new(),
                    }];
                }
                state.sidebar_open = false;
                state.composer_focused = true;
                Vec::new()
            }
            Key::CtrlB | Key::Char('q') => {
                state.sidebar_open = false;
                state.composer_focused = true;
                Vec::new()
            }
            Key::Tab => {
                state.sidebar_view = SidebarView::Files;
                explorer_ensure_root(state)
            }
            Key::Up | Key::Char('k') => {
                if !state.sidebar_new_selected {
                    if state.sidebar_selected == 0 {
                        state.sidebar_new_selected = true;
                        state.sidebar_scroll = 0;
                    } else {
                        state.sidebar_selected -= 1;
                        keep_sidebar_selection_visible(state);
                    }
                }
                Vec::new()
            }
            Key::Down | Key::Char('j') => {
                if state.sidebar_new_selected {
                    state.sidebar_new_selected = false;
                    state.sidebar_selected = 0;
                    keep_sidebar_selection_visible(state);
                } else {
                    let count = state.filtered_sessions().len();
                    if state.sidebar_selected + 1 < count {
                        state.sidebar_selected += 1;
                    }
                    keep_sidebar_selection_visible(state);
                }
                Vec::new()
            }
            Key::Enter => {
                if state.sidebar_new_selected {
                    new_chat_from_sidebar(state)
                } else {
                    open_selected_session(state)
                }
            }
            Key::Char('n') => new_chat_from_sidebar(state),
            Key::Char('r') | Key::F2 => {
                if let Some(session) = state
                    .filtered_sessions()
                    .get(state.sidebar_selected)
                    .map(|session| (*session).clone())
                {
                    state.sidebar_mode = SidebarMode::Rename;
                    state.sidebar_rename_id = Some(session.id.clone());
                    state.sidebar_search = TextBuffer::with_text(&session.title);
                }
                Vec::new()
            }
            Key::Char('d') | Key::Delete => {
                // Bind the confirmation to the row selected right now.
                if let Some(session) = state.filtered_sessions().get(state.sidebar_selected) {
                    state.sidebar_delete = Some(DeleteTarget {
                        id: session.id.clone(),
                        title: session.title.clone(),
                    });
                    state.sidebar_mode = SidebarMode::ConfirmDelete;
                }
                Vec::new()
            }
            Key::Char('/') => {
                // A slash always starts a command: send it to the composer
                // instead of turning "/new" into a filter for "new" that hides
                // the conversation. Ctrl+F is the deliberate search.
                state.composer_focused = true;
                state.composer.insert("/");
                state.slash_selected = 0;
                state.suggestions_dismissed = false;
                Vec::new()
            }
            Key::CtrlF => {
                state.sidebar_mode = SidebarMode::Search;
                state.sidebar_search.clear();
                Vec::new()
            }
            Key::PageUp => {
                state.sidebar_selected = state.sidebar_selected.saturating_sub(5);
                keep_sidebar_selection_visible(state);
                Vec::new()
            }
            Key::PageDown => {
                let count = state.filtered_sessions().len();
                if count > 0 {
                    state.sidebar_selected = (state.sidebar_selected + 5).min(count - 1);
                }
                keep_sidebar_selection_visible(state);
                Vec::new()
            }
            _ => Vec::new(),
        },
    }
}
fn activate_offline(state: &mut AppState, control: layout::OfflineControl) -> Vec<Effect> {
    match control {
        layout::OfflineControl::Details => {
            state.offline_details = !state.offline_details;
        }
        layout::OfflineControl::Back => state.screen = state.offline_return,
    }
    Vec::new()
}

fn edit_auth_field(state: &mut AppState, key: Key) {
    match key {
        Key::Char(character) => {
            state.auth_input.insert(&character.to_string());
            state.auth_error = None;
        }
        Key::Backspace => state.auth_input.backspace(),
        Key::Delete => state.auth_input.delete(),
        Key::Left => state.auth_input.move_left(),
        Key::Right => state.auth_input.move_right(),
        Key::Home => state.auth_input.home(),
        Key::End => state.auth_input.end(),
        _ => {}
    }
}

/// Stable session identifier: process id plus a timestamp. No content is
/// included and nothing is persisted by default.
fn new_session_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{:x}", std::process::id(), nanos)
}

/// Enter the chat workspace. Requires a usable credential.
pub fn enter_chat(state: &mut AppState) {
    state.screen = Screen::Chat;
    state.palette_open = false;
    state.follow_tail = true;
}

/// Save the current viewport under the active session, if any.
fn remember_viewport(state: &mut AppState) {
    if let Some(session) = &state.active_session {
        state
            .saved_viewports
            .insert(session.id.clone(), (state.scroll_top, state.follow_tail));
    }
}

/// Load the viewport of the current conversation, or a clean one. The last
/// frame's measurement belonged to the previous conversation and is dropped.
fn restore_viewport(state: &mut AppState) {
    let saved = state
        .active_session
        .as_ref()
        .and_then(|session| state.saved_viewports.get(&session.id).copied());
    match saved {
        Some((scroll_top, follow_tail)) => {
            state.scroll_top = scroll_top;
            state.follow_tail = follow_tail;
        }
        None => {
            state.scroll_top = 0;
            state.follow_tail = true;
        }
    }
    state.max_scroll = 0;
}

/// Apply one finished background operation. The same path serves the
/// synchronous test scheduler, so a deferred result cannot behave differently
/// from an inline one.
fn background_result(state: &mut AppState, result: BackgroundResult) -> Vec<Effect> {
    match result {
        BackgroundResult::ClipboardRead(read) => {
            match read {
                Ok(text) if !text.is_empty() => {
                    state.composer.insert(&text);
                    state.suggestions_dismissed = false;
                }
                Ok(_) => state.notify(NoticeKind::Warning, "Clipboard is empty."),
                Err(error) => state.notify(NoticeKind::Error, error),
            }
            Vec::new()
        }
        BackgroundResult::ClipboardWrite {
            label,
            shown,
            result,
        } => {
            match result {
                Ok(()) => state.notify(
                    NoticeKind::Success,
                    format!("Copied {label} ({shown} characters)."),
                ),
                Err(error) => state.notify(NoticeKind::Error, error),
            }
            Vec::new()
        }
        BackgroundResult::PreferencesSaved(result) => {
            if let Err(error) = result {
                let note = format!("preference not saved: {error}");
                match &mut state.notice {
                    Some(notice) => {
                        notice.text.push_str(" (");
                        notice.text.push_str(&note);
                        notice.text.push(')');
                    }
                    None => state.notify(NoticeKind::Warning, note),
                }
            }
            Vec::new()
        }
        BackgroundResult::SessionDeleted {
            project_id,
            id,
            result,
        } => {
            state.pending_deletes.retain(|pending| pending != &id);
            // A newer workspace owns the screen: a late answer from the old
            // one is dropped, never applied to the conversation now shown.
            if state.project_id != project_id {
                return Vec::new();
            }
            match result {
                Ok(()) => {
                    if state.active_session.as_ref().map(|s| s.id.as_str()) == Some(id.as_str()) {
                        start_new_conversation(state);
                    }
                    state.notify(NoticeKind::Success, "Conversation deleted.");
                    vec![Effect::RefreshSessions {
                        query: state.sidebar_search.trimmed().to_string(),
                    }]
                }
                Err(error) => {
                    state.notify(
                        NoticeKind::Error,
                        format!(
                            "history error: {error}. The conversation was not deleted and is still listed."
                        ),
                    );
                    Vec::new()
                }
            }
        }
        // Credential outcomes are applied with the auth state by the caller.
        BackgroundResult::CredentialSaved { .. } | BackgroundResult::CredentialDeleted { .. } => {
            Vec::new()
        }
    }
}

/// The one transition for starting a new conversation, shared by `/new`, the
/// sidebar's New chat entry and its keyboard action.
///
/// It detaches the previous session so nothing can append to or rename it,
/// resets conversation-scoped state and keeps process-wide state: credential,
/// monotonic request IDs, project identity and preferences. Returns `false`
/// (changing nothing) while a request is active.
pub fn start_new_conversation(state: &mut AppState) -> bool {
    if state.chat_phase.is_active() {
        state.notify(
            NoticeKind::Warning,
            "Cancel the active request before starting a new conversation.",
        );
        return false;
    }
    if state.tool_busy() {
        state.notify(
            NoticeKind::Warning,
            "Wait for the project tool or press Esc to cancel it before starting a new conversation.",
        );
        return false;
    }
    remember_viewport(state);
    state.conversation_generation += 1;
    state.active_session = None;
    // A fresh conversation has no unsaved transcript carried from another
    // storage mode.
    state.history_hold = false;
    state.transcript.clear();
    state.chat_phase = ChatPhase::Idle;
    state.turn_id = 1;
    state.last_usage = None;
    state.scroll_top = 0;
    state.max_scroll = 0;
    state.follow_tail = true;
    state.composer.clear();
    state.parked_draft = None;
    state.slash_selected = 0;
    state.suggestions_dismissed = false;
    state.palette_open = false;
    state.last_click = None;
    // A filter typed for the previous conversation is stale in a new one.
    clear_sidebar_filter(state);
    state.sidebar_new_selected = state.sidebar_open;
    // Agent presentation belongs to the detached conversation too: a stale
    // outcome, usage, evidence, timing or progress from the previous
    // conversation must never appear beside the new one.
    state.agent_active = None;
    state.agent_state = None;
    state.agent_started_ms = None;
    state.agent_answer_open = false;
    state.agent_progress = None;
    state.agent_tool_label = None;
    state.agent_tool_stream = None;
    state.agent_first_event_ms = None;
    state.agent_first_text_ms = None;
    state.agent_render_latency_ms = None;
    state.pending_repair = None;
    state.request_started_ms = None;
    state.last_request_elapsed_ms = None;
    state.last_task_outcome = None;
    state.last_agent_run = None;
    state.last_agent_evidence.clear();
    state.agent_usage = crate::provider::UsageAccumulator::default();
    state.last_verification = None;
    // A notice belonged to the previous conversation's run.
    state.notice = None;
    true
}

/// Clear the sidebar filter while keeping the highlighted conversation the
/// same one: the selection is an identity, not a row number.
fn clear_sidebar_filter(state: &mut AppState) {
    let selected_id = state
        .filtered_sessions()
        .get(state.sidebar_selected)
        .map(|session| session.id.clone());
    state.sidebar_search.clear();
    state.sidebar_mode = SidebarMode::Browse;
    if let Some(id) = selected_id {
        if let Some(index) = state
            .filtered_sessions()
            .iter()
            .position(|session| session.id == id)
        {
            state.sidebar_selected = index;
        }
    }
    normalize_sidebar(state);
}

/// Conversation context for the next provider request. Cancelled partial
/// responses are excluded by default so a truncated answer is not treated as
/// established context.
fn history_messages(state: &AppState) -> Vec<crate::chat::Message> {
    state
        .transcript
        .iter()
        .filter(|entry| !entry.cancelled && entry.role != ChatRole::Activity)
        .map(|entry| crate::chat::Message {
            role: match entry.role {
                ChatRole::User => crate::chat::Role::User,
                ChatRole::Assistant | ChatRole::Activity => crate::chat::Role::Assistant,
            },
            content: entry.text.clone(),
        })
        .collect()
}

/// Suggestions shown above the composer for a partial slash command.
pub fn slash_suggestions(state: &AppState) -> Vec<Command> {
    let text = state.composer.text();
    if !text.starts_with('/') || text.contains('\n') {
        return Vec::new();
    }
    if text.contains(' ') {
        // `/atlas <partial subcommand>`: complete the whole draft.
        return commands::argument_matching(&text);
    }
    commands::matching(&text)
}

fn complete_slash(state: &mut AppState) {
    let suggestions = slash_suggestions(state);
    if suggestions.is_empty() {
        return;
    }
    let index = state.slash_selected.min(suggestions.len() - 1);
    let name = suggestions[index].name;
    if state.composer.text() != name {
        state.composer.clear();
        state.composer.insert(name);
        state.slash_selected = 0;
    }
}

fn chat_send(state: &mut AppState) -> Vec<Effect> {
    // The exact draft is submitted: intentional leading indentation, empty
    // lines and trailing newlines are the user's text, not noise to trim.
    let text = state.composer.text();
    if text.trim().is_empty() {
        return Vec::new();
    }
    // Commands stay available while a request runs (quit, status, cancel by
    // /new's refusal); only ordinary messages wait for the active request.
    let trimmed = text.trim();
    // A command is one deliberate line. A pasted block that happens to start
    // with "/" is message text, never a command whose arguments are silently
    // dropped.
    if trimmed.starts_with('/') && !trimmed.contains('\n') {
        state.composer.clear();
        return execute_command(state, trimmed);
    }
    if state.chat_phase.is_active() {
        // Never lose input while a request runs: a line break from a paste
        // that arrived as key events stays in the draft instead of vanishing.
        if !state.composer.is_empty() {
            state.composer.insert("\n");
        }
        return Vec::new();
    }
    // A credential-like paste is refused before it is sent, displayed as a
    // turn or written to history. The draft is kept so it can be edited.
    if let Some(found) = crate::privacy::find(&text) {
        state.notify(
            NoticeKind::Error,
            format!(
                "This message looks like it contains a {}. It was not sent or saved. Remove the credential or use /login to store a key.",
                found.kind.label()
            ),
        );
        return Vec::new();
    }
    // "Fix A but do not modify any files" asks for two incompatible things.
    // The terminal asks before anything runs; the draft stays editable.
    if state.project_access == ProjectAccess::Trusted {
        let intent = crate::agent::edit_intent(&text);
        if intent.is_conflict() {
            state.notify(
                NoticeKind::Warning,
                format!(
                    "This request asks for a change (\"{}\") and also says not to modify files. Clarify which one you mean; nothing was sent.",
                    intent.verb.unwrap_or("edit")
                ),
            );
            return Vec::new();
        }
    }
    let request_id = state.next_request_id;
    state.next_request_id += 1;
    state.turn_id += 1;
    state.request_started_ms = Some(state.elapsed_ms);
    state.last_request_elapsed_ms = None;
    state.agent_last_event_ms = state.elapsed_ms;
    state.agent_progress = None;
    // Content-free stream measurements for this run.
    state.agent_tool_label = None;
    state.agent_tool_stream = None;
    state.agent_first_event_ms = None;
    state.agent_first_text_ms = None;
    state.agent_render_latency_ms = None;
    // With an authorized project, an ordinary question runs through the
    // engine agent loop (the model decides whether tools are useful).
    // Without one, it stays a plain chat request.
    let agent = state.project_access == ProjectAccess::Trusted;
    let history = history_messages(state);
    if !agent {
        let mut messages = history.clone();
        messages.push(crate::chat::Message {
            role: crate::chat::Role::User,
            content: text.clone(),
        });
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, &text));
        state
            .transcript
            .push(TranscriptEntry::owned(ChatRole::Assistant, "", request_id));
        state.composer.clear();
        state.slash_selected = 0;
        state.chat_phase = ChatPhase::Connecting { request_id };
        state.follow_tail = true;
        let mut effects = vec![Effect::SendChat {
            request_id,
            messages,
        }];
        // Local history only; a session is created on first use by the loop.
        if state.history_writes_enabled() {
            effects.push(Effect::AppendHistory {
                session_id: state
                    .active_session
                    .as_ref()
                    .map(|session| session.id.clone()),
                title: Some(crate::session_store::title_from_message(&text)),
                turn: state.turn_id as u32,
                role: "user",
                content: text,
                state: crate::session_store::MessageState::Completed,
                usage_json: None,
            });
        }
        return effects;
    }

    state
        .transcript
        .push(TranscriptEntry::new(ChatRole::User, &text));
    state.composer.clear();
    state.slash_selected = 0;
    state.chat_phase = ChatPhase::Connecting { request_id };
    state.agent_active = Some(request_id);
    // This run belongs to the conversation open right now; a later switch
    // makes its late events stale.
    state.agent_generation = state.conversation_generation;
    state.agent_answer_open = false;
    state.agent_state = Some(crate::agent::AgentState::Preparing);
    state.agent_started_ms = Some(state.elapsed_ms);
    state.agent_usage = crate::provider::UsageAccumulator::default();
    state.last_task_outcome = None;
    state.follow_tail = true;
    let mut effects = vec![Effect::StartAgent {
        request_id,
        question: text.clone(),
        history,
    }];
    if state.history_writes_enabled() {
        effects.push(Effect::AppendHistory {
            session_id: state
                .active_session
                .as_ref()
                .map(|session| session.id.clone()),
            title: Some(crate::session_store::title_from_message(&text)),
            turn: state.turn_id as u32,
            role: "user",
            content: text,
            state: crate::session_store::MessageState::Completed,
            usage_json: None,
        });
    }
    effects
}

fn execute_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let name = text.split_whitespace().next().unwrap_or(text);
    match commands::find(name).map(|command| command.name) {
        Some("/quit") => vec![Effect::Quit],
        Some("/clear") => {
            // /clear is the same detach-and-reset transition as /new: the
            // visible context is cleared and the stored conversation is
            // detached, never deleted and never appended to again. /new and
            // /clear differ only in wording; deletion is a separate action.
            // Refused mid-request for the same reason as /new: a late stream
            // must never land in a conversation it did not start in.
            if start_new_conversation(state) {
                state.notify(
                    NoticeKind::Success,
                    "Conversation cleared and detached. The previous conversation stays saved; /chats can reopen it, and only deleting removes it.",
                );
                vec![Effect::RefreshSessions {
                    query: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        Some("/new") => {
            // Never submits a pending draft and never mixes request histories:
            // the request ID keeps increasing and the transcript restarts.
            let had_text = !state.composer.is_empty();
            if start_new_conversation(state) {
                state.notify(
                    NoticeKind::Info,
                    if had_text {
                        "New conversation. The draft was cleared, not sent."
                    } else {
                        "New conversation."
                    },
                );
                vec![Effect::RefreshSessions {
                    query: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        Some("/status") => {
            let usage = state
                .last_usage
                .as_ref()
                .map(|usage| {
                    format!(
                        "prompt {}, completion {}",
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
                .unwrap_or_else(|| String::from("no usage recorded"));
            state.notify(
                NoticeKind::Info,
                format!(
                    "connection: {} | request: {} | model: {} | usage: {usage}",
                    state.connection.label,
                    state.chat_phase.label(),
                    state.last_model.as_deref().unwrap_or("subq-savant-1.4")
                ),
            );
            // The detailed surface for cumulative run accounting.
            if let Some(run) = &state.last_agent_run {
                let mut lines = vec![
                    format!("last agent run · {}", run.stop.label()),
                    format!("duration   {:.1}s", run.total_ms as f64 / 1000.0),
                    format!("requests   {} · tools {}", run.requests, run.tool_calls),
                    format!("usage      {}", run.usage.summary()),
                ];
                lines.extend(run.observations.iter().cloned());
                state.tool_output = Some(OutputPanel::info("status · provider usage", lines));
            }
            Vec::new()
        }
        Some("/login") => {
            state.auth_return = Screen::Chat;
            enter_auth(state);
            Vec::new()
        }
        Some("/logout") => vec![Effect::Logout],
        Some("/demo") => {
            state.offline_return = Screen::Chat;
            enter_offline(state);
            Vec::new()
        }
        Some("/copy") => {
            // Keyboard equivalent of clicking a code block header. The raw
            // transcript text is re-rendered, and the exact original source
            // is copied - never the display formatting.
            let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            let requested = if argument.is_empty() {
                None
            } else {
                match argument.parse::<usize>() {
                    Ok(number) => Some(number),
                    Err(_) => {
                        state.notify(
                            NoticeKind::Error,
                            format!(
                                "Not a code block number: {argument:?}. Use /copy or /copy <n>."
                            ),
                        );
                        return Vec::new();
                    }
                }
            };
            let blocks: Vec<crate::tui::markdown::CodeBlock> = state
                .transcript
                .iter()
                .rev()
                .find(|entry| entry.role == ChatRole::Assistant)
                .map(|entry| {
                    crate::tui::markdown::render(
                        &entry.text,
                        80,
                        &crate::tui::theme::Theme::graphite(),
                        true,
                    )
                    .code_blocks
                })
                .unwrap_or_default();
            if blocks.is_empty() {
                state.notify(NoticeKind::Warning, "No code block to copy yet.");
                return Vec::new();
            }
            let index = match requested {
                Some(number) if number >= 1 && number <= blocks.len() => number - 1,
                Some(_) => {
                    state.notify(
                        NoticeKind::Error,
                        format!("Code block number out of range (1..{}).", blocks.len()),
                    );
                    return Vec::new();
                }
                None => blocks.len() - 1,
            };
            let block = blocks[index].clone();
            vec![Effect::ClipboardWrite {
                text: block.source,
                label: format!("code block {} ({})", index + 1, block.language),
            }]
        }
        Some("/project") => project_command(state, text),
        Some("/home") => {
            enter_home(state);
            Vec::new()
        }
        Some("/open") => open_picker(state),
        Some("/projects") => {
            state.recent = Some(RecentState::loading());
            vec![Effect::LoadRecentProjects]
        }
        Some("/explorer") => {
            state.sidebar_open = true;
            state.composer_focused = false;
            state.sidebar_view = SidebarView::Files;
            explorer_ensure_root(state)
        }
        Some("/account") => {
            state.account_return = Screen::Chat;
            state.account_selected = 0;
            state.screen = Screen::Account;
            Vec::new()
        }
        Some("/files") => files_command(state, text),
        Some("/atlas") => atlas_command(state, text),
        Some("/read") => read_command(state, text),
        Some("/search-code") => search_code_command(state, text),
        Some("/recover") => {
            if state.history_mode == crate::session_store::HistoryMode::SessionOnly {
                state.notify(
                    NoticeKind::Info,
                    "History is off: no checkpoints were stored, so there is nothing to recover.",
                );
                Vec::new()
            } else if state.recovery.is_some() {
                Vec::new()
            } else {
                vec![Effect::DiscoverRecoveries {
                    workspace_id: state.project_id.clone(),
                    workspace_root: state.project_dir.clone(),
                }]
            }
        }
        Some("/evidence") => {
            match &state.last_agent_run {
                None => state.notify(
                    NoticeKind::Info,
                    "No completed agent run in this session. In a trusted project, ask a question first.",
                ),
                Some(run) => {
                    let mut lines = Vec::new();
                    match &run.stop {
                        AgentStopReason::ProviderAccessDenied => lines.push(String::from(
                            "provider sharing was denied: no project content was sent. Local workspace trust is separate and does not authorize transmission (/project share session allows it).",
                        )),
                        AgentStopReason::ProviderAccessRevoked => lines.push(String::from(
                            "provider sharing was revoked mid-run; the run stopped before its next transfer.",
                        )),
                        AgentStopReason::Cancelled => lines.push(String::from(
                            "the run was cancelled before it finished.",
                        )),
                        AgentStopReason::Failed(detail) => {
                            lines.push(format!("the run failed: {detail}"))
                        }
                        AgentStopReason::BudgetExhausted(detail) => {
                            lines.push(format!("the run stopped at its budget: {detail}"))
                        }
                        AgentStopReason::NoProgress(detail) => {
                            lines.push(format!("the run stopped to avoid a loop: {detail}"))
                        }
                        AgentStopReason::Completed if run.observations.is_empty() => lines.push(
                            String::from(
                                "the run answered without project tools; there is no project evidence.",
                            ),
                        ),
                        AgentStopReason::Completed => {}
                    }
                    if run.observations.is_empty() {
                        lines.push(String::from("evidence   none observed"));
                    } else {
                        lines.push(String::from("evidence"));
                        for reference in &run.observations {
                            lines.push(format!("  {reference}"));
                        }
                    }
                    lines.push(format!(
                        "requests   {} · tool calls {}",
                        run.requests, run.tool_calls
                    ));
                    lines.push(format!(
                        "duration   {:.1}s",
                        run.total_ms as f64 / 1000.0
                    ));
                    lines.push(format!("usage      {}", run.usage.summary()));
                    state.tool_output =
                        Some(OutputPanel::info("evidence · last agent run", lines));
                }
            }
            Vec::new()
        }
        Some("/chats") => toggle_sidebar(state),
        Some("/resume") => {
            if !state.sidebar_open {
                state.sidebar_open = true;
                state.composer_focused = false;
                return vec![Effect::RefreshSessions {
                    query: String::new(),
                }];
            }
            open_selected_session(state)
        }
        Some("/rename") => {
            let title = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            match (&state.active_session, title.is_empty()) {
                (Some(session), false) => {
                    let id = session.id.clone();
                    vec![Effect::RenameSession {
                        id,
                        title: title.to_string(),
                    }]
                }
                (None, _) => {
                    state.notify(NoticeKind::Warning, "No active conversation to rename.");
                    Vec::new()
                }
                (_, true) => {
                    state.sidebar_open = true;
                    state.sidebar_mode = SidebarMode::Rename;
                    Vec::new()
                }
            }
        }
        Some("/search") => {
            let query = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            state.sidebar_open = true;
            state.composer_focused = false;
            state.sidebar_mode = SidebarMode::Search;
            state.sidebar_search = TextBuffer::with_text(query);
            vec![Effect::RefreshSessions {
                query: query.to_string(),
            }]
        }
        Some("/legacy") => {
            let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            if let Some(prefix) = argument.strip_prefix("adopt ") {
                vec![Effect::AdoptLegacy {
                    prefix: prefix.trim().to_string(),
                    project_id: state.project_id.clone(),
                }]
            } else {
                vec![Effect::ListLegacy {
                    name: state.project.clone(),
                }]
            }
        }
        Some("/history") => {
            let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            use crate::session_store::HistoryMode;
            match argument {
                "" => {
                    // The sidebar is where storage status is visible. Opening
                    // the unfiltered history view clears a stale filter from an
                    // earlier search instead of silently hiding conversations.
                    state.sidebar_open = true;
                    state.composer_focused = false;
                    clear_sidebar_filter(state);
                    let (history_override, _) =
                        crate::tui::preferences::Preferences::env_overridden();
                    let override_note = if history_override {
                        " RECALL_HISTORY is set and overrides the saved preference on launch."
                    } else {
                        ""
                    };
                    let location = match state.history_mode {
                        HistoryMode::Local => format!(
                            "Saved at {}.",
                            crate::platform::PlatformPaths::resolve()
                                .history_db()
                                .display()
                        ),
                        HistoryMode::SessionOnly => {
                            String::from("Kept in memory for this session.")
                        }
                    };
                    state.notify(
                        NoticeKind::Info,
                        format!(
                            "History: {}. {location} Local only - never used for training or sent anywhere.{override_note}",
                            state.history_mode.label()
                        ),
                    );
                    vec![Effect::RefreshSessions {
                        query: String::new(),
                    }]
                }
                "on" => vec![
                    Effect::SetHistoryMode(HistoryMode::Local),
                    Effect::SavePreferences,
                ],
                "off" => vec![
                    Effect::SetHistoryMode(HistoryMode::SessionOnly),
                    Effect::SavePreferences,
                ],
                "save" => save_conversation(state),
                other => {
                    state.notify(
                        NoticeKind::Error,
                        format!(
                            "Unknown /history argument {other:?}. Use /history, /history on or /history off."
                        ),
                    );
                    Vec::new()
                }
            }
        }
        Some("/settings") => {
            let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
            if !argument.is_empty() {
                state.notify(
                    NoticeKind::Error,
                    format!("/settings takes no arguments (got {argument:?})."),
                );
                return Vec::new();
            }
            state.preferences_open = true;
            state.preferences_selected = 0;
            state.preferences_hover = None;
            Vec::new()
        }
        Some("/help") => {
            let mut help = String::from("Commands: ");
            for command in commands::COMMANDS {
                help.push_str(command.name);
                help.push(' ');
            }
            help.push_str("| Enter newline in multiline mode · Ctrl+S sends · Alt+Enter/Shift+Enter newline · Ctrl+E toggles multiline · Esc cancel or close popup · Ctrl+K palette · Ctrl+N new chat · Ctrl+B sidebar · PgUp/PgDn scroll · Ctrl+L latest · Ctrl+V paste · Ctrl+Z undo · /copy copies the last code block");
            state.notify(NoticeKind::Info, help);
            Vec::new()
        }
        _ => {
            state.notify(
                NoticeKind::Error,
                format!("Unknown command {name}. /help lists commands."),
            );
            Vec::new()
        }
    }
}

/// `/history save`: the one explicit way an in-memory transcript becomes
/// stored history. Never automatic: a conversation carried over from
/// session-only mode is only written when the owner asks for it.
fn save_conversation(state: &mut AppState) -> Vec<Effect> {
    use crate::session_store::MessageState;
    if state.chat_phase.is_active() {
        state.notify(
            NoticeKind::Warning,
            "Finish or cancel the active request before saving the conversation.",
        );
        return Vec::new();
    }
    if state.history_mode != crate::session_store::HistoryMode::Local {
        state.notify(
            NoticeKind::Warning,
            "History is session-only: nothing can be saved. Run /history on first.",
        );
        return Vec::new();
    }
    if state.active_session.is_some() {
        state.notify(
            NoticeKind::Info,
            "This conversation is already saved; new messages are appended to it.",
        );
        return Vec::new();
    }
    let entries: Vec<&TranscriptEntry> = state
        .transcript
        .iter()
        .filter(|entry| entry.role != ChatRole::Activity && !entry.text.is_empty())
        .collect();
    if entries.is_empty() {
        state.notify(
            NoticeKind::Info,
            "Nothing to save: the conversation is empty.",
        );
        return Vec::new();
    }
    if let Some(found) = entries
        .iter()
        .find_map(|entry| crate::privacy::find(&entry.text))
    {
        state.notify(
            NoticeKind::Error,
            format!(
                "Not saved: the conversation contains what looks like a {}. Remove it first.",
                found.kind.label()
            ),
        );
        return Vec::new();
    }
    let title = entries
        .iter()
        .find(|entry| entry.role == ChatRole::User)
        .map(|entry| crate::session_store::title_from_message(&entry.text))
        .unwrap_or_else(|| String::from("New conversation"));
    let mut turn = 0u32;
    let mut messages = Vec::new();
    for entry in entries {
        let role = if entry.role == ChatRole::User {
            turn += 1;
            "user"
        } else {
            "assistant"
        };
        messages.push(SaveMessage {
            turn: turn.max(1),
            role,
            content: entry.text.clone(),
            state: if entry.cancelled {
                MessageState::Cancelled
            } else {
                MessageState::Completed
            },
        });
    }
    vec![Effect::SaveConversation { title, messages }]
}

/// `/project`: show the workspace, or change this session's authorization.
fn project_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
    match argument {
        "" => {
            state.tool_output = Some(OutputPanel::info(
                format!("project · {}", state.project),
                project_details(state),
            ));
            Vec::new()
        }
        "trust" => {
            if let Some(reason) = &state.project_blocked {
                state.notify(
                    NoticeKind::Warning,
                    format!("Cannot authorize this location: {reason}."),
                );
                return Vec::new();
            }
            if state.project_access == ProjectAccess::Trusted {
                state.notify(
                    NoticeKind::Info,
                    "Project inspection is already authorized.",
                );
                return Vec::new();
            }
            state.project_access = ProjectAccess::Trusted;
            state.notify(
                NoticeKind::Success,
                format!(
                    "Project inspection authorized for this session: {}. Reads only - writes need per-change approval and no command runs.",
                    state.project
                ),
            );
            Vec::new()
        }
        "untrust" => {
            state.project_access = ProjectAccess::Untrusted;
            state.notify(
                NoticeKind::Info,
                "Project inspection authorization withdrawn for this session.",
            );
            Vec::new()
        }
        share if share == "share" || share.starts_with("share ") => {
            let mode = share.strip_prefix("share").unwrap_or("").trim();
            match mode {
                "" => state.notify(
                    NoticeKind::Info,
                    format!(
                        "Provider sharing: {}. Sending project excerpts to the model requires an approval per run or /project share session.",
                        state.provider_consent.label()
                    ),
                ),
                "session" | "on" => {
                    state.provider_consent.grant_session();
                    state.notify(
                        NoticeKind::Info,
                        "Provider sharing allowed for this session. Excluded files are still never read.",
                    );
                }
                "off" | "revoke" => {
                    state.provider_consent.revoke();
                    state.notify(
                        NoticeKind::Warning,
                        "Provider sharing revoked. An active run stops before its next transfer.",
                    );
                }
                other => state.notify(
                    NoticeKind::Error,
                    format!(
                        "Unknown /project share argument {other:?}. Use /project share, /project share session or /project share off."
                    ),
                ),
            }
            Vec::new()
        }
        other => {
            state.notify(
                NoticeKind::Error,
                format!("Unknown /project argument {other:?}. Use /project, /project trust or /project untrust."),
            );
            Vec::new()
        }
    }
}

/// The `/project` panel: name, identity, root and access state. No file
/// content is read to build it.
fn project_details(state: &AppState) -> Vec<String> {
    let mut lines = vec![
        format!("name       {}", state.project),
        format!("identity   {}", state.project_id),
        format!("root       {}", state.project_dir.display()),
    ];
    match (&state.project_kind, &state.project_blocked) {
        (_, Some(reason)) => lines.push(format!("workspace  unavailable: {reason}")),
        (Some(kind), None) => lines.push(format!("workspace  {} root", kind.label())),
        (None, None) => lines.push(String::from("workspace  unavailable")),
    }
    lines.push(format!(
        "access     {} (this session)",
        state.project_access.label()
    ));
    if state.project_access == ProjectAccess::Trusted {
        lines.push(String::from(
            "tools      enabled: list, search, read (read-only)",
        ));
    } else {
        lines.push(String::from(
            "tools      locked - run /project trust to authorize reading",
        ));
    }
    lines.push(format!(
        "writes     {} - every file change needs its own approval",
        if state.project_access == ProjectAccess::Trusted {
            "proposal review enabled"
        } else {
            "locked with inspection"
        }
    ));
    lines.push(String::from(
        "commands   not authorized - no process runs from this session",
    ));
    lines.push(String::from(
        "privacy    tool output stays local; it never enters the conversation or model context",
    ));
    lines.push(format!(
        "sharing    provider content: {} - ask a project question to approve per run",
        state.provider_consent.label()
    ));
    lines
}

/// Start one bounded tool operation, or explain why it cannot start.
fn begin_tool(state: &mut AppState, request: ToolRequest, title: String) -> Vec<Effect> {
    if state.project_access != ProjectAccess::Trusted {
        state.notify(
            NoticeKind::Warning,
            "Project inspection is not authorized. Run /project trust first.",
        );
        return Vec::new();
    }
    if state.tool_busy() {
        state.notify(
            NoticeKind::Warning,
            "A project tool is already running. Press Esc to cancel it.",
        );
        return Vec::new();
    }
    let request_id = state.next_request_id;
    state.next_request_id += 1;
    state.tool_active = Some(request_id);
    state.tool_output = Some(OutputPanel {
        title,
        lines: vec![String::from("working…")],
        scroll: 0,
        status: None,
        running: true,
    });
    vec![Effect::RunTool {
        request_id,
        request,
        purpose: ToolPurpose::Panel,
    }]
}

/// `/files [path] [--depth N]`
fn files_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
    let mut path = None;
    let mut depth = None;
    let mut words = argument.split_whitespace();
    while let Some(word) = words.next() {
        match word {
            "--depth" => match words.next().map(str::parse::<usize>) {
                Some(Ok(value)) if value >= 1 => depth = Some(value),
                _ => {
                    state.notify(
                        NoticeKind::Error,
                        "Usage: /files [path] [--depth N] (N is at least 1).",
                    );
                    return Vec::new();
                }
            },
            other if other.starts_with("--") => {
                state.notify(
                    NoticeKind::Error,
                    format!("Unknown /files option {other:?}. Usage: /files [path] [--depth N]."),
                );
                return Vec::new();
            }
            other if path.is_none() => path = Some(other.to_string()),
            other => {
                state.notify(
                    NoticeKind::Error,
                    format!(
                        "Unexpected /files argument {other:?}. Usage: /files [path] [--depth N]."
                    ),
                );
                return Vec::new();
            }
        }
    }
    let request = ToolRequest::list(
        crate::tools::new_operation_id(ToolKind::List),
        ListArgs {
            path: path.clone(),
            depth,
        },
        crate::tools::ToolLimits::listing(),
    );
    begin_tool(
        state,
        request,
        format!("files · {}", path.unwrap_or_else(|| String::from("."))),
    )
}

/// `/atlas [action] [target]`
///
/// Local and read-only: the graph is built from this workspace through the
/// same authorized scope as `/files`, and nothing is sent to a provider.
/// Browsing or querying never grants trust; `begin_tool` refuses an
/// untrusted workspace first.
fn atlas_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
    let words: Vec<String> = argument.split_whitespace().map(str::to_string).collect();
    let query = match crate::source_graph::AtlasQuery::parse(&words) {
        Ok(query) => query,
        Err(message) => {
            state.notify(NoticeKind::Error, format!("{message} (/atlas help)"));
            return Vec::new();
        }
    };
    if query == crate::source_graph::AtlasQuery::Help {
        state.tool_output = Some(OutputPanel::info(
            "atlas · help",
            crate::source_graph::query::help_lines(),
        ));
        return Vec::new();
    }
    let request = ToolRequest::atlas(
        crate::tools::new_operation_id(ToolKind::Atlas),
        crate::tools::AtlasArgs {
            query: query.clone(),
        },
        crate::tools::ToolLimits::atlas(),
    );
    begin_tool(state, request, format!("atlas · {}", query.intent()))
}

/// `/read <path> [start-line end-line]`
fn read_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
    let parts: Vec<&str> = argument.split_whitespace().collect();
    let (path, start_line, end_line) = match parts.as_slice() {
        [path] => (path.to_string(), None, None),
        [path, start, end] => match (start.parse::<usize>(), end.parse::<usize>()) {
            (Ok(start), Ok(end)) => (path.to_string(), Some(start), Some(end)),
            _ => {
                state.notify(
                    NoticeKind::Error,
                    "Line numbers must be positive integers: /read <path> <start> <end>.",
                );
                return Vec::new();
            }
        },
        _ => {
            state.notify(
                NoticeKind::Error,
                "Usage: /read <project-relative-path> [start-line end-line].",
            );
            return Vec::new();
        }
    };
    let request = ToolRequest::read(
        crate::tools::new_operation_id(ToolKind::Read),
        ReadArgs {
            path: path.clone(),
            start_line,
            end_line,
        },
        crate::tools::ToolLimits::reading(),
    );
    begin_tool(state, request, format!("read · {path}"))
}

/// `/search-code <query> [--regex] [-i] [--glob G] [--path P] [--context N]`
fn search_code_command(state: &mut AppState, text: &str) -> Vec<Effect> {
    let argument = text.split_once(' ').map(|pair| pair.1).unwrap_or("").trim();
    let mut query_words: Vec<&str> = Vec::new();
    let mut regex = false;
    let mut case_insensitive = false;
    let mut globs = Vec::new();
    let mut path = None;
    let mut context_lines = 2;
    let mut words = argument.split_whitespace();
    while let Some(word) = words.next() {
        match word {
            "--regex" => regex = true,
            "-i" | "--ignore-case" => case_insensitive = true,
            "--glob" => match words.next() {
                Some(glob) => globs.push(glob.to_string()),
                None => {
                    state.notify(NoticeKind::Error, "--glob needs a pattern value.");
                    return Vec::new();
                }
            },
            "--path" => match words.next() {
                Some(dir) => path = Some(dir.to_string()),
                None => {
                    state.notify(NoticeKind::Error, "--path needs a directory value.");
                    return Vec::new();
                }
            },
            "--context" => match words.next().map(str::parse::<usize>) {
                Some(Ok(value)) => context_lines = value,
                _ => {
                    state.notify(NoticeKind::Error, "--context needs a number.");
                    return Vec::new();
                }
            },
            other if other.starts_with("--") => {
                state.notify(
                    NoticeKind::Error,
                    format!("Unknown /search-code option {other:?}. Usage: /search-code <query> [--regex] [-i] [--glob G] [--path P] [--context N]."),
                );
                return Vec::new();
            }
            other => query_words.push(other),
        }
    }
    let query = query_words.join(" ");
    if query.trim().is_empty() {
        state.notify(
            NoticeKind::Error,
            "Usage: /search-code <query> [--regex] [-i] [--glob G] [--path P] [--context N].",
        );
        return Vec::new();
    }
    let request = ToolRequest::search(
        crate::tools::new_operation_id(ToolKind::Search),
        SearchArgs {
            query: query.clone(),
            regex,
            case_insensitive,
            path,
            globs,
            context_lines,
        },
        crate::tools::ToolLimits::search(),
    );
    begin_tool(state, request, format!("search · {query:?}"))
}

/// Stop the active tool: mark the panel cancelled and ask the worker.
fn cancel_tool(state: &mut AppState) -> Vec<Effect> {
    let Some(request_id) = state.tool_active.take() else {
        return Vec::new();
    };
    if let Some(panel) = &mut state.tool_output {
        panel.running = false;
        panel.status = Some(ToolStatus::Cancelled);
        panel.lines.push(String::from("… cancellation requested"));
    }
    state.notify(NoticeKind::Info, "Cancelling the project tool…");
    vec![Effect::CancelTool { request_id }]
}

/// A terminal tool event. Stale or cancelled operations are dropped by
/// identity, so a late result can never appear in another conversation.
fn tool_finished(state: &mut AppState, request_id: u64, outcome: &ToolOutcome) -> Vec<Effect> {
    // Explorer listings and previews are not chat-owned panel output.
    if let Some((pending_id, path)) = state.explorer.pending.clone() {
        if pending_id == request_id {
            state.explorer.pending = None;
            explorer_listing_loaded(state, &path, outcome);
            return Vec::new();
        }
    }
    if state.explorer.preview_pending == Some(request_id) {
        state.explorer.preview_pending = None;
        let mut lines = outcome.detail_lines();
        if lines.is_empty() {
            lines.push(outcome.summary());
        }
        let title = outcome
            .read
            .as_ref()
            .map(|read| read.path.clone())
            .unwrap_or_else(|| String::from("file"));
        state.tool_output = Some(OutputPanel {
            title: format!("preview · {title}"),
            lines,
            scroll: 0,
            status: Some(outcome.status),
            running: false,
        });
        return Vec::new();
    }
    if state.tool_active != Some(request_id) {
        return Vec::new();
    }
    state.tool_active = None;
    let mut lines = outcome.detail_lines();
    if lines.is_empty() {
        lines.push(outcome.summary());
    }
    if let Some(panel) = &mut state.tool_output {
        panel.running = false;
        panel.status = Some(outcome.status);
        panel.lines = lines;
        panel.scroll = 0;
    }
    let kind = match outcome.status {
        ToolStatus::Succeeded => NoticeKind::Success,
        ToolStatus::Partial => NoticeKind::Warning,
        ToolStatus::Failed => NoticeKind::Error,
        ToolStatus::Cancelled => NoticeKind::Info,
    };
    state.notify(kind, outcome.summary());
    Vec::new()
}

// ---- Agent run events ----

/// The activity group for one run, created on first use.
fn activity_entry(state: &mut AppState, request_id: u64) -> &mut TranscriptEntry {
    let existing = state
        .transcript
        .iter()
        .rposition(|entry| entry.role == ChatRole::Activity && entry.owned_by(request_id));
    match existing {
        Some(index) => &mut state.transcript[index],
        None => {
            state.transcript.push(TranscriptEntry::owned(
                ChatRole::Activity,
                "Inspecting project…",
                request_id,
            ));
            state.transcript.last_mut().expect("just pushed")
        }
    }
}

fn recovery_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(mut prompt) = state.recovery.clone() else {
        return Vec::new();
    };
    if prompt.busy {
        // The request is in flight; Esc only hides the prompt.
        if key == Key::Esc {
            state.recovery = None;
        }
        return Vec::new();
    }
    // A pasted key stream cannot reconcile a write: shortcuts and Enter only
    // act after explicit navigation.
    if !prompt.armed
        && matches!(
            key,
            Key::Enter | Key::Char('i') | Key::Char('r') | Key::Char('d')
        )
    {
        state.recovery = Some(prompt);
        state.notify(
            NoticeKind::Info,
            "Use Tab or the arrows to choose an action first; Enter activates the focused one.",
        );
        return Vec::new();
    }
    match key {
        Key::Esc => {
            state.recovery = None;
            Vec::new()
        }
        Key::Up => {
            prompt.armed = true;
            prompt.selected = prompt.selected.saturating_sub(1);
            prompt.details = false;
            prompt.scroll = 0;
            prompt.refresh_bar();
            state.recovery = Some(prompt);
            Vec::new()
        }
        Key::Down => {
            prompt.armed = true;
            prompt.selected = (prompt.selected + 1).min(prompt.entries.len().saturating_sub(1));
            prompt.details = false;
            prompt.scroll = 0;
            prompt.refresh_bar();
            state.recovery = Some(prompt);
            Vec::new()
        }
        Key::Left | Key::Right | Key::Tab | Key::BackTab => {
            prompt.armed = true;
            prompt
                .bar
                .move_by(if matches!(key, Key::Left | Key::BackTab) {
                    -1
                } else {
                    1
                });
            state.recovery = Some(prompt);
            Vec::new()
        }
        Key::PageUp => {
            prompt.scroll = prompt.scroll.saturating_sub(8);
            state.recovery = Some(prompt);
            Vec::new()
        }
        Key::PageDown => {
            prompt.scroll = prompt.scroll.saturating_add(8);
            state.recovery = Some(prompt);
            Vec::new()
        }
        Key::Char('i') => recovery_activate(state, prompt, ApprovalAction::Inspect),
        Key::Char('r') => recovery_activate(state, prompt, ApprovalAction::Resume),
        Key::Char('d') => recovery_activate(state, prompt, ApprovalAction::Dismiss),
        Key::Enter => match prompt.bar.focused_action() {
            Some(action) => recovery_activate(state, prompt, action),
            None => {
                state.recovery = Some(prompt);
                Vec::new()
            }
        },
        _ => {
            state.recovery = Some(prompt);
            Vec::new()
        }
    }
}

/// One explicit recovery action. Resume only reconciles; it never writes to
/// the workspace and never repeats an effect.
fn recovery_activate(
    state: &mut AppState,
    mut prompt: RecoveryPrompt,
    action: ApprovalAction,
) -> Vec<Effect> {
    match action {
        ApprovalAction::Inspect => {
            prompt.details = true;
            prompt.scroll = 0;
            state.recovery = Some(prompt);
            Vec::new()
        }
        ApprovalAction::Dismiss => {
            if prompt.selected < prompt.entries.len() {
                prompt.entries.remove(prompt.selected);
            }
            prompt.selected = prompt.selected.min(prompt.entries.len().saturating_sub(1));
            prompt.details = false;
            prompt.refresh_bar();
            if prompt.entries.is_empty() {
                state.recovery = None;
                state.notify(NoticeKind::Info, "Recovery list dismissed.");
            } else {
                state.recovery = Some(prompt);
            }
            Vec::new()
        }
        ApprovalAction::Resume => {
            let Some(entry) = prompt.selected_entry().cloned() else {
                state.recovery = Some(prompt);
                return Vec::new();
            };
            prompt.busy = true;
            prompt.details = true;
            prompt.refresh_bar();
            state.recovery = Some(prompt);
            vec![Effect::ReconcileRecovery {
                run_id: entry.run_id,
                workspace_root: state.project_dir.clone(),
            }]
        }
        _ => {
            state.recovery = Some(prompt);
            Vec::new()
        }
    }
}

fn recovery_mouse(state: &mut AppState, column: u16, row: u16) -> Vec<Effect> {
    let Some(mut prompt) = state.recovery.clone() else {
        return Vec::new();
    };
    let rect = layout::recovery_rect(ratatui::layout::Rect::new(0, 0, state.width, state.height));
    let bar = layout::recovery_bar_rect(rect);
    if let Some(index) = crate::tui::actions::action_at(&prompt.bar.buttons, bar, column, row) {
        prompt.bar.focus = index;
        prompt.armed = true;
        let action = prompt.bar.focused_action();
        state.recovery = Some(prompt);
        if let (Some(action), Some(current)) = (action, state.recovery.clone()) {
            return recovery_activate(state, current, action);
        }
        return Vec::new();
    }
    if let Some(index) = layout::recovery_row_at(rect, prompt.entries.len(), column, row) {
        prompt.selected = index;
        prompt.details = false;
        prompt.scroll = 0;
        prompt.armed = true;
        prompt.refresh_bar();
        state.recovery = Some(prompt);
    }
    Vec::new()
}

fn approval_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(mut prompt) = state.approval.clone() else {
        return Vec::new();
    };
    // Decisions never come from a pasted key stream: Enter and the letter
    // shortcuts only act after explicit navigation (Tab, arrows or a click).
    let shortcut = matches!(
        key,
        Key::Enter
            | Key::Char('y')
            | Key::Char('Y')
            | Key::Char('1')
            | Key::Char('2')
            | Key::Char('3')
    );
    if shortcut && !prompt.armed {
        state.approval = Some(prompt);
        state.notify(
            NoticeKind::Info,
            "Use Tab or the arrows to choose an action first; Enter activates the focused one.",
        );
        return Vec::new();
    }
    match key {
        Key::Esc | Key::Char('n') | Key::Char('N') => {
            resolve_approval(state, ApprovalDecision::Deny)
        }
        Key::Enter => {
            let decision = prompt.selected_decision();
            resolve_approval(state, decision)
        }
        Key::Left | Key::Up | Key::BackTab => {
            prompt.armed = true;
            prompt.selected = prompt.selected.saturating_sub(1);
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::Right | Key::Down | Key::Tab => {
            prompt.armed = true;
            prompt.selected = (prompt.selected + 1).min(2);
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::PageUp => {
            prompt.scroll = prompt.scroll.saturating_sub(5);
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::PageDown => {
            let max = prompt.max_scroll(state.width, state.height);
            prompt.scroll = (prompt.scroll + 5).min(max);
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::Home => {
            prompt.scroll = 0;
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::End => {
            prompt.scroll = prompt.max_scroll(state.width, state.height);
            state.approval = Some(prompt);
            Vec::new()
        }
        Key::Char('y') | Key::Char('1') => resolve_approval(state, ApprovalDecision::AllowOnce),
        Key::Char('Y') | Key::Char('2') => resolve_approval(state, ApprovalDecision::AllowSession),
        Key::Char('3') => resolve_approval(state, ApprovalDecision::Deny),
        Key::CtrlC => {
            state.approval = None;
            cancel_active(state, CancelReason::CtrlC)
        }
        _ => Vec::new(),
    }
}

fn resolve_approval(state: &mut AppState, decision: ApprovalDecision) -> Vec<Effect> {
    let Some(prompt) = state.approval.take() else {
        return Vec::new();
    };
    state.notify(
        NoticeKind::Info,
        format!("Project content sharing: {}.", decision.label()),
    );
    vec![Effect::ResolveApproval {
        request_id: prompt.request_id,
        decision,
    }]
}

fn patch_review_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(mut prompt) = state.patch_review.clone() else {
        return Vec::new();
    };
    let last = prompt.patch_count().saturating_sub(1);
    match key {
        // Esc is the explicit, safe decline - worded as such, never silent.
        Key::Esc => {
            prompt.reject_all();
            state.notify(
                NoticeKind::Warning,
                "Escape declined every file; nothing will be written.",
            );
            state.patch_review = Some(prompt);
            resolve_patch_review(state)
        }
        Key::CtrlC => {
            state.patch_review = None;
            cancel_active(state, CancelReason::CtrlC)
        }
        Key::Enter => {
            // In the diff region Enter toggles the selected file (reversible,
            // resolves nothing) - but only after explicit navigation, so a
            // split paste ending in Enter cannot decide anything. On the
            // action bar it activates the focused enabled action.
            if prompt.details_focus {
                if prompt.armed {
                    prompt.toggle_included(prompt.selected);
                    prompt.refresh_bar();
                } else {
                    state.notify(
                        NoticeKind::Info,
                        "Use Tab or the arrows first: a pasted key stream cannot decide a review.",
                    );
                }
                state.patch_review = Some(prompt);
                return Vec::new();
            }
            match prompt.bar.focused_action() {
                Some(action) => activate_review_action(state, prompt, action),
                None => {
                    state.notice = Some(Notice::new(
                        NoticeKind::Warning,
                        "Choose an action: Tab reaches the buttons, Enter activates one.",
                        state.elapsed_ms,
                    ));
                    state.patch_review = Some(prompt);
                    Vec::new()
                }
            }
        }
        Key::Tab | Key::BackTab | Key::Left | Key::Right => {
            prompt.armed = true;
            if matches!(key, Key::Tab | Key::BackTab) {
                prompt.details_focus = !prompt.details_focus;
                state.patch_review = Some(prompt);
                return Vec::new();
            }
            prompt.details_focus = false;
            prompt.bar.move_by(if key == Key::Left { -1 } else { 1 });
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Up | Key::Down => {
            prompt.armed = true;
            if prompt.details_focus {
                prompt.selected = if key == Key::Up {
                    prompt.selected.saturating_sub(1)
                } else {
                    (prompt.selected + 1).min(last)
                };
            } else {
                prompt.bar.move_by(if key == Key::Up { -1 } else { 1 });
            }
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Char(' ') => {
            prompt.armed = true;
            prompt.toggle_included(prompt.selected);
            prompt.refresh_bar();
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Char('y') => {
            if prompt.armed {
                prompt.toggle_included(prompt.selected);
                if prompt.decisions.get(prompt.selected) == Some(&Some(PatchDecision::Apply)) {
                    prompt.selected = (prompt.selected + 1).min(last);
                }
                prompt.refresh_bar();
            } else {
                state.notify(
                    NoticeKind::Info,
                    "Use Tab or the arrows first: a pasted key stream cannot decide a review.",
                );
            }
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Char('n') => {
            if prompt.armed {
                if let Some(decision) = prompt.decisions.get_mut(prompt.selected) {
                    *decision = Some(PatchDecision::Reject);
                }
                prompt.selected = (prompt.selected + 1).min(last);
                prompt.refresh_bar();
            }
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Char('a') => {
            if prompt.armed {
                prompt.include_all();
                prompt.refresh_bar();
            }
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Char('r') => {
            if prompt.armed {
                prompt.exclude_all();
                prompt.refresh_bar();
            }
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::PageUp => {
            prompt.scroll = prompt.scroll.saturating_sub(10);
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::PageDown => {
            let max = prompt.max_scroll(state.width, state.height);
            prompt.scroll = (prompt.scroll + 10).min(max);
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::Home => {
            prompt.scroll = 0;
            state.patch_review = Some(prompt);
            Vec::new()
        }
        Key::End => {
            prompt.scroll = prompt.max_scroll(state.width, state.height);
            state.patch_review = Some(prompt);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Run one action of the review's action bar. Every action is explicit; none
/// is implied by opening or closing the dialog.
fn activate_review_action(
    state: &mut AppState,
    mut prompt: PatchReviewPrompt,
    action: ApprovalAction,
) -> Vec<Effect> {
    match action {
        ApprovalAction::Reject | ApprovalAction::Discard => {
            prompt.exclude_all();
            state.patch_review = Some(prompt);
            resolve_patch_review(state)
        }
        ApprovalAction::VerifyChange | ApprovalAction::ApplyVerified => {
            prompt.include_all();
            state.patch_review = Some(prompt);
            resolve_patch_review(state)
        }
        ApprovalAction::IncludeAll => {
            prompt.include_all();
            prompt.refresh_bar();
            state.patch_review = Some(prompt);
            Vec::new()
        }
        ApprovalAction::ExcludeAll => {
            prompt.exclude_all();
            prompt.refresh_bar();
            state.patch_review = Some(prompt);
            Vec::new()
        }
        ApprovalAction::RejectAll => {
            prompt.exclude_all();
            state.notify(
                NoticeKind::Warning,
                "Every file was rejected; nothing will be written.",
            );
            state.patch_review = Some(prompt);
            resolve_patch_review(state)
        }
        ApprovalAction::Continue => {
            if prompt.pending_count() > 0 || prompt.included_count() == 0 {
                // The disabled reason is already on the button; keep the
                // dialog open rather than resolving anything.
                state.patch_review = Some(prompt);
                Vec::new()
            } else {
                state.patch_review = Some(prompt);
                resolve_patch_review(state)
            }
        }
        _ => {
            state.patch_review = Some(prompt);
            Vec::new()
        }
    }
}

/// Inner area of a modal panel drawn by `layout::patch_rect`.
fn modal_inner(width: u16, height: u16) -> ratatui::layout::Rect {
    let rect = layout::patch_rect(ratatui::layout::Rect::new(0, 0, width, height));
    ratatui::layout::Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    }
}

/// The action-bar button at a terminal position inside a modal.
fn modal_action_at(
    bar: &ActionBar,
    width: u16,
    height: u16,
    column: u16,
    row: u16,
) -> Option<usize> {
    let inner = modal_inner(width, height);
    let bar_height = crate::tui::actions::row_count(&bar.buttons, inner.width);
    let bar_area = ratatui::layout::Rect {
        x: inner.x,
        y: inner.y + inner.height.saturating_sub(bar_height),
        width: inner.width,
        height: bar_height,
    };
    crate::tui::actions::action_at(&bar.buttons, bar_area, column, row)
}

/// Pointer interaction with the execution and isolation approvals.
fn verification_mouse(state: &mut AppState, column: u16, row: u16) -> Vec<Effect> {
    let (width, height) = (state.width, state.height);
    if state.isolation.is_some() {
        let Some(mut prompt) = state.isolation.clone() else {
            return Vec::new();
        };
        prompt.armed = true;
        if let Some(index) = modal_action_at(&prompt.bar, width, height, column, row) {
            prompt.bar.focus = index;
            let allow = prompt.selected_choice();
            state.isolation = Some(prompt);
            return resolve_isolation(state, allow);
        }
        state.isolation = Some(prompt);
        return Vec::new();
    }
    let Some(mut prompt) = state.verification.clone() else {
        return Vec::new();
    };
    prompt.armed = true;
    if let Some(index) = modal_action_at(&prompt.bar, width, height, column, row) {
        prompt.bar.focus = index;
        let choice = prompt.selected_choice();
        state.verification = Some(prompt);
        return resolve_verification(state, choice);
    }
    state.verification = Some(prompt);
    Vec::new()
}

/// Pointer interaction with the review: rows select a file, buttons decide.
fn patch_review_mouse(state: &mut AppState, column: u16, row: u16) -> Vec<Effect> {
    let Some(mut prompt) = state.patch_review.clone() else {
        return Vec::new();
    };
    prompt.armed = true;
    if let Some(index) = prompt.action_at(state.width, state.height, column, row) {
        prompt.bar.focus = index;
        prompt.bar.focus = index;
        if let Some(button) = prompt.bar.buttons.get(index).cloned() {
            if button.is_enabled() {
                return activate_review_action(state, prompt, button.action);
            }
            state.notify(
                NoticeKind::Warning,
                button
                    .disabled
                    .clone()
                    .unwrap_or_else(|| String::from("this action is unavailable")),
            );
            state.patch_review = Some(prompt);
            return Vec::new();
        }
        state.patch_review = Some(prompt);
        return Vec::new();
    }
    if let Some(patch) = prompt.patch_at(state.width, state.height, column, row) {
        prompt.selected = patch;
        prompt.details_focus = true;
        state.patch_review = Some(prompt);
        return Vec::new();
    }
    state.patch_review = Some(prompt);
    Vec::new()
}

fn verification_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(mut prompt) = state.verification.clone() else {
        return Vec::new();
    };
    // Letter shortcuts only act after explicit navigation: a split paste that
    // arrives as key events can never allow execution by itself.
    if let Key::Char(character) = key {
        if !prompt.armed && matches!(character, 'y' | 'a' | 's' | 'n' | '1' | '2' | '3') {
            state.notify(
                NoticeKind::Info,
                "Use Tab or the arrows to choose an action first; Enter activates the focused one.",
            );
            state.verification = Some(prompt);
            return Vec::new();
        }
    }
    match key {
        // Esc is the explicit safe decline.
        Key::Esc => resolve_verification(state, VerificationChoice::Deny),
        Key::Enter => {
            let choice = prompt.selected_choice();
            resolve_verification(state, choice)
        }
        Key::Char('y') | Key::Char('1') => {
            resolve_verification(state, VerificationChoice::AllowOnce)
        }
        Key::Char('a') | Key::Char('2') => {
            resolve_verification(state, VerificationChoice::AllowSession)
        }
        Key::Char('s') | Key::Char('3') => resolve_verification(state, VerificationChoice::Skip),
        Key::Char('n') | Key::Char('N') => resolve_verification(state, VerificationChoice::Deny),
        Key::Up | Key::Left | Key::BackTab => {
            prompt.armed = true;
            prompt.bar.move_by(-1);
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::Down | Key::Right | Key::Tab => {
            prompt.armed = true;
            prompt.bar.move_by(1);
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::PageUp => {
            prompt.scroll = prompt.scroll.saturating_sub(8);
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::PageDown => {
            prompt.scroll += 8;
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::Home => {
            prompt.scroll = 0;
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::End => {
            prompt.scroll = usize::MAX / 2;
            state.verification = Some(prompt);
            Vec::new()
        }
        Key::CtrlC => {
            state.verification = None;
            cancel_active(state, CancelReason::CtrlC)
        }
        _ => Vec::new(),
    }
}

fn resolve_verification(state: &mut AppState, decision: VerificationChoice) -> Vec<Effect> {
    let Some(prompt) = state.verification.take() else {
        return Vec::new();
    };
    state.notify(
        NoticeKind::Info,
        format!("Verification execution: {}.", decision.label()),
    );
    vec![Effect::ResolveVerification {
        request_id: prompt.request_id,
        decision,
    }]
}

fn resolve_patch_review(state: &mut AppState) -> Vec<Effect> {
    let Some(prompt) = state.patch_review.take() else {
        return Vec::new();
    };
    // Fail closed: an approval for a patch whose diff could not be fully
    // reviewed is downgraded to a rejection here, not only in the key handler.
    let decisions: Vec<PatchDecision> = prompt
        .decisions
        .iter()
        .enumerate()
        .map(|(index, decision)| match decision {
            Some(PatchDecision::Apply) if prompt.can_approve(index) => PatchDecision::Apply,
            _ => PatchDecision::Reject,
        })
        .collect();
    let approved = decisions
        .iter()
        .filter(|decision| **decision == PatchDecision::Apply)
        .count();
    state.notify(
        NoticeKind::Info,
        format!(
            "Patch review: {approved} approved, {} rejected.",
            decisions.len().saturating_sub(approved)
        ),
    );
    if let Some(final_request) = &prompt.final_request {
        let selected: Vec<usize> = decisions
            .iter()
            .enumerate()
            .filter(|(_, decision)| **decision == PatchDecision::Apply)
            .map(|(index, _)| index)
            .collect();
        let note = if selected.is_empty() {
            format!(
                "Final review: declined ({} patch(es) rejected).",
                decisions.len()
            )
        } else if selected == final_request.context.verified_selection
            || final_request.context.unverified
        {
            format!("Final review: {} patch(es) approved.", selected.len())
        } else {
            format!(
                "Final review: {} patch(es) approved - a changed subset, so verification runs again before any write.",
                selected.len()
            )
        };
        state.notify(NoticeKind::Info, note);
        return vec![Effect::ResolveFinalReview {
            request_id: prompt.request_id,
            answer: crate::agent::patch_review::FinalReviewAnswer {
                proposal_id: prompt.proposal_id().to_string(),
                binding: final_request.binding(),
                decisions,
            },
        }];
    }
    vec![Effect::ResolvePatchReview {
        request_id: prompt.request_id,
        answer: PatchReviewAnswer {
            proposal_id: prompt.proposal_id().to_string(),
            decisions,
        },
    }]
}

fn isolation_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let Some(mut prompt) = state.isolation.clone() else {
        return Vec::new();
    };
    // Opting out of confinement is never one pasted keystroke away.
    if let Key::Char(character) = key {
        if !prompt.armed && matches!(character, 'y' | 'Y' | 'n' | 'N') {
            state.notify(
                NoticeKind::Info,
                "Use Tab or the arrows to choose an action first; Enter activates the focused one.",
            );
            state.isolation = Some(prompt);
            return Vec::new();
        }
    }
    match key {
        // Esc keeps confinement: the safe answer.
        Key::Esc => resolve_isolation(state, false),
        Key::Char('n') | Key::Char('N') => resolve_isolation(state, false),
        Key::Char('y') | Key::Char('Y') => resolve_isolation(state, true),
        Key::Enter => resolve_isolation(state, prompt.selected_choice()),
        Key::Up | Key::Left | Key::BackTab => {
            prompt.armed = true;
            prompt.bar.move_by(-1);
            state.isolation = Some(prompt);
            Vec::new()
        }
        Key::Down | Key::Right | Key::Tab => {
            prompt.armed = true;
            prompt.bar.move_by(1);
            state.isolation = Some(prompt);
            Vec::new()
        }
        Key::PageUp => {
            prompt.scroll = prompt.scroll.saturating_sub(10);
            state.isolation = Some(prompt);
            Vec::new()
        }
        Key::PageDown => {
            prompt.scroll = prompt.scroll.saturating_add(10);
            state.isolation = Some(prompt);
            Vec::new()
        }
        Key::CtrlC => {
            state.isolation = None;
            cancel_active(state, CancelReason::CtrlC)
        }
        _ => Vec::new(),
    }
}

fn resolve_isolation(state: &mut AppState, allow: bool) -> Vec<Effect> {
    let Some(prompt) = state.isolation.take() else {
        return Vec::new();
    };
    state.notify(
        if allow {
            NoticeKind::Warning
        } else {
            NoticeKind::Info
        },
        if allow {
            String::from("Unconfined execution: allowed for this verification (not confined).")
        } else {
            String::from("Unconfined execution: declined; verification stays unsupported.")
        },
    );
    vec![Effect::ResolveIsolation {
        request_id: prompt.request_id,
        allow,
    }]
}

fn agent_event(state: &mut AppState, request_id: u64, event: AgentEvent) -> Vec<Effect> {
    // Late events from a cancelled or replaced run change nothing, and a run
    // detached by a conversation switch can never write into the new one.
    if state.agent_active != Some(request_id)
        || state.agent_generation != state.conversation_generation
    {
        return Vec::new();
    }
    // Any event is fresh evidence of progress for the delay notice.
    state.agent_last_event_ms = state.elapsed_ms;
    if state.agent_first_event_ms.is_none() {
        state.agent_first_event_ms = Some(state.elapsed_ms);
    }
    match event {
        AgentEvent::Progress(update) => {
            state.agent_progress = Some(*update);
            Vec::new()
        }
        AgentEvent::ToolDelta {
            index,
            name,
            argument_bytes,
        } => {
            // Content-free: only the tool name and how many argument bytes
            // arrived. The arguments themselves never reach the interface.
            let entry =
                state
                    .agent_tool_stream
                    .get_or_insert(crate::tui::app::ToolStreamProgress {
                        index,
                        name: None,
                        argument_bytes: 0,
                    });
            if entry.index != index {
                *entry = crate::tui::app::ToolStreamProgress {
                    index,
                    name: None,
                    argument_bytes: 0,
                };
            }
            if name.is_some() {
                entry.name = name;
            }
            entry.argument_bytes = argument_bytes;
            Vec::new()
        }
        AgentEvent::State(agent_state) => {
            use crate::agent::AgentState;
            state.agent_state = Some(agent_state);
            // The status line reads the agent state directly; chat_phase stays
            // the lifecycle owner (active, cancelled, failed).
            match agent_state {
                AgentState::GeneratingAnswer => {
                    if matches!(
                        state.chat_phase,
                        ChatPhase::Connecting { .. } | ChatPhase::Waiting { .. }
                    ) {
                        state.chat_phase = ChatPhase::Generating {
                            request_id,
                            started_ms: state.elapsed_ms,
                        };
                    }
                }
                AgentState::WaitingForProvider
                | AgentState::ReceivingDecision
                | AgentState::ExecutingTool
                | AgentState::ReceivingObservation
                | AgentState::AwaitingAuthorization => {
                    if matches!(state.chat_phase, ChatPhase::Connecting { .. }) {
                        state.chat_phase = ChatPhase::Waiting {
                            request_id,
                            started_ms: state.elapsed_ms,
                        };
                    }
                }
                _ => {}
            }
            Vec::new()
        }
        AgentEvent::ToolStarted { label, .. } => {
            state.agent_tool_label = Some(label.clone());
            state.agent_tool_stream = None;
            let entry = activity_entry(state, request_id);
            if entry.text == "Inspecting project…" {
                entry.text.clear();
            }
            if !entry.text.is_empty() {
                entry.text.push('\n');
            }
            entry.text.push_str(&format!("  … {label}"));
            state.agent_answer_open = false;
            Vec::new()
        }
        AgentEvent::ToolFinished { activity, .. } => {
            state.agent_tool_label = None;
            state.agent_tool_stream = None;
            let pending = state.pending_repair.take();
            let entry = activity_entry(state, request_id);
            let mut lines: Vec<String> = entry.text.lines().map(str::to_string).collect();
            if lines.last().is_some_and(|line| line.starts_with("  …")) {
                lines.pop();
            }
            lines.push(format!("  {activity}"));
            // A repair announcement follows the result it comments on.
            if let Some(pending) = pending {
                lines.push(pending);
            }
            entry.text = lines.join("\n");
            state.agent_answer_open = false;
            Vec::new()
        }
        AgentEvent::AnswerDelta(text) => {
            // A cancelled run keeps its identity but must not accept text.
            if !state.chat_phase.is_active() {
                return Vec::new();
            }
            // First visible text: the measured moment text could render.
            if state.agent_first_text_ms.is_none() && !text.is_empty() {
                state.agent_first_text_ms = Some(state.elapsed_ms);
            }
            if !state.agent_answer_open {
                state
                    .transcript
                    .push(TranscriptEntry::owned(ChatRole::Assistant, "", request_id));
                state.agent_answer_open = true;
                if matches!(
                    state.chat_phase,
                    ChatPhase::Connecting { .. } | ChatPhase::Waiting { .. }
                ) {
                    state.chat_phase = ChatPhase::Generating {
                        request_id,
                        started_ms: state.elapsed_ms,
                    };
                }
            }
            if let Some(entry) = state
                .transcript
                .iter_mut()
                .rev()
                .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
            {
                entry.text.push_str(&text);
            }
            Vec::new()
        }
        AgentEvent::ApprovalNeeded { request } => {
            state.agent_answer_open = false;
            state.agent_state = Some(crate::agent::AgentState::AwaitingAuthorization);
            state.approval = Some(ApprovalPrompt {
                request_id,
                request: *request,
                selected: 0,
                scroll: 0,
                armed: false,
            });
            Vec::new()
        }
        AgentEvent::PatchReviewNeeded { request } => {
            state.agent_answer_open = false;
            state.agent_state = Some(crate::agent::AgentState::AwaitingPatchReview);
            let mut prompt = PatchReviewPrompt::new(request_id, *request);
            prompt.opened_ms = state.elapsed_ms;
            state.patch_review = Some(prompt);
            Vec::new()
        }
        AgentEvent::FinalReviewNeeded { request } => {
            state.agent_answer_open = false;
            state.agent_state = Some(crate::agent::AgentState::AwaitingFinalReview);
            let mut prompt = PatchReviewPrompt::final_review(request_id, *request);
            prompt.opened_ms = state.elapsed_ms;
            state.patch_review = Some(prompt);
            Vec::new()
        }
        AgentEvent::Verification(update) => verification_update(state, request_id, *update),
        AgentEvent::Usage(usage) => {
            // One add per provider response; the engine never re-sends the
            // same response's usage, so this cannot double count.
            state.agent_usage.add(&usage);
            state.last_usage = Some(usage);
            Vec::new()
        }
        AgentEvent::Finished(outcome) => {
            // A repair announcement with no later tool result still appears
            // before the run closes.
            if let Some(pending) = state.pending_repair.take() {
                activity_entry(state, request_id)
                    .text
                    .push_str(&format!("\n{pending}"));
            }
            finish_agent(state, request_id, &outcome)
        }
    }
}

fn verification_update(
    state: &mut AppState,
    request_id: u64,
    update: VerificationUpdate,
) -> Vec<Effect> {
    use crate::agent::AgentState;
    match update {
        VerificationUpdate::Preparing => {
            state.agent_state = Some(AgentState::Verifying);
            let entry = activity_entry(state, request_id);
            entry.text = String::from("Preparing verification workspace…");
            Vec::new()
        }
        VerificationUpdate::ApprovalNeeded(approval) => {
            state.agent_answer_open = false;
            state.agent_state = Some(AgentState::AwaitingExecutionApproval);
            state.verification = Some(VerificationPrompt::new(request_id, *approval));
            Vec::new()
        }
        VerificationUpdate::UnconfinedOptInNeeded(opt_in) => {
            state.agent_answer_open = false;
            state.agent_state = Some(AgentState::AwaitingIsolationOptIn);
            state.isolation = Some(IsolationPrompt::new(request_id, *opt_in));
            Vec::new()
        }
        VerificationUpdate::StageStarted(capability) => {
            state.agent_state = Some(AgentState::Verifying);
            let entry = activity_entry(state, request_id);
            entry
                .text
                .push_str(&format!("\n  … running {}", capability.label()));
            Vec::new()
        }
        VerificationUpdate::StageFinished(result) => {
            state.agent_state = Some(AgentState::Verifying);
            let entry = activity_entry(state, request_id);
            let mut lines: Vec<String> = entry.text.lines().map(str::to_string).collect();
            if lines.last().is_some_and(|line| line.starts_with("  …")) {
                lines.pop();
            }
            let marker = if result.outcome.is_verified() {
                "✓"
            } else {
                "✗"
            };
            lines.push(format!(
                "  {marker} {} · {} · {:.1}s",
                result.capability.label(),
                result.summary,
                result.duration_ms as f64 / 1000.0
            ));
            entry.text = lines.join("\n");
            Vec::new()
        }
        VerificationUpdate::CleaningUp => {
            state.agent_state = Some(AgentState::Verifying);
            Vec::new()
        }
        VerificationUpdate::Repairing {
            revision,
            max_revisions,
        } => {
            state.agent_state = Some(AgentState::Verifying);
            // The failed tool call has not reported yet; keep the
            // announcement after its result line.
            state.pending_repair = Some(format!(
                "  ↻ repair {revision}/{max_revisions}: sending diagnostics for a revised proposal"
            ));
            Vec::new()
        }
        VerificationUpdate::RepairStopped { reason } => {
            state.pending_repair = Some(format!("  ↻ repair stopped: {reason}"));
            Vec::new()
        }
        VerificationUpdate::Finished(report) => {
            state.verification = None;
            state.isolation = None;
            let entry = activity_entry(state, request_id);
            entry.text = report.summary_lines().join("\n");
            let notice = if report.is_verified() {
                NoticeKind::Success
            } else {
                NoticeKind::Warning
            };
            state.notify(notice, format!("Verification: {}.", report.outcome.label()));
            state.last_verification = Some(*report);
            Vec::new()
        }
    }
}

fn finish_agent(state: &mut AppState, request_id: u64, outcome: &AgentOutcome) -> Vec<Effect> {
    // The run's origin, for the measured stream timings below.
    let run_origin = state.agent_started_ms.or(state.request_started_ms);
    state.agent_active = None;
    state.last_request_elapsed_ms = Some(outcome.stats.total_ms);
    state.request_started_ms = None;
    state.agent_progress = None;
    state.approval = None;
    state.patch_review = None;
    state.verification = None;
    state.isolation = None;
    state.agent_answer_open = false;
    state.agent_state = Some(outcome.state);
    state.agent_started_ms = None;
    state.last_task_outcome = Some(outcome.task);
    // A real provider response is the only evidence that the credential works.
    match outcome.credential {
        crate::agent::CredentialOutcome::Accepted => state.connection = ConnectionView::verified(),
        crate::agent::CredentialOutcome::Rejected => state.connection = ConnectionView::rejected(),
        _ => {}
    }
    // Cumulative usage: one add per provider response, never per streamed
    // update, so repeated usage frames cannot double count.
    let mut usage = crate::provider::UsageAccumulator::default();
    for request in &outcome.stats.per_request {
        usage.add(&request.usage);
    }
    state.agent_usage = usage.clone();
    state.last_agent_evidence = outcome
        .observations
        .iter()
        .map(|observation| {
            format!(
                "{} = {} · {}",
                observation.evidence_id,
                observation.reference(),
                observation.outcome.summary()
            )
        })
        .collect();
    if !outcome.observations.is_empty() {
        state.last_agent_evidence.push(String::from(
            "note: a citation proves the source was observed, not that the interpretation is correct",
        ));
    }
    state.last_agent_run = Some(LastAgentRun {
        stop: outcome.stop.clone(),
        observations: outcome
            .observations
            .iter()
            .map(|observation| format!("{} = {}", observation.evidence_id, observation.reference()))
            .collect(),
        requests: outcome.stats.requests,
        tool_calls: outcome.stats.tool_calls,
        total_ms: outcome.stats.total_ms,
        usage,
    });
    // Close the activity group with measured telemetry or the stop reason.
    {
        // Measured stream timings - only the ones actually observed, never
        // an estimate. Collected before the transcript entry is borrowed.
        //
        // The first provider reply is measured by the engine around the real
        // request. The first internal agent event is not the first response
        // and is never reported as one.
        let mut measured: Vec<String> = Vec::new();
        if let Some(first) = outcome.stats.per_request.first() {
            measured.push(format!(
                "first provider reply {:.1}s",
                first.elapsed_ms as f64 / 1000.0
            ));
        }
        if let Some(origin) = run_origin {
            if let Some(first) = state.agent_first_text_ms {
                measured.push(format!(
                    "first text shown {:.1}s",
                    first.saturating_sub(origin) as f64 / 1000.0
                ));
            }
        }
        if let Some(latency) = state.agent_render_latency_ms {
            measured.push(format!("frame {latency} ms"));
        }
        let entry = activity_entry(state, request_id);
        if entry.text == "Inspecting project…" {
            entry.text.clear();
        }
        if !entry.text.is_empty() {
            entry.text.push('\n');
        }
        if !matches!(outcome.stop, AgentStopReason::Completed) {
            entry
                .text
                .push_str(&format!("  stopped: {}\n", outcome.summary()));
        }
        // The task outcome is separate from the model turn: a proposal that was
        // never applied is not a completed coding task.
        entry
            .text
            .push_str(&format!("  task · {}\n", outcome.task.label()));
        if !measured.is_empty() {
            entry
                .text
                .push_str(&format!("  stream · {}\n", measured.join(" · ")));
        }
        entry
            .text
            .push_str(&format!("  run · {}", outcome.stats.telemetry_line()));
    }
    if !outcome.task.is_success() {
        let kind = match outcome.task {
            crate::agent::TaskOutcome::Failed => NoticeKind::Error,
            crate::agent::TaskOutcome::Blocked
            | crate::agent::TaskOutcome::VerificationFailed
            | crate::agent::TaskOutcome::PartiallyCompleted
            | crate::agent::TaskOutcome::Exhausted
            | crate::agent::TaskOutcome::NoChanges => NoticeKind::Warning,
            _ => NoticeKind::Info,
        };
        let text = match outcome.task {
            crate::agent::TaskOutcome::NoChanges => String::from(
                "no changes made · next: make the request more specific, or ask it to explain \
                 what it found (the model inspected the project but proposed no edit).",
            ),
            _ => format!(
                "{} · the model turn {}.",
                outcome.task.label(),
                outcome.stop.label()
            ),
        };
        state.notify(kind, text);
    }
    // Keep the request editable for a retry: a run that changed nothing puts
    // the question back into an empty composer instead of losing it.
    if matches!(outcome.task, crate::agent::TaskOutcome::NoChanges) && state.composer.is_empty() {
        if let Some(question) = state
            .transcript
            .iter()
            .rev()
            .find(|entry| entry.role == ChatRole::User && !entry.text.is_empty())
            .map(|entry| entry.text.clone())
        {
            state.composer.insert(&question);
            state.composer.draft_end();
        }
    }
    state.chat_phase = match &outcome.stop {
        AgentStopReason::Completed => ChatPhase::Completed {
            request_id,
            // The measured duration of the whole run, not a placeholder.
            elapsed_ms: outcome.stats.total_ms,
        },
        AgentStopReason::Cancelled => ChatPhase::Cancelled {
            request_id,
            reason: CancelReason::Escape,
        },
        other => ChatPhase::Failed {
            request_id,
            message: format!("run {}: {}", other.label(), other.detail().unwrap_or("")),
        },
    };
    // The streamed answer is already visible; only the final text is stored.
    let mut effects = Vec::new();
    if let Some(answer) = &outcome.answer {
        let last = state
            .transcript
            .iter_mut()
            .rev()
            .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id));
        match last {
            Some(entry) if entry.text.ends_with(&answer.text) => {}
            // The host may frame the streamed text (for example with the
            // partial-answer marker of an exhausted run): the entry becomes
            // the full final text instead of a second, duplicated bubble.
            Some(entry) if !entry.text.is_empty() && answer.text.ends_with(entry.text.as_str()) => {
                entry.text = answer.text.clone();
            }
            _ if !answer.text.is_empty() => {
                state.transcript.push(TranscriptEntry::owned(
                    ChatRole::Assistant,
                    &answer.text,
                    request_id,
                ));
            }
            _ => {}
        }
        if state.history_writes_enabled() && !answer.text.is_empty() {
            effects.push(Effect::AppendHistory {
                session_id: state
                    .active_session
                    .as_ref()
                    .map(|session| session.id.clone()),
                title: None,
                turn: state.turn_id as u32,
                role: "assistant",
                content: answer.text.clone(),
                state: crate::session_store::MessageState::Completed,
                usage_json: serde_json::to_string(&outcome.stats.usage).ok(),
            });
        }
        if !answer.invalid_citations.is_empty() {
            state.notify(
                NoticeKind::Warning,
                format!(
                    "The answer cites evidence that was not observed: {}.",
                    answer.invalid_citations.join(", ")
                ),
            );
        } else if answer.ungrounded {
            state.notify(
                NoticeKind::Warning,
                "The answer cites no observed project evidence; treat it as unverified.",
            );
        }
    }
    // An empty streamed placeholder is not an answer: remove it instead of
    // leaving a blank assistant bubble under a completed label.
    if outcome
        .answer
        .as_ref()
        .map(|answer| answer.text.trim().is_empty())
        .unwrap_or(true)
    {
        if let Some(index) = state
            .transcript
            .iter()
            .rposition(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
        {
            if state.transcript[index].text.trim().is_empty() {
                state.transcript.remove(index);
            }
        }
    }
    match &outcome.stop {
        AgentStopReason::ProviderAccessDenied => state.notify(
            NoticeKind::Info,
            "Project content was not sent to the provider; the answer used the conversation only.",
        ),
        AgentStopReason::ProviderAccessRevoked => state.notify(
            NoticeKind::Warning,
            "Project content sharing was revoked; the run stopped before the next transfer.",
        ),
        AgentStopReason::BudgetExhausted(detail) => state.notify(
            NoticeKind::Warning,
            format!("Run stopped by its budget: {detail}. Observed evidence is kept."),
        ),
        AgentStopReason::NoProgress(detail) => state.notify(
            NoticeKind::Warning,
            format!("Run stopped to avoid a loop: {detail}."),
        ),
        AgentStopReason::Failed(detail) => {
            state.notify(NoticeKind::Error, format!("Run failed: {detail}."))
        }
        _ => {}
    }
    effects
}

/// Fill the explorer listing for one directory from a completed list tool.
fn explorer_listing_loaded(state: &mut AppState, path: &str, outcome: &ToolOutcome) {
    let Some(list) = &outcome.list else {
        state.explorer.error = Some(outcome.summary());
        return;
    };
    let mut entries: Vec<ExplorerEntry> = list
        .entries
        .iter()
        .map(|entry| ExplorerEntry {
            path: entry.path.clone(),
            name: entry
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&entry.path)
                .to_string(),
            is_dir: entry.kind == crate::tools::list::ListEntryKind::Directory,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    state.explorer.error = None;
    state.explorer.listings.insert(path.to_string(), entries);
}

fn cancel_active(state: &mut AppState, reason: CancelReason) -> Vec<Effect> {
    if !state.chat_phase.is_active() {
        return Vec::new();
    }
    let Some(request_id) = state.chat_phase.request_id() else {
        return Vec::new();
    };
    // An open review belongs to the run being cancelled; close it and let the
    // engine's gate resolve as a rejection.
    state.patch_review = None;
    state.verification = None;
    state.isolation = None;
    // Reconcile the elapsed time of the cancelled wait instead of dropping it.
    state.last_request_elapsed_ms = state
        .request_started_ms
        .map(|started| state.elapsed_ms.saturating_sub(started));
    state.request_started_ms = None;
    state.chat_phase = ChatPhase::Cancelled { request_id, reason };
    // Only the entry this request owns: an earlier completed answer keeps its
    // state no matter where it sits in the transcript.
    if let Some(entry) = state
        .transcript
        .iter_mut()
        .rev()
        .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
    {
        entry.cancelled = true;
    }
    vec![Effect::CancelRequest { request_id }]
}

fn chat_delta(state: &mut AppState, request_id: u64, text: &str) -> Vec<Effect> {
    // Stale, cancelled or superseded events never reach the transcript.
    if state.chat_phase.request_id() != Some(request_id) || !state.chat_phase.is_active() {
        return Vec::new();
    }
    if matches!(
        state.chat_phase,
        ChatPhase::Connecting { .. } | ChatPhase::Waiting { .. }
    ) {
        state.chat_phase = ChatPhase::Generating {
            request_id,
            started_ms: state.elapsed_ms,
        };
    }
    if let Some(entry) = state
        .transcript
        .iter_mut()
        .rev()
        .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
    {
        entry.text.push_str(text);
    }
    Vec::new()
}

fn chat_finished(
    state: &mut AppState,
    request_id: u64,
    outcome: ChatOutcome,
    usage: Option<Usage>,
    elapsed_ms: u64,
) -> Vec<Effect> {
    if state.chat_phase.request_id() != Some(request_id) || !state.chat_phase.is_active() {
        return Vec::new();
    }
    match outcome {
        ChatOutcome::Completed => {
            state.chat_phase = ChatPhase::Completed {
                request_id,
                elapsed_ms,
            };
            // The provider answered, so the credential is proven for this session.
            state.connection = ConnectionView::verified();
            if usage.is_some() {
                state.last_usage = usage.clone();
            }
        }
        ChatOutcome::Cancelled(reason) => {
            state.chat_phase = ChatPhase::Cancelled { request_id, reason };
            if let Some(entry) = state
                .transcript
                .iter_mut()
                .rev()
                .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
            {
                entry.cancelled = true;
            }
        }
        ChatOutcome::Failed { message, kind } => {
            // Only a real rejection invalidates the credential; a throttle,
            // timeout or outage keeps it stored.
            match kind {
                FailureKind::Unauthorized => state.connection = ConnectionView::rejected(),
                FailureKind::Throttled
                | FailureKind::Timeout
                | FailureKind::Network
                | FailureKind::Server => {}
                FailureKind::Other => {}
            }
            state.chat_phase = ChatPhase::Failed {
                request_id,
                message: message.clone(),
            };
            let empty_tail = state.transcript.last().is_some_and(|entry| {
                entry.role == ChatRole::Assistant
                    && entry.text.is_empty()
                    && entry.owned_by(request_id)
            });
            if empty_tail {
                state.transcript.pop();
            }
        }
    }
    // Persist the finished assistant message (local history only). A
    // cancelled partial response is stored as cancelled, marked in the
    // transcript, and is not included in later provider context by default.
    let mut effects = Vec::new();
    if state.history_writes_enabled() {
        let stored_state = match &state.chat_phase {
            ChatPhase::Completed { .. } => crate::session_store::MessageState::Completed,
            ChatPhase::Cancelled { .. } => crate::session_store::MessageState::Cancelled,
            _ => crate::session_store::MessageState::Failed,
        };
        if let Some(entry) = state
            .transcript
            .iter()
            .rev()
            .find(|entry| entry.role == ChatRole::Assistant && entry.owned_by(request_id))
        {
            if !entry.text.is_empty() {
                effects.push(Effect::AppendHistory {
                    session_id: state
                        .active_session
                        .as_ref()
                        .map(|session| session.id.clone()),
                    title: None,
                    turn: state.turn_id as u32,
                    role: "assistant",
                    content: entry.text.clone(),
                    state: stored_state,
                    usage_json: usage
                        .as_ref()
                        .and_then(|usage| serde_json::to_string(usage).ok()),
                });
            }
        }
    }
    effects
}

/// Scroll by `delta` lines. The first upward scroll starts from the true
/// bottom, offsets are clamped to the measured content, and returning to the
/// bottom restores tail-following.
fn scroll_by(state: &mut AppState, delta: i64) {
    if state.follow_tail && delta < 0 {
        state.scroll_top = state.max_scroll;
        state.follow_tail = false;
    }
    let next = (state.scroll_top as i64 + delta).clamp(0, state.max_scroll as i64) as usize;
    state.scroll_top = next;
    state.follow_tail = next >= state.max_scroll;
}

fn palette_matches(state: &AppState) -> Vec<Command> {
    let query = state.palette_query.trimmed();
    if query.is_empty() {
        return commands::COMMANDS.to_vec();
    }
    let prefix = if query.starts_with('/') {
        query
    } else {
        format!("/{query}")
    };
    commands::matching(&prefix)
}

fn palette_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    let matches = palette_matches(state);
    match key {
        Key::Esc | Key::CtrlK => {
            state.palette_open = false;
            Vec::new()
        }
        Key::Up => {
            state.palette_selected = state
                .palette_selected
                .checked_sub(1)
                .unwrap_or(matches.len().saturating_sub(1));
            Vec::new()
        }
        Key::Down | Key::Tab => {
            if !matches.is_empty() {
                state.palette_selected = (state.palette_selected + 1) % matches.len();
            }
            Vec::new()
        }
        Key::Enter => {
            if let Some(command) = matches.get(state.palette_selected) {
                let name = command.name.to_string();
                state.palette_open = false;
                return execute_command(state, &name);
            }
            Vec::new()
        }
        Key::Backspace => {
            state.palette_query.backspace();
            state.palette_selected = 0;
            Vec::new()
        }
        Key::Char(character) => {
            state.palette_query.insert(&character.to_string());
            state.palette_selected = 0;
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn chat_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    if state.isolation.is_some() {
        return isolation_key(state, key);
    }
    if state.verification.is_some() {
        return verification_key(state, key);
    }
    if state.patch_review.is_some() {
        return patch_review_key(state, key);
    }
    if state.approval.is_some() {
        return approval_key(state, key);
    }
    if state.recovery.is_some() {
        return recovery_key(state, key);
    }
    if state.preferences_open {
        return preferences_key(state, key);
    }
    if state.palette_open {
        return palette_key(state, key);
    }
    // The output panel owns scrolling keys while it is visible; typing still
    // reaches the composer.
    if state.tool_output.is_some() {
        match key {
            Key::Up => {
                state.scroll_output(-1);
                return Vec::new();
            }
            Key::Down => {
                state.scroll_output(1);
                return Vec::new();
            }
            Key::PageUp => {
                state.scroll_output(-10);
                return Vec::new();
            }
            Key::PageDown => {
                state.scroll_output(10);
                return Vec::new();
            }
            Key::Home => {
                if let Some(panel) = &mut state.tool_output {
                    panel.scroll = 0;
                }
                return Vec::new();
            }
            Key::End => {
                let max = state.output_max_scroll();
                if let Some(panel) = &mut state.tool_output {
                    panel.scroll = max;
                }
                return Vec::new();
            }
            _ => {}
        }
    }
    if key == Key::CtrlB {
        return toggle_sidebar(state);
    }
    if key == Key::CtrlO {
        return open_picker(state);
    }
    if key == Key::CtrlN {
        if start_new_conversation(state) {
            state.notify(NoticeKind::Info, "New conversation.");
            return vec![Effect::RefreshSessions {
                query: String::new(),
            }];
        }
        return Vec::new();
    }
    if state.sidebar_open && !state.composer_focused {
        return sidebar_key(state, key);
    }
    let suggestions = slash_suggestions(state);
    match key {
        Key::CtrlK => {
            state.palette_open = true;
            state.palette_query.clear();
            state.palette_selected = 0;
            Vec::new()
        }
        // Ctrl+C precedence: copy a selection, else cancel, else quit only
        // with an empty draft. A draft is never destroyed by Ctrl+C.
        Key::CtrlC => {
            if state.tool_busy() {
                return cancel_tool(state);
            }
            if let Some(selected) = state.composer.selected_text() {
                vec![Effect::ClipboardWrite {
                    text: selected,
                    label: String::from("selection"),
                }]
            } else if state.chat_phase.is_active() {
                cancel_active(state, CancelReason::CtrlC)
            } else if state.composer.is_empty() {
                vec![Effect::Quit]
            } else {
                state.notify(
                    NoticeKind::Warning,
                    "Draft kept. Ctrl+C copied nothing (no selection); /quit exits.",
                );
                Vec::new()
            }
        }
        Key::Esc => {
            if state.tool_busy() {
                cancel_tool(state)
            } else if state.tool_output.is_some() {
                // Close the output panel; the draft is untouched.
                state.tool_output = None;
                Vec::new()
            } else if state.chat_phase.is_active() {
                cancel_active(state, CancelReason::Escape)
            } else if state.notice.is_some() {
                // Dismiss the notification before touching the draft.
                state.notice = None;
                Vec::new()
            } else if state.composer.has_selection() {
                state.composer.clear_selection();
                Vec::new()
            } else if !suggestions.is_empty() && !state.suggestions_dismissed {
                // Close the popup, keep the draft exactly as typed.
                state.suggestions_dismissed = true;
                Vec::new()
            } else {
                Vec::new()
            }
        }
        Key::Enter => {
            if state.multiline_draft {
                // Safe composition: Enter only ever adds a line, so a paste
                // that arrives as characters plus Enter cannot submit its
                // first line and cannot run a pasted slash command. Slash
                // commands stay available through an explicit send (Ctrl+S,
                // Ctrl+Enter, Alt+Enter or the Send button).
                state.composer.newline();
                return Vec::new();
            }
            if !suggestions.is_empty() && !state.suggestions_dismissed {
                let text = state.composer.text();
                // An exact command name always runs as typed, even when it is
                // a prefix of a longer registered command (/search vs
                // /search-code) - and an exact completion (/atlas inspect)
                // runs rather than completing itself forever.
                if text.trim() == text
                    && (commands::find(&text).is_some()
                        || suggestions.iter().any(|suggestion| suggestion.name == text))
                {
                    state.composer.clear();
                    return execute_command(state, &text);
                }
                complete_slash(state);
                return Vec::new();
            }
            chat_send(state)
        }
        // The explicit send key: reliable even where Alt+Enter is not
        // reported distinctly by the terminal.
        Key::CtrlS | Key::CtrlEnter => chat_send(state),
        Key::CtrlE => {
            state.multiline_draft = !state.multiline_draft;
            state.notify(
                NoticeKind::Info,
                if state.multiline_draft {
                    "Multiline draft: Enter adds a line, Ctrl+S or Alt+Enter sends."
                } else {
                    "Single-line draft: Enter sends, Alt+Enter adds a line."
                },
            );
            Vec::new()
        }
        Key::Tab if !suggestions.is_empty() && !state.suggestions_dismissed => {
            state.slash_selected = (state.slash_selected + 1) % suggestions.len();
            complete_slash(state);
            Vec::new()
        }
        Key::Up if !suggestions.is_empty() && !state.suggestions_dismissed => {
            state.slash_selected = state
                .slash_selected
                .checked_sub(1)
                .unwrap_or(suggestions.len() - 1);
            Vec::new()
        }
        Key::Down if !suggestions.is_empty() && !state.suggestions_dismissed => {
            state.slash_selected = (state.slash_selected + 1) % suggestions.len();
            Vec::new()
        }
        Key::PageUp => {
            scroll_by(state, -10);
            Vec::new()
        }
        Key::PageDown => {
            scroll_by(state, 10);
            Vec::new()
        }
        // End belongs to the composer, so jump-to-latest gets its own key.
        Key::CtrlL => {
            state.follow_tail = true;
            state.scroll_top = state.max_scroll;
            Vec::new()
        }
        Key::CtrlA => {
            state.composer.select_all();
            Vec::new()
        }
        Key::CtrlV => vec![Effect::ClipboardRead],
        Key::CtrlX => match state.composer.selected_text() {
            Some(selected) => {
                state.composer.delete();
                vec![Effect::ClipboardWrite {
                    text: selected,
                    label: String::from("selection"),
                }]
            }
            None => Vec::new(),
        },
        Key::CtrlZ => {
            let _ = state.composer.undo();
            Vec::new()
        }
        Key::CtrlY | Key::CtrlShiftZ => {
            let _ = state.composer.redo();
            Vec::new()
        }
        Key::CtrlLeft => {
            state.composer.move_word_left();
            Vec::new()
        }
        Key::CtrlRight => {
            state.composer.move_word_right();
            Vec::new()
        }
        Key::CtrlBackspace => {
            state.composer.delete_word_back();
            state.slash_selected = 0;
            Vec::new()
        }
        Key::CtrlDelete => {
            state.composer.delete_word_forward();
            Vec::new()
        }
        Key::CtrlHome => {
            state.composer.draft_start();
            Vec::new()
        }
        Key::CtrlEnd => {
            state.composer.draft_end();
            Vec::new()
        }
        Key::ShiftLeft => {
            state.composer.extend_left();
            Vec::new()
        }
        Key::ShiftRight => {
            state.composer.extend_right();
            Vec::new()
        }
        Key::ShiftUp => {
            let layout = state.composer_layout();
            state.composer.move_vertical(&layout, -1, true);
            Vec::new()
        }
        Key::ShiftDown => {
            let layout = state.composer_layout();
            state.composer.move_vertical(&layout, 1, true);
            Vec::new()
        }
        Key::ShiftHome => {
            state.composer.extend_home();
            Vec::new()
        }
        Key::ShiftEnd => {
            state.composer.extend_end();
            Vec::new()
        }
        Key::CtrlShiftLeft => {
            state.composer.extend_word_left();
            Vec::new()
        }
        Key::CtrlShiftRight => {
            state.composer.extend_word_right();
            Vec::new()
        }
        // The composer is the primary focus, so plain arrows edit it; the
        // transcript scrolls at its edges (or via PageUp/PageDown). Movement is
        // across the visual rows the user sees, not logical lines.
        Key::Up => {
            let layout = state.composer_layout();
            if layout.cursor_row > 0 {
                state.composer.move_vertical(&layout, -1, false);
            } else {
                scroll_by(state, -3);
            }
            Vec::new()
        }
        Key::Down => {
            let layout = state.composer_layout();
            if layout.cursor_row + 1 < layout.rows.len() {
                state.composer.move_vertical(&layout, 1, false);
            } else {
                scroll_by(state, 3);
            }
            Vec::new()
        }
        Key::Left => {
            state.composer.move_left();
            Vec::new()
        }
        Key::Right => {
            state.composer.move_right();
            Vec::new()
        }
        Key::Home => {
            state.composer.home();
            Vec::new()
        }
        Key::End => {
            state.composer.end();
            Vec::new()
        }
        Key::Backspace => {
            state.composer.backspace();
            state.slash_selected = 0;
            Vec::new()
        }
        Key::Delete => {
            state.composer.delete();
            Vec::new()
        }
        Key::AltEnter | Key::ShiftEnter => {
            if state.multiline_draft {
                // In multiline mode the two bindings swap: Alt+Enter sends.
                chat_send(state)
            } else {
                state.composer.newline();
                Vec::new()
            }
        }
        Key::Char(character) => {
            state.composer.insert(&character.to_string());
            state.slash_selected = 0;
            state.suggestions_dismissed = false;
            Vec::new()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::new(false, 100, 30)
    }

    fn home() -> AppState {
        AppState::new(true, 100, 30)
    }

    fn auth_screen() -> AppState {
        let mut app = AppState::new(false, 100, 30);
        app.screen = Screen::Auth;
        app.connection = ConnectionView::stored();
        app
    }

    #[test]
    fn launch_advances_smoothly_and_auto_enters_home() {
        let mut app = state();
        assert_eq!(app.reveal_stage(), 0);
        assert!(app.needs_animation());
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_STEP_MS * 5,
            },
        );
        assert_eq!(app.reveal_stage(), 5);
        assert!(app.reveal_fraction() > 0.5, "eased fraction runs ahead");
        assert_eq!(app.screen, Screen::Launch);
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_TOTAL_MS,
            },
        );
        assert_eq!(app.reveal_stage(), REVEAL_STAGES);
        assert_eq!(app.screen, Screen::Home);
        assert!(!app.needs_animation());
    }

    #[test]
    fn reveal_fraction_is_monotonic_and_capped() {
        let mut app = state();
        let mut previous = app.reveal_fraction();
        for step in 1..=12u64 {
            app.elapsed_ms = step * REVEAL_STEP_MS;
            let current = app.reveal_fraction();
            assert!(current >= previous);
            previous = current;
        }
        assert_eq!(previous, 1.0);
    }

    #[test]
    fn any_key_skips_the_reveal() {
        let mut app = state();
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn reduced_motion_starts_revealed() {
        let app = AppState::new(true, 100, 30);
        assert_eq!(app.reveal_stage(), REVEAL_STAGES);
        assert_eq!(app.screen, Screen::Home);
        assert!(!app.needs_animation());
        assert_eq!(app.animation_interval(), None);
    }

    #[test]
    fn home_navigation_follows_the_grid() {
        let mut app = home();
        // Two columns at width 100.
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert_eq!(
            app.selected,
            HOME_OPTIONS.len() - 2,
            "wraps to the last row"
        );
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 0);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 2, "one row down, same column");
        reduce(&mut app, AppEvent::Key(Key::Right));
        assert_eq!(app.selected, 3);
    }

    #[test]
    fn home_actions_route_to_their_screens() {
        let mut app = home();
        app.selected = 0;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Chat, "continue in current folder");

        let mut app = home();
        app.selected = 8;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Offline);
        assert!(app
            .offline_report
            .as_deref()
            .unwrap_or("")
            .contains("offline fixtures"));

        let mut app = home();
        app.selected = 5;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Account);
    }

    #[test]
    fn home_quit_returns_the_quit_effect() {
        let mut app = home();
        app.selected = HOME_OPTIONS.len() - 1;
        assert_eq!(
            reduce(&mut app, AppEvent::Key(Key::Enter)),
            vec![Effect::Quit]
        );
    }

    #[test]
    fn quit_keys_are_uniform() {
        for key in [Key::Esc, Key::CtrlC, Key::Char('q')] {
            let mut app = home();
            assert_eq!(reduce(&mut app, AppEvent::Key(key)), vec![Effect::Quit]);
        }
    }

    #[test]
    fn resize_is_stored_and_ignored_otherwise() {
        let mut app = state();
        assert!(reduce(
            &mut app,
            AppEvent::Resize {
                width: 40,
                height: 10
            }
        )
        .is_empty());
        assert_eq!((app.width, app.height), (40, 10));
    }

    #[test]
    fn mouse_click_selects_and_activates_an_option() {
        let mut app = home();
        let quit = HOME_OPTIONS.len() - 1;
        let rects = layout::workspace_home_option_rects(app.width, app.height, HOME_OPTIONS.len());
        let target = rects[quit];
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: target.x + 1,
                row: target.y,
                pressed: true,
            },
        );
        assert_eq!(app.selected, quit);
        assert_eq!(effects, vec![Effect::Quit]);
    }

    #[test]
    fn click_outside_options_does_nothing() {
        let mut app = home();
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: 0,
                row: 0,
                pressed: true,
            },
        );
        assert!(effects.is_empty());
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn mouse_move_tracks_hover() {
        let mut app = home();
        let rect =
            layout::workspace_home_option_rects(app.width, app.height, HOME_OPTIONS.len())[1];
        reduce(
            &mut app,
            AppEvent::MouseMove {
                column: rect.x,
                row: rect.y,
            },
        );
        assert_eq!(app.home_hover, Some(1));
        reduce(&mut app, AppEvent::MouseMove { column: 0, row: 0 });
        assert_eq!(app.home_hover, None);
    }

    #[test]
    fn auth_typing_edits_the_masked_field() {
        let mut app = auth_screen();
        for character in "abc".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        assert_eq!(app.auth_input.expose(), "abc");
        reduce(&mut app, AppEvent::Key(Key::Left));
        reduce(&mut app, AppEvent::Key(Key::Backspace));
        assert_eq!(app.auth_input.expose(), "ac");
        reduce(&mut app, AppEvent::Key(Key::Home));
        reduce(&mut app, AppEvent::Key(Key::Delete));
        assert_eq!(app.auth_input.expose(), "c");
    }

    #[test]
    fn auth_paste_inserts_text_only_in_the_field() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("pasted-key")));
        assert_eq!(app.auth_input.expose(), "pasted-key");
        app.auth_focus = AuthFocus::Connect;
        reduce(&mut app, AppEvent::Paste(String::from("-ignored")));
        assert_eq!(app.auth_input.expose(), "pasted-key");
    }

    #[test]
    fn auth_empty_submit_shows_an_error() {
        let mut app = auth_screen();
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        assert!(app.auth_error.as_deref().unwrap_or("").contains("Enter"));
    }

    #[test]
    fn auth_connect_returns_a_credential_effect() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![Effect::Connect {
                key: Secret::new("key-123"),
                save: true
            }]
        );
        // The effect's Debug output must not contain the key.
        assert!(!format!("{effects:?}").contains("key-123"));
    }

    #[test]
    fn unchecked_save_is_session_only_without_confirmation() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = false;
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(effects[0], Effect::Connect { save: false, .. }));
        assert_eq!(app.auth_stage, AuthStage::Editing);
    }

    #[test]
    fn replacing_a_stored_credential_requires_confirmation() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("new-key")));
        let first = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(first.is_empty(), "no effect before confirmation");
        assert_eq!(app.auth_stage, AuthStage::ConfirmReplace);
        // Typing is ignored while confirming.
        reduce(&mut app, AppEvent::Paste(String::from("-ignored")));
        assert_eq!(app.auth_input.expose(), "new-key");
        let confirmed = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(confirmed[0], Effect::Connect { save: true, .. }));
    }

    #[test]
    fn confirmation_can_be_cancelled_with_escape() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("new-key")));
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.auth_stage, AuthStage::ConfirmReplace);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.auth_stage, AuthStage::Editing);
        assert_eq!(app.screen, Screen::Auth);
    }

    #[test]
    fn first_time_sign_in_has_no_confirmation_step() {
        let mut app = auth_screen();
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(effects[0], Effect::Connect { save: true, .. }));
    }

    #[test]
    fn auth_tab_order_cycles_both_directions() {
        let mut app = auth_screen();
        assert_eq!(app.auth_focus, AuthFocus::Field);
        for expected in [
            AuthFocus::SaveToggle,
            AuthFocus::Connect,
            AuthFocus::Back,
            AuthFocus::Field,
        ] {
            reduce(&mut app, AppEvent::Key(Key::Tab));
            assert_eq!(app.auth_focus, expected);
        }
        reduce(&mut app, AppEvent::Key(Key::BackTab));
        assert_eq!(app.auth_focus, AuthFocus::Back);
    }

    #[test]
    fn auth_save_toggle_flips() {
        let mut app = auth_screen();
        app.auth_focus = AuthFocus::SaveToggle;
        assert!(app.auth_save);
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(!app.auth_save);
    }

    #[test]
    fn auth_escape_backs_out_and_clears_input() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("secret")));
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Home);
        assert!(app.auth_input.is_empty());
    }

    #[test]
    fn auth_back_button_backs_out() {
        let mut app = auth_screen();
        app.auth_focus = AuthFocus::Back;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn auth_existing_credential_is_reflected() {
        let mut app = home();
        app.connection = ConnectionView::stored();
        // Manage connection is the account surface; a replacement credential
        // goes through the existing auth screen.
        app.selected = 5;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Account);
        app.account_selected = 1;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Auth);
        assert!(app.auth_existing);
    }

    #[test]
    fn auth_mouse_click_focuses_the_field_and_activates_back() {
        let mut app = auth_screen();
        let controls = layout::auth_control_rects(app.width, app.height);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: controls.field.x,
                row: controls.field.y,
                pressed: true,
            },
        );
        assert_eq!(app.auth_focus, AuthFocus::Field);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: controls.back.x,
                row: controls.back.y,
                pressed: true,
            },
        );
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn blink_toggles_only_on_the_auth_screen_and_not_with_reduced_motion() {
        let mut app = auth_screen();
        let before = app.blink_on;
        reduce(&mut app, AppEvent::Blink);
        assert_ne!(app.blink_on, before);

        let mut still = auth_screen();
        still.reduced_motion = true;
        let before = still.blink_on;
        reduce(&mut still, AppEvent::Blink);
        assert_eq!(still.blink_on, before);

        let mut elsewhere = home();
        let before = elsewhere.blink_on;
        reduce(&mut elsewhere, AppEvent::Blink);
        assert_eq!(elsewhere.blink_on, before);
    }

    #[test]
    fn animation_interval_is_only_set_while_something_moves() {
        let mut app = state();
        assert!(app.animation_interval().is_some(), "launch reveal");
        app.elapsed_ms = REVEAL_TOTAL_MS;
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_TOTAL_MS,
            },
        );
        assert_eq!(app.screen, Screen::Home);
        assert_eq!(app.animation_interval(), None);
        let mut auth = auth_screen();
        assert!(auth.animation_interval().is_some(), "cursor blink");
        auth.reduced_motion = true;
        assert_eq!(auth.animation_interval(), None);
    }

    #[test]
    fn offline_details_toggle_and_back() {
        let mut app = home();
        app.selected = 8;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Offline);
        assert!(!app.offline_details);
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(app.offline_details);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn paste_is_ignored_on_home() {
        let mut app = home();
        assert!(reduce(&mut app, AppEvent::Paste(String::from("text"))).is_empty());
        assert!(app.auth_input.is_empty());
    }

    // ---- Chat workspace ----

    fn chat_state() -> AppState {
        let mut app = AppState::new(true, 100, 30);
        app.connection = ConnectionView::stored();
        enter_chat(&mut app);
        app
    }

    fn type_text(app: &mut AppState, text: &str) {
        for character in text.chars() {
            reduce(app, AppEvent::Key(Key::Char(character)));
        }
    }

    fn send_message(app: &mut AppState, text: &str) -> Vec<Effect> {
        type_text(app, text);
        reduce(app, AppEvent::Key(Key::Enter))
    }

    fn delta(app: &mut AppState, request_id: u64, text: &str) {
        reduce(
            app,
            AppEvent::ChatDelta {
                request_id,
                text: text.to_string(),
            },
        );
    }

    fn finish(app: &mut AppState, request_id: u64, outcome: ChatOutcome) {
        reduce(
            app,
            AppEvent::ChatFinished {
                request_id,
                outcome,
                usage: None,
                elapsed_ms: 1200,
            },
        );
    }

    #[test]
    fn sending_a_message_records_a_turn_and_returns_a_worker_effect() {
        let mut app = chat_state();
        let effects = send_message(&mut app, "hello");
        assert!(
            matches!(&effects[0], Effect::SendChat { request_id: 1, messages } if messages.len() == 1)
        );
        assert_eq!(app.transcript.len(), 2);
        assert_eq!(app.transcript[0].role, ChatRole::User);
        assert_eq!(app.transcript[1].role, ChatRole::Assistant);
        assert_eq!(app.chat_phase, ChatPhase::Connecting { request_id: 1 });
        assert!(app.composer.is_empty());
    }

    #[test]
    fn a_credential_paste_is_refused_kept_as_a_draft_and_never_sent() {
        let mut app = chat_state();
        app.history_mode = crate::session_store::HistoryMode::Local;
        let key = crate::privacy::synthetic_test_key();
        let effects = send_message(&mut app, &format!("here is my key {key}"));
        assert!(
            effects.is_empty(),
            "nothing may be sent or saved: {effects:?}"
        );
        assert!(app.transcript.is_empty());
        assert_eq!(app.chat_phase, ChatPhase::Idle);
        assert!(
            !app.composer.is_empty(),
            "the draft is kept so it can be edited"
        );
        let notice = app.notice.as_ref().expect("a warning");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.text.contains("API key"), "{}", notice.text);
        assert!(
            !notice.text.contains(&key),
            "the notice must not echo the value"
        );
    }

    #[test]
    fn ordinary_source_text_with_key_like_words_is_sent() {
        let mut app = chat_state();
        let effects = send_message(&mut app, "the risk-free rate and sk-abc123 example");
        assert!(matches!(&effects[0], Effect::SendChat { .. }));
    }

    #[test]
    fn clear_detaches_the_session_and_resets_conversation_state() {
        let mut app = chat_state();
        app.history_mode = crate::session_store::HistoryMode::Local;
        app.active_session = Some(stored(0, 0));
        app.transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello"));
        app.turn_id = 7;
        app.agent_state = Some(crate::agent::AgentState::Preparing);
        app.agent_active = Some(3);
        app.last_usage = Some(crate::provider::Usage::default());
        app.scroll_top = 40;
        let effects = send_message(&mut app, "/clear");
        assert!(
            effects
                .iter()
                .all(|effect| matches!(effect, Effect::RefreshSessions { .. })),
            "nothing may be sent or saved, only the sidebar refresh: {effects:?}"
        );
        assert!(
            app.active_session.is_none(),
            "detached from the stored session"
        );
        assert!(app.transcript.is_empty());
        assert_eq!(app.turn_id, 1, "turn counter reset");
        assert!(app.agent_state.is_none());
        assert!(app.agent_active.is_none());
        assert!(app.last_usage.is_none());
        assert_eq!(app.scroll_top, 0);
        // The next message starts a fresh conversation: it can never append
        // to the cleared one.
        let effects = send_message(&mut app, "next question");
        let appended = effects.iter().find_map(|effect| match effect {
            Effect::AppendHistory { session_id, .. } => Some(session_id.clone()),
            _ => None,
        });
        assert_eq!(appended, Some(None), "no session id, so a new one is made");
    }

    #[test]
    fn clear_mid_request_is_refused_and_changes_nothing() {
        let mut app = chat_state();
        send_message(&mut app, "a question");
        let generation = app.conversation_generation;
        let effects = send_message(&mut app, "/clear");
        assert!(effects.is_empty());
        assert_eq!(app.conversation_generation, generation);
        assert_eq!(app.transcript.len(), 2, "nothing was discarded");
        assert!(app
            .notice_text()
            .unwrap_or("")
            .contains("Cancel the active request"));
    }

    #[test]
    fn delete_confirmation_is_bound_to_the_target_selected_when_it_opened() {
        let mut app = chat_state();
        app.sidebar_open = true;
        app.composer_focused = false;
        app.sessions = vec![stored(0, 2), stored(1, 1)];
        app.sidebar_selected = 0;
        reduce(&mut app, AppEvent::Key(Key::Char('d')));
        assert_eq!(app.sidebar_mode, SidebarMode::ConfirmDelete);
        assert_eq!(app.sidebar_delete.as_ref().unwrap().id, "s0");
        // A late refresh reorders the list and the selection moves.
        app.sessions = vec![stored(1, 1), stored(0, 2)];
        app.sidebar_selected = 0;
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(
            matches!(&effects[0], Effect::DeleteSession { id } if id == "s0"),
            "the original target is deleted: {effects:?}"
        );
        assert!(app.sidebar_delete.is_none());
    }

    #[test]
    fn any_other_key_cancels_the_delete_confirmation() {
        let mut app = chat_state();
        app.sidebar_open = true;
        app.composer_focused = false;
        app.sessions = vec![stored(0, 2)];
        reduce(&mut app, AppEvent::Key(Key::Char('d')));
        assert_eq!(app.sidebar_mode, SidebarMode::ConfirmDelete);
        reduce(&mut app, AppEvent::Key(Key::Char('z')));
        assert_eq!(app.sidebar_mode, SidebarMode::Browse);
        assert!(app.sidebar_delete.is_none());
    }

    #[test]
    fn a_refresh_keeps_the_selected_conversation_by_identity() {
        let mut app = chat_state();
        app.sidebar_open = true;
        app.sessions = vec![stored(0, 2), stored(1, 1)];
        app.sidebar_selected = 1;
        assert_eq!(app.filtered_sessions()[1].id, "s1");
        // A new conversation bumps the order: row 1 is now s0.
        replace_sessions(&mut app, vec![stored(2, 3), stored(0, 2), stored(1, 1)]);
        assert_eq!(
            app.filtered_sessions()[app.sidebar_selected].id,
            "s1",
            "the highlight follows the conversation, not the row number"
        );
        // If the selected conversation disappears, the selection clamps.
        replace_sessions(&mut app, vec![stored(2, 3)]);
        assert_eq!(app.sidebar_selected, 0);
        assert_eq!(app.filtered_sessions()[0].id, "s2");
    }

    #[test]
    fn a_transcript_carried_into_local_mode_is_not_saved_until_explicitly_saved() {
        let mut app = chat_state();
        app.history_mode = crate::session_store::HistoryMode::Local;
        app.history_hold = true;
        app.transcript
            .push(TranscriptEntry::new(ChatRole::User, "earlier question"));
        app.transcript
            .push(TranscriptEntry::new(ChatRole::Assistant, "earlier answer"));
        // New messages are sent but not persisted while the carried-over
        // transcript waits for permission.
        let effects = send_message(&mut app, "new question");
        assert!(
            effects
                .iter()
                .all(|effect| !matches!(effect, Effect::AppendHistory { .. })),
            "nothing is persisted without explicit permission: {effects:?}"
        );
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::SendChat { .. })));
        finish(&mut app, 1, ChatOutcome::Completed);
        // Explicit save offers the whole visible transcript.
        let effects = send_message(&mut app, "/history save");
        let (title, messages) = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SaveConversation { title, messages } => {
                    Some((title.clone(), messages.clone()))
                }
                _ => None,
            })
            .expect("a save effect");
        assert_eq!(title, "earlier question");
        let contents: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(
            contents,
            vec!["earlier question", "earlier answer", "new question"]
        );
        assert_eq!(messages[0].turn, 1);
        assert_eq!(messages[1].turn, 1);
        assert_eq!(messages[2].turn, 2);
    }

    #[test]
    fn history_save_is_refused_in_session_only_mode_and_while_busy() {
        let mut app = chat_state();
        app.history_mode = crate::session_store::HistoryMode::SessionOnly;
        let effects = send_message(&mut app, "/history save");
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::SaveConversation { .. })));
        assert!(app.notice_text().unwrap_or("").contains("session-only"));
        app.history_mode = crate::session_store::HistoryMode::Local;
        send_message(&mut app, "a question");
        let effects = send_message(&mut app, "/history save");
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::SaveConversation { .. })));
        assert!(app.notice_text().unwrap_or("").contains("Finish or cancel"));
    }

    #[test]
    fn empty_input_is_ignored() {
        let mut app = chat_state();
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        assert!(app.transcript.is_empty());
        assert_eq!(app.chat_phase, ChatPhase::Idle);
    }

    #[test]
    fn multiline_paste_reaches_the_composer() {
        let mut app = chat_state();
        reduce(
            &mut app,
            AppEvent::Paste(String::from("first line\r\nsecond line")),
        );
        assert_eq!(app.composer.text(), "first line\nsecond line");
        assert_eq!(app.composer.lines().len(), 2);
        reduce(&mut app, AppEvent::Key(Key::AltEnter));
        assert_eq!(app.composer.lines().len(), 3);
    }

    #[test]
    fn multiline_mode_keeps_a_split_paste_in_the_draft() {
        let mut app = chat_state();
        reduce(&mut app, AppEvent::Key(Key::CtrlE));
        assert!(app.multiline_draft, "Ctrl+E enters multiline mode");
        // A terminal without bracketed paste delivers the block as characters
        // with a trailing Enter per line.
        for character in "first line".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        reduce(&mut app, AppEvent::Key(Key::Enter));
        for character in "second line".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        assert!(
            app.transcript.is_empty(),
            "Enter never sends while multiline mode is on"
        );
        assert_eq!(app.chat_phase, ChatPhase::Idle);
        assert_eq!(app.composer.text(), "first line\nsecond line");
        // Alt+Enter is the explicit send in this mode.
        let effects = reduce(&mut app, AppEvent::Key(Key::AltEnter));
        assert!(
            matches!(&effects[0], Effect::SendChat { .. }),
            "{effects:?}"
        );
        // Ctrl+E returns to the single-line binding.
        reduce(&mut app, AppEvent::Key(Key::CtrlE));
        assert!(!app.multiline_draft);
    }

    #[test]
    fn safe_composition_is_the_windows_default() {
        let mut app = chat_state();
        assert!(
            !app.multiline_draft,
            "the raw default is the legacy binding"
        );
        app.apply_terminal_defaults();
        assert_eq!(
            app.multiline_draft,
            cfg!(windows),
            "Windows terminals deliver split pastes as key streams"
        );
    }

    #[test]
    fn ctrl_enter_and_ctrl_s_send_in_either_mode() {
        for multiline in [true, false] {
            for key in [Key::CtrlS, Key::CtrlEnter] {
                let mut app = chat_state();
                app.multiline_draft = multiline;
                app.composer.insert("hello");
                let effects = reduce(&mut app, AppEvent::Key(key));
                assert!(
                    effects
                        .iter()
                        .any(|effect| matches!(effect, Effect::SendChat { .. })),
                    "multiline={multiline} key={key:?}: {effects:?}"
                );
                assert!(app.composer.is_empty());
            }
        }
    }

    #[test]
    fn multiline_enter_never_runs_a_slash_command() {
        let mut app = chat_state();
        app.multiline_draft = true;
        for character in "/status".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(app.composer.text(), "/status\n");
        assert!(app.notice.is_none());
    }

    #[test]
    fn delayed_first_token_moves_from_connecting_to_generating() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        assert_eq!(app.chat_phase.label(), "connecting");
        delta(&mut app, 1, "wor");
        assert!(matches!(
            app.chat_phase,
            ChatPhase::Generating { request_id: 1, .. }
        ));
        assert_eq!(app.transcript[1].text, "wor");
    }

    #[test]
    fn large_streamed_response_accumulates_completely() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        for index in 0..1000 {
            delta(&mut app, 1, &format!("{index},"));
        }
        finish(&mut app, 1, ChatOutcome::Completed);
        assert!(app.transcript[1].text.ends_with("999,"));
        assert_eq!(app.transcript[1].text.matches(',').count(), 1000);
        assert!(matches!(app.chat_phase, ChatPhase::Completed { .. }));
    }

    #[test]
    fn stale_delta_from_another_request_is_dropped() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        delta(&mut app, 99, "wrong");
        assert_eq!(app.transcript[1].text, "");
    }

    #[test]
    fn cancel_before_first_token_stops_the_request() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        let effects = reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(matches!(
            effects[0],
            Effect::CancelRequest { request_id: 1 }
        ));
        assert!(matches!(app.chat_phase, ChatPhase::Cancelled { .. }));
        assert!(app.transcript[1].cancelled);
    }

    #[test]
    fn cancel_during_generation_stops_the_request() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        delta(&mut app, 1, "partial");
        let effects = reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(matches!(effects[0], Effect::CancelRequest { .. }));
        assert_eq!(app.transcript[1].text, "partial");
        assert!(app.transcript[1].cancelled);
    }

    #[test]
    fn late_events_after_cancellation_are_dropped() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        reduce(&mut app, AppEvent::Key(Key::Esc));
        delta(&mut app, 1, "late text");
        finish(&mut app, 1, ChatOutcome::Completed);
        assert_eq!(app.transcript[1].text, "");
        assert!(matches!(app.chat_phase, ChatPhase::Cancelled { .. }));
    }

    #[test]
    fn a_detached_runs_late_events_never_reach_a_new_conversation() {
        let mut app = agent_state(9);
        app.agent_generation = app.conversation_generation;
        // The owner cancels the run, then opens another conversation before
        // the worker's queued events arrive.
        reduce(&mut app, AppEvent::Key(Key::Esc));
        reduce(
            &mut app,
            AppEvent::SessionRestored {
                session: crate::session_store::StoredSession {
                    id: String::from("s-other"),
                    project: String::from("demo"),
                    title: String::from("Other"),
                    model: String::from("m"),
                    created_at: 1,
                    updated_at: 1,
                },
                messages: Vec::new(),
            },
        );
        assert!(matches!(app.chat_phase, ChatPhase::Idle));
        assert_eq!(app.agent_active, None, "the run is detached");
        let before = app.transcript.len();
        feed_agent(
            &mut app,
            9,
            AgentEvent::ToolStarted {
                call_id: String::from("c-late"),
                label: String::from("reading src/late.rs"),
            },
        );
        feed_agent(
            &mut app,
            9,
            AgentEvent::Finished(Box::new(answer_outcome("late answer"))),
        );
        assert_eq!(app.transcript.len(), before, "nothing crossed over");
        assert!(matches!(app.chat_phase, ChatPhase::Idle));
        assert_eq!(app.agent_state, None);
    }

    #[test]
    fn a_new_request_after_cancellation_works() {
        let mut app = chat_state();
        send_message(&mut app, "first");
        reduce(&mut app, AppEvent::Key(Key::Esc));
        let effects = send_message(&mut app, "second");
        // The cancelled partial assistant answer is excluded from provider
        // history: only the two user messages are sent.
        assert!(
            matches!(&effects[0], Effect::SendChat { request_id: 2, messages }
                if messages.len() == 2
                    && messages.iter().all(|message| message.role == crate::chat::Role::User)),
            "{effects:?}"
        );
        delta(&mut app, 2, "fresh");
        assert_eq!(app.transcript.last().unwrap().text, "fresh");
    }

    #[test]
    fn duplicate_terminal_event_is_ignored() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        delta(&mut app, 1, "done");
        finish(&mut app, 1, ChatOutcome::Completed);
        let phase = app.chat_phase.clone();
        finish(
            &mut app,
            1,
            ChatOutcome::Failed {
                message: String::from("late"),
                kind: FailureKind::Other,
            },
        );
        assert_eq!(app.chat_phase, phase);
    }

    #[test]
    fn failed_request_removes_an_empty_placeholder_and_keeps_errors_visible() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        finish(
            &mut app,
            1,
            ChatOutcome::Failed {
                message: String::from("throttled"),
                kind: FailureKind::Throttled,
            },
        );
        assert_eq!(
            app.transcript.len(),
            1,
            "empty assistant placeholder popped"
        );
        assert_eq!(app.chat_phase.label(), "failed");
    }

    #[test]
    fn no_second_send_while_a_request_is_active() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        let effects = send_message(&mut app, "too early");
        assert!(effects.is_empty());
        assert_eq!(app.transcript.len(), 2);
    }

    #[test]
    fn usage_is_recorded_only_when_reported() {
        let mut app = chat_state();
        send_message(&mut app, "hello");
        reduce(
            &mut app,
            AppEvent::ChatFinished {
                request_id: 1,
                outcome: ChatOutcome::Completed,
                usage: Some(crate::provider::Usage {
                    prompt_tokens: Some(11),
                    cached_tokens: None,
                    completion_tokens: Some(3),
                    total_tokens: Some(14),
                }),
                elapsed_ms: 900,
            },
        );
        assert_eq!(app.last_usage.as_ref().unwrap().prompt_tokens, Some(11));
    }

    #[test]
    fn scrolling_marks_tail_following_off_and_end_restores_it() {
        let mut app = chat_state();
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 100,
                view_height: 10,
            },
        );
        assert!(app.follow_tail);
        assert_eq!(app.scroll_top, 90);
        reduce(&mut app, AppEvent::Key(Key::PageUp));
        assert!(!app.follow_tail);
        assert_eq!(app.scroll_top, 80, "first scroll starts from the bottom");
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.scroll_top, 83);
        reduce(&mut app, AppEvent::Key(Key::CtrlL));
        assert!(app.follow_tail);
        assert_eq!(app.scroll_top, 90);
    }

    #[test]
    fn scrolling_clamps_and_restores_following_at_the_bottom() {
        let mut app = chat_state();
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 20,
                view_height: 10,
            },
        );
        for _ in 0..10 {
            reduce(&mut app, AppEvent::Key(Key::PageUp));
        }
        assert_eq!(app.scroll_top, 0, "never negative");
        for _ in 0..10 {
            reduce(&mut app, AppEvent::Key(Key::Down));
        }
        assert_eq!(app.scroll_top, 10, "never beyond the content");
        assert!(app.follow_tail, "reaching the bottom resumes following");
    }

    #[test]
    fn viewport_growth_anchors_scrolled_view_and_follows_at_tail() {
        let mut app = chat_state();
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 100,
                view_height: 10,
            },
        );
        assert_eq!(app.scroll_top, 90);
        reduce(&mut app, AppEvent::Key(Key::PageUp));
        assert_eq!(app.scroll_top, 80);
        // Streaming adds lines: the scrolled view stays anchored.
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 150,
                view_height: 10,
            },
        );
        assert_eq!(app.scroll_top, 80);
        assert!(!app.follow_tail);
        // Shrinking the viewport clamps only if needed.
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 85,
                view_height: 10,
            },
        );
        assert_eq!(app.scroll_top, 75);
        reduce(&mut app, AppEvent::Key(Key::CtrlL));
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 200,
                view_height: 10,
            },
        );
        assert_eq!(app.scroll_top, 190, "following keeps the tail pinned");
    }

    #[test]
    fn arrows_edit_multiline_composer_before_scrolling() {
        let mut app = chat_state();
        reduce(
            &mut app,
            AppEvent::ViewportInfo {
                total_lines: 100,
                view_height: 10,
            },
        );
        reduce(
            &mut app,
            AppEvent::Paste(String::from("line one\nline two")),
        );
        assert_eq!(app.composer.cursor_position(), (1, 8));
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert_eq!(app.composer.cursor_position(), (0, 8), "cursor moves first");
        assert_eq!(app.scroll_top, 90, "no scroll while inside the composer");
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert_eq!(app.scroll_top, 87, "at the edge, the transcript scrolls");
    }

    #[test]
    fn slash_autocomplete_completes_then_executes() {
        let mut app = chat_state();
        type_text(&mut app, "/qu");
        let suggestions = slash_suggestions(&app);
        assert_eq!(suggestions.len(), 1);
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty(), "first Enter completes");
        assert_eq!(app.composer.text(), "/quit");
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(effects, vec![Effect::Quit]);
    }

    #[test]
    fn palette_opens_filters_and_executes() {
        let mut app = chat_state();
        reduce(&mut app, AppEvent::Key(Key::CtrlK));
        assert!(app.palette_open);
        for character in "cle".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(!app.palette_open);
        assert!(
            effects
                .iter()
                .all(|effect| matches!(effect, Effect::RefreshSessions { .. })),
            "a local command only refreshes the sidebar: {effects:?}"
        );
        assert!(app.notice_text().unwrap_or("").contains("cleared"));
    }

    #[test]
    fn escape_dismisses_the_palette_without_side_effects() {
        let mut app = chat_state();
        reduce(&mut app, AppEvent::Key(Key::CtrlK));
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(!app.palette_open);
        assert!(app.notice.is_none());
    }

    #[test]
    fn status_sets_a_notice_and_never_enters_the_transcript() {
        let mut app = chat_state();
        send_message(&mut app, "/status");
        assert!(
            app.transcript.is_empty(),
            "commands never enter model context"
        );
        assert!(app.notice_text().unwrap_or("").contains("connection"));
    }

    #[test]
    fn demo_from_chat_returns_to_chat() {
        let mut app = chat_state();
        send_message(&mut app, "/demo");
        assert_eq!(app.screen, Screen::Offline);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Chat);
    }

    #[test]
    fn login_from_chat_returns_to_chat_after_auth() {
        let mut app = chat_state();
        send_message(&mut app, "/login");
        assert_eq!(app.screen, Screen::Auth);
        assert_eq!(app.auth_return, Screen::Chat);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Chat);
    }

    #[test]
    fn help_lists_only_real_commands() {
        let mut app = chat_state();
        send_message(&mut app, "/help");
        let notice = app.notice_text().unwrap_or_default().to_string();
        for command in commands::COMMANDS {
            assert!(notice.contains(command.name));
        }
    }

    #[test]
    fn new_starts_a_fresh_conversation_without_sending_drafts() {
        let mut app = chat_state();
        send_message(&mut app, "first question");
        finish(&mut app, 1, ChatOutcome::Completed);
        let effects = send_message(&mut app, "/new keep this draft?");
        assert!(
            effects
                .iter()
                .all(|effect| matches!(effect, Effect::RefreshSessions { .. })),
            "no model request is made: {effects:?}"
        );
        assert!(app.transcript.is_empty(), "transcript restarts");
        assert_eq!(app.chat_phase, ChatPhase::Idle);
        let effects = send_message(&mut app, "second question");
        assert!(
            matches!(&effects[0], Effect::SendChat { request_id: 2, messages } if messages.len() == 1),
            "no history from the previous conversation is mixed in"
        );
    }

    #[test]
    fn copy_command_copies_exact_code_source() {
        let mut app = chat_state();
        app.transcript.push(TranscriptEntry::new(
            ChatRole::Assistant,
            "```rust\nfn main() {\n    let x = 1;\n}\n```",
        ));
        type_text(&mut app, "/copy");
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        let Effect::ClipboardWrite { text, .. } = &effects[0] else {
            panic!("expected a clipboard write, got {effects:?}");
        };
        assert_eq!(
            text, "fn main() {\n    let x = 1;\n}\n",
            "indentation and fences handled"
        );
        assert!(!text.contains("```"), "no fence characters");
    }

    #[test]
    fn copy_with_no_code_block_sets_a_notice() {
        let mut app = chat_state();
        type_text(&mut app, "/copy");
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        assert!(app.notice_text().unwrap_or("").contains("No code block"));
    }

    // ---- Preferences, sidebar geometry and mouse ----

    fn stored(index: usize, updated_at: i64) -> crate::session_store::StoredSession {
        crate::session_store::StoredSession {
            id: format!("s{index}"),
            project: String::from("recall"),
            title: format!("chat {index}"),
            model: String::from("m"),
            created_at: 0,
            updated_at,
        }
    }

    #[test]
    fn settings_opens_the_preferences_overlay_and_escape_closes_it() {
        let mut app = chat_state();
        send_message(&mut app, "/settings");
        assert!(app.preferences_open);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(
            !app.preferences_open,
            "Esc closes preferences, not the chat"
        );
        assert_eq!(app.screen, Screen::Chat);
    }

    #[test]
    fn preferences_toggle_history_and_motion_by_keyboard() {
        use crate::session_store::HistoryMode;
        let mut app = chat_state();
        app.reduced_motion = false;
        app.history_mode = HistoryMode::Local;
        send_message(&mut app, "/settings");
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![
                Effect::SetHistoryMode(HistoryMode::SessionOnly),
                Effect::SavePreferences
            ]
        );
        reduce(&mut app, AppEvent::Key(Key::Down));
        let effects = reduce(&mut app, AppEvent::Key(Key::Char(' ')));
        assert_eq!(
            effects,
            vec![Effect::SetReducedMotion(true), Effect::SavePreferences]
        );
    }

    #[test]
    fn preferences_overlay_is_mouse_clickable_and_hoverable() {
        let mut app = chat_state();
        app.reduced_motion = false;
        send_message(&mut app, "/settings");
        let rect = layout::preferences_rect(
            app.workspace_rects().conversation,
            crate::tui::render::preferences::ROWS,
        );
        let (column, row) = (rect.x + 2, rect.y + 2);
        reduce(&mut app, AppEvent::MouseMove { column, row });
        assert_eq!(app.preferences_hover, Some(1));
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column,
                row,
                pressed: true,
            },
        );
        assert_eq!(app.preferences_selected, 1);
        assert_eq!(
            effects,
            vec![Effect::SetReducedMotion(true), Effect::SavePreferences]
        );
    }

    #[test]
    fn palette_click_uses_the_drawn_popup_geometry() {
        let mut app = chat_state();
        app.palette_open = true;
        let popup = crate::tui::render::chat::popup_from_state(&app).expect("popup");
        let rects = app.workspace_rects();
        let rect =
            crate::tui::render::popup::popup_rect_in(rects.conversation, rects.composer.y, &popup);
        // The first item row sits below the title border and the query row.
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: rect.x + 2,
                row: rect.y + 2,
                pressed: true,
            },
        );
        assert!(!app.palette_open, "the clicked command runs and closes it");
        assert!(
            app.composer.is_empty(),
            "the command is not typed into the composer"
        );
        // The first registered command is /home: it opens the workspace home.
        assert!(effects.is_empty());
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn sidebar_mouse_hover_and_click_follow_the_date_labels() {
        let mut app = chat_state();
        app.sidebar_open = true;
        app.sessions = (0..4).map(|index| stored(index, 0)).collect();
        let label_row = crate::tui::render::sidebar::LIST_TOP;
        let first_session_row = label_row + 1;
        reduce(
            &mut app,
            AppEvent::MouseMove {
                column: 5,
                row: first_session_row,
            },
        );
        assert_eq!(app.sidebar_hover, Some(0));
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: 5,
                row: label_row,
                pressed: true,
            },
        );
        assert!(effects.is_empty(), "a date label is not selectable");
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: 5,
                row: first_session_row,
                pressed: true,
            },
        );
        assert_eq!(app.sidebar_selected, 0);
        assert!(matches!(&effects[0], Effect::OpenSession { id } if id == "s0"));
    }

    #[test]
    fn rename_targets_the_selected_session_and_keeps_the_list_stable() {
        let mut app = chat_state();
        app.sessions = vec![stored(0, 0), stored(1, 0)];
        app.active_session = Some(stored(1, 0));
        reduce(&mut app, AppEvent::Key(Key::CtrlB));
        app.sidebar_selected = 0; // selected s0, active s1
        reduce(&mut app, AppEvent::Key(Key::Char('r')));
        assert_eq!(app.sidebar_mode, SidebarMode::Rename);
        for character in "renamed".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        assert_eq!(
            app.filtered_sessions().len(),
            2,
            "the edited title does not filter the list"
        );
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(
            matches!(&effects[0], Effect::RenameSession { id, .. } if id == "s0"),
            "the selected session is renamed, not the active one: {effects:?}"
        );
    }

    #[test]
    fn sidebar_selection_stays_visible_and_scrolling_is_bounded() {
        use crate::tui::render::sidebar::{list_rows, max_scroll, sidebar_rows, SidebarRow};
        let mut app = AppState::new(true, 100, 18);
        app.connection = ConnectionView::stored();
        enter_chat(&mut app);
        app.sessions = (0..30).map(|index| stored(index, 0)).collect();
        reduce(&mut app, AppEvent::Key(Key::CtrlB));
        assert!(app.sidebar_open && !app.composer_focused);
        // Ctrl+B focuses the temporary New chat entry; Down enters the list.
        reduce(&mut app, AppEvent::Key(Key::Down));
        for _ in 0..20 {
            reduce(&mut app, AppEvent::Key(Key::Down));
        }
        assert_eq!(app.sidebar_selected, 20);
        let rows = sidebar_rows(&app);
        let position = rows
            .iter()
            .position(|row| matches!(row, SidebarRow::Session(index) if *index == 20))
            .expect("selected row exists");
        let visible = list_rows(&app);
        assert!(position >= app.sidebar_scroll && position < app.sidebar_scroll + visible);
        for _ in 0..50 {
            reduce(&mut app, AppEvent::Key(Key::PageDown));
        }
        assert_eq!(
            app.sidebar_selected, 29,
            "selection stops at the last session"
        );
        assert_eq!(
            app.sidebar_scroll,
            max_scroll(&app),
            "scroll is bounded by the list length"
        );
    }

    #[test]
    fn history_command_routes_through_the_store_effect() {
        use crate::session_store::HistoryMode;
        let mut app = chat_state();
        app.history_mode = HistoryMode::Local;
        let effects = send_message(&mut app, "/history off");
        assert_eq!(
            effects,
            vec![
                Effect::SetHistoryMode(HistoryMode::SessionOnly),
                // The choice is written to preferences.conf as well, so it
                // survives a restart.
                Effect::SavePreferences
            ]
        );
        assert_eq!(
            app.history_mode,
            HistoryMode::Local,
            "the effect owns the switch"
        );
    }

    #[test]
    fn docked_sidebar_and_conversation_share_one_geometry() {
        let mut app = AppState::new(true, 140, 40);
        app.connection = ConnectionView::stored();
        enter_chat(&mut app);
        app.sidebar_open = true;
        let rects = app.workspace_rects();
        assert_eq!(rects.conversation.x, rects.sidebar.width);
        for part in [
            rects.header,
            rects.transcript,
            rects.status,
            rects.composer,
            rects.footer,
        ] {
            assert_eq!(part.x, rects.conversation.x);
            assert!(part.x + part.width <= 140);
        }
        assert_eq!(rects.conversation.width, 140 - rects.sidebar.width);
        // The empty-state composer sits with the branding, above the docked
        // position, and is hit-testable exactly where it is drawn.
        let home_composer = app.composer_rect();
        assert!(home_composer.y < rects.composer.y);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: home_composer.x + 2,
                row: home_composer.y + 1,
                pressed: true,
            },
        );
        assert!(app.sidebar_open, "a docked sidebar stays open");
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.composer.text(), "x");
        // A click inside the sidebar moves keyboard focus back to it.
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: 2,
                row: home_composer.y + 1,
                pressed: true,
            },
        );
        reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert_eq!(
            app.composer.text(),
            "x",
            "the keystroke went to the sidebar, not the composer"
        );
    }

    // ---- Notifications, command outcomes and the New chat entry ----

    #[test]
    fn notices_expire_except_errors_and_escape_dismisses() {
        let mut app = chat_state();
        app.notify(NoticeKind::Info, "done");
        assert!(app.notice_pending());
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: NOTICE_TTL_MS + 1,
            },
        );
        assert!(app.notice.is_none(), "ordinary confirmations expire");
        app.notify(NoticeKind::Error, "failed");
        assert!(!app.notice_pending(), "errors have no deadline");
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: 10 * NOTICE_TTL_MS,
            },
        );
        assert!(app.notice.is_some(), "errors stay until dismissed");
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(app.notice.is_none(), "Escape dismisses");
    }

    #[test]
    fn every_command_has_a_visible_outcome() {
        for command in commands::COMMANDS {
            let mut app = chat_state();
            let effects = send_message(&mut app, command.name);
            let visible = app.notice.is_some()
                || !effects.is_empty()
                || app.screen != Screen::Chat
                || app.sidebar_open
                || app.preferences_open
                || app.palette_open
                || app.tool_output.is_some();
            assert!(visible, "{} produced no visible outcome", command.name);
        }
    }

    #[test]
    fn invalid_arguments_produce_error_notices() {
        for (command, expected) in [
            ("/copy abc", "number"),
            ("/history maybe", "/history"),
            ("/settings extra", "no arguments"),
        ] {
            let mut app = chat_state();
            send_message(&mut app, command);
            let notice = app.notice.as_ref().unwrap_or_else(|| panic!("{command}"));
            assert_eq!(notice.kind, NoticeKind::Error, "{command}");
            assert!(notice.text.contains(expected), "{command}: {}", notice.text);
        }
    }

    #[test]
    fn ctrl_n_starts_a_new_conversation_and_preserves_request_ids() {
        let mut app = chat_state();
        app.active_session = Some(stored(0, 0));
        app.transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello"));
        let next = app.next_request_id;
        reduce(&mut app, AppEvent::Key(Key::CtrlN));
        assert!(app.active_session.is_none());
        assert!(app.transcript.is_empty());
        assert_eq!(app.next_request_id, next, "IDs stay monotonic");
    }

    #[test]
    fn new_chat_is_refused_while_a_request_is_active() {
        let mut app = chat_state();
        app.active_session = Some(stored(0, 0));
        send_message(&mut app, "hello");
        assert!(app.chat_phase.is_active());
        reduce(&mut app, AppEvent::Key(Key::CtrlN));
        assert!(app.chat_phase.is_active(), "the request is untouched");
        assert_eq!(app.active_session.as_ref().unwrap().id, "s0");
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
    }

    #[test]
    fn sidebar_new_chat_entry_is_keyboard_and_mouse_accessible() {
        let mut app = chat_state();
        app.sessions = vec![stored(0, 0)];
        reduce(&mut app, AppEvent::Key(Key::CtrlB));
        // Up from the first session focuses the New chat entry.
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert!(app.sidebar_new_selected);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert!(!app.sidebar_new_selected);
        reduce(&mut app, AppEvent::Key(Key::Up));
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(app.active_session.is_none());
        assert!(app.sidebar_open, "the sidebar stays open");
        // The mouse entry works from the header row.
        app.active_session = Some(stored(0, 0));
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: 3,
                row: crate::tui::render::sidebar::NEW_CHAT_ROW,
                pressed: true,
            },
        );
        assert!(app.active_session.is_none());
    }

    // ---- Project tools ----

    fn temp_project(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("recall-app-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), b"fn main() {}\n").unwrap();
        dir
    }

    fn trusted_state(dir: &std::path::Path) -> AppState {
        let mut app = chat_state();
        app.project_dir = dir.to_path_buf();
        app.project_kind = Some(ProjectKind::Directory);
        app.project_blocked = None;
        app.project_access = ProjectAccess::Trusted;
        app
    }

    fn run_tool_effect(effects: &[Effect]) -> (u64, ToolRequest) {
        match effects {
            [Effect::RunTool {
                request_id,
                request,
                ..
            }] => (*request_id, request.clone()),
            other => panic!("expected one RunTool effect, got {other:?}"),
        }
    }

    #[test]
    fn project_tools_require_explicit_trust() {
        let dir = temp_project("trust");
        let mut app = chat_state();
        app.project_dir = dir.clone();
        app.project_kind = Some(ProjectKind::Directory);
        let effects = send_message(&mut app, "/files");
        assert!(effects.is_empty(), "no filesystem operation without trust");
        assert!(app.tool_output.is_none());
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
        assert!(app.notice_text().unwrap().contains("not authorized"));

        send_message(&mut app, "/project trust");
        assert_eq!(app.project_access, ProjectAccess::Trusted);
        let effects = send_message(&mut app, "/files src --depth 2");
        let (request_id, request) = run_tool_effect(&effects);
        assert_eq!(request.kind(), ToolKind::List);
        assert!(app.tool_busy());
        assert_eq!(app.tool_active, Some(request_id));
        assert!(app.tool_output.as_ref().unwrap().running);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atlas_requires_trust_and_navigates_options() {
        let dir = temp_project("atlas-command");
        let mut app = chat_state();
        app.project_dir = dir.clone();
        app.project_kind = Some(ProjectKind::Directory);
        let effects = send_message(&mut app, "/atlas inspect main");
        assert!(effects.is_empty(), "no graph query without trust");
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
        assert!(app.notice_text().unwrap().contains("not authorized"));

        send_message(&mut app, "/project trust");
        let effects = send_message(&mut app, "/atlas inspect main");
        let (request_id, request) = run_tool_effect(&effects);
        assert_eq!(request.kind(), ToolKind::Atlas);
        assert_eq!(app.tool_active, Some(request_id));
        assert!(app.tool_output.as_ref().unwrap().running);
        assert!(app.tool_output.as_ref().unwrap().title.contains("atlas"));

        // An unknown action is an error notice, never a tool run.
        let effects = send_message(&mut app, "/atlas nonsense");
        assert!(effects.is_empty());
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Error);

        // Help is local: it opens a panel without touching the workspace.
        let effects = send_message(&mut app, "/atlas help");
        assert!(effects.is_empty());
        let panel = app.tool_output.as_ref().unwrap();
        assert!(panel.title.contains("help"), "{}", panel.title);
        assert!(panel.lines.iter().any(|line| line.contains("inspect")));
        assert!(panel.lines.iter().any(|line| line.contains("Legend")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atlas_results_fill_a_scrollable_panel() {
        let dir = temp_project("atlas-panel");
        let mut app = trusted_state(&dir);
        let effects = send_message(&mut app, "/atlas stats");
        let (request_id, _request) = run_tool_effect(&effects);
        let index = crate::source_graph::SourceIndex::new("ws");
        let result = crate::source_graph::query::run(
            &index,
            &crate::source_graph::AtlasQuery::Stats,
            &crate::source_graph::AtlasQueryLimits::defaults(),
        );
        let outcome = ToolOutcome::atlas("op-atlas", "ws", result, Default::default());
        let _ = reduce(
            &mut app,
            AppEvent::ToolFinished {
                request_id,
                outcome: Box::new(outcome),
            },
        );
        let panel = app.tool_output.as_ref().unwrap();
        assert!(!panel.running);
        assert!(panel.lines.iter().any(|line| line.contains("files")));
        // Wheel and keys scroll the same clamped panel.
        app.scroll_output(2);
        let scrolled = app.tool_output.as_ref().unwrap().scroll;
        app.scroll_output(-5);
        assert_eq!(app.tool_output.as_ref().unwrap().scroll, 0);
        assert!(scrolled <= app.output_max_scroll());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn blocked_locations_cannot_be_trusted() {
        let mut app = chat_state();
        app.project_blocked = Some(String::from("it is your home directory"));
        send_message(&mut app, "/project trust");
        assert_eq!(app.project_access, ProjectAccess::Untrusted);
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
    }

    #[test]
    fn trust_is_inspection_only_and_never_implies_writes_or_commands() {
        let dir = temp_project("trust-wording");
        let mut app = chat_state();
        app.project_dir = dir.clone();
        app.project_kind = Some(ProjectKind::Directory);
        send_message(&mut app, "/project trust");
        assert_eq!(app.project_access, ProjectAccess::Trusted);
        let notice = app.notice_text().unwrap();
        // Trust authorizes reading; it does not describe the workspace as
        // read-only (edits exist) and it never authorizes running anything.
        assert!(!notice.contains("read-only"), "{notice}");
        assert!(notice.contains("Reads only"), "{notice}");
        assert!(
            notice.contains("writes need per-change approval"),
            "{notice}"
        );
        assert!(notice.contains("no command runs"), "{notice}");
        // The panel states the four authorizations separately.
        send_message(&mut app, "/project");
        let text = app.tool_output.as_ref().unwrap().lines.join("\n");
        assert!(text.contains("access     authorized"), "{text}");
        assert!(
            text.contains("writes     proposal review enabled"),
            "{text}"
        );
        assert!(text.contains("commands   not authorized"), "{text}");
        assert!(text.contains("sharing    provider content"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn project_panel_shows_identity_and_access() {
        let mut app = chat_state();
        app.project = String::from("myapp");
        app.project_id = String::from("p-abc");
        app.project_dir = std::path::PathBuf::from("c:/work/myapp");
        app.project_root = String::from("c:/work/myapp");
        app.project_kind = Some(ProjectKind::Git);
        send_message(&mut app, "/project");
        let panel = app.tool_output.clone().expect("project panel");
        let text = panel.lines.join("\n");
        assert!(text.contains("myapp"));
        assert!(text.contains("p-abc"));
        assert!(
            text.matches("myapp").count() >= 2,
            "the project is named and located"
        );
        assert!(
            text.matches("c:/work/myapp").count() + text.matches("c:\\work\\myapp").count() == 1,
            "one path representation, not two: {text}"
        );
        assert!(text.contains("git root"));
        assert!(text.contains("not authorized"));
        assert!(text.contains("never enters the conversation"));
        send_message(&mut app, "/project trust");
        send_message(&mut app, "/project");
        assert!(app
            .tool_output
            .as_ref()
            .unwrap()
            .lines
            .join("\n")
            .contains("authorized"));
        send_message(&mut app, "/project untrust");
        assert_eq!(app.project_access, ProjectAccess::Untrusted);
    }

    #[test]
    fn tool_results_fill_the_panel_and_stale_events_are_dropped() {
        let dir = temp_project("results");
        let mut app = trusted_state(&dir);
        let effects = send_message(&mut app, "/read src/main.rs");
        let (request_id, request) = run_tool_effect(&effects);
        // A late event for another operation changes nothing.
        reduce(
            &mut app,
            AppEvent::ToolFinished {
                request_id: request_id + 99,
                outcome: Box::new(ToolOutcome::failed(
                    request.operation_id(),
                    "p-x",
                    ToolKind::Read,
                    crate::tools::ToolFailure::NotFound {
                        path: String::from("late.txt"),
                    },
                )),
            },
        );
        assert!(app.tool_busy(), "the stale event is dropped");
        // The matching event fills the panel and clears the operation.
        let workspace_id = app.project_id.clone();
        reduce(
            &mut app,
            AppEvent::ToolFinished {
                request_id,
                outcome: Box::new(ToolOutcome::failed(
                    request.operation_id(),
                    workspace_id,
                    ToolKind::Read,
                    crate::tools::ToolFailure::NotFound {
                        path: String::from("src/missing.rs"),
                    },
                )),
            },
        );
        assert!(!app.tool_busy());
        let panel = app.tool_output.as_ref().unwrap();
        assert!(!panel.running);
        assert_eq!(panel.status, Some(ToolStatus::Failed));
        assert!(panel.lines[0].contains("does not exist"));
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Error);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn escape_cancels_a_running_tool_and_late_results_stay_out() {
        let dir = temp_project("cancel");
        let mut app = trusted_state(&dir);
        let (request_id, _request) = run_tool_effect(&send_message(&mut app, "/search-code main"));
        let effects = reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(effects, vec![Effect::CancelTool { request_id }]);
        assert!(!app.tool_busy());
        let panel = app.tool_output.as_ref().unwrap();
        assert_eq!(panel.status, Some(ToolStatus::Cancelled));
        assert!(!panel.running);
        reduce(
            &mut app,
            AppEvent::ToolFinished {
                request_id,
                outcome: Box::new(ToolOutcome::failed(
                    "op-late",
                    "p-x",
                    ToolKind::Search,
                    crate::tools::ToolFailure::Cancelled,
                )),
            },
        );
        assert!(app
            .tool_output
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .any(|line| line.contains("cancellation")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn new_conversation_and_session_switch_wait_for_a_tool() {
        let dir = temp_project("busy");
        let mut app = trusted_state(&dir);
        app.sessions = vec![stored(0, 0)];
        send_message(&mut app, "/files");
        assert!(app.tool_busy());
        reduce(&mut app, AppEvent::Key(Key::CtrlN));
        assert!(app.tool_busy(), "the tool is untouched");
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
        send_message(&mut app, "/new");
        assert!(app.tool_busy());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn output_panel_scrolls_with_keys_and_wheel_and_closes() {
        let mut app = chat_state();
        app.tool_output = Some(OutputPanel::info(
            "files",
            (0..200).map(|index| format!("line {index}")).collect(),
        ));
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.tool_output.as_ref().unwrap().scroll, 1);
        reduce(&mut app, AppEvent::Key(Key::PageDown));
        assert_eq!(app.tool_output.as_ref().unwrap().scroll, 11);
        reduce(&mut app, AppEvent::Key(Key::End));
        assert_eq!(
            app.tool_output.as_ref().unwrap().scroll,
            app.output_max_scroll()
        );
        reduce(&mut app, AppEvent::Key(Key::Home));
        assert_eq!(app.tool_output.as_ref().unwrap().scroll, 0);
        reduce(
            &mut app,
            AppEvent::MouseScroll {
                column: 5,
                row: 5,
                up: false,
            },
        );
        assert_eq!(app.tool_output.as_ref().unwrap().scroll, 3);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(app.tool_output.is_none(), "Escape closes the panel");
    }

    #[test]
    fn tool_commands_never_send_a_model_request_or_touch_the_transcript() {
        let dir = temp_project("no-model");
        let mut app = trusted_state(&dir);
        let before_transcript = app.transcript.len();
        for command in ["/files", "/read src/main.rs", "/search-code main"] {
            let effects = send_message(&mut app, command);
            assert!(
                effects
                    .iter()
                    .all(|effect| !matches!(effect, Effect::SendChat { .. })),
                "{command} must not call the model"
            );
            assert!(matches!(effects[0], Effect::RunTool { .. }));
            // Finish the operation so the next command can start.
            let request_id = app.tool_active.unwrap();
            reduce(
                &mut app,
                AppEvent::ToolFinished {
                    request_id,
                    outcome: Box::new(ToolOutcome::failed(
                        "op",
                        "p",
                        ToolKind::List,
                        crate::tools::ToolFailure::Cancelled,
                    )),
                },
            );
        }
        assert_eq!(app.transcript.len(), before_transcript);
        // The conversation search command keeps its own meaning.
        send_message(&mut app, "/search needle");
        assert!(app.sidebar_open);
        assert_eq!(app.sidebar_mode, SidebarMode::Search);
        assert_eq!(app.sidebar_search.text(), "needle");
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---- Agent runs ----

    fn agent_state(request_id: u64) -> AppState {
        let mut app = chat_state();
        app.agent_active = Some(request_id);
        app.chat_phase = ChatPhase::Connecting { request_id };
        app
    }

    #[test]
    fn a_repair_announcement_follows_the_tool_result_it_comments_on() {
        let mut app = agent_state(41);
        feed_agent(
            &mut app,
            41,
            AgentEvent::ToolStarted {
                call_id: String::from("c1"),
                label: String::from("propose_file_edits"),
            },
        );
        feed_agent(
            &mut app,
            41,
            AgentEvent::Verification(Box::new(VerificationUpdate::Repairing {
                revision: 1,
                max_revisions: 2,
            })),
        );
        feed_agent(
            &mut app,
            41,
            AgentEvent::ToolFinished {
                call_id: String::from("c1"),
                activity: String::from("edit failed: verification did not pass"),
                evidence_id: String::from("E1"),
            },
        );
        let entry = app
            .transcript
            .iter()
            .rev()
            .find(|entry| entry.role == ChatRole::Activity)
            .unwrap();
        let result = entry.text.find("edit failed").expect("the result line");
        let repair = entry.text.find("repair 1/2").expect("the repair line");
        assert!(result < repair, "events stay chronological: {}", entry.text);
    }

    #[test]
    fn a_repair_stop_without_a_tool_result_still_appears() {
        let mut app = agent_state(42);
        feed_agent(
            &mut app,
            42,
            AgentEvent::Verification(Box::new(VerificationUpdate::RepairStopped {
                reason: String::from("repair budget: tool call budget exhausted"),
            })),
        );
        feed_agent(
            &mut app,
            42,
            AgentEvent::Finished(Box::new(answer_outcome("done"))),
        );
        let entry = app
            .transcript
            .iter()
            .rev()
            .find(|entry| entry.role == ChatRole::Activity)
            .unwrap();
        assert!(entry.text.contains("repair stopped"), "{}", entry.text);
    }

    fn feed_agent(app: &mut AppState, request_id: u64, event: AgentEvent) -> Vec<Effect> {
        reduce(
            app,
            AppEvent::Agent {
                request_id,
                event: Box::new(event),
            },
        )
    }

    fn answer_outcome(text: &str) -> AgentOutcome {
        AgentOutcome {
            run_id: String::from("run-1"),
            state: crate::agent::AgentState::Completed,
            stop: AgentStopReason::Completed,
            task: crate::agent::TaskOutcome::Completed,
            credential: crate::agent::CredentialOutcome::Unknown,
            answer: Some(crate::agent::decision::AgentAnswer {
                kind: crate::agent::decision::AnswerKind::Answer,
                text: text.to_string(),
                citations: Vec::new(),
                invalid_citations: Vec::new(),
                ungrounded: false,
            }),
            observations: Vec::new(),
            stats: crate::agent::AgentStats::default(),
            partial_text: String::new(),
        }
    }

    fn recovery_entry(
        run_id: &str,
        status: crate::checkpoint::RecoveryStatus,
    ) -> crate::checkpoint::RecoveryInspection {
        crate::checkpoint::RecoveryInspection {
            run_id: run_id.to_string(),
            proposal_id: format!("proposal-{run_id}"),
            phase: crate::checkpoint::CheckpointPhase::Applying,
            status,
            last_completed: String::from("write started; completion unknown"),
            patches: Vec::new(),
            receipts: Vec::new(),
            note: String::from("every approved byte is already on disk"),
        }
    }

    #[test]
    fn recover_command_discovers_and_lists_checkpoints() {
        use crate::checkpoint::RecoveryStatus;
        let mut app = chat_state();
        let effects = send_message(&mut app, "/recover");
        assert!(
            matches!(&effects[0], Effect::DiscoverRecoveries { workspace_id, .. } if !workspace_id.is_empty()),
            "{effects:?}"
        );
        reduce(
            &mut app,
            AppEvent::RecoveriesLoaded {
                entries: vec![
                    recovery_entry("run-1", RecoveryStatus::NeedsReconciliation),
                    recovery_entry("run-2", RecoveryStatus::AlreadyApplied),
                ],
                error: None,
            },
        );
        let prompt = app.recovery.as_ref().expect("the prompt opened");
        assert_eq!(prompt.entries.len(), 2);
        assert_eq!(prompt.selected, 0);
        assert!(!prompt.armed, "a new prompt starts unarmed");
    }

    #[test]
    fn a_pasted_key_stream_cannot_resume_a_recovery() {
        use crate::checkpoint::RecoveryStatus;
        let mut app = chat_state();
        app.recovery = Some(RecoveryPrompt::new(vec![recovery_entry(
            "run-1",
            RecoveryStatus::NeedsReconciliation,
        )]));
        // A split paste's text never reaches the composer through the modal.
        reduce(&mut app, AppEvent::Paste(String::from("r")));
        assert!(app.composer.is_empty());
        // The shortcut and Enter do nothing before explicit navigation.
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('r')));
        assert!(effects.is_empty(), "{effects:?}");
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty(), "{effects:?}");
        // Tab arms the bar and moves to Resume; Enter then requests it.
        reduce(&mut app, AppEvent::Key(Key::Tab));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(
            matches!(&effects[0], Effect::ReconcileRecovery { run_id, .. } if run_id == "run-1"),
            "{effects:?}"
        );
        assert!(app.recovery.as_ref().unwrap().busy);
    }

    #[test]
    fn recovery_actions_inspect_dismiss_and_update() {
        use crate::checkpoint::RecoveryStatus;
        let mut app = chat_state();
        app.recovery = Some(RecoveryPrompt::new(vec![
            recovery_entry("run-1", RecoveryStatus::AlreadyApplied),
            recovery_entry("run-2", RecoveryStatus::Cancelled),
        ]));
        // Inspect opens the details of the selected entry.
        reduce(&mut app, AppEvent::Key(Key::Right));
        reduce(&mut app, AppEvent::Key(Key::Left));
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(app.recovery.as_ref().unwrap().details);
        // Dismiss removes only the selected entry.
        reduce(&mut app, AppEvent::Key(Key::Char('d')));
        let prompt = app.recovery.as_ref().unwrap();
        assert_eq!(prompt.entries.len(), 1);
        assert_eq!(prompt.entries[0].run_id, "run-2");
        // A reconcile result replaces the entry and clears the busy flag.
        let mut updated = recovery_entry("run-2", RecoveryStatus::AlreadyApplied);
        updated.receipts = vec![crate::checkpoint::PatchReceipt {
            path: String::from("src/lib.rs"),
            new_digest: String::from("digest"),
        }];
        reduce(&mut app, AppEvent::RecoveryUpdated(Box::new(updated)));
        let prompt = app.recovery.as_ref().unwrap();
        assert!(!prompt.busy);
        assert_eq!(prompt.entries[0].status, RecoveryStatus::AlreadyApplied);
        assert_eq!(prompt.entries[0].receipts.len(), 1);
    }

    #[test]
    fn no_changes_restores_the_request_and_warns() {
        let mut app = agent_state(31);
        app.transcript.push(TranscriptEntry::owned(
            ChatRole::User,
            "Fix the failing test",
            31,
        ));
        app.composer.clear();
        let mut outcome = answer_outcome("I only read the files.");
        outcome.task = crate::agent::TaskOutcome::NoChanges;
        feed_agent(&mut app, 31, AgentEvent::Finished(Box::new(outcome)));
        assert_eq!(app.composer.text(), "Fix the failing test");
        let notice = app.notice.as_ref().expect("a warning notice");
        assert_eq!(notice.kind, NoticeKind::Warning);
        assert!(notice.text.contains("no changes made"), "{}", notice.text);
        assert_eq!(
            app.last_task_outcome,
            Some(crate::agent::TaskOutcome::NoChanges)
        );
    }

    #[test]
    fn a_new_draft_is_not_clobbered_by_a_no_changes_run() {
        let mut app = agent_state(32);
        app.transcript.push(TranscriptEntry::owned(
            ChatRole::User,
            "Fix the failing test",
            32,
        ));
        app.composer.insert("something the owner typed meanwhile");
        let mut outcome = answer_outcome("I only read the files.");
        outcome.task = crate::agent::TaskOutcome::NoChanges;
        feed_agent(&mut app, 32, AgentEvent::Finished(Box::new(outcome)));
        assert_eq!(
            app.composer.text(),
            "something the owner typed meanwhile",
            "the owner's new draft wins"
        );
    }

    #[test]
    fn a_new_conversation_drops_the_previous_runs_presentation() {
        let mut app = agent_state(51);
        app.agent_generation = app.conversation_generation;
        let mut outcome = answer_outcome("I only read the files.");
        outcome.task = crate::agent::TaskOutcome::NoChanges;
        feed_agent(&mut app, 51, AgentEvent::Finished(Box::new(outcome)));
        assert_eq!(
            app.last_task_outcome,
            Some(crate::agent::TaskOutcome::NoChanges)
        );
        app.agent_usage.reports = 2;
        app.agent_usage.prompt_tokens = Some(10);
        app.last_agent_evidence = vec![String::from("E1 = read src/lib.rs")];
        app.last_request_elapsed_ms = Some(1_234);
        app.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 3,
            remaining_ms: Some(1_000),
            detail: String::from("reading"),
        });
        app.agent_first_text_ms = Some(10);
        app.agent_tool_label = Some(String::from("reading src/lib.rs"));
        app.sidebar_search = TextBuffer::with_text("new");
        app.notify(NoticeKind::Warning, "old run");
        let request_id = app.next_request_id;
        let connection = app.connection.label.clone();
        let trusted = app.project_access;

        reduce(&mut app, AppEvent::Key(Key::CtrlN));

        assert_eq!(app.last_task_outcome, None, "no stale outcome");
        assert_eq!(app.agent_usage.reports, 0, "no stale token counts");
        assert!(app.agent_usage.prompt_tokens.is_none());
        assert!(app.last_agent_run.is_none());
        assert!(app.last_agent_evidence.is_empty());
        assert_eq!(app.last_request_elapsed_ms, None);
        assert_eq!(app.agent_progress, None);
        assert_eq!(app.agent_first_text_ms, None);
        assert_eq!(app.agent_tool_label, None);
        assert!(app.sidebar_search.trimmed().is_empty(), "stale filter");
        assert_ne!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some("old run")
        );
        // Process-wide state keeps its scope.
        assert_eq!(app.next_request_id, request_id, "IDs stay monotonic");
        assert_eq!(app.connection.label, connection, "credentials persist");
        assert_eq!(app.project_access, trusted, "workspace policy persists");
    }

    #[test]
    fn a_slash_in_the_sidebar_goes_to_the_composer_not_the_filter() {
        let mut app = chat_state();
        app.sessions = vec![stored(0, 0), stored(1, 0)];
        reduce(&mut app, AppEvent::Key(Key::CtrlB));
        assert!(app.sidebar_open && !app.composer_focused);
        // "/new" typed while browsing must not become the filter "new"
        // that hides the conversation.
        for character in "/new".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        assert_eq!(app.sidebar_search.text(), "", "the filter is untouched");
        assert_eq!(app.sidebar_mode, SidebarMode::Browse);
        assert!(app.composer_focused);
        assert_eq!(app.composer.text(), "/new");
        assert_eq!(app.filtered_sessions().len(), 2, "nothing is hidden");
    }

    #[test]
    fn pasting_into_an_active_sidebar_search_edits_the_filter_not_the_composer() {
        let mut app = chat_state();
        app.sessions = vec![stored(0, 0), stored(1, 0)];
        app.sidebar_open = true;
        app.composer_focused = false;
        app.sidebar_mode = SidebarMode::Search;
        reduce(&mut app, AppEvent::Paste(String::from("chat 1")));
        assert_eq!(app.sidebar_search.text(), "chat 1");
        assert!(app.composer.is_empty(), "the hidden composer is untouched");
        assert_eq!(app.filtered_sessions().len(), 1);
    }

    #[test]
    fn escape_clears_an_applied_filter_before_closing_the_sidebar() {
        let mut app = chat_state();
        app.sessions = vec![stored(0, 0), stored(1, 0)];
        app.sidebar_open = true;
        app.composer_focused = false;
        app.sidebar_search = TextBuffer::with_text("chat 1");
        app.sidebar_mode = SidebarMode::Browse;
        normalize_sidebar(&mut app);

        let effects = reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(app.sidebar_open, "the filter is cleared first");
        assert!(app.sidebar_search.trimmed().is_empty());
        assert!(matches!(&effects[0], Effect::RefreshSessions { query } if query.is_empty()));

        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert!(!app.sidebar_open, "a second Escape closes the sidebar");
    }

    #[test]
    fn history_view_clears_a_stale_filter_and_refreshes_unfiltered() {
        let mut app = chat_state();
        app.sidebar_search = TextBuffer::with_text("new");
        app.sidebar_mode = SidebarMode::Browse;
        let effects = send_message(&mut app, "/history");
        assert!(app.sidebar_search.trimmed().is_empty());
        assert_eq!(app.sidebar_mode, SidebarMode::Browse);
        assert!(
            effects.iter().any(
                |effect| matches!(effect, Effect::RefreshSessions { query } if query.is_empty())
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn approval_prompt_is_modal_and_resolves_a_decision() {
        let mut app = agent_state(5);
        let request = ApprovalRequest::new(
            "demo",
            "SubQ Savant 1.4",
            "api.subq.ai",
            "searching for \"x\"",
        );
        feed_agent(
            &mut app,
            5,
            AgentEvent::ApprovalNeeded {
                request: Box::new(request.clone()),
            },
        );
        assert!(app.approval.is_some());
        // Ordinary typing cannot reach the composer while the prompt is open.
        let before = app.composer.text();
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.composer.text(), before);
        // Navigation and confirmation produce the typed decision.
        reduce(&mut app, AppEvent::Key(Key::Right));
        assert_eq!(app.approval.as_ref().unwrap().selected, 1);
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![Effect::ResolveApproval {
                request_id: 5,
                decision: ApprovalDecision::AllowSession,
            }]
        );
        assert!(app.approval.is_none());

        // A mouse click on an option resolves it too.
        feed_agent(
            &mut app,
            5,
            AgentEvent::ApprovalNeeded {
                request: Box::new(request),
            },
        );
        let rects = layout::approval_option_rects(
            app.width,
            app.height,
            &app.approval.as_ref().unwrap().request,
        );
        let deny = rects[2];
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: deny.x + 1,
                row: deny.y,
                pressed: true,
            },
        );
        assert_eq!(
            effects,
            vec![Effect::ResolveApproval {
                request_id: 5,
                decision: ApprovalDecision::Deny,
            }]
        );
    }

    #[test]
    fn patch_review_is_modal_and_binds_decisions_to_the_proposal() {
        let mut app = agent_state(11);
        let request =
            PatchReviewRequest::new("demo", crate::tools::edit::sample_proposal("app-review"));
        let proposal_id = request.proposal.proposal_id.clone();
        feed_agent(
            &mut app,
            11,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(request),
            },
        );
        assert!(app.patch_review.is_some());
        // Ordinary typing cannot reach the composer while the review is open.
        let before = app.composer.text();
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.composer.text(), before);
        // y applies the first patch and moves to the second; n rejects it.
        // A letter only acts after explicit navigation (a pasted stream must
        // not decide anything), so focus the bar first.
        reduce(&mut app, AppEvent::Key(Key::Tab));
        reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert_eq!(app.patch_review.as_ref().unwrap().selected, 1);
        assert_eq!(
            app.patch_review.as_ref().unwrap().decision_label(0),
            "APPLY"
        );
        reduce(&mut app, AppEvent::Key(Key::Char('n')));
        // Both decisions are explicit: the Continue action resolves.
        for _ in 0..3 {
            reduce(&mut app, AppEvent::Key(Key::Right));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        match &effects[0] {
            Effect::ResolvePatchReview { request_id, answer } => {
                assert_eq!(*request_id, 11);
                assert_eq!(answer.proposal_id, proposal_id);
                assert_eq!(
                    answer.decisions,
                    vec![PatchDecision::Apply, PatchDecision::Reject]
                );
            }
            other => panic!("expected a review resolution, got {other:?}"),
        }
        assert!(app.patch_review.is_none());
    }

    #[test]
    fn final_review_is_a_separate_post_verification_decision() {
        let mut app = agent_state(21);
        let proposal = crate::tools::edit::sample_proposal("app-final");
        let proposal_id = proposal.proposal_id.clone();
        let count = proposal.patch_count();
        let request = crate::agent::patch_review::FinalReviewRequest {
            workspace: String::from("demo"),
            proposal,
            context: crate::agent::patch_review::FinalReviewContext {
                outcome: crate::verification::VerificationOutcome::Passed,
                failure: None,
                verified: true,
                unverified: false,
                evidence_digest: String::from("evidence-digest"),
                verified_selection: (0..count).collect(),
                stage_lines: vec![String::from("build: passed in 1.0s")],
                diagnostic_lines: Vec::new(),
                attempt_lines: vec![String::from("attempt 1 · failed")],
                warnings: Vec::new(),
            },
        };
        let binding = request.binding();
        feed_agent(
            &mut app,
            21,
            AgentEvent::FinalReviewNeeded {
                request: Box::new(request),
            },
        );
        assert!(app.patch_review.as_ref().unwrap().is_final());
        reduce(&mut app, AppEvent::Key(Key::Tab));
        reduce(&mut app, AppEvent::Key(Key::Char('a')));
        for _ in 0..3 {
            reduce(&mut app, AppEvent::Key(Key::Right));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        match &effects[0] {
            Effect::ResolveFinalReview { request_id, answer } => {
                assert_eq!(*request_id, 21);
                assert_eq!(answer.proposal_id, proposal_id);
                assert_eq!(answer.binding, binding, "bound to what was shown");
                assert_eq!(answer.decisions, vec![PatchDecision::Apply; count]);
            }
            other => panic!("expected a final review resolution, got {other:?}"),
        }
        assert!(app.patch_review.is_none());
    }

    #[test]
    fn the_unconfined_opt_in_defaults_to_refusing() {
        let mut app = agent_state(22);
        let request = crate::verification::UnconfinedOptIn {
            workspace: String::from("demo"),
            profile: String::from("rust-cargo"),
            requested_isolation: String::from("filesystem confined, network denied"),
            enforceable: String::from("containment and limits only"),
            stages: vec![crate::verification::VerificationCapability::Build],
        };
        feed_agent(
            &mut app,
            22,
            AgentEvent::Verification(Box::new(
                crate::agent::VerificationUpdate::UnconfinedOptInNeeded(Box::new(request.clone())),
            )),
        );
        assert!(app.isolation.is_some());
        // Enter takes the safe first option: refuse.
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![Effect::ResolveIsolation {
                request_id: 22,
                allow: false,
            }]
        );
        assert!(app.isolation.is_none());
        // An explicit 'y' is the only way to allow it.
        feed_agent(
            &mut app,
            22,
            AgentEvent::Verification(Box::new(
                crate::agent::VerificationUpdate::UnconfinedOptInNeeded(Box::new(request)),
            )),
        );
        // A letter alone does not opt in; navigation then 'y' does.
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert!(effects.is_empty(), "an unarmed key stream cannot opt in");
        assert!(app.isolation.is_some());
        reduce(&mut app, AppEvent::Key(Key::Right));
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert_eq!(
            effects,
            vec![Effect::ResolveIsolation {
                request_id: 22,
                allow: true,
            }]
        );
    }

    #[test]
    fn a_blocked_task_is_not_shown_as_completed_and_a_real_reply_verifies_the_credential() {
        let mut app = agent_state(23);
        app.connection = ConnectionView::stored();
        let mut outcome = answer_outcome("Done.");
        outcome.task = crate::agent::TaskOutcome::Blocked;
        outcome.credential = crate::agent::CredentialOutcome::Accepted;
        feed_agent(&mut app, 23, AgentEvent::Finished(Box::new(outcome)));
        assert_eq!(app.connection, ConnectionView::verified());
        assert_eq!(
            app.last_task_outcome,
            Some(crate::agent::TaskOutcome::Blocked)
        );
        assert!(app.notice_text().unwrap().contains("task blocked"));
        let line =
            crate::tui::render::chat::activity_line(&app, &crate::tui::theme::Theme::graphite())
                .unwrap();
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.to_string())
            .collect();
        assert!(text.contains("task blocked"), "{text}");
        // A rejected credential is shown as rejected, not as verified.
        let mut app = agent_state(24);
        app.connection = ConnectionView::stored();
        let mut outcome = answer_outcome("Rejected.");
        outcome.credential = crate::agent::CredentialOutcome::Rejected;
        feed_agent(&mut app, 24, AgentEvent::Finished(Box::new(outcome)));
        assert_eq!(app.connection, ConnectionView::rejected());
    }

    #[test]
    fn a_pending_review_stays_open_on_enter_and_escape_declines() {
        let mut app = agent_state(12);
        feed_agent(
            &mut app,
            12,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    crate::tools::edit::sample_proposal("app-undecided"),
                )),
            },
        );
        // Enter never implies a rejection: the dialog stays open.
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        assert!(app.patch_review.is_some());
        assert!(app.patch_review.as_ref().unwrap().pending_count() > 0);
        // An explicit bulk action fills the decisions.
        reduce(&mut app, AppEvent::Key(Key::Tab));
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('a')));
        assert!(effects.is_empty());
        assert_eq!(
            app.patch_review.as_ref().unwrap().decision_label(0),
            "APPLY"
        );
        // Esc is the explicit safe decline.
        let effects = reduce(&mut app, AppEvent::Key(Key::Esc));
        match &effects[0] {
            Effect::ResolvePatchReview { answer, .. } => {
                assert_eq!(
                    answer.decisions,
                    vec![PatchDecision::Reject, PatchDecision::Reject]
                );
            }
            other => panic!("expected a review resolution, got {other:?}"),
        }
    }

    #[test]
    fn a_truncated_preview_cannot_be_approved() {
        let mut app = agent_state(14);
        feed_agent(
            &mut app,
            14,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    crate::tools::edit::sample_truncated_proposal("app-truncated"),
                )),
            },
        );
        // y alone decides nothing: no navigation happened yet.
        reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert_eq!(
            app.patch_review.as_ref().unwrap().decision_label(0),
            "pending"
        );
        // Arming and including all eligible leaves the truncated patch pending.
        reduce(&mut app, AppEvent::Key(Key::Tab));
        reduce(&mut app, AppEvent::Key(Key::Char('a')));
        let prompt = app.patch_review.as_ref().unwrap();
        assert_eq!(prompt.decision_label(0), "pending");
        assert_eq!(prompt.decision_label(1), "APPLY");
        // Enter does not resolve while a file is pending.
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        // Explicitly excluding it completes the set; Continue resolves.
        reduce(&mut app, AppEvent::Key(Key::Char('n')));
        for _ in 0..3 {
            reduce(&mut app, AppEvent::Key(Key::Right));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        match &effects[0] {
            Effect::ResolvePatchReview { answer, .. } => assert_eq!(
                answer.decisions,
                vec![PatchDecision::Reject, PatchDecision::Apply]
            ),
            other => panic!("expected a review resolution, got {other:?}"),
        }
    }
    /// Click one button of the open review's action bar.
    fn click_review_action(app: &mut AppState, index: usize) -> Vec<Effect> {
        let prompt = app.patch_review.as_ref().unwrap().clone();
        let inner = modal_inner(app.width, app.height);
        let bar_height = crate::tui::actions::row_count(&prompt.bar.buttons, inner.width);
        let area = crate::tui::actions::layout(&prompt.bar.buttons, inner.width)
            .into_iter()
            .find(|area| area.index == index)
            .expect("the button exists");
        reduce(
            app,
            AppEvent::Mouse {
                column: inner.x + area.x + 1,
                row: inner.y + inner.height - bar_height + area.y,
                pressed: true,
            },
        )
    }

    fn single_patch_proposal(tag: &str) -> crate::tools::edit::EditProposal {
        let mut proposal = crate::tools::edit::sample_proposal(tag);
        proposal.patches.truncate(1);
        proposal
    }

    #[test]
    fn the_review_is_completable_with_the_mouse_only() {
        let mut app = agent_state(31);
        feed_agent(
            &mut app,
            31,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    single_patch_proposal("mouse-review"),
                )),
            },
        );
        // A click on a diff row selects the file.
        let inner = modal_inner(app.width, app.height);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: inner.x + 1,
                row: inner.y,
                pressed: true,
            },
        );
        assert_eq!(app.patch_review.as_ref().unwrap().selected, 0);
        // A click on [Verify this change] stages the decision.
        let effects = click_review_action(&mut app, 1);
        match &effects[0] {
            Effect::ResolvePatchReview { answer, .. } => {
                assert_eq!(answer.decisions, vec![PatchDecision::Apply]);
            }
            other => panic!("expected a review resolution, got {other:?}"),
        }
    }

    #[test]
    fn the_final_review_is_completable_with_the_mouse_only() {
        let proposal = single_patch_proposal("mouse-final");
        let proposal_id = proposal.proposal_id.clone();
        let request = crate::agent::patch_review::FinalReviewRequest {
            workspace: String::from("demo"),
            proposal,
            context: crate::agent::patch_review::FinalReviewContext {
                outcome: crate::verification::VerificationOutcome::Passed,
                failure: None,
                verified: true,
                unverified: false,
                evidence_digest: String::from("evidence"),
                verified_selection: vec![0],
                stage_lines: vec![String::from("build: passed")],
                diagnostic_lines: Vec::new(),
                attempt_lines: Vec::new(),
                warnings: Vec::new(),
            },
        };
        let mut app = agent_state(32);
        feed_agent(
            &mut app,
            32,
            AgentEvent::FinalReviewNeeded {
                request: Box::new(request),
            },
        );
        let effects = click_review_action(&mut app, 1);
        match &effects[0] {
            Effect::ResolveFinalReview { answer, .. } => {
                assert_eq!(answer.proposal_id, proposal_id);
                assert_eq!(answer.decisions, vec![PatchDecision::Apply]);
            }
            other => panic!("expected a final review resolution, got {other:?}"),
        }
    }

    #[test]
    fn a_click_that_hits_no_control_changes_nothing() {
        let mut app = agent_state(33);
        feed_agent(
            &mut app,
            33,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    single_patch_proposal("mouse-miss"),
                )),
            },
        );
        let inner = modal_inner(app.width, app.height);
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: inner.x + inner.width - 1,
                row: inner.y + inner.height - 1,
                pressed: true,
            },
        );
        assert!(effects.is_empty(), "no decision from a stray click");
        assert!(app.patch_review.is_some(), "the review stays open");
    }

    #[test]
    fn a_pasted_key_stream_cannot_decide_a_review() {
        let mut app = agent_state(34);
        feed_agent(
            &mut app,
            34,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    single_patch_proposal("paste-stream"),
                )),
            },
        );
        // A split paste arrives as characters and a trailing Enter.
        for character in ['y', 'e', 's'] {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty(), "the review does not resolve");
        let prompt = app.patch_review.as_ref().unwrap();
        assert_eq!(prompt.decision_label(0), "pending");
        assert!(!prompt.is_complete());
    }

    #[test]
    fn a_forced_approval_of_a_truncated_patch_is_downgraded_at_resolution() {
        // Even if prompt state were mutated to Apply, resolution fails closed.
        let mut app = agent_state(15);
        app.patch_review = Some(PatchReviewPrompt::new(
            15,
            PatchReviewRequest::new(
                "demo",
                crate::tools::edit::sample_truncated_proposal("app-forced"),
            ),
        ));
        let prompt = app.patch_review.as_mut().unwrap();
        prompt.decisions = vec![Some(PatchDecision::Apply), Some(PatchDecision::Apply)];
        let effects = resolve_patch_review(&mut app);
        match &effects[0] {
            Effect::ResolvePatchReview { answer, .. } => assert_eq!(
                answer.decisions,
                vec![PatchDecision::Reject, PatchDecision::Apply]
            ),
            other => panic!("expected a review resolution, got {other:?}"),
        }
    }

    #[test]
    fn a_patch_review_event_for_a_finished_run_is_dropped() {
        let mut app = agent_state(13);
        feed_agent(
            &mut app,
            13,
            AgentEvent::Finished(Box::new(answer_outcome("done"))),
        );
        feed_agent(
            &mut app,
            13,
            AgentEvent::PatchReviewNeeded {
                request: Box::new(PatchReviewRequest::new(
                    "demo",
                    crate::tools::edit::sample_proposal("app-late"),
                )),
            },
        );
        assert!(app.patch_review.is_none(), "late proposals are dropped");
    }

    #[test]
    fn agent_events_build_one_activity_group_and_stream_the_answer() {
        let mut app = agent_state(7);
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolStarted {
                call_id: String::from("c1"),
                label: String::from("searching for \"x\""),
            },
        );
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolFinished {
                call_id: String::from("c1"),
                activity: String::from("✓ search · 2 match(es) · 4 ms [E1]"),
                evidence_id: String::from("E1"),
            },
        );
        let activity: Vec<&TranscriptEntry> = app
            .transcript
            .iter()
            .filter(|entry| entry.role == ChatRole::Activity)
            .collect();
        assert_eq!(activity.len(), 1, "one compact group per run");
        assert!(activity[0].text.contains("✓ search"));
        assert!(
            !activity[0].text.contains('…'),
            "the pending line is replaced"
        );

        feed_agent(
            &mut app,
            7,
            AgentEvent::AnswerDelta(String::from("Found [E1].")),
        );
        let last = app.transcript.last().unwrap();
        assert_eq!(last.role, ChatRole::Assistant);
        assert_eq!(last.text, "Found [E1].");
        assert!(matches!(app.chat_phase, ChatPhase::Generating { .. }));
    }

    #[test]
    fn streamed_tool_fragments_update_content_free_state_and_reset_the_quiet_clock() {
        let mut app = agent_state(7);
        app.elapsed_ms = 20_000;
        app.agent_last_event_ms = 0;
        assert!(app.agent_first_event_ms.is_none());
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolDelta {
                index: 0,
                name: None,
                argument_bytes: 700,
            },
        );
        let stream = app.agent_tool_stream.as_ref().expect("fragment progress");
        assert_eq!(stream.argument_bytes, 700);
        assert_eq!(stream.name, None);
        assert_eq!(
            app.agent_last_event_ms, 20_000,
            "a tool fragment is meaningful payload: the quiet clock resets"
        );
        assert_eq!(app.agent_first_event_ms, Some(20_000));
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolDelta {
                index: 0,
                name: Some(String::from("read_project_file")),
                argument_bytes: 1400,
            },
        );
        let stream = app.agent_tool_stream.as_ref().unwrap();
        assert_eq!(stream.name.as_deref(), Some("read_project_file"));
        assert_eq!(stream.argument_bytes, 1400);
        // The next validated tool call clears the fragment state.
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolStarted {
                call_id: String::from("c1"),
                label: String::from("reading src/main.rs"),
            },
        );
        assert!(app.agent_tool_stream.is_none());
        assert_eq!(app.agent_tool_label.as_deref(), Some("reading src/main.rs"));
        feed_agent(
            &mut app,
            7,
            AgentEvent::ToolFinished {
                call_id: String::from("c1"),
                activity: String::from("✓ read src/main.rs · 3 ms [E1]"),
                evidence_id: String::from("E1"),
            },
        );
        assert!(app.agent_tool_label.is_none());
        // First visible text is measured once.
        app.elapsed_ms = 21_500;
        feed_agent(&mut app, 7, AgentEvent::AnswerDelta(String::from("A")));
        feed_agent(&mut app, 7, AgentEvent::AnswerDelta(String::from("B")));
        assert_eq!(app.agent_first_text_ms, Some(21_500));
    }

    #[test]
    fn finishing_an_agent_run_persists_only_the_final_answer() {
        let mut app = agent_state(9);
        feed_agent(
            &mut app,
            9,
            AgentEvent::ToolFinished {
                call_id: String::from("c1"),
                activity: String::from("✓ list · 3 entries [E1]"),
                evidence_id: String::from("E1"),
            },
        );
        feed_agent(
            &mut app,
            9,
            AgentEvent::AnswerDelta(String::from("Final [E1].")),
        );
        let effects = feed_agent(
            &mut app,
            9,
            AgentEvent::Finished(Box::new(answer_outcome("Final [E1]."))),
        );
        let persisted: Vec<&Effect> = effects
            .iter()
            .filter(|effect| matches!(effect, Effect::AppendHistory { .. }))
            .collect();
        assert_eq!(persisted.len(), 1);
        match persisted[0] {
            Effect::AppendHistory { role, content, .. } => {
                assert_eq!(*role, "assistant");
                assert_eq!(content, "Final [E1].");
                assert!(!content.contains("✓ list"), "activity is not persisted");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(app.agent_active.is_none());
        assert!(matches!(app.chat_phase, ChatPhase::Completed { .. }));
        // A late delta after the terminal event is dropped by identity.
        let len = app.transcript.len();
        feed_agent(&mut app, 9, AgentEvent::AnswerDelta(String::from("late")));
        assert_eq!(app.transcript.len(), len);
    }

    #[test]
    fn session_only_history_persists_no_agent_answer() {
        let mut app = agent_state(9);
        app.history_mode = crate::session_store::HistoryMode::SessionOnly;
        let effects = feed_agent(
            &mut app,
            9,
            AgentEvent::Finished(Box::new(answer_outcome("Answer."))),
        );
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::AppendHistory { .. })));
    }

    #[test]
    fn activity_entries_never_enter_model_history() {
        let mut app = chat_state();
        app.transcript
            .push(TranscriptEntry::new(ChatRole::User, "question"));
        app.transcript
            .push(TranscriptEntry::new(ChatRole::Activity, "✓ list [E1]"));
        app.transcript
            .push(TranscriptEntry::new(ChatRole::Assistant, "answer"));
        let history = history_messages(&app);
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .all(|message| !message.content.contains("✓ list")));
    }

    #[test]
    fn new_conversation_waits_for_an_agent_run() {
        let mut app = agent_state(3);
        reduce(&mut app, AppEvent::Key(Key::CtrlN));
        assert_eq!(app.agent_active, Some(3));
        assert!(matches!(app.chat_phase, ChatPhase::Connecting { .. }));
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Warning);
    }

    #[test]
    fn revocation_updates_consent_immediately() {
        let mut app = chat_state();
        app.provider_consent.grant_session();
        assert!(app.provider_consent.session_granted());
        send_message(&mut app, "/project share off");
        assert!(!app.provider_consent.session_granted());
        let epoch = app.provider_consent.epoch();
        send_message(&mut app, "/project share session");
        assert!(app.provider_consent.session_granted());
        assert!(app.provider_consent.epoch() >= epoch);
    }

    #[test]
    fn trusted_projects_route_questions_through_the_agent() {
        let dir = temp_project("routing");
        let mut app = trusted_state(&dir);
        let effects = send_message(&mut app, "Where is history stored?");
        assert!(
            matches!(effects[0], Effect::StartAgent { .. }),
            "an authorized project runs the agent loop: {effects:?}"
        );
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::SendChat { .. })));
        // Untrusted projects keep plain chat.
        let mut plain = chat_state();
        let effects = send_message(&mut plain, "hello");
        assert!(matches!(effects[0], Effect::SendChat { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_contradictory_request_is_clarified_before_it_is_sent() {
        let dir = temp_project("conflict");
        let mut app = trusted_state(&dir);
        let text = "Fix the bug but do not modify any files.";
        let effects = send_message(&mut app, text);
        assert!(effects.is_empty(), "nothing is dispatched: {effects:?}");
        assert_eq!(app.composer.text(), text, "the draft stays editable");
        assert!(app.notice_text().unwrap_or("").contains("Clarify"));
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---- Workspace management ----

    fn handle(dir: &std::path::Path) -> crate::project::WorkspaceHandle {
        crate::project::WorkspaceHandle::open(dir).unwrap()
    }

    #[test]
    fn switching_workspaces_resets_workspace_scoped_state_and_keeps_credentials() {
        let first = temp_project("switch-a");
        let second = temp_project("switch-b");
        let mut app = trusted_state(&first);
        app.connection = ConnectionView::stored();
        app.provider_consent.grant_session();
        app.transcript
            .push(TranscriptEntry::new(ChatRole::User, "old question"));
        app.composer.insert("unfinished draft");
        app.tool_output = Some(OutputPanel::info("files", vec![String::from("a")]));
        app.last_agent_run = Some(LastAgentRun {
            stop: AgentStopReason::Completed,
            observations: Vec::new(),
            requests: 1,
            tool_calls: 0,
            total_ms: 5,
            usage: crate::provider::UsageAccumulator::default(),
        });
        app.branch = Some(String::from("old-branch"));
        app.sessions = vec![stored(0, 0)];
        app.active_session = Some(stored(0, 0));
        app.sidebar_view = SidebarView::Files;
        let target = handle(&second);
        let effects = switch_workspace(&mut app, &target);
        assert_eq!(app.project_dir, target.root().to_path_buf());
        assert_eq!(app.project_id, target.id());
        assert_eq!(app.project_access, ProjectAccess::Untrusted, "trust resets");
        assert!(
            !app.provider_consent.session_granted(),
            "provider sharing resets"
        );
        assert!(app.transcript.is_empty());
        assert_eq!(
            app.composer.text(),
            "unfinished draft",
            "the draft is kept for review, never sent"
        );
        assert!(app.tool_output.is_none());
        assert!(app.last_agent_run.is_none());
        assert!(app.sessions.is_empty());
        assert!(app.active_session.is_none());
        assert_eq!(app.sidebar_view, SidebarView::Chats);
        assert!(app.branch.is_none() || app.branch.as_deref() != Some("old-branch"));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::RefreshSessions { .. })));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::RegisterProject { .. })));
        assert_eq!(
            app.connection,
            ConnectionView::stored(),
            "the credential survives"
        );
        assert!(
            app.notice_text().unwrap().contains("kept"),
            "the kept draft is announced"
        );
        std::fs::remove_dir_all(&first).ok();
        std::fs::remove_dir_all(&second).ok();
    }

    #[test]
    fn switching_is_refused_while_an_agent_run_is_active() {
        let first = temp_project("switch-busy-a");
        let second = temp_project("switch-busy-b");
        let mut app = trusted_state(&first);
        app.agent_active = Some(3);
        app.chat_phase = ChatPhase::Connecting { request_id: 3 };
        let effects = switch_workspace(&mut app, &handle(&second));
        assert!(effects.is_empty());
        assert_eq!(app.project_dir, first);
        assert_eq!(app.agent_active, Some(3));
        assert!(app.notice_text().unwrap().contains("Wait"));
        std::fs::remove_dir_all(&first).ok();
        std::fs::remove_dir_all(&second).ok();
    }

    #[test]
    fn late_workspace_results_are_dropped_and_failures_preserve_the_old_one() {
        let dir = temp_project("late-workspace");
        let mut app = chat_state();
        app.pending_workspace = Some(10);
        let effects = workspace_opened(&mut app, 9, Ok(handle(&dir)));
        assert!(effects.is_empty(), "an older request is ignored");
        assert_eq!(app.pending_workspace, Some(10));

        let mut app = trusted_state(&dir);
        let before = app.project_dir.clone();
        app.pending_workspace = Some(4);
        workspace_opened(&mut app, 4, Err(String::from("not a directory")));
        assert_eq!(app.project_dir, before, "the previous workspace is kept");
        assert_eq!(app.project_access, ProjectAccess::Trusted);
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Error);

        let effects = workspace_opened(&mut app, 4, Ok(handle(&dir)));
        assert!(effects.is_empty(), "the request id was already consumed");
        app.pending_workspace = Some(5);
        let effects = workspace_opened(&mut app, 5, Ok(handle(&dir)));
        assert!(!effects.is_empty());
        assert_eq!(app.screen, Screen::Chat);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn picker_paths_are_normalized_and_relative_entries_resolve_against_the_browsed_folder() {
        use std::path::Path;
        assert_eq!(
            normalize_path(Path::new("a/./b/../c")),
            std::path::PathBuf::from("a/c")
        );
        assert_eq!(
            normalize_path(Path::new("..")),
            std::path::PathBuf::from("..")
        );
        let dir = temp_project("picker-paths");
        std::fs::create_dir_all(dir.join("nested").join("inner")).unwrap();
        let mut app = chat_state();
        open_picker(&mut app);
        navigate_picker(&mut app, dir.join("nested"));
        // A relative entry is relative to the folder on screen, not the
        // process directory, and `.`/`..` are resolved lexically.
        navigate_picker(&mut app, std::path::PathBuf::from("inner"));
        assert_eq!(
            app.picker.as_ref().unwrap().current,
            normalize_path(&dir.join("nested").join("inner"))
        );
        navigate_picker(&mut app, std::path::PathBuf::from("../../."));
        assert_eq!(
            app.picker.as_ref().unwrap().current,
            normalize_path(&dir),
            "parent traversal stays lexical and bounded"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_bare_windows_drive_navigates_to_its_root() {
        let mut app = chat_state();
        open_picker(&mut app);
        navigate_picker(&mut app, std::path::PathBuf::from("D:"));
        assert_eq!(
            app.picker.as_ref().unwrap().current,
            std::path::PathBuf::from("D:\\")
        );
    }

    #[test]
    fn picker_listing_is_sorted_and_stale_replies_are_dropped() {
        let dir = temp_project("picker");
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::create_dir_all(dir.join("alpha")).unwrap();
        std::fs::write(dir.join("file.txt"), b"x").unwrap();
        let mut app = chat_state();
        open_picker(&mut app);
        let effects = navigate_picker(&mut app, dir.clone());
        let request_id = match &effects[0] {
            Effect::ListDirectory { request_id, .. } => *request_id,
            other => panic!("{other:?}"),
        };
        assert_eq!(app.screen, Screen::Picker);
        // A stale listing for another request changes nothing.
        directory_listed(&mut app, request_id + 1, dir.clone(), vec![], None);
        assert_eq!(app.picker.as_ref().unwrap().entries.len(), 1);
        directory_listed(
            &mut app,
            request_id,
            dir.clone(),
            vec![
                (String::from("zeta"), true),
                (String::from("alpha"), true),
                (String::from("file.txt"), false),
            ],
            None,
        );
        let picker = app.picker.as_ref().unwrap();
        let names: Vec<&str> = picker
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names.first(), Some(&".."), "parent first");
        assert!(names.contains(&"alpha") && names.contains(&"zeta"));
        assert!(!names.contains(&"file.txt"), "only directories are listed");
        assert_eq!(picker.entries.last().unwrap().kind, PickerEntryKind::Action);
        // Unreadable directories keep parent and action available.
        directory_listed(
            &mut app,
            request_id,
            dir.clone(),
            vec![],
            Some(String::from("denied")),
        );
        let picker = app.picker.as_ref().unwrap();
        assert!(picker.error.is_some());
        assert!(picker
            .entries
            .iter()
            .any(|e| e.kind == PickerEntryKind::Parent));
        assert!(picker
            .entries
            .iter()
            .any(|e| e.kind == PickerEntryKind::Action));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_picker_is_mouse_driven_and_commits_only_on_explicit_choice() {
        let dir = temp_project("picker-mouse");
        std::fs::create_dir_all(dir.join("child")).unwrap();
        let mut app = chat_state();
        open_picker(&mut app);
        let effects = navigate_picker(&mut app, dir.clone());
        let request_id = match &effects[0] {
            Effect::ListDirectory { request_id, .. } => *request_id,
            other => panic!("{other:?}"),
        };
        directory_listed(
            &mut app,
            request_id,
            dir.clone(),
            vec![(String::from("child"), true)],
            None,
        );

        // Wheel scrolls the selection without changing the workspace.
        let selected = app.picker.as_ref().unwrap().selected;
        reduce(
            &mut app,
            AppEvent::MouseScroll {
                column: 5,
                row: 5,
                up: false,
            },
        );
        assert_ne!(app.picker.as_ref().unwrap().selected, selected);
        assert!(app.pending_workspace.is_none());

        // Clicking the path field starts editing; a paste only edits text.
        let field = layout::picker_layout(app.width, app.height).path;
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: field.x + 1,
                row: field.y,
                pressed: true,
            },
        );
        assert!(app.picker.as_ref().unwrap().editing_path);
        reduce(&mut app, AppEvent::Paste(String::from(r"D:\Projects")));
        assert!(app
            .picker
            .as_ref()
            .unwrap()
            .path_input
            .text()
            .contains("Projects"));
        assert!(
            app.pending_workspace.is_none(),
            "a paste never navigates or opens"
        );

        // Cancel leaves without touching the workspace.
        let cancel = layout::picker_layout(app.width, app.height).cancel;
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: cancel.x,
                row: cancel.y,
                pressed: true,
            },
        );
        assert!(effects.is_empty());
        assert!(app.picker.is_none());
        assert!(app.pending_workspace.is_none());

        // Open commits the folder on screen through the engine open.
        let mut app = chat_state();
        open_picker(&mut app);
        navigate_picker(&mut app, dir.clone());
        let open = layout::picker_layout(app.width, app.height).open;
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: open.x + 2,
                row: open.y,
                pressed: true,
            },
        );
        assert!(matches!(&effects[0], Effect::OpenWorkspace { path, .. } if path == &dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn opening_a_folder_goes_through_the_engine_open() {
        let dir = temp_project("picker-open");
        let mut app = chat_state();
        open_picker(&mut app);
        let effects = open_workspace(&mut app, dir.clone());
        match &effects[0] {
            Effect::OpenWorkspace { request_id, path } => {
                assert_eq!(path, &dir);
                assert_eq!(app.pending_workspace, Some(*request_id));
            }
            other => panic!("{other:?}"),
        }
        // Nothing is trusted or shared just by picking a folder.
        assert_eq!(app.project_access, ProjectAccess::Untrusted);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recent_projects_open_and_forget_without_deleting() {
        let dir = temp_project("recent");
        let mut app = home();
        app.recent = Some(RecentState::loading());
        reduce(
            &mut app,
            AppEvent::RecentLoaded(vec![RecentProject {
                id: String::from("p-recent"),
                name: String::from("demo"),
                root: dir.to_string_lossy().into_owned(),
                last_seen: 5,
                available: true,
                latest_chat: Some(String::from("Earlier chat")),
            }]),
        );
        let effects = reduce(&mut app, AppEvent::Key(Key::Delete));
        assert!(matches!(&effects[0], Effect::RemoveRecentProject { id } if id == "p-recent"));
        assert!(dir.is_dir(), "removing a reference deletes nothing");
        reduce(
            &mut app,
            AppEvent::RecentLoaded(vec![RecentProject {
                id: String::from("p-recent"),
                name: String::from("demo"),
                root: dir.to_string_lossy().into_owned(),
                last_seen: 5,
                available: true,
                latest_chat: None,
            }]),
        );
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(&effects[0], Effect::OpenWorkspace { .. }));
        assert!(app.recent.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    fn list_outcome(base: &str, entries: &[(&str, bool)]) -> ToolOutcome {
        use crate::tools::list::{ListEntry, ListEntryKind, ListResult};
        ToolOutcome {
            operation_id: String::from("op-list"),
            workspace_id: String::from("p-explorer"),
            tool: ToolKind::List,
            status: ToolStatus::Succeeded,
            failure: None,
            list: Some(ListResult {
                base: base.to_string(),
                depth: 1,
                entries: entries
                    .iter()
                    .map(|(path, is_dir)| ListEntry {
                        path: (*path).to_string(),
                        kind: if *is_dir {
                            ListEntryKind::Directory
                        } else {
                            ListEntryKind::File
                        },
                        size: None,
                    })
                    .collect(),
                truncated: false,
            }),
            read: None,
            search: None,
            edit: None,
            atlas: None,
            stats: Default::default(),
        }
    }

    fn read_outcome(path: &str) -> ToolOutcome {
        use crate::tools::read::{DigestScope, ReadResult};
        use crate::tools::{EvidenceRef, NumberedLine, SourceRevision};
        ToolOutcome {
            operation_id: String::from("op-read"),
            workspace_id: String::from("p-explorer"),
            tool: ToolKind::Read,
            status: ToolStatus::Succeeded,
            failure: None,
            list: None,
            read: Some(ReadResult {
                path: path.to_string(),
                requested: crate::tools::LineSpan::new(1, 1),
                returned: Some(crate::tools::LineSpan::new(1, 1)),
                lines: vec![NumberedLine {
                    number: 1,
                    text: String::from("fn main() {}"),
                }],
                total_lines: Some(1),
                truncated: false,
                long_lines_truncated: 0,
                bytes_returned: 12,
                digest: String::from("abc123"),
                digest_scope: DigestScope::WholeFile,
                evidence: EvidenceRef {
                    path: path.to_string(),
                    digest: Some(String::from("abc123")),
                    span: Some(crate::tools::LineSpan::new(1, 1)),
                    complete: true,
                },
                revision: SourceRevision::new(12, None),
            }),
            search: None,
            edit: None,
            atlas: None,
            stats: Default::default(),
        }
    }

    #[test]
    fn explorer_lists_lazily_and_previews_through_the_tool_pipeline() {
        let dir = temp_project("explorer");
        let mut app = trusted_state(&dir);
        let effects = explorer_ensure_root(&mut app);
        let (request_id, purpose) = match &effects[0] {
            Effect::RunTool {
                request_id,
                purpose,
                ..
            } => (*request_id, purpose.clone()),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            purpose,
            ToolPurpose::Explorer {
                path: String::from(".")
            }
        );
        // Nothing is loaded until the listing returns.
        assert!(explorer_rows(&app.explorer).is_empty());
        let outcome = list_outcome("", &[("src", true), ("README.md", false)]);
        tool_finished(&mut app, request_id, &outcome);
        let rows = explorer_rows(&app.explorer);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_dir, "directories first");
        assert_eq!(rows[0].name, "src");
        // Expanding a directory issues exactly one lazy listing.
        app.explorer.selected = 0;
        let effects = explorer_activate(&mut app);
        let (request_id, purpose) = match &effects[0] {
            Effect::RunTool {
                request_id,
                purpose,
                ..
            } => (*request_id, purpose.clone()),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            purpose,
            ToolPurpose::Explorer {
                path: String::from("src")
            }
        );
        tool_finished(
            &mut app,
            request_id,
            &list_outcome("src", &[("src/main.rs", false)]),
        );
        let rows = explorer_rows(&app.explorer);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].expanded);
        assert_eq!(rows[1].name, "main.rs");
        // A file opens a bounded preview request, and its result goes to the panel.
        app.explorer.selected = 1;
        let effects = explorer_activate(&mut app);
        let request_id = match &effects[0] {
            Effect::RunTool {
                request_id,
                purpose: ToolPurpose::Preview,
                ..
            } => *request_id,
            other => panic!("{other:?}"),
        };
        tool_finished(&mut app, request_id, &read_outcome("src/main.rs"));
        let panel = app.tool_output.as_ref().expect("preview panel");
        assert!(panel.title.contains("preview"));
        assert!(panel.lines.iter().any(|line| line.contains("fn main()")));
    }

    #[test]
    fn explorer_requires_trust_and_resets_on_workspace_switch() {
        let dir = temp_project("explorer-trust");
        let mut app = trusted_state(&dir);
        app.project_access = ProjectAccess::Untrusted;
        let effects = explorer_ensure_root(&mut app);
        assert!(effects.is_empty());
        assert!(app.notice_text().unwrap().contains("not authorized"));
        let second = temp_project("explorer-switch");
        app.project_access = ProjectAccess::Trusted;
        app.explorer.listings.insert(String::from("."), Vec::new());
        switch_workspace(&mut app, &handle(&second));
        assert!(app.explorer.listings.is_empty(), "no stale tree survives");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&second).ok();
    }

    #[test]
    fn a_stored_credential_does_not_skip_the_workspace_home() {
        let mut app = AppState::new(true, 100, 30);
        app.connection = ConnectionView::stored();
        assert_eq!(app.screen, Screen::Home);
        // Ctrl+O is the workspace shortcut in chat and on home.
        let effects = reduce(&mut app, AppEvent::Key(Key::CtrlO));
        assert!(matches!(effects[0], Effect::ListDirectory { .. }));
        assert_eq!(app.screen, Screen::Picker);
    }

    // ---- Reliability regressions from live testing ----

    /// The exact reported reproduction: answer A completes, question B is
    /// cancelled before its first token - A must not gain [cancelled].
    #[test]
    fn cancellation_never_marks_an_earlier_completed_answer() {
        let mut app = chat_state();
        send_message(&mut app, "first question");
        let first = app.chat_phase.request_id().unwrap();
        delta(&mut app, first, "first answer");
        finish(&mut app, first, ChatOutcome::Completed);
        assert!(
            !app.transcript
                .iter()
                .find(|entry| entry.owned_by(first))
                .unwrap()
                .cancelled
        );

        send_message(&mut app, "second question");
        let second = app.chat_phase.request_id().unwrap();
        assert_ne!(first, second);
        reduce(&mut app, AppEvent::Key(Key::Esc));

        let owned_a = app
            .transcript
            .iter()
            .find(|entry| entry.owned_by(first) && entry.role == ChatRole::Assistant)
            .expect("A's answer");
        assert!(!owned_a.cancelled, "A's completed answer is untouched");
        assert_eq!(owned_a.text, "first answer");
        let owned_b = app
            .transcript
            .iter()
            .find(|entry| entry.owned_by(second) && entry.role == ChatRole::Assistant)
            .expect("B's placeholder");
        assert!(owned_b.cancelled, "only B is marked");
    }

    #[test]
    fn agent_cancellation_before_first_token_leaves_the_previous_answer_alone() {
        let mut app = agent_state(1);
        let outcome = answer_outcome("Answer one.");
        app.transcript.push(TranscriptEntry::owned(
            ChatRole::Assistant,
            "Answer one.",
            1,
        ));
        feed_agent(&mut app, 1, AgentEvent::Finished(Box::new(outcome)));

        // Second run starts; cancel immediately (no answer entry exists yet).
        app.agent_active = Some(2);
        app.chat_phase = ChatPhase::Connecting { request_id: 2 };
        reduce(&mut app, AppEvent::Key(Key::Esc));
        let first = app
            .transcript
            .iter()
            .find(|entry| entry.owned_by(1))
            .unwrap();
        assert!(!first.cancelled);
        assert_eq!(first.text, "Answer one.");
    }

    #[test]
    fn cancelled_partial_is_excluded_from_provider_history() {
        let mut app = chat_state();
        send_message(&mut app, "first");
        let first = app.chat_phase.request_id().unwrap();
        delta(&mut app, first, "kept answer");
        finish(&mut app, first, ChatOutcome::Completed);
        send_message(&mut app, "second");
        let second = app.chat_phase.request_id().unwrap();
        delta(&mut app, second, "partial answer");
        reduce(&mut app, AppEvent::Key(Key::Esc));

        let history = history_messages(&app);
        assert!(history
            .iter()
            .any(|message| message.content == "kept answer"));
        assert!(!history
            .iter()
            .any(|message| message.content == "partial answer"));
        // The next request starts cleanly after the cancellation.
        let effects = send_message(&mut app, "third");
        assert!(matches!(effects[0], Effect::SendChat { .. }));
    }

    fn measured_outcome() -> AgentOutcome {
        let mut outcome = answer_outcome("Measured answer.");
        outcome.stats.requests = 2;
        outcome.stats.total_ms = 1_500;
        outcome.stats.provider_ms = 1_200;
        outcome.stats.tool_ms = 120;
        outcome.stats.approval_ms = 4_000;
        outcome.stats.per_request = vec![
            crate::agent::RequestStat {
                elapsed_ms: 500,
                usage: Usage {
                    prompt_tokens: Some(60),
                    cached_tokens: Some(20),
                    completion_tokens: Some(10),
                    total_tokens: Some(70),
                },
            },
            crate::agent::RequestStat {
                elapsed_ms: 700,
                usage: Usage {
                    prompt_tokens: Some(40),
                    cached_tokens: None,
                    completion_tokens: Some(10),
                    total_tokens: Some(50),
                },
            },
        ];
        outcome.stats.usage = Usage {
            prompt_tokens: Some(100),
            cached_tokens: Some(20),
            completion_tokens: Some(20),
            total_tokens: Some(120),
        };
        outcome
    }

    #[test]
    fn finish_agent_reports_measured_duration_and_cumulative_usage() {
        let mut app = agent_state(4);
        feed_agent(
            &mut app,
            4,
            AgentEvent::Finished(Box::new(measured_outcome())),
        );
        match app.chat_phase {
            ChatPhase::Completed { elapsed_ms, .. } => {
                assert_eq!(elapsed_ms, 1_500, "the measured run duration, not zero")
            }
            other => panic!("unexpected phase {other:?}"),
        }
        let activity = app
            .transcript
            .iter()
            .find(|entry| entry.role == ChatRole::Activity)
            .expect("activity");
        assert!(activity.text.contains("1.5s total"), "{}", activity.text);
        assert!(activity.text.contains("provider 1.2s"), "{}", activity.text);
        assert!(activity.text.contains("tools 0.1s"), "{}", activity.text);
        assert!(activity.text.contains("approval 4.0s"), "{}", activity.text);
        assert!(
            activity.text.contains("in 100 / out 20"),
            "{}",
            activity.text
        );
        assert!(activity.text.contains("cached 20"), "{}", activity.text);
        // The first provider reply is the engine's measured request time - the
        // first internal event is never reported as a provider response.
        assert!(
            activity.text.contains("first provider reply 0.5s"),
            "{}",
            activity.text
        );
        assert!(
            !activity.text.contains("first response"),
            "{}",
            activity.text
        );
        // Separator glyphs are intact (no replacement characters).
        assert!(
            !activity.text.contains(char::REPLACEMENT_CHARACTER),
            "{}",
            activity.text
        );
        // The detailed surface shows the same cumulative numbers.
        send_message(&mut app, "/status");
        let panel = app.tool_output.as_ref().expect("status panel");
        let text = panel.lines.join("\n");
        assert!(text.contains("2 response(s)"), "{text}");
        assert!(text.contains("in 100"), "{text}");
        assert!(text.contains("out 20"), "{text}");
    }

    #[test]
    fn an_exhausted_answer_replaces_the_streamed_text_instead_of_duplicating_it() {
        let mut app = agent_state(11);
        feed_agent(
            &mut app,
            11,
            AgentEvent::AnswerDelta(String::from("Ten modules were read.")),
        );
        let mut outcome = answer_outcome("Ten modules were read.");
        outcome.stop =
            AgentStopReason::BudgetExhausted(String::from("tool budget (10 calls) reached"));
        outcome.state = crate::agent::AgentState::BudgetExhausted;
        outcome.task = crate::agent::TaskOutcome::Exhausted;
        let final_text = String::from(
            "Partial answer - tool budget (10 calls) reached; the task is not complete.\n\n\
             Ten modules were read.",
        );
        outcome.answer = Some(crate::agent::decision::AgentAnswer {
            kind: crate::agent::decision::AnswerKind::Exhausted {
                reason: String::from("tool budget (10 calls) reached"),
            },
            text: final_text.clone(),
            citations: Vec::new(),
            invalid_citations: Vec::new(),
            ungrounded: false,
        });
        feed_agent(&mut app, 11, AgentEvent::Finished(Box::new(outcome)));
        let answers: Vec<&TranscriptEntry> = app
            .transcript
            .iter()
            .filter(|entry| entry.role == ChatRole::Assistant)
            .collect();
        assert_eq!(answers.len(), 1, "one bubble, never a duplicate");
        assert_eq!(answers[0].text, final_text);
    }

    #[test]
    fn usage_events_accumulate_without_double_counting() {
        let mut app = agent_state(6);
        let once = Usage {
            prompt_tokens: Some(10),
            cached_tokens: Some(2),
            completion_tokens: Some(3),
            total_tokens: Some(13),
        };
        feed_agent(&mut app, 6, AgentEvent::Usage(once.clone()));
        feed_agent(&mut app, 6, AgentEvent::Usage(once.clone()));
        assert_eq!(app.agent_usage.prompt_tokens, Some(20));
        assert_eq!(app.agent_usage.cached_tokens, Some(4));
        assert_eq!(app.agent_usage.completion_tokens, Some(6));
        assert_eq!(app.agent_usage.reports, 2);
        // Unmeasured fields stay unknown, never zero.
        feed_agent(
            &mut app,
            6,
            AgentEvent::Usage(Usage {
                prompt_tokens: Some(5),
                cached_tokens: None,
                completion_tokens: None,
                total_tokens: Some(5),
            }),
        );
        assert_eq!(app.agent_usage.cached_tokens, Some(4));
        assert_eq!(app.agent_usage.completion_tokens, Some(6));
    }

    #[test]
    fn status_line_distinguishes_approval_from_waiting() {
        use crate::tui::render::chat::activity_line;
        use crate::tui::theme::Theme;
        let mut app = agent_state(8);
        app.agent_state = Some(crate::agent::AgentState::AwaitingAuthorization);
        let line = activity_line(&app, &Theme::graphite()).expect("line");
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("Awaiting your approval"), "{text}");
        assert!(!text.contains("Waiting for response"), "{text}");
        app.agent_state = Some(crate::agent::AgentState::WaitingForProvider);
        let text: String = activity_line(&app, &Theme::graphite())
            .unwrap()
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        // The conversational wait phrase replaces the raw state label, but
        // never the approval wording.
        assert!(text.contains("Thinking it over"), "{text}");
        assert!(!text.contains("Awaiting your approval"), "{text}");
    }

    fn last_run(stop: AgentStopReason, observations: Vec<String>, tools: usize) -> LastAgentRun {
        LastAgentRun {
            stop,
            observations,
            requests: 2,
            tool_calls: tools,
            total_ms: 900,
            usage: crate::provider::UsageAccumulator::default(),
        }
    }

    #[test]
    fn evidence_feedback_distinguishes_run_outcomes() {
        let open = |app: &mut AppState| {
            send_message(app, "/evidence");
            app.tool_output
                .as_ref()
                .map(|panel| panel.lines.join("\n"))
                .unwrap_or_else(|| app.notice_text().unwrap_or("").to_string())
        };
        // No run at all.
        let mut app = chat_state();
        let text = open(&mut app);
        assert!(text.contains("No completed agent run"), "{text}");

        // A run that needed no tools.
        app.last_agent_run = Some(last_run(AgentStopReason::Completed, Vec::new(), 0));
        let text = open(&mut app);
        assert!(text.contains("without project tools"), "{text}");

        // A denied transmission: say that, not "trust the project".
        app.last_agent_run = Some(last_run(
            AgentStopReason::ProviderAccessDenied,
            Vec::new(),
            0,
        ));
        let text = open(&mut app);
        assert!(text.contains("denied"), "{text}");
        assert!(!text.contains("/project trust"), "{text}");
        assert!(text.to_lowercase().contains("trust is separate"), "{text}");

        // A revoked transmission.
        app.last_agent_run = Some(last_run(
            AgentStopReason::ProviderAccessRevoked,
            Vec::new(),
            1,
        ));
        let text = open(&mut app);
        assert!(text.contains("revoked"), "{text}");

        // A cancelled run.
        app.last_agent_run = Some(last_run(AgentStopReason::Cancelled, Vec::new(), 1));
        let text = open(&mut app);
        assert!(text.contains("cancelled"), "{text}");

        // A failed run.
        app.last_agent_run = Some(last_run(
            AgentStopReason::Failed(String::from("provider throttled")),
            Vec::new(),
            0,
        ));
        let text = open(&mut app);
        assert!(text.contains("failed"), "{text}");
        assert!(text.contains("provider throttled"), "{text}");

        // Available evidence, including an empty search result.
        app.last_agent_run = Some(last_run(
            AgentStopReason::Completed,
            vec![
                String::from("E1 = search \"absent\" (0 match(es))"),
                String::from("E2 = read src/lib.rs:1-30"),
            ],
            2,
        ));
        let text = open(&mut app);
        assert!(text.contains("E1 = search"), "{text}");
        assert!(text.contains("0 match(es)"), "{text}");
        assert!(text.contains("E2 = read"), "{text}");
    }

    #[test]
    fn approval_text_wraps_instead_of_clipping() {
        let mut app = agent_state(3);
        app.width = 61;
        app.height = 19;
        let request = ApprovalRequest::new(
            "demo",
            "SubQ Savant 1.4",
            "api.subq.ai",
            "searching for \"SessionStore\"",
        );
        let inner_width = crate::tui::layout::approval_rect(
            ratatui::layout::Rect::new(0, 0, app.width, app.height),
            &request,
        )
        .width
            - 3;
        let content = crate::tui::layout::approval_content_lines(&request, inner_width as usize);
        assert!(
            content.len() > request.lines().len(),
            "long lines wrap at 61 columns: {} vs {}",
            content.len(),
            request.lines().len()
        );
        assert!(content.iter().all(
            |line| unicode_width::UnicodeWidthStr::width(line.as_str()) <= inner_width as usize
        ));
        // The prompt can scroll when the wrapped text does not fit.
        app.approval = Some(ApprovalPrompt {
            request_id: 3,
            request,
            selected: 0,
            scroll: 0,
            armed: false,
        });
        let max = app
            .approval
            .as_ref()
            .unwrap()
            .max_scroll(app.width, app.height);
        reduce(&mut app, AppEvent::Key(Key::PageDown));
        let expected = 5.min(max);
        assert_eq!(app.approval.as_ref().unwrap().scroll, expected);
        reduce(&mut app, AppEvent::Key(Key::Home));
        assert_eq!(app.approval.as_ref().unwrap().scroll, 0);
        reduce(&mut app, AppEvent::Key(Key::End));
        assert_eq!(app.approval.as_ref().unwrap().scroll, max);
    }

    fn verification_approval() -> crate::verification::VerificationApproval {
        use crate::process_runtime::{
            EnvironmentPolicy, ExecutionOperation, ExecutionRequest, IsolationPolicy, ProcessLimits,
        };
        let limits = ProcessLimits::defaults();
        let isolation = IsolationPolicy::trusted_host();
        let request = ExecutionRequest::new(
            "demo-workspace",
            "snapshot-digest",
            std::path::PathBuf::from("C:/tools/cargo.exe"),
            vec![String::from("build"), String::from("--offline")],
            std::path::PathBuf::from("C:/tmp/snapshot/work"),
            EnvironmentPolicy::allowlist_only(),
            limits.clone(),
            isolation.clone(),
            ExecutionOperation::Build,
        )
        .with_stdin_bytes(None)
        .with_effective_environment("effective");
        crate::verification::VerificationApproval {
            workspace: String::from("demo"),
            profile: String::from("rust-cargo"),
            stage: crate::verification::VerificationCapability::Build,
            program: std::path::PathBuf::from("C:/tools/cargo.exe"),
            arguments: vec![String::from("build"), String::from("--offline")],
            environment_names: Vec::new(),
            limits,
            isolation,
            isolation_mode: crate::verification::IsolationMode::TrustedHost,
            unconfined: false,
            isolation_capabilities: crate::process_runtime::isolation_capabilities(),
            snapshot_digest: String::from("snapshot-digest"),
            snapshot_files: 2,
            snapshot_bytes: 64,
            selected: Vec::new(),
            request_fingerprint: request.fingerprint(),
        }
    }

    #[test]
    fn verification_approval_is_modal_and_resolves_a_typed_decision() {
        let mut app = agent_state(21);
        feed_agent(
            &mut app,
            21,
            AgentEvent::Verification(Box::new(crate::agent::VerificationUpdate::ApprovalNeeded(
                Box::new(verification_approval()),
            ))),
        );
        assert!(app.verification.is_some());
        assert_eq!(
            app.agent_state,
            Some(crate::agent::AgentState::AwaitingExecutionApproval)
        );
        // Ordinary typing cannot reach the composer while the prompt is open.
        let before = app.composer.text();
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.composer.text(), before);
        // The safe decline is focused first; y approves once only after
        // explicit navigation, a approves the exact request for the session.
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert!(
            effects.is_empty(),
            "an unarmed key stream cannot allow execution"
        );
        assert!(app.verification.is_some());
        reduce(&mut app, AppEvent::Key(Key::Down));
        let effects = reduce(&mut app, AppEvent::Key(Key::Char('y')));
        assert_eq!(
            effects,
            vec![Effect::ResolveVerification {
                request_id: 21,
                decision: VerificationChoice::AllowOnce,
            }]
        );
        assert!(app.verification.is_none());
        feed_agent(
            &mut app,
            21,
            AgentEvent::Verification(Box::new(crate::agent::VerificationUpdate::ApprovalNeeded(
                Box::new(verification_approval()),
            ))),
        );
        // Arrow navigation reaches Skip (Deny, Allow once, Allow session,
        // Skip), and Enter sends it.
        for _ in 0..3 {
            reduce(&mut app, AppEvent::Key(Key::Down));
        }
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![Effect::ResolveVerification {
                request_id: 21,
                decision: VerificationChoice::Skip,
            }]
        );
        // A late event from a replaced run changes nothing.
        feed_agent(
            &mut app,
            99,
            AgentEvent::Verification(Box::new(crate::agent::VerificationUpdate::ApprovalNeeded(
                Box::new(verification_approval()),
            ))),
        );
        assert!(app.verification.is_none());
    }

    #[test]
    fn a_finished_verification_is_recorded_and_cleared() {
        let mut app = agent_state(22);
        let report = crate::verification::VerificationReport::unavailable(
            crate::verification::VerificationOutcome::Failed,
            Some(crate::verification::VerificationFailureKind::Compilation),
            "the build failed",
        );
        feed_agent(
            &mut app,
            22,
            AgentEvent::Verification(Box::new(crate::agent::VerificationUpdate::Finished(
                Box::new(report.clone()),
            ))),
        );
        assert_eq!(app.last_verification, Some(report));
        assert!(app.verification.is_none());
        assert!(app
            .transcript
            .iter()
            .any(|entry| entry.role == ChatRole::Activity && entry.text.contains("Verification")));
    }
}
